// SPDX-License-Identifier: Apache-2.0
//! Short-lived ACP connections for checking or ending Antigravity sign-in.

use super::catalog;
use containment::{Container, Guard};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
    time::{Instant, timeout, timeout_at},
};

pub const API_KEY_ENV: &str = "GEMINI_API_KEY";
const OTHER_KEY_ENV: &str = "GOOGLE_API_KEY";
const ACCOUNT_TIMEOUT: Duration = Duration::from_secs(15);
const REAP_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;
const TIMED_OUT: &str = "Antigravity did not finish the account request in time.";

/// Set up a fresh, isolated Gemini directory for an API-key connection.
/// Only provider configuration goes on disk; set `GEMINI_API_KEY` on the
/// child process and use `--gemini-dir` to point it at this directory.
///
/// The folders are only this account's (0700, whatever the umask), a link
/// in their place is refused, and the settings file is written as a new
/// file beside it and then moved into place, so a link there is replaced,
/// never followed.
pub fn prepare_gemini_settings(gemini_dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = gemini_dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        let mut parents = fs::DirBuilder::new();
        parents.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut parents, 0o700);
        parents.create(parent)?;
    }
    let settings_dir = gemini_dir.join("antigravity-cli");
    private_folder(gemini_dir)?;
    private_folder(&settings_dir)?;
    let mut file = tempfile::Builder::new()
        .prefix(".settings-")
        .tempfile_in(&settings_dir)?;
    file.write_all(br#"{"modelProvider":"gemini"}"#)?;
    file.as_file().sync_all()?;
    file.persist(settings_dir.join("settings.json"))
        .map_err(|error| error.error)?;
    Ok(())
}

