// SPDX-License-Identifier: Apache-2.0
//! Antigravity as one of Ophio's managed agents: what it offers, and
//! starting a run of it over ACP.
//!
//! Google's terms for Antigravity (its Additional Terms, section 6, as of
//! December 2026) let another program run the unmodified `agy` through its
//! supported interfaces: wrapped over ACP, called as a tool or helper of
//! another agent, or run headless. So a run signed in with Google may be
//! started by a person, by Ophio or by another agent. The terms still forbid
//! using Antigravity's sign-in tokens directly in other software, using agy
//! as a plain model endpoint, and sharing one person's access with others:
//! Ophio only ever starts agy itself, for the person signed in.
use super::{account, catalog, guard, run};
use async_trait::async_trait;
use base64::Engine;
use ports::*;
use protocol::{
    capability::*,
    model::{LaunchPolicy, TaskMode},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// The sandbox's word for the agy folder a held-in run uses, which the
/// adapter turns into `--gemini-dir` (the sandbox crate's
/// `antigravity::GEMINI_DIR`).
pub(crate) const SANDBOX_GEMINI_DIR: &str = "OPHIO_AGY_SANDBOX_GEMINI_DIR";
/// Where that folder really is, when the sandbox mounts it over another path
/// (the sandbox crate's `antigravity::GEMINI_STATE`): its settings are
/// checked there.
pub(crate) const SANDBOX_GEMINI_STATE: &str = "OPHIO_AGY_SANDBOX_GEMINI_STATE";

/// Said when a limited chat can't run Antigravity on this computer.
pub(crate) const LIMITS_LINUX_ONLY: &str = "Antigravity chats with folder and internet limits work only on Linux for now: on this computer Ophio can’t yet give Antigravity your Google sign-in inside the limits. Use Claude Code or Codex for a limited chat here, or turn the chat’s limits off.";
/// Said when a limited chat would run Antigravity with a Gemini API key.
pub(crate) const LIMITS_NO_API_KEY: &str = "Antigravity with a Gemini API key can’t run in a chat with folder and internet limits: Ophio can’t yet keep the key out of reach of the commands Antigravity runs, as it does for Claude Code and Codex. Sign Antigravity in with Google in Accounts, or turn the chat’s limits off.";

/// agy 1.5 has no per-session switch for its own helpers (subagents, swarms
/// and workflows), and its only lever, `--agent` with a tools allowlist,
/// drops the MCP servers Ophio passes (google-antigravity/antigravity-cli#1603).
pub(crate) const HELPERS_OFF: &str = "Antigravity can’t turn off its own helpers for one task yet, so Ophio can’t apply helper rules to it.";
pub(crate) const HELPERS_PINNED: &str =
    "Antigravity can’t limit its own helpers to the models you chose.";
/// Said where Antigravity can't be a controlled helper. On Linux the
/// helper's own sandbox holds it to reading the project, whatever agy does
/// inside it, its own helpers included; elsewhere nothing would.
pub(crate) const NOT_A_HELPER: &str = "Ophio can run Antigravity as a controlled helper only on Linux, where its sandbox can hold it to reading the project.";
/// Said when a controlled helper takes more steps than Ophio follows, so a
/// helper of agy's own could start unseen.
pub(crate) const HELPER_STEPS_LOST: &str =
    "Antigravity took more steps than Ophio can follow for a helper, so Ophio stopped it.";
/// Said when a controlled helper's run isn't one Antigravity can be held to.
pub(crate) const HELPER_LIMITS: &str = "Antigravity runs as a controlled helper only to read, in Ophio’s sandbox, signed in with Google.";

pub(crate) fn helper_support() -> HelperSupport {
    let unsupported = |reason: &str| Availability::Unsupported {
        reason: reason.into(),
    };
    HelperSupport {
        availability: unsupported(HELPERS_PINNED),
        disable: unsupported(HELPERS_OFF),
        per_helper_effort: false,
        // On Linux the companion decides, from its sandbox and the sign-in.
        managed_target: (!cfg!(target_os = "linux")).then(|| unsupported(NOT_A_HELPER)),
    }
}

pub(crate) const NOT_SIGNED_IN: &str =
    "Antigravity isn’t signed in with Google. Sign in, or add a Gemini API key, in Accounts.";

const MAX_IMAGE: usize = 20 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct AntigravityAdapter {
    binary: Option<PathBuf>,
    copy: Option<PathBuf>,
    api_key_home: Option<PathBuf>,
}

impl AntigravityAdapter {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: Some(binary.into()),
            ..Self::default()
        }
    }
    /// Starts Øphio's own copy in `folder` while there is one (see
    /// [`ports::agent_copy`]); a binary given by path still comes first.
    pub fn with_copy(mut self, folder: impl Into<PathBuf>) -> Self {
        self.copy = Some(folder.into());
        self
    }
    /// The agy folder runs with a Gemini API key use: Ophio's own, holding
    /// only the setting that picks the Gemini API. The key itself is only
    /// ever in the run's environment.
    pub fn with_api_key_home(mut self, folder: impl Into<PathBuf>) -> Self {
        self.api_key_home = Some(folder.into());
        self
    }
    fn program(&self) -> Option<PathBuf> {
        if self.binary.is_none()
            && let Some(copy) = self.copy.as_deref().and_then(ports::agent_copy::current)
        {
            return Some(copy);
        }
        crate::io::locate(&self.binary, super::PROGRAM)
    }
}

