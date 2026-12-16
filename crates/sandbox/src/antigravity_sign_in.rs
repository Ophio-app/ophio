// SPDX-License-Identifier: Apache-2.0
//! The person's Google sign-in for a limited Antigravity chat on Linux.
//!
//! agy keeps its sign-in in the desktop keyring, under the attributes
//! `service=gemini` and `username=antigravity`, and in a file in its settings
//! folder when it finds no keyring. A limited chat can't reach the keyring:
//! the sandbox has no session bus, and must never have one, as the bus
//! reaches every other secret the person keeps and every program on the
//! desktop. So Øphio reads the one sign-in outside the sandbox and the run is
//! given part of it, owner-only, in the conversation's own settings folder,
//! where agy looks for it when it has no keyring. The copy is removed once the
//! run ends, or once it fails to start, and stale ones when Øphio starts.
//!
//! The copy holds only the access token, its type and when it runs out, never
//! the renewal ("refresh") token: that one reaches whatever the account's
//! sign-in was granted, which includes Google Cloud, and lasts until the
//! person signs out. An access token lasts an hour. One with less than
//! [`ENOUGH`] left is renewed first, outside the sandbox, by agy itself: an
//! account check like the one Øphio makes routinely, in a private folder of
//! its own given a copy of the full sign-in marked as run out, with no
//! keyring to reach, so agy renews it there and the keyring is never written.
//! agy renews only once its token has run out, so the keyring's own token
//! isn't renewed early by asking agy about the account normally.
//!
//! Nothing goes back: the renewal is used for the run and thrown away, and
//! the keyring is only read, never written, and never asked to unlock: a
//! locked keyring refuses the run with a reason instead of raising a prompt.
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Where agy keeps its sign-in in its settings folder when it has no keyring.
pub(crate) const FILE: &str = "antigravity-cli/antigravity-oauth-token";
/// The most of a sign-in that is read; agy's is under a kilobyte.
const MOST: u64 = 64 << 10;
/// How long the keyring is given to answer.
const WAIT: Duration = Duration::from_secs(5);
/// An access token with less than this left is renewed before a run, so a
/// turn of up to this long doesn't outlast it.
pub(crate) const ENOUGH: Duration = Duration::from_secs(55 * 60);
/// A token whose renewal failed is still given with more than this left;
/// a turn that outlasts it is told so, and the next one renews.
const AT_LEAST: Duration = Duration::from_secs(2 * 60);
/// How long agy has to renew the sign-in. Under the time a run has to start.
const RENEWAL: Duration = Duration::from_secs(15);

/// What the keyring held.
#[derive(Debug)]
enum Keyring {
    Signed(Vec<u8>),
    /// No item: signed out, or agy kept its sign-in in its file instead.
    Nothing,
    /// The item is in a locked part of the keyring.
    Locked,
    /// No keyring on this computer, or none on the session bus.
    Unreachable,
}

/// The person's Google sign-in for agy, as agy would read it. `gemini` is the
/// person's agy settings folder; `keyring` says whether the run is the
/// account's own, under its own home, and so whether agy's keyring entry is
/// the one to read. `None`: signed out.
///
/// The keyring's entry comes first, then agy's own file, read only if it is a
/// plain file with one name, reached through no link.
pub(crate) fn person(gemini: &Path, keyring: bool) -> io::Result<Option<Vec<u8>>> {
    let kept = if keyring {
        read_keyring()
    } else {
        Keyring::Unreachable
    };
    if let Keyring::Signed(bytes) = kept {
        return checked(bytes).map(Some);
    }
    match crate::sign_in::read_at_most(&gemini.join(FILE), MOST) {
        Ok(bytes) if !bytes.is_empty() => checked(bytes).map(Some),
        Err(e) if e.kind() != io::ErrorKind::NotFound && gemini.join(FILE).exists() => Err(e),
        _ if matches!(kept, Keyring::Locked) => Err(io::Error::other(
            "the keyring that holds your Google sign-in is locked. Unlock it on this computer \
             (signing in to the desktop does), then send the message again",
        )),
        _ => Ok(None),
    }
}