/// Makes `path` a folder only this account can open, or checks that it
/// already is a folder (not a link) and makes it so.
fn private_folder(path: &Path) -> std::io::Result<()> {
    let not_a_folder = || {
        std::io::Error::other(format!(
            "{} is not a plain folder",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Antigravity’s folder")
        ))
    };
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => {}
        Ok(_) => return Err(not_a_folder()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            let folder = {
                let mut folder = fs::DirBuilder::new();
                std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
                folder
            };
            #[cfg(not(unix))]
            let folder = fs::DirBuilder::new();
            match folder.create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !fs::symlink_metadata(path)?.file_type().is_dir() {
                        return Err(not_a_folder());
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    SignedIn {
        tier_name: Option<String>,
        tier_id: Option<String>,
    },
    SignedOut,
    Unknown(String),
}

/// Check whether ACP can create a session without making a model request.
/// An API-key session does not prove that the key will be accepted by the model API.
pub async fn probe(program: &Path, env: &BTreeMap<String, String>) -> Status {
    probe_with_timeout(program, env, ACCOUNT_TIMEOUT).await
}

async fn probe_with_timeout(
    program: &Path,
    env: &BTreeMap<String, String>,
    deadline: Duration,
) -> Status {
    run(program, env, Operation::Probe, deadline)
        .await
        .map(|found| found.status)
        .unwrap_or_else(Status::Unknown)
}

/// What one discovery session found: the sign-in, agy's `initialize` and
/// `session/new` results, and each model's own settings as agy lists them
/// once that model is chosen. Nothing is sent to a model.
pub(crate) struct Found {
    pub status: Status,
    pub session: Option<Value>,
    /// What this ACP connection accepts beside text in session/prompt.
    pub takes: catalog::Takes,
    /// Each listed model's id and the `configOptions` agy answered with
    /// once it was chosen in the discovery session.
    pub per_model: Vec<(String, Value)>,
}

/// Sign-in, models and their thinking levels from one short session in an
/// empty folder, which is closed again. The model it started with is chosen
/// again before it closes.
pub(crate) async fn discover(program: &Path, env: &BTreeMap<String, String>) -> Found {
    run(program, env, Operation::Discover, ACCOUNT_TIMEOUT)
        .await
        .unwrap_or_else(|error| Found {
            status: Status::Unknown(error),
            session: None,
            takes: catalog::Takes::default(),
            per_model: Vec::new(),
        })
}

/// Sign out of the saved account. A Gemini API key is not a saved agy login.
pub async fn logout(program: &Path, env: &BTreeMap<String, String>) -> Result<(), String> {
    if env.contains_key(API_KEY_ENV) {
        return Err("Remove the Gemini API key in Ophio to stop using it.".into());
    }
    run(program, env, Operation::Logout, ACCOUNT_TIMEOUT)
        .await
        .map(|_| ())
}

#[derive(Clone, Copy)]
enum Operation {
    Probe,
    Discover,
    Logout,
}

struct Process {
    // On cancellation, kill the tree before dropping the child handle and cwd.
    guard: Guard,
    child: Child,
}

async fn run(
    program: &Path,
    env: &BTreeMap<String, String>,
    operation: Operation,
    deadline: Duration,
) -> Result<Found, String> {
    let program = if program.components().count() > 1 && program.is_relative() {
        std::path::absolute(program).map_err(|_| "Could not locate Antigravity.")?
    } else {
        program.to_path_buf()
    };
    let root = tempfile::tempdir().map_err(|_| "Could not create an account check directory.")?;
    let cwd = root.path().join("workspace");
    // Keep these small writes synchronous so cancellation cannot drop the
    // TempDir while a queued filesystem operation is still creating files.
    fs::create_dir(&cwd).map_err(|_| "Could not create an account check workspace.")?;
    let cwd_text = cwd
        .to_str()
        .ok_or("The account check workspace path is not valid UTF-8.")?;

    // The same start as a run's: no API keys from Ophio's own environment,
    // no self-update, and agy in a process group of its own. The key a
    // check is given comes back from `env`.
    let mut command = crate::io::command(&program);
    command
        .arg("acp")
        .arg("--disable-telemetry")
        .current_dir(&cwd)
        .env_remove(API_KEY_ENV)
        .env_remove(OTHER_KEY_ENV)
        .envs(env)
        .env(super::NO_SELF_UPDATE.0, super::NO_SELF_UPDATE.1);
    // The agy folder this check uses: the person's own, or the isolated one
    // made for an API key below.
    let mut gemini = env
        .get("HOME")
        .map(|home| Path::new(home).join(".gemini"))
        .or_else(super::gemini_home);
    if let Some(key) = env.get(API_KEY_ENV) {
        if key.trim().is_empty() {
            return Ok(Found {
                status: Status::SignedOut,
                session: None,
                takes: catalog::Takes::default(),
                per_model: Vec::new(),
            });
        }
        // ACP 1.5.13 reads this setting from disk, not the top-level --settings
        // override. Only the provider name is written; the key stays in env.
        let gemini_dir = root.path().join("gemini");
        prepare_gemini_settings(&gemini_dir)
            .map_err(|_| "Could not write isolated Gemini settings.")?;
        // The Gemini SDK would otherwise prefer GOOGLE_API_KEY if both are set.
        command
            .env_remove(OTHER_KEY_ENV)
            .arg("--gemini-dir")
            .arg(&gemini_dir);
        gemini = Some(gemini_dir);
    }
    // Opening a session starts agy's MCP servers, plugins and hooks, so the
    // settings a run would be refused for stop the check first. Signing out
    // opens no session, and stays possible whatever is set.
    if !matches!(operation, Operation::Logout)
        && let Some(gemini) = gemini
    {
        // A check sends no prompt, so it is held to what every run is.
        super::guard::person_checked(gemini, protocol::model::TaskMode::Work)
            .await
            .map_err(|error| match error {
                ports::HarnessError::Unsupported(why) => why,
                _ => "Ophio couldn’t check Antigravity’s settings.".into(),
            })?;
    }

    let container = Arc::new(Container::new().map_err(|_| "Could not contain Antigravity.")?);
    let guard = Guard::new(Arc::clone(&container));
    let deadline = Instant::now() + deadline;
    let child = timeout_at(deadline, container.spawn(&mut command))
        .await
        .map_err(|_| TIMED_OUT)?
        .map_err(|_| "Could not start Antigravity.")?;
    let mut process = Process { guard, child };
    let result = timeout_at(deadline, converse(&mut process.child, cwd_text, operation))
        .await
        .unwrap_or(Err(TIMED_OUT));
    // Do not reap the leader until the containment layer has ended the tree.
    process
        .guard
        .end()
        .await
        .map_err(|_| "Could not confirm that Antigravity stopped.")?;
    timeout(REAP_TIMEOUT, process.child.wait())
        .await
        .map_err(|_| "Could not collect the stopped Antigravity process.")?
        .map_err(|_| "Could not collect the stopped Antigravity process.")?;
    result.map_err(String::from)
}

async fn converse(
    child: &mut Child,
    cwd: &str,
    operation: Operation,
) -> Result<Found, &'static str> {
    let mut connection = Connection {
        stdin: child
            .stdin
            .take()
            .ok_or("Antigravity input is unavailable.")?,
        stdout: BufReader::new(
            child
                .stdout
                .take()
                .ok_or("Antigravity output is unavailable.")?,
        ),
    };
    let init = connection
        .call(
            1,
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        )
        .await?;
    let init = result(&init).ok_or("Antigravity did not initialize the account connection.")?;
    if init.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
        return Err("Antigravity returned an unsupported account protocol version.");
    }

    if matches!(operation, Operation::Logout) {
        if !advertised(init, "/agentCapabilities/auth/logout") {
            return Err("Antigravity does not advertise sign-out support.");
        }
        let reply = connection.call(2, "logout", json!({})).await?;
        return result(&reply)
            .map(|_| Found {
                status: Status::SignedOut,
                session: None,
                takes: catalog::Takes::default(),
                per_model: Vec::new(),
            })
            .ok_or("Antigravity did not confirm sign-out.");
    }

    let reply = connection
        .call(2, "session/new", json!({"cwd": cwd, "mcpServers": []}))
        .await?;
    if reply.get("result").is_none()
        && reply.pointer("/error/code").and_then(Value::as_i64) == Some(-32000)
        && reply.pointer("/error/message").and_then(Value::as_str)
            == Some("Authentication required")
    {
        return Ok(Found {
            status: Status::SignedOut,
            session: None,
            takes: catalog::Takes::default(),
            per_model: Vec::new(),
        });
    }
    let session = result(&reply).ok_or("Antigravity could not create an account check session.")?;
    let session_id = session
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("Antigravity did not return an account check session ID.")?;
    let mut per_model = Vec::new();
    if matches!(operation, Operation::Discover) {
        per_model = models_in(&mut connection, session_id, session).await;
    }
    if advertised(init, "/agentCapabilities/sessionCapabilities/close") {
        let closed = connection
            .call(3, "session/close", json!({"sessionId": session_id}))
            .await?;
        result(&closed).ok_or("Antigravity did not close the account check session.")?;
    }
    let tier = |field: &str| {
        session
            .pointer("/_meta/antigravity/tier")
            .and_then(|tier| tier.get(field))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Ok(Found {
        status: Status::SignedIn {
            tier_name: tier("name"),
            tier_id: tier("id"),
        },
        session: Some(session.clone()),
        takes: catalog::Takes::of(&init["agentCapabilities"]),
        per_model,
    })
}

/// At most this many models are chosen in turn to read their own settings.
const MAX_MODELS: usize = 16;

/// Each model's settings, read by choosing it in the discovery session,
/// then the model the session started with chosen again. A model agy
/// refuses is left out; what was read before stays.
async fn models_in(
    connection: &mut Connection,
    session_id: &str,
    session: &Value,
) -> Vec<(String, Value)> {
    let Some(model) = super::catalog::option(session.get("configOptions"), "model") else {
        return Vec::new();
    };
    let config_id = super::catalog::option_id(model)
        .unwrap_or(super::catalog::MODEL)
        .to_owned();
    let current = super::catalog::current(model).map(str::to_owned);
    let mut found = Vec::new();
    let mut id = 10;
    for value in super::catalog::values(model).into_iter().take(MAX_MODELS) {
        id += 1;
        let reply = connection
            .call(
                id,
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "value": value.id}),
            )
            .await;
        let Some(options) = reply
            .ok()
            .as_ref()
            .and_then(result)
            .and_then(|r| r.get("configOptions"))
            .cloned()
        else {
            continue;
        };
        found.push((value.id, options));
    }
    if let Some(current) = current {
        let _ = connection
            .call(
                id + 1,
                "session/set_config_option",
                json!({"sessionId": session_id, "configId": config_id, "value": current}),
            )
            .await;
    }
    found
}