async fn version(binary: &Path) -> Option<String> {
    let output = crate::io::inspect(binary, &["--version"]).await?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    (line.len() <= 128).then(|| line.to_owned())
}

/// What each Ophio mode is in agy, given the modes it lists.
fn modes(listed: &[String]) -> Vec<ModeSupport> {
    let has = |id: &str| listed.iter().any(|m| m == id);
    let read_only = |mode| {
        ModeSupport {
        mode,
        availability: if has(run::PLAN_MODE) {
            Availability::Available
        } else {
            Availability::Unsupported {
                reason: "This Antigravity version doesn’t list its plan mode, so Ophio can’t hold it to reading only.".into(),
            }
        },
        enforcement: "Antigravity’s plan mode, and Ophio declines every request to run commands or change files. Antigravity may still write notes of its own in a private temporary folder.".into(),
        update: None,
    }
    };
    vec![
        read_only(TaskMode::Ask),
        read_only(TaskMode::Plan),
        ModeSupport {
            mode: TaskMode::Work,
            availability: if has(run::WORK_MODE) {
                Availability::Available
            } else {
                Availability::Unsupported {
                    reason: "This Antigravity version doesn’t list its default mode, which asks before acting, so Ophio won’t start it.".into(),
                }
            },
            enforcement: "Antigravity’s default mode: it asks you before running commands or changing files, unless you allowed something in its own settings.".into(),
            update: None,
        },
    ]
}