/// A sign-in agy could read: a JSON object with a token in it. Anything else
/// would only leave agy signed out in the chat.
fn checked(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let token = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("token").cloned());
    if bytes.len() as u64 > MOST || !token.is_some_and(|t| t.is_object()) {
        return Err(unusable());
    }
    Ok(bytes)
}

/// What a limited chat is given of `person`, the sign-in [`person`] read:
/// its access token, renewed first by `agy` if it runs out within
/// [`ENOUGH`], and never its renewal token. See the module's notes. A
/// renewal's private folder is made in `within`, a folder of Øphio's own out
/// of the sandbox's reach, where [`sweep`] finds one Øphio stopped before
/// removing.
pub(crate) fn for_sandbox(agy: &Path, person: &[u8], within: &Path) -> io::Result<Vec<u8>> {
    for_sandbox_at(agy, person, now(), within)
}

/// The start of a renewal's private folder's name.
const RENEWING: &str = "ophio-agy-renew-";

/// Removes the private folders renewals left in `within` when Øphio stopped
/// before they ended: each holds a copy of the person's whole sign-in.
pub(crate) fn sweep(within: &Path) {
    let Ok(entries) = std::fs::read_dir(within) else {
        return;
    };
    for entry in entries.flatten() {
        let renewing = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(RENEWING));
        // Not followed if it is a link: only the link goes.
        let gone = match entry.file_type() {
            Ok(kind) if renewing && kind.is_dir() => std::fs::remove_dir_all(entry.path()),
            Ok(_) if renewing => std::fs::remove_file(entry.path()),
            _ => continue,
        };
        if let Err(e) = gone {
            tracing::warn!(error = %e, "couldn't remove a stale copy of a Google sign-in");
        }
    }
}

fn for_sandbox_at(agy: &Path, person: &[u8], now: i64, within: &Path) -> io::Result<Vec<u8>> {
    let person: Value = serde_json::from_slice(person).map_err(|_| unusable())?;
    let left = |sign_in: &Value| {
        // agy, like Go's oauth2, takes a token with no expiry as one that
        // doesn't run out.
        match sign_in["token"].get("expiry").and_then(Value::as_str) {
            None => Some(i64::MAX),
            Some(at) => seconds(at).map(|at| at.saturating_sub(now)),
        }
    };
    let enough = ENOUGH.as_secs() as i64;
    let has = left(&person);
    if has.is_some_and(|left| left >= enough) {
        return access_only(&person);
    }
    let renewal_token = person["token"]["refresh_token"]
        .as_str()
        .filter(|t| !t.is_empty());
    let renewed = match renewal_token {
        Some(_) => renew(agy, &person, within),
        None => Err("it has no renewal token".to_owned()),
    };
    match renewed {
        Ok(renewed) if left(&renewed).is_some_and(|left| left >= enough) => access_only(&renewed),
        renewed => {
            let why = renewed
                .err()
                .unwrap_or_else(|| "agy didn’t renew it".into());
            if has.is_some_and(|left| left > AT_LEAST.as_secs() as i64) {
                tracing::warn!(%why, "gave a limited chat a Google sign-in that runs out soon");
                return access_only(&person);
            }
            Err(io::Error::other(format!(
                "Ophio couldn’t renew it for this limited chat ({why}). Check this computer’s \
                 internet connection and send the message again; if it keeps happening, sign \
                 in to Antigravity again in Accounts"
            )))
        }
    }
}