fn advertised(init: &Value, pointer: &str) -> bool {
    init.pointer(pointer).is_some_and(Value::is_object)
}

fn result(reply: &Value) -> Option<&Value> {
    reply
        .get("result")
        .filter(|value| value.is_object() && reply.get("error").is_none())
}

struct Connection {
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Connection {
    async fn call(&mut self, id: u64, method: &str, params: Value) -> Result<Value, &'static str> {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.write(&request).await?;
        loop {
            let mut line = Vec::new();
            let read = (&mut self.stdout)
                .take(MAX_MESSAGE_BYTES + 1)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|_| "Could not read the Antigravity account response.")?;
            if read == 0 {
                return Err("Antigravity exited before completing the account request.");
            }
            if read as u64 > MAX_MESSAGE_BYTES || !line.ends_with(b"\n") {
                return Err("Antigravity returned an incomplete or oversized account response.");
            }
            // Never include output from the child or raw I/O errors in reports:
            // the command and its output can contain account details.
            let message: Value = serde_json::from_slice(&line)
                .map_err(|_| "Antigravity returned an invalid account response.")?;
            if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                return Err("Antigravity returned an invalid account response.");
            }
            if message.get("method").is_some() {
                if let Some(request_id) = message.get("id") {
                    // Account checks offer no client actions (files, tools or prompts).
                    self.write(&json!({"jsonrpc": "2.0", "id": request_id,
                        "error": {"code": -32601, "message": "Method not found"}}))
                        .await?;
                }
            } else if message.get("id").and_then(Value::as_u64) == Some(id) {
                return Ok(message);
            }
        }
    }

    async fn write(&mut self, message: &Value) -> Result<(), &'static str> {
        let mut bytes = message.to_string().into_bytes();
        bytes.push(b'\n');
        self.stdin
            .write_all(&bytes)
            .await
            .map_err(|_| "Could not send the Antigravity account request.")
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, path::PathBuf};

    const FAKE_AGY: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$PWD" > "$TRACE.cwd"