#[async_trait]
impl HarnessAdapter for AntigravityAdapter {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Antigravity
    }

    async fn probe(&self) -> HarnessInfo {
        let binary = self.program();
        let no_env = BTreeMap::new();
        let (version, found) = match &binary {
            Some(path) => {
                let (version, found) =
                    tokio::join!(version(path), account::discover(path, &no_env));
                (version, Some(found))
            }
            None => (None, None),
        };
        let installed = if version.is_some() {
            Availability::Available
        } else {
            Availability::Unsupported {
                reason: "Install Antigravity on the computer using Google’s installer. Øphio looks for agy on its PATH and where its installer puts it".into(),
            }
        };
        let account = match found.as_ref().map(|f| &f.status) {
            Some(account::Status::SignedIn { tier_name, .. }) => AccountReadiness::SignedIn {
                account_label: None,
                plan: tier_name.clone(),
            },
            // A Gemini API key may still be set in Accounts; it is only
            // given to a run.
            Some(account::Status::SignedOut) => AccountReadiness::Unknown {
                reason: NOT_SIGNED_IN.into(),
            },
            Some(account::Status::Unknown(reason)) => AccountReadiness::Unknown {
                reason: reason.clone(),
            },
            None => AccountReadiness::Unknown {
                reason: "Install Antigravity on the computer to sign in.".into(),
            },
        };
        let (models, catalog, listed_modes) = match (&found, &binary) {
            (Some(found), Some(binary)) if found.session.is_some() => {
                let session = found.session.as_ref().expect("checked");
                let listed = catalog::listed(session, &found.per_model, found.takes);
                let observation = CatalogObservation {
                    checked_at: protocol::time::Timestamp::now(),
                    source: format!(
                        "{} · {} · Antigravity ACP session/new configOptions",
                        binary.display(),
                        version.as_deref().unwrap_or("version unknown"),
                    ),
                    availability: if listed.models.is_empty() {
                        Availability::Unknown {
                            reason: "Antigravity listed no models".into(),
                        }
                    } else {
                        Availability::Available
                    },
                    default_model: listed.default_model,
                    default_effort: listed.default_effort,
                };
                (listed.models, Some(observation), catalog::modes(session))
            }
            (_, Some(_)) => (
                Vec::new(),
                Some(CatalogObservation {
                    checked_at: protocol::time::Timestamp::now(),
                    source: "Antigravity ACP session/new configOptions".into(),
                    availability: Availability::Unknown {
                        reason: "Antigravity’s models can be listed once it’s signed in".into(),
                    },
                    default_model: None,
                    default_effort: None,
                }),
                // Before sign-in, the modes agy 1.5 is known to have.
                vec![run::WORK_MODE.to_owned(), run::PLAN_MODE.to_owned()],
            ),
            _ => (Vec::new(), None, Vec::new()),
        };
        let available = |a: &Availability| {
            if version.is_some() {
                a.clone()
            } else {
                installed.clone()
            }
        };
        HarnessInfo {
            kind: self.kind(),
            display_name: "Antigravity".into(),
            native_version: version.clone(),
            integration: IntegrationLevel::Managed,
            installed: installed.clone(),
            account,
            models,
            efforts: vec![],
            capabilities: HarnessCapabilities {
                cancel_queued_message: Some(installed.clone()),
                start_run: installed.clone(),
                steer_running: Availability::Unsupported {
                    reason: "Antigravity takes messages between turns".into(),
                },
                interrupt: available(&Availability::Available),
                native_approvals: available(&Availability::Available),
                resume_session: available(&Availability::Available),
                child_agents: Availability::Unsupported {
                    reason: "Antigravity’s own helper agents show as steps of its run, and can’t be followed or stopped separately".into(),
                },
                computer_use_delegation: Availability::Unsupported {
                    reason: "Use Claude Code or Codex for computer use".into(),
                },
                model_selection: available(&Availability::Available),
                effort_selection: available(&Availability::Available),
            },
            modes: if version.is_some() {
                modes(&listed_modes)
            } else {
                Vec::new()
            },
            catalog,
            usage_limit: None,
            helper_support: Some(helper_support()),
            model_identities: Default::default(),
        }
    }

    async fn start_live_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        // The account may have switched between the catalog check and launch.
        // Never drop the key and continue as a different user: refuse the run.
        spec.require_live_route()?;
        self.start_run(spec).await
    }
    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        let binary = self
            .program()
            .ok_or_else(|| HarnessError::NotInstalled("Antigravity".into()))?;
        let api_key = spec
            .env
            .0
            .iter()
            .any(|(k, v)| k == account::API_KEY_ENV && !v.trim().is_empty());
        if spec.sandbox.is_some() && !cfg!(target_os = "linux") {
            return Err(HarnessError::Unsupported(LIMITS_LINUX_ONLY.into()));
        }
        if spec.sandbox.is_some() && api_key {
            return Err(HarnessError::Unsupported(LIMITS_NO_API_KEY.into()));
        }
        // A controlled helper, started for another agent: read-only, in the
        // helper sandbox, which holds agy and anything it starts, its own
        // helpers included, to reading the project. Nothing of the person's
        // is passed: no key, no launch setting, no tools.
        let managed_helper = spec
            .sandbox
            .as_ref()
            .is_some_and(|sandbox| sandbox.is_managed_helper());
        if managed_helper
            && (spec.mode != TaskMode::Ask
                || spec.launch_policy.is_some()
                || spec.helper_policy.as_ref().is_none_or(|h| !h.is_empty())
                || spec
                    .sandbox
                    .as_ref()
                    .is_some_and(|s| s.managed_helper_writes())
                || spec.bridge.is_some()
                || api_key
                || spec.project_settings)
        {
            return Err(HarnessError::Unsupported(HELPER_LIMITS.into()));
        }
        // A limited chat runs as "don't ask", held in by the sandbox: Ophio
        // answers agy's approvals itself (see `run::Launch::held`). agy's
        // own no-ask switches are never used, and outside a sandbox no
        // launch setting is taken.
        let held = spec.sandbox.is_some()
            && spec.mode == TaskMode::Work
            && spec.launch_policy == Some(LaunchPolicy::BypassPermissions);
        if spec.launch_policy.is_some() && !held {
            return Err(HarnessError::Unsupported(
                "Antigravity doesn’t take launch flags from Ophio.".into(),
            ));
        }
        if spec.fork_from.is_some() {
            return Err(HarnessError::Unsupported(
                "Antigravity can’t carry on a conversation started outside Ophio. Use Claude Code or Codex for that.".into(),
            ));
        }
        // A helper rule can't be held, so the run doesn't start without it.
        if let Some(helpers) = spec.helper_policy.as_ref().filter(|_| !managed_helper) {
            return Err(HarnessError::Unsupported(
                if helpers.is_empty() {
                    HELPERS_OFF
                } else {
                    HELPERS_PINNED
                }
                .into(),
            ));
        }
        if spec.bridge.as_ref().is_some_and(|b| b.computer_use) {
            return Err(HarnessError::Unsupported(
                "Use Claude Code or Codex for computer use.".into(),
            ));
        }
        if spec.mission.as_ref().is_some_and(|m| {
            m.bounds
                .iter()
                .any(|b| b.enforcement == protocol::model::Enforcement::Enforced)
        }) {
            return Err(HarnessError::Unsupported(
                "Antigravity can’t enforce boundaries; they can only be requested.".into(),
            ));
        }
        let launch = super::disabled::launch(&spec)?;
        // The person's own agy folder, which a run signed in with Google
        // uses (or the sandbox copies from). The folder a sandboxed or
        // API-key run is given is checked too, below, once it is known.
        if !api_key && let Some(home) = super::gemini_home() {
            guard::person_checked(home, spec.mode).await?;
        }
        guard::project_checked(spec.cwd.clone(), spec.mode, spec.project_settings).await?;

        let instructions = instructions(&spec, launch.instructions.as_deref())?;
        let initial = prepare(&spec.prompt, &spec.cwd).await?;
        let bridge = bridge_server(&spec)?;
        let visible: Vec<_> = bridge
            .as_ref()
            .map(|(file, _)| file.path().to_owned())
            .into_iter()
            .chain(spec.prompt.images.iter().map(|i| i.path.clone()))
            .chain(spec.attached.clone())
            .collect();
        let wrapped = match &spec.sandbox {
            Some(sandbox) => sandbox.wrap(ports::sandbox::WrapRequest {
                program: &binary,
                visible: &visible,
                env: &spec.env,
                resume: spec.resume_session.as_deref(),
                disabled: &spec.disabled,
            })?,
            None => ports::sandbox::unwrapped(&binary),
        };
        let mut wrapped_env = wrapped.env;
        let sandbox_home = wrapped_env
            .iter()
            .rev()
            .find(|(k, _)| k == SANDBOX_GEMINI_DIR)
            .map(|(_, v)| PathBuf::from(v));
        let sandbox_settings = wrapped_env
            .iter()
            .rev()
            .find(|(k, _)| k == SANDBOX_GEMINI_STATE)
            .map(|(_, v)| PathBuf::from(v));
        wrapped_env.retain(|(k, _)| k != SANDBOX_GEMINI_DIR && k != SANDBOX_GEMINI_STATE);
        let gemini_dir = if api_key {
            let home = self.api_key_home.clone().ok_or_else(|| {
                HarnessError::Unsupported(
                    "Ophio has no folder for Antigravity’s API-key settings here.".into(),
                )
            })?;
            let mode = spec.mode;
            let ready = home.clone();
            tokio::task::spawn_blocking(move || -> Result<(), HarnessError> {
                account::prepare_gemini_settings(&ready)?;
                guard::person(&ready, mode)
            })
            .await
            .map_err(|_| {
                HarnessError::Unsupported(
                    "Ophio couldn’t finish setting up Antigravity’s API-key settings, so the task didn’t start.".into(),
                )
            })??;
            Some(home)
        } else {
            // The sandbox's own agy folder, which agy may have written to in
            // an earlier run, checked where it really is: on Linux it is
            // mounted over the person's own path, so the path agy is told
            // names the person's folder here, checked above.
            if let Some(home) = sandbox_settings.as_ref().or(sandbox_home.as_ref()) {
                guard::person_checked(home.clone(), spec.mode).await?;
            }
            sandbox_home
        };
        // agy writes some files of its own under TMPDIR without asking
        // (antigravity-cli#1451); outside a sandbox they go in the run's own,
        // which only this account can open whatever the umask.
        let temporary = if spec.sandbox.is_none() {
            let mut folder = tempfile::Builder::new();
            folder.prefix("ophio-agy-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                folder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            Some(folder.tempdir()?)
        } else {
            None
        };

        let mut command = crate::io::command(&wrapped.program);
        if wrapped.clear_env {
            command.env_clear();
        }
        command.args(&wrapped.args);
        if spec.sandbox.is_some() {
            command.arg(&binary);
        }
        command
            .current_dir(&spec.cwd)
            .arg("acp")
            .arg("--disable-telemetry")
            .args(&launch.args);
        if let Some(dir) = &gemini_dir {
            command.arg("--gemini-dir").arg(dir);
        }
        command.envs(
            spec.env
                .0
                .iter()
                .filter(|_| !wrapped.clear_env)
                .map(|(k, v)| (k, v)),
        );
        if wrapped.clear_env && api_key {
            // Never reached: API-key runs aren't held in; kept explicit.
            return Err(HarnessError::Unsupported(
                "Antigravity with a Gemini API key can’t run inside Ophio’s sandbox yet.".into(),
            ));
        }
        command.envs(wrapped_env);
        command.env(super::NO_SELF_UPDATE.0, super::NO_SELF_UPDATE.1);
        if let Some(dir) = &temporary {
            command.env("TMPDIR", dir.path());
        }
        if let Some(sandbox) = &spec.sandbox {
            sandbox.prepare(command.as_std_mut())?;
        }
        let container =
            std::sync::Arc::new(containment::Container::holding(spec.sandbox.as_deref())?);
        let mut child = container.spawn(&mut command).await?;
        if let Some(sandbox) = &spec.sandbox
            && let Err(error) = sandbox.started().await
        {
            let _ = container.end().await;
            let _ = child.wait().await;
            return Err(error);
        }
        run::start(run::Launch {
            child,
            container,
            spec,
            api_key,
            instructions,
            initial,
            bridge,
            temporary,
            gemini_dir,
            held,
        })
    }
}