/// The access token alone, with what agy needs to read it as a sign-in.
fn access_only(sign_in: &Value) -> io::Result<Vec<u8>> {
    let token = &sign_in["token"];
    let access = token["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or_else(unusable)?;
    let mut kept = json!({"token": {"access_token": access}});
    for field in ["token_type", "expiry"] {
        if let Some(value) = token.get(field).filter(|v| v.is_string()) {
            kept["token"][field] = value.clone();
        }
    }
    for field in ["auth_method", "id_token_email"] {
        if let Some(value) = sign_in.get(field).filter(|v| v.is_string()) {
            kept[field] = value.clone();
        }
    }
    Ok(kept.to_string().into_bytes())
}

fn unusable() -> io::Error {
    io::Error::other(
        "Antigravity's Google sign-in on this computer isn't one it can use. \
         Sign in to Antigravity again on this computer",
    )
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Seconds since 1970 of an RFC 3339 time, as agy writes a token's expiry:
/// `2026-11-21T01:48:11.421426148-05:00`, or with `Z`.
fn seconds(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = text.get(range)?;
        digits
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't') {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if b[13] != b':' || b[16] != b':' || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &fraction[digits..];
    }
    let offset = match rest.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let at = text.len() - 5;
            let minutes = number(at..at + 2)? * 60 + number(at + 3..at + 5)?;
            if *sign == b'+' {
                minutes * 60
            } else {
                -minutes * 60
            }
        }
        _ => return None,
    };
    // Days from 1970-01-01 to the date, in the proleptic Gregorian calendar.
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let of_year = (153 * m + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    let days = era * 146_097 + of_cycle - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Has agy renew `person`'s access token outside the sandbox, on a thread of
/// its own so a caller on an async runtime isn't blocked into it, and gives
/// up after [`RENEWAL`]. The renewed sign-in, renewal token and all, is only
/// ever in memory and the private folder, which is removed.
fn renew(agy: &Path, person: &Value, within: &Path) -> Result<Value, String> {
    let (send, receive) = mpsc::channel();
    let (agy, person, within) = (agy.to_owned(), person.clone(), within.to_owned());
    std::thread::Builder::new()
        .name("ophio-agy-renew".into())
        .spawn(move || {
            let renewed = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| {
                    runtime.block_on(async {
                        tokio::time::timeout(RENEWAL, renewing(&agy, &person, &within))
                            .await
                            .unwrap_or_else(|_| Err("agy took too long".into()))
                    })
                });
            let _ = send.send(renewed);
        })
        .map_err(|e| e.to_string())?;
    receive
        .recv_timeout(RENEWAL + Duration::from_secs(5))
        .unwrap_or_else(|_| Err("agy took too long".into()))
}

fn failed(what: &'static str) -> impl Fn(io::Error) -> String {
    move |e| format!("{what}: {e}")
}

/// What agy's environment keeps for renewing: the network's own settings.
/// No session bus, runtime folder or home of the person's.
const KEPT: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "TZ",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

/// The session bus agy is pointed at while it renews: a socket under a file,
/// which no one can make, so no one can listen there. It is a short path
/// outside the renewal's private folder, as that folder is deep in the
/// conversation's state folder, where a socket's path could pass the 107
/// bytes one may have: the home folder, then `.local/share/ophio/sandboxes/`,
/// the chat's id and `ophio-agy-renew-XXXXXX/` is already about 100. Øphio
/// makes no socket in the private folder.
const NO_BUS: &str = "unix:path=/dev/null/ophio-no-bus";