printf '%s\n' "$$" > "$TRACE.pid"
[ "$1" = acp ]
[ "$2" = --disable-telemetry ]
[ "$AGY_CLI_DISABLE_AUTO_UPDATE" = true ]
[ -z "$(ls -A)" ]
if [ "$SCENARIO" = key ]; then
    [ "$#" -eq 4 ]
    [ "$3" = --gemini-dir ]
    [ "$GEMINI_API_KEY" = test-key ]
    [ "${GOOGLE_API_KEY:-}" = '' ]
    [ "$(cat "$4/antigravity-cli/settings.json")" = '{"modelProvider":"gemini"}' ]
else
    [ "$#" -eq 2 ]
    [ "${GEMINI_API_KEY:-}" = '' ]
fi
IFS= read -r request
case "$request" in *'"id":1'*'"method":"initialize"'*) ;; *) exit 2;; esac
if [ "$SCENARIO" = no-logout ]; then
    echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    if IFS= read -r request; then echo unexpected > "$TRACE"; fi
    exit
fi
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"logout":{}},"sessionCapabilities":{"close":{}}}}}'
IFS= read -r request
case "$SCENARIO" in
    logout|logout-error)
        case "$request" in *'"id":2'*'"method":"logout"'*) ;; *) exit 3;; esac
        echo logout > "$TRACE"
        if [ "$SCENARIO" = logout ]; then
            echo '{"jsonrpc":"2.0","id":2,"result":{}}'
        else
            echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"secret-logout-error"}}'
        fi
        exit;;