/// What the run is told: the task's own framing, as Codex and Claude Code
/// are told it, appended to agy's system prompt.
fn instructions(spec: &RunSpec, disabled: Option<&str>) -> Result<Option<String>, HarnessError> {
    let mut text = spec
        .mission
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| HarnessError::Protocol("invalid mission".into()))?;
    let branch = spec.branch.as_ref().map(ports::harness::branch_instruction);
    let loaded = ports::harness::start_loaded(spec, HarnessKind::Antigravity);
    let started =
        (spec.start.as_ref()).and_then(|start| ports::harness::start_instruction(start, loaded));
    let scratch = ports::harness::scratch_instruction(spec);
    let checks = ports::harness::checks_instruction(spec);
    let carried = leaves_read_only(spec).then_some(match spec.resume_from_mode {
        Some(TaskMode::Plan) => "Work mode: carry out the plan reviewed by the user. The earlier read-only planning instruction has ended. Ask before running commands or changing files, as Antigravity's default mode does.",
        _ => "Work mode: the earlier read-only instruction has ended. Ask before running commands or changing files, as Antigravity's default mode does.",
    });
    for framing in [
        disabled,
        started.as_deref(),
        ports::harness::task_mode_instruction(spec.mode),
        carried,
        branch.as_deref(),
        spec.github.as_deref(),
        ports::harness::person_instruction(spec),
        ports::harness::conduct_instruction(spec),
        scratch.as_deref(),
        checks.as_deref(),
        ports::harness::added_instruction(spec),
    ]
    .into_iter()
    .flatten()
    {
        match &mut text {
            Some(text) => {
                text.push_str("\n\n");
                text.push_str(framing);
            }
            None => text = Some(framing.into()),
        }
    }
    Ok(text)
}