async fn renewing(agy: &Path, person: &Value, within: &Path) -> Result<Value, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    // Owner-only, and removed when this returns, however it does.
    let root = tempfile::Builder::new()
        .prefix(RENEWING)
        .tempdir_in(within)
        .map_err(failed("a private folder"))?;
    let gemini = root.path().join("gemini");
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    let mut folder = std::fs::DirBuilder::new();
    folder.mode(0o700).recursive(true);
    for path in [&gemini.join("antigravity-cli"), &home, &workspace] {
        folder.create(path).map_err(failed("a private folder"))?;
    }
    // Marked as run out, since agy renews only then.
    let mut given = person.clone();
    given["token"]["expiry"] = "2001-01-01T00:00:00Z".into();
    let file: PathBuf = gemini.join(FILE);
    {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file)
            .and_then(|mut f| f.write_all(given.to_string().as_bytes()))
            .map_err(failed("a private copy"))?;
    }
    let mut command = tokio::process::Command::new(agy);
    command
        .args(["acp", "--disable-telemetry", "--gemini-dir"])
        .arg(&gemini)
        .current_dir(&workspace)
        .env_clear()
        .envs(KEPT.iter().filter_map(|k| Some((k, std::env::var_os(k)?))))
        .env("HOME", &home)
        // A bus nobody listens on: agy finds no keyring, so it keeps the
        // renewal in the private copy. Unset, it would find the person's.
        .env("DBUS_SESSION_BUS_ADDRESS", NO_BUS)
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let container =
        containment::Container::new().map_err(|e| format!("couldn’t hold agy in: {e}"))?;
    let mut child = container
        .spawn(&mut command)
        .await
        .map_err(|e| format!("couldn’t start agy: {e}"))?;
    let talked = async {
        let mut stdin = child.stdin.take().ok_or("agy took no input")?;
        let mut lines = BufReader::new(child.stdout.take().ok_or("agy gave no output")?).lines();
        let requests = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                   "params": {"protocolVersion": 1, "clientCapabilities": {}}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "session/new",
                   "params": {"cwd": workspace, "mcpServers": []}}),
        ];
        for (id, request) in (1..).zip(requests) {
            stdin
                .write_all(format!("{request}\n").as_bytes())
                .await
                .map_err(|_| "agy stopped")?;
            loop {
                let line = lines
                    .next_line()
                    .await
                    .ok()
                    .flatten()
                    .ok_or("agy stopped")?;
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if message.get("method").is_some() {
                    // Nothing it asks for is given.
                    if let Some(asked) = message.get("id") {
                        let refused = json!({"jsonrpc": "2.0", "id": asked,
                            "error": {"code": -32601, "message": "not offered"}});
                        let _ = stdin.write_all(format!("{refused}\n").as_bytes()).await;
                    }
                    continue;
                }
                if message["id"] != id {
                    continue;
                }
                if message.get("result").is_none() {
                    return Err(
                        if message.pointer("/error/code").and_then(Value::as_i64) == Some(-32000) {
                            "Google refused the sign-in"
                        } else {
                            "agy refused the account check"
                        },
                    );
                }
                break;
            }
        }
        Ok::<_, &str>(())
    }
    .await;
    // agy's helpers end with it.
    let _ = container.end().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    talked?;
    let renewed = crate::sign_in::read_at_most(&file, MOST).map_err(failed("the renewal"))?;
    let renewed: Value =
        serde_json::from_slice(&renewed).map_err(|_| "agy left no sign-in".to_owned())?;
    if renewed["token"]["access_token"] == person["token"]["access_token"] {
        return Err("agy didn’t renew it".into());
    }
    Ok(renewed)
}

/// Whether `home` is the account's own home folder, as the system names it.
/// A run under another home (a test's, or one set for the agent) has no
/// keyring entry of its own to read.
pub(crate) fn own_home(home: &Path) -> bool {
    crate::sys::account_home().is_some_and(|own| {
        own.canonicalize().unwrap_or(own) == home.canonicalize().unwrap_or(home.to_owned())
    })
}

/// Reads agy's keyring entry on a thread of its own, so a caller already on
/// an async runtime isn't blocked into it, and gives up after [`WAIT`].
fn read_keyring() -> Keyring {
    let (send, receive) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("ophio-agy-keyring".into())
        .spawn(move || {
            let kept = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|runtime| runtime.block_on(keyring()));
            let _ = send.send(kept.unwrap_or(Keyring::Unreachable));
        });
    if spawned.is_err() {
        return Keyring::Unreachable;
    }
    receive.recv_timeout(WAIT).unwrap_or(Keyring::Unreachable)
}