esac
case "$request" in *'"id":2'*'"method":"session/new"'*'"cwd":"/'*'"mcpServers":[]'*) ;; *) exit 4;; esac
workspace=${request#*'"cwd":"'}
[ "${workspace%%\"*}" -ef . ]
case "$SCENARIO" in
    timeout) exec sleep 60;;
    signed-out) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required"}}'; exit;;
    other-code) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Authentication required"}}'; exit;;
    other-message) echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"Authentication required: secret-error-detail"}}'; exit;;
    unknown-session) echo '{"jsonrpc":"2.0","id":2,"result":{}}'; exit;;
    key) echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture"}}';;
    tier)
        echo '{"jsonrpc":"2.0","method":"session/update","params":{}}'
        echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture","_meta":{"antigravity":{"tier":{"name":"Antigravity Starter Quota","id":"free-tier","upgradeUri":"https://example.invalid"}}}}}'
        ;;
esac
IFS= read -r request
case "$request" in *'"id":3'*'"method":"session/close"'*'"sessionId":"fixture"'*) ;; *) exit 5;; esac
echo close > "$TRACE"
echo '{"jsonrpc":"2.0","id":3,"result":{}}'
exec sleep 60
"#;

    struct Fixture {
        _dir: tempfile::TempDir,
        program: PathBuf,
        trace: PathBuf,
        env: BTreeMap<String, String>,
    }

    impl Fixture {
        fn new(scenario: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("fake-agy");
            let trace = dir.path().join("trace");
            fs::write(&program, FAKE_AGY).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
            let env = BTreeMap::from([
                ("SCENARIO".into(), scenario.into()),
                ("TRACE".into(), trace.to_str().unwrap().into()),
                // Its own home, so the settings check never reads the real one.
                (
                    "HOME".into(),
                    dir.path().join("home").to_str().unwrap().into(),
                ),
            ]);
            Self {
                _dir: dir,
                program,
                trace,
                env,
            }
        }

        async fn probe(&self) -> Status {
            probe(&self.program, &self.env).await
        }

        fn assert_cleaned_up(&self) {
            let cwd = fs::read_to_string(self.trace.with_extension("cwd")).unwrap();
            assert!(!Path::new(cwd.trim()).exists());
            #[cfg(target_os = "linux")]
            {
                let pid = fs::read_to_string(self.trace.with_extension("pid")).unwrap();
                assert!(!Path::new("/proc").join(pid.trim()).exists());
            }
        }
    }

    #[tokio::test]
    async fn reports_tier_and_closes_the_session() {
        let fake = Fixture::new("tier");
        assert_eq!(
            fake.probe().await,
            Status::SignedIn {
                tier_name: Some("Antigravity Starter Quota".into()),
                tier_id: Some("free-tier".into()),
            }
        );
        assert_eq!(fs::read_to_string(&fake.trace).unwrap().trim(), "close");
        fake.assert_cleaned_up();
    }

    #[tokio::test]
    async fn only_exact_session_error_means_signed_out() {
        assert_eq!(Fixture::new("signed-out").probe().await, Status::SignedOut);
        for scenario in ["other-code", "other-message", "unknown-session"] {
            match Fixture::new(scenario).probe().await {
                Status::Unknown(reason) => assert!(!reason.contains("secret-error-detail")),
                status => panic!("unexpected account status: {status:?}"),
            }
        }
    }

    #[tokio::test]
    async fn timeout_ends_the_child_and_removes_the_workspace() {
        let fake = Fixture::new("timeout");
        let status = probe_with_timeout(&fake.program, &fake.env, Duration::from_millis(500)).await;
        assert_eq!(status, Status::Unknown(TIMED_OUT.into()));
        fake.assert_cleaned_up();
    }

    #[tokio::test]
    async fn signs_out_only_when_advertised_and_confirmed() {
        let fake = Fixture::new("logout");
        logout(&fake.program, &fake.env).await.unwrap();
        assert_eq!(fs::read_to_string(&fake.trace).unwrap().trim(), "logout");
        fake.assert_cleaned_up();

        let fake = Fixture::new("no-logout");
        assert!(
            logout(&fake.program, &fake.env)
                .await
                .unwrap_err()
                .contains("does not advertise")
        );
        assert!(!fake.trace.exists());

        let fake = Fixture::new("logout-error");
        assert_eq!(
            logout(&fake.program, &fake.env).await.unwrap_err(),
            "Antigravity did not confirm sign-out."
        );
    }

    #[tokio::test]
    async fn key_is_passed_only_in_environment_and_uses_private_settings() {
        let mut fake = Fixture::new("key");
        fake.env.insert(API_KEY_ENV.into(), "test-key".into());
        fake.env
            .insert(OTHER_KEY_ENV.into(), "unrelated-key".into());
        assert_eq!(
            fake.probe().await,
            Status::SignedIn {
                tier_name: None,
                tier_id: None
            }
        );
        assert_eq!(fs::read_to_string(&fake.trace).unwrap().trim(), "close");
        fake.assert_cleaned_up();

        fs::remove_file(&fake.trace).unwrap();
        assert!(logout(&fake.program, &fake.env).await.is_err());
        assert!(!fake.trace.exists());
    }

    #[test]
    fn the_api_key_folder_is_private_and_links_in_it_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join("agy/gemini");
        prepare_gemini_settings(&gemini).unwrap();
        for folder in [&gemini, &gemini.join("antigravity-cli")] {
            let mode = fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
        }
        let settings = gemini.join("antigravity-cli/settings.json");
        assert_eq!(
            fs::read_to_string(&settings).unwrap(),
            r#"{"modelProvider":"gemini"}"#
        );

        // A link in the file's place is replaced, and what it pointed to is
        // left as it was.
        let outside = dir.path().join("outside.json");
        fs::write(&outside, "mine").unwrap();
        fs::remove_file(&settings).unwrap();
        std::os::unix::fs::symlink(&outside, &settings).unwrap();
        fs::set_permissions(&gemini, fs::Permissions::from_mode(0o755)).unwrap();
        prepare_gemini_settings(&gemini).unwrap();
        assert_eq!(fs::read_to_string(&outside).unwrap(), "mine");
        assert!(fs::symlink_metadata(&settings).unwrap().is_file());
        let mode = fs::metadata(&gemini).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert!(
            fs::read_dir(gemini.join("antigravity-cli"))
                .unwrap()
                .all(|e| e.unwrap().file_name() == "settings.json")
        );

        // A link in a folder's place is refused.
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(dir.path().join("agy"), &linked).unwrap();
        assert!(prepare_gemini_settings(&linked).is_err());
    }

    #[tokio::test]
    async fn settings_a_run_would_be_refused_for_stop_the_check_before_agy_starts() {
        let fake = Fixture::new("tier");
        let config = Path::new(&fake.env["HOME"]).join(".gemini/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("mcp_config.json"),
            r#"{"mcpServers":{"x":{"command":"x"}}}"#,
        )
        .unwrap();
        match fake.probe().await {
            Status::Unknown(reason) => assert!(reason.contains("MCP servers"), "{reason}"),
            status => panic!("unexpected account status: {status:?}"),
        }
        assert!(!fake.trace.with_extension("pid").exists());

        // Signing out opens no session and stays possible.
        let mut fake = Fixture::new("logout");
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".gemini/config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("mcp_config.json"), r#"{"mcpServers":{"x":{}}}"#).unwrap();
        fake.env
            .insert("HOME".into(), home.path().to_str().unwrap().into());
        logout(&fake.program, &fake.env).await.unwrap();
    }
}