/// Whether a Work run continues a session whose last turn was read-only.
fn leaves_read_only(spec: &RunSpec) -> bool {
    spec.mode == TaskMode::Work
        && matches!(spec.resume_from_mode, Some(TaskMode::Plan | TaskMode::Ask))
}

/// The type of an ACP content block holding sound.
pub(crate) const SOUND_BLOCK: &str = "audio";

/// A message as ordered ACP content blocks. Sound it brings comes last, as
/// far as it fits, for a run whose agy takes sound ([`catalog::Takes`]): the
/// text names the file too, so one left out is still there to read. ACP has
/// no block for video.
pub(crate) async fn prepare(input: &PromptInput, cwd: &Path) -> Result<Vec<Value>, HarnessError> {
    let mut blocks = vec![json!({"type": "text", "text": input.text})];
    for part in input.attachments(24)? {
        let image = match part {
            PromptPart::Image(image) => image,
            PromptPart::Text(text) => {
                blocks.push(json!({"type":"text", "text":text}));
                continue;
            }
        };
        if !matches!(
            image.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            return Err(HarnessError::Unsupported(
                "unsupported image media type".into(),
            ));
        }
        let path = if image.path.is_absolute() {
            image.path.clone()
        } else {
            cwd.join(&image.path)
        };
        let file = tokio::fs::File::open(path).await?;
        use tokio::io::AsyncReadExt;
        let mut bytes = Vec::new();
        file.take(MAX_IMAGE as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > MAX_IMAGE {
            return Err(HarnessError::Unsupported("image exceeds 20 MiB".into()));
        }
        blocks.push(json!({
            "type": "image",
            "mimeType": image.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    let mut size = match serde_json::to_vec(&blocks) {
        Ok(b) if b.len() < crate::io::MAX_MESSAGE => b.len(),
        _ => {
            return Err(HarnessError::Unsupported(
                "The images in this message are too large to send together. Send fewer or smaller images.".into(),
            ));
        }
    };
    // A sound file's Base64 text, with room for the block around it.
    let whole = |bytes: usize| bytes.div_ceil(3) * 4 + 256;
    for sound in (input.media.iter()).filter(|m| m.kind == ports::MediaKind::Sound) {
        if sound.size > MAX_IMAGE as u64 {
            continue;
        }
        let Ok(bytes) = tokio::fs::read(cwd.join(&sound.path)).await else {
            continue;
        };
        if size + whole(bytes.len()) >= crate::io::MAX_MESSAGE {
            continue;
        }
        size += whole(bytes.len());
        blocks.push(json!({
            "type": SOUND_BLOCK,
            "mimeType": sound.media_type,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    Ok(blocks)
}

/// Ophio's bridge as an MCP server of the session, holding its credentials
/// in a file the bridge reads and deletes, never on a command line or in
/// agy's environment. The bridge itself lists only the tools the run may
/// use in its mode, including work suggestions only when granted to the run.
fn bridge_server(spec: &RunSpec) -> Result<Option<(tempfile::NamedTempFile, Value)>, HarnessError> {
    let Some(bridge) = (spec.bridge.as_ref())
        .filter(|b| spec.mode == TaskMode::Work || b.checklist_answers || b.read_only)
    else {
        return Ok(None);
    };
    if bridge.server_name.is_empty()
        || !(bridge.server_name.chars()).all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(HarnessError::Protocol("invalid bridge server name".into()));
    }
    let value = |name: &str| {
        (bridge.env.iter())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .ok_or_else(|| HarnessError::Protocol("incomplete bridge credentials".into()))
    };
    let details = ports::bridge::BridgeFile {
        token: value(ports::bridge::RUN_TOKEN_ENV)?,
        socket: value(ports::bridge::SOCKET_ENV)?,
    };
    let mut file = tempfile::Builder::new()
        .prefix("ophio-bridge-")
        .suffix(".json")
        .tempfile()?;
    let bytes = serde_json::to_vec(&details)
        .map_err(|_| HarnessError::Protocol("invalid bridge credentials".into()))?;
    use std::io::Write;
    file.write_all(&bytes)?;
    file.flush()?;
    let args: Vec<String> = bridge
        .args
        .iter()
        .cloned()
        .chain([
            ports::bridge::BRIDGE_FILE_ARG.to_owned(),
            file.path().to_string_lossy().into_owned(),
        ])
        .collect();
    let server = json!({
        "name": bridge.server_name,
        "command": bridge.command,
        "args": args,
        "env": [],
    });
    Ok(Some((file, server)))
}