async fn keyring() -> Keyring {
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    const DEST: &str = "org.freedesktop.secrets";
    const PATH: &str = "/org/freedesktop/secrets";
    const SERVICE: &str = "org.freedesktop.Secret.Service";
    let Ok(connection) = zbus::Connection::session().await else {
        return Keyring::Unreachable;
    };
    let Ok(reply) = connection
        .call_method(
            Some(DEST),
            PATH,
            Some(SERVICE),
            "OpenSession",
            &("plain", Value::from("")),
        )
        .await
    else {
        return Keyring::Unreachable;
    };
    let Ok((_, session)) = reply.body().deserialize::<(OwnedValue, OwnedObjectPath)>() else {
        return Keyring::Unreachable;
    };
    let attributes = HashMap::from([("service", "gemini"), ("username", "antigravity")]);
    let Ok(reply) = connection
        .call_method(
            Some(DEST),
            PATH,
            Some(SERVICE),
            "SearchItems",
            &(attributes,),
        )
        .await
    else {
        return Keyring::Unreachable;
    };
    let Ok((unlocked, locked)) = reply
        .body()
        .deserialize::<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>()
    else {
        return Keyring::Unreachable;
    };
    let mut kept = Keyring::Nothing;
    for item in unlocked {
        let Ok(reply) = connection
            .call_method(
                Some(DEST),
                &item,
                Some("org.freedesktop.Secret.Item"),
                "GetSecret",
                &(&session,),
            )
            .await
        else {
            continue;
        };
        if let Ok((_, _, value, _)) = reply
            .body()
            .deserialize::<(OwnedObjectPath, Vec<u8>, Vec<u8>, String)>()
            && !value.is_empty()
        {
            kept = Keyring::Signed(value);
            break;
        }
    }
    let _ = connection
        .call_method(
            Some(DEST),
            &session,
            Some("org.freedesktop.Secret.Session"),
            "Close",
            &(),
        )
        .await;
    match kept {
        Keyring::Nothing if !locked.is_empty() => Keyring::Locked,
        kept => kept,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &[u8] =
        br#"{"token":{"access_token":"a","refresh_token":"r"},"auth_method":"oauth"}"#;

    #[test]
    fn reads_agys_own_file_when_there_is_no_keyring() {
        let dir = tempfile::tempdir().unwrap();
        assert!(person(dir.path(), false).unwrap().is_none(), "signed out");
        std::fs::create_dir_all(dir.path().join("antigravity-cli")).unwrap();
        std::fs::write(dir.path().join(FILE), TOKEN).unwrap();
        assert_eq!(person(dir.path(), false).unwrap().unwrap(), TOKEN);
    }

    #[test]
    fn refuses_a_link_a_second_name_or_something_that_isnt_a_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("antigravity-cli")).unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, TOKEN).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join(FILE)).unwrap();
        assert!(person(dir.path(), false).is_err(), "a link isn't followed");
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        std::fs::hard_link(&elsewhere, dir.path().join(FILE)).unwrap();
        assert!(
            person(dir.path(), false).is_err(),
            "a second name isn't read"
        );
        std::fs::remove_file(dir.path().join(FILE)).unwrap();
        std::fs::write(dir.path().join(FILE), b"not json").unwrap();
        assert!(person(dir.path(), false).is_err());
        std::fs::write(dir.path().join(FILE), vec![b' '; MOST as usize + 1]).unwrap();
        assert!(
            person(dir.path(), false).is_err(),
            "too big to be a sign-in"
        );
        std::fs::write(dir.path().join(FILE), b"").unwrap();
        assert!(
            person(dir.path(), false).unwrap().is_none(),
            "empty is signed out"
        );
    }

    #[test]
    fn reads_agys_expiry_times() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2001-01-01T00:00:00Z"), Some(978_307_200));
        assert_eq!(
            seconds("2026-11-21T01:48:11.421426148-05:00"),
            Some(1_795_243_691)
        );
        assert_eq!(seconds("2000-02-29T23:59:59+05:30"), Some(951_848_999));
        for wrong in [
            "",
            "2026-11-21",
            "2026-11-21T01:48:11",
            "2026-13-21T01:48:11Z",
            "2026-11-21T01:48:11.Z",
            "2026-11-21T01:48:11+0500",
            "2026-11-21 01:48:11Z",
        ] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }

    /// When the access token runs out, as `seconds` reads it.
    const AT: &str = "2026-11-21T06:00:00Z";
    fn at() -> i64 {
        seconds(AT).unwrap()
    }
    fn sign_in(refresh: Option<&str>) -> Vec<u8> {
        let mut token = json!({"access_token": "old", "token_type": "Bearer", "expiry": AT,
                               "expires_in": 3599});
        if let Some(refresh) = refresh {
            token["refresh_token"] = refresh.into();
        }
        json!({"token": token, "auth_method": "oauth", "id_token_email": "a@example.org",
               "other": "left out"})
        .to_string()
        .into_bytes()
    }
    fn read(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    /// A stand-in for agy's account check, which renews (or, `refuse`d,
    /// doesn't) the sign-in it is given and notes what it was started with.
    fn fake_agy(dir: &Path, refuse: bool) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let agy = dir.join("agy");
        let note = dir.join("note.json");
        std::fs::write(
            &agy,
            format!(
                r#"#!/usr/bin/env python3
import datetime, json, os, sys
gemini = sys.argv[sys.argv.index("--gemini-dir") + 1]
file = os.path.join(gemini, "antigravity-cli", "antigravity-oauth-token")
given = json.load(open(file))
json.dump({{"argv": sys.argv[1:], "env": dict(os.environ), "cwd": os.getcwd(), "given": given,
           "mode": oct(os.stat(file).st_mode & 0o777)}}, open({note:?}, "w"))
for line in sys.stdin:
    message = json.loads(line)
    if message["method"] == "initialize":
        result = {{"protocolVersion": 1}}
    elif {refuse}:
        print(json.dumps({{"jsonrpc": "2.0", "id": message["id"],
                          "error": {{"code": -32000, "message": "Authentication required"}}}}), flush=True)
        continue
    else:
        given["token"]["access_token"] = "renewed"
        later = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(hours=1)
        given["token"]["expiry"] = later.isoformat()
        json.dump(given, open(file, "w"))
        result = {{"sessionId": "s"}}
    print(json.dumps({{"jsonrpc": "2.0", "id": message["id"], "result": result}}), flush=True)
"#,
                note = note.to_str().unwrap(),
                refuse = if refuse { "True" } else { "False" },
            ),
        )
        .unwrap();
        std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700)).unwrap();
        (agy, note)
    }

    #[test]
    fn a_limited_chat_is_given_the_access_token_alone() {
        let nowhere = Path::new("/nonexistent/agy");
        // An hour left: given as it is, agy isn't asked.
        let given = read(
            &for_sandbox_at(
                nowhere,
                &sign_in(Some("r")),
                at() - 3600,
                &std::env::temp_dir(),
            )
            .unwrap(),
        );
        assert_eq!(
            given,
            json!({"token": {"access_token": "old", "token_type": "Bearer", "expiry": AT},
                   "auth_method": "oauth", "id_token_email": "a@example.org"})
        );
        // agy takes a token with no expiry as one that doesn't run out.
        let lasting = br#"{"token":{"access_token":"a","refresh_token":"r"}}"#;
        assert_eq!(
            for_sandbox_at(nowhere, lasting, at(), &std::env::temp_dir()).unwrap(),
            br#"{"token":{"access_token":"a"}}"#
        );
        assert!(
            for_sandbox_at(
                nowhere,
                br#"{"token":{"refresh_token":"r"}}"#,
                0,
                &std::env::temp_dir()
            )
            .is_err()
        );
    }

    #[test]
    fn a_token_that_runs_out_soon_is_renewed_outside_the_sandbox_and_nothing_else_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (agy, note) = fake_agy(dir.path(), false);
        let given =
            read(&for_sandbox_at(&agy, &sign_in(Some("r")), at() - 600, dir.path()).unwrap());
        assert_eq!(given["token"]["access_token"], "renewed");
        assert!(given["token"].get("refresh_token").is_none(), "{given}");
        let expiry = seconds(given["token"]["expiry"].as_str().unwrap()).unwrap();
        assert!(expiry > now() + ENOUGH.as_secs() as i64);
        let note = read(&std::fs::read(note).unwrap());
        // agy was given the whole sign-in, marked as run out so it renews,
        // owner-only, in a private folder that is gone now.
        assert_eq!(note["given"]["token"]["refresh_token"], "r");
        assert_eq!(note["given"]["token"]["expiry"], "2001-01-01T00:00:00Z");
        assert_eq!(note["mode"], "0o600");
        assert_eq!(
            note["argv"].as_array().unwrap()[0..3],
            [
                json!("acp"),
                json!("--disable-telemetry"),
                json!("--gemini-dir")
            ]
        );
        let private = Path::new(note["cwd"].as_str().unwrap()).parent().unwrap();
        assert!(!private.exists(), "the private folder is removed");
        // With no way to the person's keyring, home or runtime folder.
        let env = note["env"].as_object().unwrap();
        assert_eq!(env["DBUS_SESSION_BUS_ADDRESS"], NO_BUS);
        assert!(Path::new(env["HOME"].as_str().unwrap()).starts_with(private));
        for gone in [
            "XDG_RUNTIME_DIR",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "USER",
        ] {
            assert!(!env.contains_key(gone), "{gone}");
        }
        assert_eq!(env["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    }

    #[test]
    fn a_failed_renewal_gives_a_token_with_minutes_left_and_refuses_one_without() {
        let dir = tempfile::tempdir().unwrap();
        let (agy, _) = fake_agy(dir.path(), true);
        let given =
            read(&for_sandbox_at(&agy, &sign_in(Some("r")), at() - 600, dir.path()).unwrap());
        assert_eq!(given["token"]["access_token"], "old");
        assert!(given["token"].get("refresh_token").is_none());
        for left in [60, -60] {
            let refused =
                for_sandbox_at(&agy, &sign_in(Some("r")), at() - left, dir.path()).unwrap_err();
            assert!(
                refused.to_string().contains("Google refused the sign-in"),
                "{refused}"
            );
        }
        // Nothing to renew it with.
        let refused = for_sandbox_at(&agy, &sign_in(None), at(), dir.path()).unwrap_err();
        assert!(
            refused.to_string().contains("no renewal token"),
            "{refused}"
        );
        let missing = for_sandbox_at(
            Path::new("/nonexistent/agy"),
            &sign_in(Some("r")),
            at(),
            dir.path(),
        );
        assert!(
            missing
                .unwrap_err()
                .to_string()
                .contains("couldn’t start agy")
        );
    }

    #[test]
    fn only_the_accounts_own_home_reads_the_keyring() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!own_home(dir.path()));
        if let Some(home) = crate::sys::account_home() {
            assert!(own_home(&home));
        }
    }

    #[test]
    fn a_renewals_private_folder_left_when_ophio_stopped_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let within = dir.path().join("state");
        let outside = dir.path().join("outside");
        let left = within.join(format!("{RENEWING}abc"));
        std::fs::create_dir_all(left.join("gemini/antigravity-cli")).unwrap();
        std::fs::write(left.join("gemini").join(FILE), sign_in(Some("r"))).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("kept"), "kept").unwrap();
        std::os::unix::fs::symlink(&outside, within.join(format!("{RENEWING}link"))).unwrap();
        std::fs::create_dir(within.join("native")).unwrap();
        std::fs::write(within.join("sign-in-given"), "kept").unwrap();
        sweep(&within);
        let mut names: Vec<_> = std::fs::read_dir(&within)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["native", "sign-in-given"]);
        assert_eq!(
            std::fs::read_to_string(outside.join("kept")).unwrap(),
            "kept"
        );
        sweep(&dir.path().join("missing"));
    }

    /// A renewal's private folder is too deep for a socket in it to be sure
    /// to fit, so agy's session bus is a short path no one can listen on.
    #[test]
    fn agys_bus_while_it_renews_is_a_short_path_no_one_can_listen_on() {
        let path = NO_BUS.strip_prefix("unix:path=").unwrap();
        assert!(path.len() < 108, "{path}");
        assert!(std::os::unix::net::UnixListener::bind(path).is_err());
        assert!(std::os::unix::net::UnixStream::connect(path).is_err());
        // Where the private folder is, for a chat of a person with even a
        // short name; a longer one only takes the path further.
        let state = "/home/you/.local/share/ophio/sandboxes/019b1f9e-0000-7000-8000-000000000000";
        let private = format!("{state}/{RENEWING}XXXXXX/");
        assert!(private.len() > 95, "{}", private.len());
    }
}
