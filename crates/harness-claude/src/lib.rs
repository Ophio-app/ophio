// SPDX-License-Identifier: Apache-2.0
//! Native Claude Code streaming adapter. No inference is performed by probe.
mod background;
mod catalog;
mod delegation;
mod helpers;
mod io;
mod model;
mod other_models;
mod private;
mod results;
mod stream;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

use async_trait::async_trait;
use base64::Engine;
use ports::{harness::ComputerTurn, *};
use protocol::{
    capability::*,
    command::{ApprovalDecision, MessageDelivery},
    model::{DeliveryState, LaunchPolicy, TaskMode},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::{Child, ChildStdin},
    sync::{mpsc, oneshot, watch},
};

#[derive(Debug, Clone, Default)]
pub struct ClaudeAdapter {
    binary: Option<PathBuf>,
    settings: Option<PathBuf>,
    copy: Option<PathBuf>,
}
impl ClaudeAdapter {
    pub fn new() -> Self {
        Self {
            settings: catalog::settings_path(),
            ..Self::default()
        }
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
    fn program(&self) -> Option<PathBuf> {
        if self.binary.is_none()
            && let Some(copy) = self.copy.as_deref().and_then(ports::agent_copy::current)
        {
            return Some(copy);
        }
        io::locate(&self.binary, "claude")
    }
}

/// The computer's own `claude` program, as a task would find it without a
/// path given or a copy of Øphio's.
pub fn installed() -> Option<PathBuf> {
    io::locate(&None, "claude")
}

/// Ask for the installed version using the same serialized, graceful lifecycle
/// as account and model checks, including when verifying an automatic update.
pub async fn version(program: &Path) -> Option<std::process::Output> {
    io::inspect(program, &["--version"]).await
}

/// What this version of Claude Code can do, by its own help.
async fn help(
    binary: &std::path::Path,
    cwd: Option<&std::path::Path>,
) -> Option<std::process::Output> {
    static HELP: ports::program_facts::ProgramFact<std::process::Output> =
        ports::program_facts::ProgramFact::new();
    HELP.get(binary, async {
        io::inspect_in(binary, &["--help"], cwd)
            .await
            .filter(|output| output.status.success())
    })
    .await
}

/// Time allowed for EOF-driven native cleanup after a turn boundary.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
/// A native interrupt must reach a result within this interval.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a message Claude Code took in too late for the turn that just
/// ended may take to start the next one. Claude Code starts that turn by
/// itself; on a busy computer it began reading 8.3 seconds after the reply
/// ended. A minute leaves room for a slow start and still ends a run whose
/// agent has gone quiet, with the message's delivery left unknown.
const CARRY_WAIT: Duration = Duration::from_secs(60);

/// How long Claude Code may take to begin the turn it owes to background work
/// that finished. It begins within 0.3 seconds, and `CARRY_WAIT` has the
/// slowest start seen of any turn, 8.3 seconds on a busy computer. Its input
/// stays open meanwhile, so work that turn leaves running is kept too.
const OWN_TURN_WAIT: Duration = Duration::from_secs(10);

/// Whether a frame comes from a new turn of the main conversation: its start,
/// or anything it says. Helpers and background work report beside it.
fn starts_turn(value: &Value) -> bool {
    value["parent_tool_use_id"]
        .as_str()
        .is_none_or(str::is_empty)
        && match value["type"].as_str() {
            Some("system") => value["subtype"] == "init",
            Some("user" | "assistant" | "stream_event") => true,
            _ => false,
        }
}

/// What came after a finished turn.
enum AfterTurn {
    /// A held follow-up was written; it is the next turn.
    Wrote,
    /// The agent's input was closed; the process is let go.
    Closed,
    /// Background work goes on or is still to be answered, or the run is
    /// already ending.
    Nothing,
}

const READ_ONLY_ENFORCEMENT: &str = "Claude Code can only read and search files. Additional tools and permission changes are disabled.";

/// The modes `claude --help`, as `help` printed it, shows the CLI can enforce.
fn modes_in(help: Option<&std::process::Output>) -> Vec<ModeSupport> {
    let help = help
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let permission = help
        .split("--permission-mode")
        .nth(1)
        .and_then(|text| text.split("\n  -").next())
        .unwrap_or_default();
    let read_only = permission
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word == "plan")
        && [
            "--tools",
            "--safe-mode",
            "--strict-mcp-config",
            "--mcp-config",
            "--permission-prompts",
            "--append-system-prompt",
            "--system-prompt-snapshot",
            "--disallowedTools",
        ]
        .iter()
        .all(|flag| help.contains(flag));
    [TaskMode::Ask, TaskMode::Plan, TaskMode::Work].into_iter().map(|mode| ModeSupport {
        mode,
        availability: if mode == TaskMode::Work || read_only { Availability::Available } else {
            Availability::Unsupported { reason: "This version of Claude Code cannot confirm that Ask and Plan will leave files unchanged. Update Claude Code on the computer to use these modes.".into() }
        },
        enforcement: if mode == TaskMode::Work {
            "Work uses the task’s saved native launch permissions. Review its launch flags before starting.".into()
        } else { READ_ONLY_ENFORCEMENT.into() },
        update: (mode != TaskMode::Work && !read_only)
            .then_some(protocol::UpdateNeeded::Agent { harness: HarnessKind::ClaudeCode }),
    }).collect()
}

async fn account(binary: &std::path::Path, cwd: Option<&std::path::Path>) -> AccountReadiness {
    let Some(output) = io::inspect_in(binary, &["auth", "status", "--json"], cwd).await else {
        return AccountReadiness::Unknown {
            reason:
                "Claude sign-in status could not be checked. Open Accounts in Øphio on your phone to check or sign in."
                    .into(),
        };
    };
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    if value["loggedIn"] == false {
        return AccountReadiness::SignedOut {
            remedy: "Sign in to Claude Code in Accounts on your phone, or run claude auth login on the computer.".into(),
        };
    }
    if output.status.success() && value["loggedIn"] == true && value["authMethod"] == "claude.ai" {
        AccountReadiness::SignedIn {
            account_label: value["email"].as_str().map(str::to_owned),
            plan: value["subscriptionType"].as_str().map(str::to_owned),
        }
    } else {
        AccountReadiness::Unknown { reason:"A native Claude subscription login is required; API or unrecognized authentication is not used".into() }
    }
}

#[async_trait]
impl HarnessAdapter for ClaudeAdapter {
    fn kind(&self) -> HarnessKind {
        HarnessKind::ClaudeCode
    }
    async fn probe(&self) -> HarnessInfo {
        let binary = self.program();
        let version = if let Some(path) = &binary {
            version(path)
                .await
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            None
        };
        let installed = if version.is_some() {
            Availability::Available
        } else {
            Availability::Unsupported {
                // There is no setting for where it is; these are where Øphio looks.
                reason: "Install Claude Code on the computer, for example from Øphio’s setup. Øphio looks for it on its PATH and in the folders Claude Code’s installers use"
                    .into(),
            }
        };
        // Share one help answer across modes, delegation and fallback models.
        // The process-wide/account-wide gate also covers checks outside this
        // probe. Do not start model discovery for a known signed-out account.
        let (account, help, listed) = if let Some(path) = &binary {
            let account = account(path, None).await;
            let help = help(path, None).await;
            let listed = if !matches!(account, AccountReadiness::SignedOut { .. }) {
                catalog::listed(path).await
            } else {
                None
            };
            (account, help, listed)
        } else {
            (
                AccountReadiness::Unknown {
                    reason: "Claude Code is not installed".into(),
                },
                None,
                None,
            )
        };
        let modes = if version.is_some() {
            modes_in(help.as_ref())
        } else {
            Vec::new()
        };
        let (models, catalog) = if binary.is_some() {
            let (models, observation) =
                catalog::probe(listed, help.as_ref(), self.settings.clone()).await;
            (models, Some(observation))
        } else {
            (Vec::new(), None)
        };
        let efforts = models
            .first()
            .and_then(|m| m.details.as_ref())
            .map(|d| d.efforts.iter().map(|e| e.id.clone()).collect())
            .unwrap_or_default();
        HarnessInfo {
            helper_support: Some(helpers::support(version.as_deref(), help.as_ref())),
            model_identities: Default::default(),
            catalog,
            usage_limit: None,
            kind: self.kind(),
            display_name: "Claude Code".into(),
            native_version: version,
            integration: IntegrationLevel::Managed,
            installed: installed.clone(),
            account,
            modes,
            models,
            efforts,
            capabilities: HarnessCapabilities {
                cancel_queued_message: Some(installed.clone()),
                start_run: installed,
                steer_running: Availability::Available,
                // Claude Code reads a message written mid-turn at its next step and
                // echoes it back, which confirms the read; one that misses the last
                // step it answers in a turn of its own right after the reply, and the
                // run stays open for it (verified with Claude Code 2.1.322).
                interrupt: Availability::Available,
                native_approvals: Availability::Available,
                resume_session: Availability::Available,
                child_agents: Availability::Available,
                computer_use_delegation: if binary.is_some() {
                    delegation::availability_in(help.as_ref())
                } else {
                    Availability::Unsupported {
                        reason: "Claude Code is not installed".into(),
                    }
                },
                model_selection: Availability::Available,
                effort_selection: Availability::Available,
            },
        }
    }
    async fn start_live_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        spec.require_live_route()?;
        // Exact mode disables native fallback and verifies the applied model
        // before writing any part of the initial prompt.
        if model::exact(spec.model.as_deref()).is_none() {
            return Err(HarnessError::Unsupported(
                "Live needs an exact Claude model.".into(),
            ));
        }
        self.start_run(spec).await
    }
    async fn start_run(&self, spec: RunSpec) -> Result<RunStarted, HarnessError> {
        let fork_from = spec.fork_source()?;
        let binary = self
            .program()
            .ok_or_else(|| HarnessError::NotInstalled("Claude Code".into()))?;
        let managed = helpers::managed(&spec)?;
        let disable_helpers = helpers::disable_requested(&spec)?;
        // Host-side checks run before the sandbox. Do not let the helper’s
        // project (or the host process’s cwd) supply startup configuration.
        let check_dir = managed.then(tempfile::tempdir).transpose()?;
        let check_cwd = check_dir.as_ref().map(tempfile::TempDir::path);
        if let Some(check_cwd) = check_cwd
            && check_cwd
                .canonicalize()?
                .starts_with(spec.cwd.canonicalize()?)
        {
            return Err(HarnessError::Unsupported(
                "Claude helper checks need a temporary directory outside the project. Nothing was sent.".into(),
            ));
        }
        let computer = spec.bridge.as_ref().is_some_and(|b| b.computer_use);
        let check_launch_policy = spec.mode == TaskMode::Work
            && matches!(
                spec.launch_policy,
                Some(LaunchPolicy::BypassPermissions | LaunchPolicy::AcceptEdits)
            );
        let help =
            if disable_helpers || computer || spec.mode != TaskMode::Work || check_launch_policy {
                help(&binary, check_cwd).await
            } else {
                None
            };
        if managed {
            helpers::check_managed(help.as_ref())?;
        }
        if disable_helpers {
            helpers::check_disable(help.as_ref())?;
        }
        if computer
            && let Availability::Unsupported { reason } = delegation::availability_in(help.as_ref())
        {
            return Err(HarnessError::Unsupported(reason));
        }
        if spec.mode != TaskMode::Work {
            let support = modes_in(help.as_ref());
            if let Some(ModeSupport {
                availability: Availability::Unsupported { reason },
                ..
            }) = support.iter().find(|s| s.mode == spec.mode)
            {
                return Err(HarnessError::Unsupported(reason.clone()));
            }
            if spec
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.computer_use)
            {
                return Err(HarnessError::Unsupported(
                    "Computer use needs Work mode.".into(),
                ));
            }
        }
        if relay(&spec).is_none()
            && !matches!(
                account(&binary, check_cwd.or(Some(&spec.cwd))).await,
                AccountReadiness::SignedIn { .. }
            )
        {
            return Err(HarnessError::AccountNotReady(
                "Sign in to Claude Code on this computer with a Claude subscription.".into(),
            ));
        }
        if spec.mission.as_ref().is_some_and(|m| {
            m.bounds
                .iter()
                .any(|b| b.enforcement == protocol::model::Enforcement::Enforced)
        }) {
            return Err(HarnessError::Unsupported(
                "Claude Code can’t enforce boundaries; they can only be requested.".into(),
            ));
        }
        if check_launch_policy {
            let help = help
                .as_ref()
                .filter(|h| h.status.success())
                .map(|h| String::from_utf8_lossy(&h.stdout))
                .unwrap_or_default();
            let supported = match spec.launch_policy {
                Some(LaunchPolicy::BypassPermissions) => {
                    help.contains("--dangerously-skip-permissions")
                }
                Some(LaunchPolicy::AcceptEdits) => help.contains("acceptEdits"),
                _ => true,
            };
            if !supported {
                return Err(HarnessError::agent_outdated(
                    HarnessKind::ClaudeCode,
                    "Update Claude Code to use the selected launch flags. Nothing was sent.",
                ));
            }
        }
        let unusable = (self.settings.as_deref())
            .and_then(Path::parent)
            .map(|home| other_models::unusable(&spec, home))
            .unwrap_or_default();
        let mut launch = Launch::build_without(&spec, &unusable)?;
        let mut first = spec.prompt.clone();
        if let Some(skill) = invoked_skill(&spec) {
            first.text = format!("/{} {}", skill, first.text);
        }
        let input = prompt(&first, &spec.cwd, &uuid::Uuid::new_v4().to_string()).await?;
        let visible: Vec<_> = launch
            .config
            .as_ref()
            .map(|file| file.path().to_owned())
            .into_iter()
            .chain(
                launch
                    .settings_file
                    .as_ref()
                    .map(|file| file.path().to_owned()),
            )
            .chain(spec.prompt.images.iter().map(|i| i.path.clone()))
            .chain(spec.attached.clone())
            .collect();
        let wrapped = match &spec.sandbox {
            Some(sandbox) => {
                let request = ports::sandbox::WrapRequest {
                    program: &binary,
                    visible: &visible,
                    env: &spec.env,
                    resume: spec.resume_session.as_deref(),
                    disabled: &spec.disabled,
                };
                match fork_from {
                    Some(source) => sandbox.wrap_fork(request, source)?,
                    None => sandbox.wrap(request)?,
                }
            }
            None => ports::sandbox::unwrapped(&binary),
        };
        launch.shared_skills(&spec, wrapped.shared_skills);
        let mut command = io::command(&wrapped.program);
        if wrapped.clear_env {
            command.env_clear();
        }
        command.args(&wrapped.args);
        if spec.sandbox.is_some() {
            command.arg(&binary);
        }
        // The computer's accounts first, so nothing they set can replace
        // what the launch itself needs.
        command
            .current_dir(&spec.cwd)
            .args(&launch.args)
            .envs(
                spec.env
                    .0
                    .iter()
                    .filter(|_| !wrapped.clear_env)
                    .map(|(k, v)| (k, v)),
            )
            .envs(launch.env.iter().copied());
        // A computer-use specialist's server is defined on the command line, so
        // it can only inherit its credentials; that run has no tool that runs
        // commands. Otherwise they reach the bridge alone, through its config.
        if let Some(bridge) = &spec.bridge
            && spec.mode == TaskMode::Work
            && bridge.computer_use
        {
            for (key, value) in &bridge.env {
                command.env(key, value);
            }
        }
        // Only a sandbox-supplied relay capability may replace the dummy, not
        // account/inherited values. Keep endpoint and safety switches forced.
        let relay_key = wrapped
            .env
            .iter()
            .rev()
            .find(|(key, _)| key == "ANTHROPIC_API_KEY")
            .map(|(_, value)| value.clone());
        command.envs(wrapped.env);
        if disable_helpers {
            // Set this after account and wrapper environment. Claude Code
            // checks this startup value for dynamic workflows before settings.
            command.env("CLAUDE_CODE_DISABLE_WORKFLOWS", "1");
        }
        if let Some(endpoint) = relay(&spec) {
            command
                .env("ANTHROPIC_BASE_URL", endpoint.base_url())
                .env(
                    "ANTHROPIC_API_KEY",
                    relay_key.as_deref().unwrap_or("ophio-relay-not-a-key"),
                )
                .env("CLAUDE_CODE_SIMPLE", "1")
                .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                .env("DISABLE_TELEMETRY", "1")
                .env("DISABLE_ERROR_REPORTING", "1")
                .env("DISABLE_AUTOUPDATER", "1");
        }
        if model::exact(spec.model.as_deref()).is_some() {
            // Native consent can otherwise replace even an explicit model after
            // startup. Fail the request instead of accepting that substitution.
            command.env("CLAUDE_CODE_NO_MODEL_FALLBACK", "1");
        }
        if let Some(sandbox) = &spec.sandbox {
            sandbox.prepare(command.as_std_mut())?;
        }
        let container = Arc::new(containment::Container::holding(spec.sandbox.as_deref())?);
        let mut child = container.spawn(&mut command).await?;
        if let Some(sandbox) = &spec.sandbox
            && let Err(error) = sandbox.started().await
        {
            let _ = container.end().await;
            let _ = child.wait().await;
            return Err(error);
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HarnessError::Protocol("missing native stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HarnessError::Protocol("missing native stdout".into()))?;
        let (events_tx, events) = mpsc::channel(256);
        let (normal_tx, normal_rx) = mpsc::channel(32);
        let (urgent_tx, urgent_rx) = mpsc::channel(8);
        let (done_tx, done_rx) = watch::channel(false);
        let (background, background_rx) = background::Background::new();
        let admission = Arc::new(private::Admission::default());
        let (computer_turn, turn_rx) = watch::channel(None);
        let control = Arc::new(Control {
            computer_turn: turn_rx,
            normal: normal_tx,
            urgent: urgent_tx,
            done: done_rx,
            cwd: spec.cwd.clone(),
            process_id: child.id(),
            restricted: computer,
            background: background_rx,
            admission: admission.clone(),
            container: container.clone(),
        });
        let guard = containment::Guard::new(container);
        tokio::spawn(async move {
            let _config = launch.config.take();
            let _settings = launch.settings_file.take();
            let mut actor = Actor {
                computer_turn,
                computer,
                sandbox: spec.sandbox.clone(),
                child,
                stdin: Some(stdin),
                frames: io::Frames::new(stdout),
                events: events_tx,
                queue: VecDeque::new(),
                pending: HashMap::new(),
                busy: true,
                sequence: 1,
                state: stream::StreamState::new(spec.mode).kept_in(spec.sandbox.clone()),
                fork: spec.fork_from.clone().map(stream::ForkSession::new),
                exact_model: model::exact(spec.model.as_deref()).map(str::to_owned),
                sent_messages: HashMap::new(),
                interrupted: false,
                turn_exit: None,
                background,
                parent_ended: false,
                admission,
            };
            // Declared after the agent's handle, so a dropped task kills the
            // container before that handle lets the agent be reaped.
            let guard = guard;
            let history_already_diverged = spec
                .sandbox
                .as_ref()
                .is_some_and(|sandbox| sandbox.session_history_diverged());
            if history_already_diverged {
                let _ = actor
                    .events
                    .send(HarnessEvent::session_history_diverged("Claude Code"))
                    .await;
            }
            let exit = match actor.run(input, normal_rx, urgent_rx).await {
                Ok(exit) => exit,
                Err(error) => {
                    io::kill(&mut actor.child);
                    actor.turn_exit.clone().unwrap_or_else(|| RunExit::Failed {
                        reason: error.to_string(),
                    })
                }
            };
            let ended = guard.end().await;
            if let Err(error) = &ended {
                tracing::warn!("{error}");
                let _ = actor
                    .events
                    .send(HarnessEvent::Warning {
                        text: containment::STILL_RUNNING.into(),
                    })
                    .await;
            }
            let exit = if matches!(exit, RunExit::Completed) && !actor.queue.is_empty() {
                RunExit::Failed { reason: "Claude Code closed before your follow-up messages reached it; send them again to continue".into() }
            } else {
                exit
            };
            let _ = done_tx.send(true);
            if ended.is_err() {
                // The agent, or what it started, may not have ended. The run
                // stays open until that is confirmed; Stop and Force stop try
                // again at once.
                let _ = actor.events.send(HarnessEvent::CleanupPending).await;
                guard.confirm_end().await;
            }
            // Only now is the agent reaped: the container's confirmed end
            // includes the agent's exit, and until then its id had to keep
            // naming the run's process group.
            let _ = actor.child.start_kill();
            let _ = actor.child.wait().await;
            if let Some(sandbox) = &spec.sandbox {
                if let Err(error) = sandbox.finished().await {
                    let _ = actor
                        .events
                        .send(HarnessEvent::Warning {
                            // Said in full by the sandbox; the agent did start.
                            text: match error {
                                HarnessError::SpawnFailed(why) => why,
                                other => other.to_string(),
                            },
                        })
                        .await;
                }
                if !history_already_diverged && sandbox.session_history_diverged() {
                    let _ = actor
                        .events
                        .send(HarnessEvent::session_history_diverged("Claude Code"))
                        .await;
                }
            }

            let _ = actor
                .events
                .send(HarnessEvent::Exited {
                    exit,
                    outcome: None,
                })
                .await;
        });
        Ok(RunStarted { control, events })
    }
}

fn relay(spec: &RunSpec) -> Option<ports::sandbox::RelayEndpoint> {
    spec.sandbox.as_ref().and_then(|s| s.relay())
}

struct Launch {
    args: Vec<String>,
    env: Vec<(&'static str, &'static str)>,
    config: Option<tempfile::NamedTempFile>,
    settings_file: Option<tempfile::NamedTempFile>,
}
impl Launch {
    /// Only the actual wrapper can confirm which user skills reached the run.
    /// Skill rendering can execute shell commands and grant tools: it must
    /// never be added to an unsandboxed run or a read-only tool list.
    fn shared_skills(&mut self, spec: &RunSpec, shared: bool) {
        if shared
            && spec.sandbox.is_some()
            && spec.mode == TaskMode::Work
            && spec.helper_policy.is_none()
            && !spec.bridge.as_ref().is_some_and(|b| b.computer_use)
            && relay(spec).is_none()
            && let Some(index) = self.args.iter().position(|arg| arg == "--tools")
        {
            self.args[index + 1].push_str(",Skill");
        }
    }

    #[cfg(all(test, not(windows)))]
    fn build(spec: &RunSpec) -> Result<Self, HarnessError> {
        Self::build_without(spec, &[])
    }

    /// `unusable` names subagents of the person's that the run can't start,
    /// so it isn't offered them (see [`other_models`]).
    fn build_without(spec: &RunSpec, unusable: &[String]) -> Result<Self, HarnessError> {
        let managed = helpers::managed(spec)?;
        let disable_helpers = helpers::disable_requested(spec)?;
        let fork_from = spec.fork_source()?;
        // Plan mode refuses every MCP tool, request_access too, and a Plan
        // turn keeps Claude Code's own plan mode, whose plan Ophio reads: it
        // gets no server, and asks to work by saying so.
        let planning;
        let plan_switch =
            spec.mode == TaskMode::Plan && spec.bridge.as_ref().is_some_and(|b| b.read_only);
        let spec = match &spec.bridge {
            Some(_) if plan_switch => {
                planning = RunSpec {
                    bridge: None,
                    ..spec.clone()
                };
                &planning
            }
            _ => spec,
        };
        if spec
            .launch_policy
            .is_some_and(|p| !p.supports(HarnessKind::ClaudeCode))
            || (spec.launch_policy.is_some()
                && spec.bridge.as_ref().is_some_and(|b| b.computer_use))
        {
            return Err(HarnessError::Unsupported(
                "These launch flags are not supported for this Claude task.".into(),
            ));
        }
        let bypass = spec.mode == TaskMode::Work
            && spec.launch_policy == Some(LaunchPolicy::BypassPermissions);
        // Plan mode refuses every MCP tool, even one allowed by name, so a
        // read-only turn answering on the checklist asks for permission as
        // usual instead: it has only reading tools and those two, and with
        // no prompts anything else is refused.
        let answering = spec.mode != TaskMode::Work
            && spec.bridge.as_ref().is_some_and(|b| b.checklist_answers);
        // An Ask turn may ask for more access and, with the capability,
        // suggest work. Native Plan would refuse both tools.
        let asking = spec.mode == TaskMode::Ask
            && !answering
            && spec.bridge.as_ref().is_some_and(|b| b.read_only);
        let mut args = vec![
            "--print",
            "--output-format",
            "stream-json",
            "--input-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--replay-user-messages",
            "--permission-mode",
            if answering || asking {
                "manual"
            } else if spec.mode != TaskMode::Work {
                "plan"
            } else if bypass {
                "bypassPermissions"
            } else if spec.launch_policy == Some(LaunchPolicy::AcceptEdits) {
                "acceptEdits"
            } else {
                "manual"
            },
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        if let Some(endpoint) = relay(spec) {
            if endpoint.provider != ports::sandbox::RelayProvider::Anthropic
                || spec.bridge.is_some()
                || spec.resume_session.is_some()
                || fork_from.is_some()
            {
                return Err(HarnessError::Unsupported(
                    "Relay runs need the matching provider, fresh state and no host tool bridge."
                        .into(),
                ));
            }
            args.extend(["--bare".into(), "--setting-sources".into(), String::new()]);
        }
        if bypass {
            args.push("--dangerously-skip-permissions".into());
        }
        for (flag, value) in [
            ("--model", &spec.model),
            ("--effort", &spec.effort),
            ("--resume", &spec.resume_session),
        ] {
            if let Some(value) = value {
                if value.is_empty() {
                    return Err(HarnessError::Protocol("empty native option".into()));
                }
                args.extend([flag.into(), value.clone()]);
            }
        }
        if let Some(source) = fork_from {
            args.extend(["--resume".into(), source.into(), "--fork-session".into()]);
        }
        if !managed && (fork_from.is_some() || spec.mode != TaskMode::Work) {
            // The copied conversation may contain another app's saved system
            // prompt. Use Ophio's framing and settings instead.
            args.extend(["--system-prompt-snapshot".into(), "off".into()]);
        }
        let mut config = None;
        let mut env = Vec::new();
        if spec.sandbox.is_some() {
            // Claude Code documents this as disabling telemetry (including
            // third-party metrics), error reporting, updates, feedback,
            // feature-flag/availability checks and background plugin commands.
            // The network boundary still blocks anything not granted.
            env.push(("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"));
        }
        if spec.mode == TaskMode::Work
            && !managed
            && !spec.bridge.as_ref().is_some_and(|b| b.computer_use)
            && !spec.project_settings
        {
            // With --print, Claude Code applies a project's committed settings,
            // hooks included, without asking whether the folder is trusted.
            // They wait for the owner's choice; the project folder's own
            // CLAUDE.md files still apply, read from it as an added directory.
            let cwd = spec
                .cwd
                .to_str()
                .ok_or_else(|| HarnessError::Protocol("project folder is not UTF-8".into()))?;
            args.extend([
                "--setting-sources".into(),
                "user".into(),
                "--add-dir".into(),
                cwd.into(),
            ]);
            env.push(("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "1"));
        }
        if spec.mode == TaskMode::Work
            && let Some(scratch) = &spec.scratch
        {
            // Files written to the scratch folder are inside the task's
            // folders, not outside them.
            let scratch = scratch
                .to_str()
                .ok_or_else(|| HarnessError::Protocol("scratch folder is not UTF-8".into()))?;
            args.extend(["--add-dir".into(), scratch.into()]);
        }
        if let Some(attached) = &spec.attached {
            // Read without asking: it holds only the files the person sent,
            // under names Ophio chose, none of them an instruction file.
            let attached = attached.to_str().ok_or_else(|| {
                HarnessError::Protocol("attached files folder is not UTF-8".into())
            })?;
            args.extend(["--add-dir".into(), attached.into()]);
        }
        if managed {
            // Safe mode excludes project settings, instructions, skills,
            // plugins, and hooks. Restricted mode confines native file tools
            // to the workspace and keeps protected files subject to approval.
            // No prompts are sent to the parent or the owner.
            let file = empty_mcp_config()?;
            args.extend([
                "--safe-mode".into(),
                "--restricted".into(),
                "--no-chrome".into(),
                "--system-prompt-snapshot".into(),
                "off".into(),
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                file.path().to_string_lossy().into_owned(),
                "--permission-prompts".into(),
                "none".into(),
                "--tools".into(),
                if spec.mode == TaskMode::Work {
                    "Read,Edit,Write,Grep,Glob".into()
                } else {
                    "Read,Glob,Grep".into()
                },
            ]);
            helpers::deny(&mut args, "EnterPlanMode,ExitPlanMode");
            merge_settings(&mut args, json!({"disableAllHooks":true}))?;
            config = Some(file);
        } else if spec.sandbox.is_some() && spec.mode == TaskMode::Work {
            // Cloud connectors and hosted search do not run in our namespace.
            // Network access uses Bash/curl and the live CONNECT policy instead.
            args.extend([
                "--strict-mcp-config".into(),
                "--tools".into(),
                "Bash,Read,Write,Edit,Glob,Grep,TaskOutput,TaskStop".into(),
            ]);
            if spec.bridge.is_none() {
                let file = empty_mcp_config()?;
                args.extend([
                    "--mcp-config".into(),
                    file.path().to_string_lossy().into_owned(),
                ]);
                config = Some(file);
            }
        }
        if !managed && spec.mode != TaskMode::Work {
            // Plan alone is not an arbitrary-command sandbox. Remove every
            // executable/write/custom tool and disable settings/hooks/plugins.
            // A turn answering on the checklist gets the bridge, which
            // offers it only the checklist's read and reply tools. Safe mode
            // would turn the bridge off with every other server, so it reads
            // no settings files instead, which hold hooks and plugins.
            let bridged = (spec.bridge.as_ref()).filter(|_| answering || asking);
            let file = match bridged {
                Some(bridge) => bridge_config(bridge)?,
                None => empty_mcp_config()?,
            };
            args.extend(["--tools".into(), "Read,Glob,Grep".into()]);
            match bridged {
                Some(_) => args.extend(["--setting-sources".into(), String::new()]),
                None => args.push("--safe-mode".into()),
            }
            args.extend([
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                file.path().to_string_lossy().into_owned(),
                "--permission-prompts".into(),
                "none".into(),
            ]);
            if spec.mode == TaskMode::Ask && !answering {
                args.extend(["--disallowedTools".into(), "ExitPlanMode".into()]);
            }
            if let Some(bridge) = bridged {
                let tools = match answering {
                    true => ports::bridge::ANSWER_TOOLS,
                    false => ports::bridge::READ_ONLY_TOOLS,
                };
                let mut tools = tools.to_vec();
                if bridge.checks && !bridge.computer_use && !bridge.checklist_answers {
                    tools.push(ports::bridge::CHECKS_READ_TOOL);
                }
                bridge_permissions(&mut args, bridge, tools, asking);
            }
            config = Some(file);
        } else if spec.bridge.as_ref().is_some_and(|b| b.computer_use) {
            args.extend(delegation::arguments(spec)?);
        } else if let Some(bridge) = &spec.bridge {
            let file = bridge_config(bridge)?;
            args.extend([
                "--mcp-config".into(),
                file.path().to_string_lossy().into_owned(),
            ]);
            // A turn answering on the checklist is never asked for
            // permission: its bridge has no prompt tool.
            if let Some(tool) =
                (bridge.permission_tool.as_ref()).filter(|_| !bridge.checklist_answers)
            {
                io::bridge_name(tool)?;
                let tool = format!("mcp__{}__{tool}", bridge.server_name);
                // Claude Code calls the prompt tool itself and resolves it
                // from every MCP tool, while a deny rule removes it from the
                // model's tools. A call from the model would only raise an
                // approval card that authorizes nothing.
                args.extend([
                    "--permission-prompt-tool".into(),
                    tool.clone(),
                    "--disallowedTools".into(),
                    tool,
                ]);
            }
            // The browser's tools keep their own rules: a login is filled
            // only where it belongs, and the owner is asked when the login
            // says so. The GitHub tools ask the owner where a post needs it.
            let mut allowed: Vec<&str> = ports::bridge::PERSON_TOOLS.to_vec();
            allowed.push(ports::bridge::ACCESS_TOOL);
            if bridge.browser {
                allowed.extend(ports::bridge::BROWSER_TOOLS);
                allowed.push(ports::bridge::HUMAN_TOOL);
            }
            if bridge.github {
                allowed.extend(ports::bridge::GITHUB_TOOLS);
                allowed.extend(ports::bridge::ASK_TOOLS);
            } else {
                allowed.extend(ports::bridge::WORK_TOOLS);
            }
            if bridge.checklist_answers {
                allowed = ports::bridge::ANSWER_TOOLS.to_vec();
            } else if bridge.read_only {
                allowed = ports::bridge::READ_ONLY_TOOLS.to_vec();
            }
            if bridge.checks && !bridge.computer_use && !bridge.checklist_answers {
                allowed.push(ports::bridge::CHECKS_READ_TOOL);
                if spec.mode == TaskMode::Work && !bridge.read_only {
                    allowed.push(ports::bridge::CHECKS_PROPOSE_TOOL);
                }
            }
            bridge_permissions(&mut args, bridge, allowed, !bridge.checklist_answers);
            config = Some(file);
        }
        let native = ports::harness::native_start(spec, HarnessKind::ClaudeCode);
        let normally_loaded = ports::harness::start_loaded(spec, HarnessKind::ClaudeCode);
        let loaded = normally_loaded
            && !(disable_helpers && matches!(&spec.start, Some(ports::RunStart::Skill { .. })));
        if disable_helpers {
            helpers::disable(&mut args);
        }
        match &spec.start {
            Some(ports::RunStart::Agent { .. }) if let Some(agent) = native => {
                args.extend(["--agent".into(), agent.name.clone()]);
            }
            Some(start @ ports::RunStart::Skill { .. }) if !normally_loaded => {
                // Its instructions are read from its own folder. Turning off
                // native invocation does not grant a new additional directory.
                let folder = start
                    .skill_folder()
                    .and_then(|f| f.to_str())
                    .ok_or_else(|| HarnessError::Protocol("skill folder is not UTF-8".into()))?;
                args.extend(["--add-dir".into(), folder.into()]);
            }
            _ => {}
        }
        let started = (spec.start.as_ref())
            .and_then(|start| ports::harness::start_instruction(start, loaded));
        if let Some(model) = model::exact(spec.model.as_deref()) {
            // A persisted fallback chain must not change a pinned task's model.
            // Preserve the computer specialist's existing hook restrictions.
            args.extend(["--fallback-model".into(), model.into()]);
            merge_settings(&mut args, json!({"switchModelsOnFlag":false}))?;
        }
        let disabled = disabled_settings(&spec.disabled)?;
        if disabled != json!({}) {
            merge_settings(&mut args, disabled)?;
        }
        if !unusable.is_empty() {
            let deny: Vec<_> = unusable.iter().map(|n| format!("Agent({n})")).collect();
            merge_settings(&mut args, json!({"permissions":{"deny":deny}}))?;
        }
        let mut instructions = String::new();
        if let Some(mission) = &spec.mission {
            let mut text = format!("Mission: {}", mission.goal);
            for bound in &mission.bounds {
                text.push_str(&format!("\nRequested constraint: {}", bound.text));
            }
            for check in &mission.completion_checks {
                text.push_str(&format!("\nCompletion check: {check}"));
            }
            if let Some(stop) = &mission.stop_point {
                text.push_str(&format!("\nStop point: {stop}"));
            }
            instructions = text;
        }
        let branch = spec.branch.as_ref().map(ports::harness::branch_instruction);
        let scratch = ports::harness::scratch_instruction(spec);
        let checks = ports::harness::checks_instruction(spec);
        for framing in [
            started.as_deref(),
            ports::harness::task_mode_instruction(spec.mode),
            branch.as_deref(),
            spec.github.as_deref(),
            ports::harness::person_instruction(spec),
            ports::harness::conduct_instruction(spec),
            plan_switch.then_some(ports::harness::PLAN_SWITCH),
            scratch.as_deref(),
            checks.as_deref(),
            ports::harness::added_instruction(spec),
        ]
        .into_iter()
        .flatten()
        {
            if !instructions.is_empty() {
                instructions.push_str("\n\n");
            }
            instructions.push_str(framing);
        }
        if !instructions.is_empty() || spec.mission.is_some() {
            args.extend(["--append-system-prompt".into(), instructions]);
        }
        // Keep one merged settings flag at the end, regardless of its source.
        if let Some(index) = args.iter().position(|arg| arg == "--settings") {
            let settings = args.drain(index..index + 2).collect::<Vec<_>>();
            args.extend(settings);
        }
        // Merge inline sources first; the single final argument is a pathname,
        // not JSON (which can exceed the process argument size limit).
        let settings_file = if let Some(index) = args.iter().position(|arg| arg == "--settings") {
            let mut file = tempfile::Builder::new()
                .prefix("ophio-settings-")
                .suffix(".json")
                .tempfile()?;
            use std::io::Write;
            file.write_all(args[index + 1].as_bytes())?;
            file.flush()?;
            args[index + 1] = file.path().to_string_lossy().into_owned();
            Some(file)
        } else {
            None
        };
        if let Some(bridge) = &spec.bridge {
            io::no_token_in_arguments(&args, &bridge.env)?;
        }
        Ok(Self {
            args,
            env,
            config,
            settings_file,
        })
    }
}

fn empty_mcp_config() -> Result<tempfile::NamedTempFile, HarnessError> {
    use std::io::Write;
    let mut file = tempfile::Builder::new()
        .prefix("ophio-mcp-")
        .suffix(".json")
        .tempfile()?;
    file.write_all(br#"{"mcpServers":{}}"#)?;
    file.flush()?;
    Ok(file)
}

/// Produce settings only for installed resources Claude Code can use.
fn disabled_settings(disabled: &ports::Disabled) -> Result<Value, HarnessError> {
    let mut settings = json!({});
    let mut skills = HashSet::new();
    for entry in &disabled.skills {
        if entry
            .harness
            .is_none_or(|kind| kind == HarnessKind::ClaudeCode)
            && skills.insert(&entry.name)
        {
            settings["skillOverrides"][&entry.name] = json!("off");
        }
    }
    let mut names = HashSet::new();
    let agents: Vec<String> = disabled
        .agents
        .iter()
        .filter(|entry| {
            entry
                .harness
                .is_none_or(|kind| kind == HarnessKind::ClaudeCode)
        })
        .filter(|entry| names.insert(&entry.name))
        .map(|entry| format!("Agent({})", entry.name))
        .collect();
    if !agents.is_empty() {
        settings["permissions"]["deny"] = json!(agents);
    }
    let mut paths = HashSet::new();
    let files: Vec<String> = disabled
        .files
        .iter()
        .filter(|path| path.exists())
        .map(|path| {
            path.to_str().map(escape_glob).ok_or_else(|| {
                HarnessError::Protocol("disabled instruction path is not UTF-8".into())
            })
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .filter(|path| paths.insert(path.clone()))
        .collect();
    if !files.is_empty() {
        settings["claudeMdExcludes"] = json!(files);
    }
    if disabled.memory {
        settings["autoMemoryEnabled"] = json!(false);
    }
    if disabled.output_style {
        settings["outputStyle"] = json!("default");
    }
    Ok(settings)
}

// Claude Code normalizes backslashes to separators before picomatch; bracket
// classes quote metacharacters without relying on backslash escapes.
fn escape_glob(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '[' => escaped.push_str("[[]"),
            ']' => escaped.push_str("[]]"),
            '{' => escaped.push_str("[{]"),
            '}' => escaped.push_str("[}]"),
            '*' => escaped.push_str("[*]"),
            '?' => escaped.push_str("[?]"),
            '(' => escaped.push_str("[(]"),
            ')' => escaped.push_str("[)]"),
            '!' => escaped.push_str("[!]"),
            '+' => escaped.push_str("[+]"),
            '@' => escaped.push_str("[@]"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Settings for an interactive Claude terminal persist for its entire session.
pub fn terminal_arguments(
    cwd: &Path,
    disabled: &ports::Disabled,
) -> Result<Vec<String>, HarnessError> {
    let _ = cwd;
    let settings = disabled_settings(disabled)?;
    if settings == json!({}) {
        return Ok(Vec::new());
    }
    use sha2::{Digest, Sha256};
    let content = settings.to_string();
    let hash = Sha256::digest(content.as_bytes());
    let suffix: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    let path = std::env::temp_dir().join(format!("ophio-disabled-{suffix}.json"));
    let same_content = std::fs::read(&path).ok().as_deref() == Some(content.as_bytes());
    #[cfg(unix)]
    let owner_only = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(&path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o077 == 0)
    };
    #[cfg(not(unix))]
    let owner_only = path.is_file();
    if !same_content || !owner_only {
        let mut file = tempfile::Builder::new()
            .prefix("ophio-disabled-")
            .suffix(".json")
            .tempfile_in(std::env::temp_dir())?;
        use std::io::Write;
        file.write_all(content.as_bytes())?;
        file.flush()?;
        file.persist(&path)
            .map_err(|error| HarnessError::Io(error.error))?;
    }
    Ok(vec![
        "--settings".into(),
        path.to_string_lossy().into_owned(),
    ])
}

fn merge_settings(args: &mut Vec<String>, override_value: Value) -> Result<(), HarnessError> {
    if let Some(index) = args.iter().position(|arg| arg == "--settings") {
        let current = args.get(index + 1).ok_or_else(model::unverified)?;
        let mut settings: Value = serde_json::from_str(current).map_err(|_| model::unverified())?;
        merge_json(&mut settings, override_value);
        args[index + 1] = settings.to_string();
    } else {
        args.extend(["--settings".into(), override_value.to_string()]);
    }
    Ok(())
}

fn merge_json(target: &mut Value, source: Value) {
    match (target, source) {
        (Value::Object(target), Value::Object(source)) => {
            for (key, value) in source {
                merge_json(target.entry(key).or_insert(Value::Null), value);
            }
        }
        (Value::Array(target), Value::Array(source)) => target.extend(source),
        (target, source) => *target = source,
    }
}

/// The owner-only MCP config naming the bridge. Its credentials go to its
/// process alone, through this file, never to the agent and the commands
/// it runs.
fn bridge_config(bridge: &ports::ToolBridge) -> Result<tempfile::NamedTempFile, HarnessError> {
    io::bridge_name(&bridge.server_name)?;
    io::validate_env(&bridge.env)?;
    let mut bridge_args = bridge.args.clone();
    bridge_args.push(bridge.command.to_string_lossy().into_owned());
    bridge_args.push(bridge.server_name.clone());
    if let Some(tool) = &bridge.permission_tool {
        bridge_args.push(tool.clone());
    }
    io::no_token_in_arguments(&bridge_args, &bridge.env)?;
    let mut file = tempfile::Builder::new()
        .prefix("ophio-mcp-")
        .suffix(".json")
        .tempfile()?;
    let env: serde_json::Map<_, _> = bridge
        .env
        .iter()
        .map(|(key, value)| (key.clone(), Value::from(value.as_str())))
        .collect();
    let mut server = json!({"type":"stdio","command":bridge.command,"args":bridge.args,"env":env});
    if bridge.helper_exposure == ports::bridge::HelperExposure::Managed
        && !bridge.computer_use
        && !bridge.checklist_answers
    {
        // Claude's per-server timeout is in milliseconds and also floors the
        // idle timer. Keep user environment settings from cutting off a helper
        // before its ten minutes and cleanup, without changing other servers.
        // Give the bridge's own one-hour deadline time to return its error too.
        server["timeout"] = json!(3_660_000);
    }
    let value = json!({"mcpServers":{&bridge.server_name:server}});
    use std::io::Write;
    file.write_all(value.to_string().as_bytes())?;
    file.flush()?;
    Ok(file)
}

/// Approve only the bridge tools appropriate to this task. An explicit
/// helper setting replaces the old, less restricted cross-agent entry point.
fn bridge_permissions<'a>(
    args: &mut Vec<String>,
    bridge: &'a ports::ToolBridge,
    mut tools: Vec<&'a str>,
    can_delegate: bool,
) {
    use ports::bridge::{ASK_TOOL, DELEGATE_HELPER_TOOL, HelperExposure};
    let name = |tool| format!("mcp__{}__{tool}", bridge.server_name);
    bridge.scope_proposal_tool(&mut tools);
    tools.extend(bridge.added_tool());
    if !matches!(bridge.helper_exposure, HelperExposure::Native) {
        tools.retain(|&tool| tool != ASK_TOOL);
        // An allowlist entry is a permission grant, not a visibility filter.
        // Also refuse the old tool if the bridge ever advertises it in error.
        helpers::deny(args, &name(ASK_TOOL));
        if can_delegate
            && !bridge.computer_use
            && matches!(bridge.helper_exposure, HelperExposure::Managed)
        {
            tools.push(DELEGATE_HELPER_TOOL);
        } else {
            helpers::deny(args, &name(DELEGATE_HELPER_TOOL));
        }
    }
    args.extend([
        "--allowedTools".into(),
        tools.into_iter().map(name).collect::<Vec<_>>().join(","),
    ]);
}

/// A skill Claude Code finds itself, invoked by the first prompt of a new
/// session. A resumed session, or one with native helpers turned off, is
/// given the skill's instructions instead. A native skill can itself fork.
fn invoked_skill(spec: &RunSpec) -> Option<&str> {
    if spec.helper_policy.is_some() {
        return None;
    }
    match (&spec.start, &spec.resume_session) {
        (Some(ports::RunStart::Skill { .. }), None) => {
            ports::harness::native_start(spec, HarnessKind::ClaudeCode).map(|n| n.name.as_str())
        }
        _ => None,
    }
}

async fn prompt(
    input: &PromptInput,
    cwd: &std::path::Path,
    id: &str,
) -> Result<Value, HarnessError> {
    let mut content = vec![json!({"type":"text","text":input.text})];
    // More than 20 images triggers stricter dimension limits for the entire conversation.
    for part in input.attachments(20)? {
        let image = match part {
            PromptPart::Image(image) => image,
            PromptPart::Text(text) => {
                content.push(json!({"type":"text", "text":text}));
                continue;
            }
        };
        if !matches!(
            image.media_type.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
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
        file.take(20 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > 20 * 1024 * 1024 {
            return Err(HarnessError::Unsupported("image exceeds 20 MiB".into()));
        }
        content.push(json!({"type":"image","source":{"type":"base64","media_type":image.media_type,"data":base64::engine::general_purpose::STANDARD.encode(bytes)}}));
    }
    let value = json!({"type":"user","uuid":id,"message":{"role":"user","content":content},"parent_tool_use_id":null,"session_id":""});
    // The message travels as one frame. Refuse it here, before it reaches the
    // running agent, whose stream would otherwise end on the oversized write.
    if serde_json::to_vec(&value).map_or(true, |bytes| bytes.len() >= io::MAX_MESSAGE) {
        return Err(HarnessError::Unsupported(
            "The images in this message are too large to send together. Send fewer or smaller images.".into(),
        ));
    }
    Ok(value)
}

type Reply<T> = oneshot::Sender<Result<T, HarnessError>>;
/// How a message joins the run.
#[derive(Clone, Copy)]
enum Joins {
    /// While a turn is under way, or to be the next one.
    Turn(MessageDelivery),
    /// After the parent turn ended, while background work keeps the process.
    Resumed,
}
enum Normal {
    Send(
        MessageRef,
        Value,
        Joins,
        Option<ComputerTurn>,
        Reply<DeliveryState>,
    ),
}
enum Urgent {
    Interrupt(Reply<()>),
    Cancel(MessageRef, Reply<()>),
    Shutdown,
    Terminate(Reply<()>),
    StopChild(String, Reply<()>),
}
struct Control {
    computer_turn: watch::Receiver<Option<ComputerTurn>>,
    normal: mpsc::Sender<Normal>,
    urgent: mpsc::Sender<Urgent>,
    done: watch::Receiver<bool>,
    cwd: PathBuf,
    process_id: Option<u32>,
    restricted: bool,
    background: watch::Receiver<background::Snapshot>,
    admission: Arc<private::Admission>,
    container: Arc<containment::Container>,
}
impl Control {
    async fn send(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
        joins: Joins,
        expected: Option<ComputerTurn>,
    ) -> Result<DeliveryState, HarnessError> {
        // Resolve and validate image data outside the urgent-control actor.
        self.admission.check()?;
        let prepared = prompt(&input, &self.cwd, "pending").await?;
        self.deliver(message_ref, prepared, joins, expected).await
    }
    async fn deliver(
        &self,
        message_ref: MessageRef,
        prepared: Value,
        joins: Joins,
        expected: Option<ComputerTurn>,
    ) -> Result<DeliveryState, HarnessError> {
        self.admission.check()?;
        let (tx, rx) = oneshot::channel();
        self.normal
            .send(Normal::Send(message_ref, prepared, joins, expected, tx))
            .await
            .map_err(|_| HarnessError::NotActive)?;
        rx.await.map_err(|_| {
            HarnessError::Protocol("message delivery acknowledgement lost; outcome unknown".into())
        })?
    }
    async fn interrupt_agent(&self) -> Result<(), HarnessError> {
        let (tx, rx) = oneshot::channel();
        self.urgent
            .send(Urgent::Interrupt(tx))
            .await
            .map_err(|_| HarnessError::NotActive)?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| {
                HarnessError::Protocol("native interrupt acknowledgement timed out".into())
            })?
            .map_err(|_| HarnessError::NotActive)?
    }
}
#[async_trait]
impl RunControl for Control {
    fn process_id(&self) -> Option<u32> {
        self.process_id
    }
    fn containment(&self) -> Option<Containment> {
        Some(self.container.containment())
    }
    fn run_group(&self) -> Option<std::path::PathBuf> {
        self.container.group_dir().map(std::path::Path::to_path_buf)
    }
    fn child_stop_availability(&self, native_ref: &str) -> Availability {
        self.child_availability(native_ref)
    }
    async fn stop_child(
        &self,
        native_ref: &str,
    ) -> Result<ports::harness::ChildStopResult, HarnessError> {
        self.stop_native_child(native_ref).await
    }
    fn computer_turn(&self) -> Option<ComputerTurn> {
        *self.computer_turn.borrow()
    }
    async fn steer_computer(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
        expected: ComputerTurn,
    ) -> Result<DeliveryState, HarnessError> {
        if self.computer_turn() != Some(expected) {
            return Err(HarnessError::NotActive);
        }
        self.send(
            message_ref,
            input,
            Joins::Turn(MessageDelivery::Steer),
            Some(expected),
        )
        .await
    }
    async fn send_message(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
        delivery: MessageDelivery,
    ) -> Result<DeliveryState, HarnessError> {
        let expected = if self.restricted {
            self.computer_turn()
        } else {
            None
        };
        self.send(message_ref, input, Joins::Turn(delivery), expected)
            .await
    }
    fn can_resume_turn(&self) -> bool {
        // The computer specialist's turns each have their own exact limits.
        !self.restricted
    }
    async fn resume_turn(
        &self,
        message_ref: MessageRef,
        input: PromptInput,
    ) -> Result<DeliveryState, HarnessError> {
        if !self.can_resume_turn() {
            return Err(HarnessError::NotActive);
        }
        // Nothing has been written while the message is still being prepared.
        let prepared = prompt(&input, &self.cwd, "pending")
            .await
            .map_err(|error| HarnessError::Unsupported(error.to_string()))?;
        self.deliver(message_ref, prepared, Joins::Resumed, None)
            .await
    }
    async fn cancel_message(&self, message_ref: MessageRef) -> Result<(), HarnessError> {
        let (tx, rx) = oneshot::channel();
        self.urgent
            .send(Urgent::Cancel(message_ref, tx))
            .await
            .map_err(|_| HarnessError::MessageNotQueued)?;
        rx.await
            .map_err(|_| HarnessError::Protocol("Message withdrawal acknowledgement lost".into()))?
    }
    async fn interrupt(&self) -> Result<(), HarnessError> {
        let interrupted = self.interrupt_agent().await;
        if matches!(interrupted, Err(HarnessError::NotActive)) {
            // The agent has ended, so Stop reaches what it may have left
            // running: end that now rather than at the next try.
            self.container.retry_now();
        }
        interrupted
    }
    fn close_admission(&self) {
        self.admission.close();
    }
    async fn resolve_approval(&self, _: &str, _: &ApprovalDecision) -> Result<(), HarnessError> {
        Err(HarnessError::Unsupported(
            "Claude permissions are resolved through the bridge handler".into(),
        ))
    }
    async fn pause_for_private(&self) -> Result<(), HarnessError> {
        if !self.restricted {
            return Err(HarnessError::Unsupported(
                "Private pause requires the restricted computer specialist".into(),
            ));
        }
        self.admission.close();
        #[cfg(windows)]
        {
            return self.pause_windows().await;
        }
        #[cfg(not(windows))]
        {
            let tree = private::Tree::capture(self.process_id.ok_or(HarnessError::NotActive)?)?;
            // Interrupt closes admission and discards held follow-ups. Even a failed
            // interrupt is followed by shutdown; only independent exit evidence wins.
            let _ = self.interrupt().await;
            tokio::time::timeout(Duration::from_secs(8), self.shutdown())
                .await
                .map_err(|_| HarnessError::Protocol("Native session pause timed out".into()))??;
            tree.confirm()
        }
    }
    /// Join confirmed actor completion, including a natural exit racing Force stop.
    async fn terminate(&self) -> Result<(), HarnessError> {
        let mut done = self.done.clone();
        if !*done.borrow() {
            let (reply, ended) = oneshot::channel();
            if self.urgent.send(Urgent::Terminate(reply)).await.is_ok()
                && let Ok(result) = ended.await
            {
                result?;
            }
            // Admission or the reply can close as the actor exits naturally.
            // Only its completion signal confirms that it actually finished.
            while !*done.borrow() {
                done.changed().await.map_err(|_| HarnessError::NotActive)?;
            }
        }
        let ended = self.container.end().await;
        // Whatever this found, the run's own retries report it at once.
        self.container.retry_now();
        ended
    }
    async fn shutdown(&self) -> Result<(), HarnessError> {
        if *self.done.borrow() {
            return Ok(());
        }
        // The actor may close admission between the done check and this send.
        // In either case join its completion; shutdown is idempotent.
        let _ = self.urgent.send(Urgent::Shutdown).await;
        let mut done = self.done.clone();
        while !*done.borrow() {
            done.changed().await.map_err(|_| HarnessError::NotActive)?;
        }
        Ok(())
    }
}

struct Actor {
    computer_turn: watch::Sender<Option<ComputerTurn>>,
    computer: bool,
    sandbox: Option<Arc<dyn ports::sandbox::Sandbox>>,
    exact_model: Option<String>,
    child: Child,
    stdin: Option<ChildStdin>,
    frames: io::Frames<tokio::process::ChildStdout>,
    events: mpsc::Sender<HarnessEvent>,
    queue: VecDeque<(MessageRef, Value)>,
    pending: HashMap<String, Option<Reply<()>>>,
    busy: bool,
    sequence: u64,
    state: stream::StreamState,
    fork: Option<stream::ForkSession>,
    sent_messages: HashMap<String, MessageRef>,
    interrupted: bool,
    turn_exit: Option<RunExit>,
    background: background::Background,
    parent_ended: bool,
    admission: Arc<private::Admission>,
}

/// Hub shutdown stops recording run events before it asks each actor to close
/// stdin. If that receiver is already gone, dropping an event must not make the
/// actor fail and kill its process before it can handle Urgent::Shutdown.
fn send_event(
    events: &mpsc::Sender<HarnessEvent>,
    admission: &private::Admission,
    event: HarnessEvent,
) -> Result<(), HarnessError> {
    match events.try_send(event) {
        Ok(()) => Ok(()),
        Err(mpsc::error::TrySendError::Closed(_)) if admission.check().is_err() => Ok(()),
        Err(_) => Err(HarnessError::Protocol(
            "event receiver stalled or closed; run stopped".into(),
        )),
    }
}

impl Actor {
    async fn stop_background(&mut self, id: &str) -> Result<(), HarnessError> {
        self.background.request(id)?;
        let request_id = format!("stop-task-{}", self.sequence);
        self.sequence += 1;
        self.write(&json!({"type":"control_request","request_id":request_id,"request":{"subtype":"stop_task","task_id":id}})).await
    }

    fn emit(&self, event: HarnessEvent) -> Result<(), HarnessError> {
        if let HarnessEvent::SessionStarted { native_session, .. } = &event
            && let Some(sandbox) = &self.sandbox
        {
            sandbox.session_started(native_session)?;
        }
        send_event(&self.events, &self.admission, event)
    }
    /// Stop withdraws every held follow-up; none is written after it.
    fn withdraw_queue(&mut self) -> Result<(), HarnessError> {
        for (message_ref, _) in std::mem::take(&mut self.queue) {
            self.sent_messages.retain(|_, id| *id != message_ref);
            self.emit(HarnessEvent::MessageDelivery {
                message_ref,
                state: DeliveryState::Cancelled,
            })?;
        }
        Ok(())
    }
    /// Messages written to Claude Code that it has not yet echoed as read.
    fn unread(&self) -> Vec<String> {
        self.sent_messages
            .iter()
            .filter(|(_, message_ref)| !self.queue.iter().any(|(held, _)| held == *message_ref))
            .map(|(id, _)| id.clone())
            .collect()
    }
    /// Claude Code never confirmed reading these written messages: they are
    /// neither claimed as read nor reported withdrawn. Returns them.
    fn unconfirmed(&mut self, ids: Vec<String>) -> Result<Vec<(String, MessageRef)>, HarnessError> {
        let mut given_up = Vec::new();
        for id in ids {
            if let Some(message_ref) = self.sent_messages.remove(&id) {
                self.emit(HarnessEvent::MessageDelivery {
                    message_ref,
                    state: DeliveryState::Unknown,
                })?;
                given_up.push((id, message_ref));
            }
        }
        Ok(given_up)
    }
    /// Gives up on every written message not yet read, keeping each for a
    /// late echo, which still confirms it.
    fn give_up_unread(
        &mut self,
        late: &mut HashMap<String, MessageRef>,
    ) -> Result<(), HarnessError> {
        let unread = self.unread();
        late.extend(self.unconfirmed(unread)?);
        Ok(())
    }
    /// Ends a wait for a turn Claude Code has not begun: the finished turn's
    /// exit stands, and the messages it would have read are not claimed as
    /// read. Nothing to do once that turn has begun or when not waiting.
    fn end_carry(
        &mut self,
        waiting: &mut bool,
        carried: &mut Vec<String>,
        carried_exit: &mut Option<RunExit>,
        late: &mut HashMap<String, MessageRef>,
    ) -> Result<(), HarnessError> {
        if !std::mem::take(waiting) {
            return Ok(());
        }
        carried.clear();
        self.give_up_unread(late)?;
        self.busy = false;
        self.turn_exit = carried_exit.take();
        Ok(())
    }
    /// Whether Claude Code is about to start a turn by itself, to answer
    /// background work that finished. After Stop none is waited for.
    fn owes_turn(&self) -> bool {
        self.background.owes_answer() && self.admission.check().is_ok()
    }
    /// After a finished turn: the next held follow-up, else waiting on
    /// background work or the turn that answers it, else closing the agent's
    /// input. An `empty` turn said nothing: only its successor's end counts.
    async fn after_turn(
        &mut self,
        shutting: bool,
        exited: bool,
        empty: bool,
    ) -> Result<AfterTurn, HarnessError> {
        // After Stop closes admission, a held message is withdrawn, never written.
        if self.admission.check().is_err() {
            self.withdraw_queue()?;
        }
        if shutting {
            return Ok(AfterTurn::Nothing);
        }
        if !exited && let Some((message_ref, input)) = self.queue.pop_front() {
            self.turn_exit = None;
            self.write_message(message_ref, &input).await?;
            self.busy = true;
            self.interrupted = false;
            return Ok(AfterTurn::Wrote);
        }
        let live = !self.background.live().is_empty();
        if live || (!exited && self.owes_turn()) {
            self.parent_ended = true;
            if live || !empty {
                self.emit(HarnessEvent::ParentEnded {
                    exit: self.turn_exit.clone().ok_or(HarnessError::NotActive)?,
                })?;
            }
            return Ok(AfterTurn::Nothing);
        }
        self.stdin.take();
        Ok(AfterTurn::Closed)
    }
    async fn write(&mut self, value: &Value) -> Result<(), HarnessError> {
        io::write(self.stdin.as_mut().ok_or(HarnessError::NotActive)?, value).await
    }
    async fn write_message(
        &mut self,
        message_ref: MessageRef,
        value: &Value,
    ) -> Result<(), HarnessError> {
        self.admission.check()?;
        let result = self.write(value).await;
        self.emit(HarnessEvent::MessageDelivery {
            message_ref,
            // A failed/partial write does not prove that the message stayed queued.
            state: if result.is_ok() {
                DeliveryState::HostAccepted
            } else {
                DeliveryState::Unknown
            },
        })?;
        result
    }
    async fn interrupt(&mut self, reply: Option<Reply<()>>) -> Result<(), HarnessError> {
        if self.pending.len() >= 128 {
            return Err(HarnessError::Protocol(
                "too many pending native interrupts".into(),
            ));
        }
        let id = format!("interrupt-{}", self.sequence);
        self.sequence += 1;
        self.write(
            &json!({"type":"control_request","request_id":id,"request":{"subtype":"interrupt"}}),
        )
        .await?;
        self.interrupted = true;
        self.pending.insert(id, reply);
        Ok(())
    }
    async fn close_messages(normal: &mut mpsc::Receiver<Normal>) {
        normal.close();
        while let Some(Normal::Send(_, _, _, _, reply)) = normal.recv().await {
            let _ = reply.send(Err(HarnessError::NotActive));
        }
    }
    async fn run(
        &mut self,
        initial: Value,
        mut normal: mpsc::Receiver<Normal>,
        mut urgent: mpsc::Receiver<Urgent>,
    ) -> Result<RunExit, HarnessError> {
        if let Err(error) = self.admission.check() {
            // Stop was accepted before the prompt reached the agent.
            self.turn_exit = Some(RunExit::Interrupted);
            return Err(error);
        }
        let mut verification = self.exact_model.as_deref().map(model::Verification::new);
        let mut initial = Some(initial);
        if let Some(check) = &verification {
            self.write(&check.first()).await?;
        } else {
            self.write(&initial.take().ok_or_else(model::unverified)?)
                .await?;
        }
        let model_deadline = tokio::time::sleep(model::CHECK_TIMEOUT);
        tokio::pin!(model_deadline);
        let mut status: Option<ExitStatus> = None;
        let mut leader = io::Leader::new(&self.child)?;
        let mut eof = false;
        let mut shutting = false;
        let mut stopping = false;
        let stop_deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(stop_deadline);
        let deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(deadline);
        let mut computer_steers = HashSet::new();
        // A steer written after the turn's last step is not read in that
        // turn: Claude Code answers it in a turn of its own, started by
        // itself. Until it is read the run stays open for it, ahead of any
        // held follow-up, and for at most CARRY_WAIT before that turn shows.
        let mut carried: Vec<String> = Vec::new();
        let mut carried_exit: Option<RunExit> = None;
        let mut carry_waiting = false;
        // Given up on after the wait; a late echo still confirms the read.
        let mut late: HashMap<String, MessageRef> = HashMap::new();
        let carry_deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(carry_deadline);
        // After the parent turn ended, Claude Code answers background work
        // that finishes in a turn it starts by itself. That turn runs to its
        // result, whether or not background work is left; only Stop, shutdown
        // or the process ending cuts it short. It then ends like the parent
        // turn: background work it left is waited for in the same way.
        let mut own_turn = false;
        // The last background work finished, and its turn has not begun. The
        // input stays open for that turn, for at most OWN_TURN_WAIT.
        let mut awaiting_turn = false;
        let own_turn_deadline = tokio::time::sleep(Duration::from_secs(86400));
        tokio::pin!(own_turn_deadline);
        // The input was closed because nothing was left to do, not by Stop
        // or shutdown: a turn Claude Code starts by itself still runs.
        let mut let_go = false;
        // The message that reopened the run after its parent turn ended, until
        // the turn that has it ends, and whether Claude Code has read it. Once
        // read, the turn under way answers it, also one Claude Code began for
        // background work.
        let mut resumed: Option<String> = None;
        let mut resumed_read = false;
        loop {
            if eof && status.is_some() {
                break;
            }
            // Closing admission and rejecting its buffered requests is atomic with
            // the boundary decision: no late message can be acknowledged then lost.
            if shutting || status.is_some() || eof {
                Self::close_messages(&mut normal).await;
            }
            let idle =
                self.parent_ended && !own_turn && !shutting && self.background.live().is_empty();
            if idle && status.is_none() && !eof && self.owes_turn() {
                if !awaiting_turn {
                    awaiting_turn = true;
                    own_turn_deadline
                        .as_mut()
                        .reset(tokio::time::Instant::now() + OWN_TURN_WAIT);
                }
            } else {
                awaiting_turn = false;
                if idle {
                    // Nothing is left to do or to answer: the agent is let go.
                    shutting = true;
                    let_go = true;
                    self.stdin.take();
                    deadline
                        .as_mut()
                        .reset(tokio::time::Instant::now() + SHUTDOWN_GRACE);
                }
            }
            tokio::select! {
                biased;
                _ = &mut model_deadline, if initial.is_some() && !stopping && !shutting => {
                    return Err(model::unverified());
                },
                _ = &mut stop_deadline, if stopping => {
                    self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                    io::kill(&mut self.child);
                    return Ok(self.turn_exit.clone().unwrap_or(RunExit::Interrupted));
                },
                _ = &mut deadline, if (shutting && !own_turn) || status.is_some() || eof => {
                    self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                    io::kill(&mut self.child);
                    return Ok(self.turn_exit.clone().unwrap_or_else(|| if stopping {
                        // Interrupted means execution was stopped, not that earlier effects were undone.
                        RunExit::Interrupted
                    } else {
                        RunExit::Unknown { reason:"native process did not report a turn result before shutdown".into() }
                    }));
                },
                _ = &mut carry_deadline, if carry_waiting && !shutting && !stopping && status.is_none() && !eof => {
                    // The turn for the carried message never showed: it is not
                    // claimed as read, and the finished turn ends as usual.
                    self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                    match self.after_turn(false, false, false).await? {
                        AfterTurn::Wrote => stopping = false,
                        AfterTurn::Closed => { shutting = true; let_go = true; deadline.as_mut().reset(tokio::time::Instant::now() + SHUTDOWN_GRACE); },
                        AfterTurn::Nothing => {},
                    }
                },
                _ = &mut own_turn_deadline, if awaiting_turn => {
                    // The turn never showed: the run is let go without it.
                    self.background.forget_unanswered();
                },
                // A turn Claude Code started by itself after its input closed
                // can still be stopped.
                message = urgent.recv(), if !shutting || own_turn => match message {
                    Some(Urgent::Interrupt(reply)) => {
                        normal.close();
                        self.withdraw_queue()?;
                        while let Ok(Normal::Send(_, _, _, _, reply)) = normal.try_recv() {
                            let _ = reply.send(Err(HarnessError::NotActive));
                        }
                        if initial.is_some() {
                            // Nothing has reached inference; do not wait for a
                            // native turn/interrupt acknowledgement that cannot exist.
                            match io::kill_owned(&mut self.child, &mut leader).await {
                                Ok(()) => { let _ = reply.send(Ok(())); return Ok(RunExit::Interrupted); },
                                Err(error) => { let _ = reply.send(Err(error)); continue; },
                            }
                        }
                        if carried.iter().any(|id| self.sent_messages.contains_key(id)) {
                            // Between turns Claude Code would still start one on the
                            // carried message after an interrupt; only ending it keeps
                            // Stop's promise that nothing more runs.
                            match io::kill_owned(&mut self.child, &mut leader).await {
                                Ok(()) => {
                                    let unread = self.unread();
                                    self.unconfirmed(unread)?;
                                    let _ = reply.send(Ok(()));
                                    return Ok(RunExit::Interrupted);
                                },
                                Err(error) => { let _ = reply.send(Err(error)); continue; },
                            }
                        }
                        if status.is_some() {
                            // The process has already ended, so nothing more runs.
                            // What it wrote first is still read: a turn it had
                            // finished keeps its result.
                            stopping = true;
                            let _ = reply.send(Ok(()));
                            continue;
                        }
                        if !stopping {
                            stopping = true;
                            self.interrupted = true;
                            stop_deadline.as_mut().reset(tokio::time::Instant::now() + STOP_TIMEOUT);
                        }
                        // Nothing that finished is answered after Stop.
                        self.background.forget_unanswered();
                        if self.parent_ended && !own_turn {
                            let _ = reply.send(Ok(()));
                            stopping = false;
                        } else if own_turn && self.stdin.is_none() {
                            // A turn Claude Code started by itself after its input
                            // closed can't be interrupted there; ending the process
                            // is what keeps Stop's promise that nothing more runs.
                            match io::kill_owned(&mut self.child, &mut leader).await {
                                Ok(()) => {
                                    self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                                    let _ = reply.send(Ok(()));
                                    return Ok(self.turn_exit.clone().unwrap_or(RunExit::Interrupted));
                                },
                                Err(error) => { let _ = reply.send(Err(error)); continue; },
                            }
                        } else {
                            self.interrupt(Some(reply)).await?;
                        }
                        for id in self.background.live() { self.stop_background(&id).await?; }
                    },
                    Some(Urgent::Cancel(message_ref, reply)) => {
                        if let Some(index) = self.queue.iter().position(|(id, _)| *id == message_ref) {
                            self.queue.remove(index);
                            self.sent_messages.retain(|_, id| *id != message_ref);
                            self.emit(HarnessEvent::MessageDelivery { message_ref, state: DeliveryState::Cancelled })?;
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err(HarnessError::MessageNotQueued));
                        }
                    },
                    Some(Urgent::StopChild(id, reply)) => {
                        let result = self.stop_background(&id).await;
                        let _ = reply.send(result);
                    },
                    Some(Urgent::Terminate(reply)) => {
                        normal.close();
                        while let Ok(Normal::Send(_, _, _, _, reply)) = normal.try_recv() {
                            let _ = reply.send(Err(HarnessError::NotActive));
                        }
                        self.withdraw_queue()?;
                        // Only a confirmed kill ends the run; otherwise it stays open to try again.
                        match io::kill_owned(&mut self.child, &mut leader).await {
                            Ok(()) => {
                                self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                                let _ = reply.send(Ok(()));
                                return Ok(RunExit::Interrupted);
                            },
                            Err(error) => { let _ = reply.send(Err(error)); },
                        }
                    },
                    Some(Urgent::Shutdown) | None => {
                        // A held follow-up is never written now; it is not one Claude Code may read.
                        let held: Vec<MessageRef> = self.queue.drain(..).map(|(id, _)| id).collect();
                        self.sent_messages.retain(|_, id| !held.contains(id));
                        // The finished reply stands, ahead of a turn that has not begun.
                        self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?;
                        // Shutdown waits for no turn, one Claude Code started by itself included.
                        own_turn = false; let_go = false;
                        shutting=true; self.stdin.take(); deadline.as_mut().reset(tokio::time::Instant::now()+SHUTDOWN_GRACE);
                    }
                },
                // A turn Claude Code started by itself may have outlasted the grace
                // its closed input began: what it wrote before ending is read too.
                result = leader.exited(&mut self.child), if status.is_none() => { status=Some(result?); self.stdin.take(); self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?; if (!shutting || own_turn) && !eof { deadline.as_mut().reset(tokio::time::Instant::now()+SHUTDOWN_GRACE); } },
                frame = self.frames.next(), if !eof => match frame? {
                    None => { eof=true; self.end_carry(&mut carry_waiting, &mut carried, &mut carried_exit, &mut late)?; if (!shutting || own_turn) && status.is_none() { deadline.as_mut().reset(tokio::time::Instant::now()+SHUTDOWN_GRACE); } },
                    Some(bytes) => {
                        let value:Value = match serde_json::from_slice(&bytes) { Ok(v)=>v, Err(_)=> { self.emit(HarnessEvent::Warning { text:"invalid stream-json line ignored".into() })?; continue; } };
                        if let Some(fork) = &mut self.fork
                            && let Err(error) = fork.observe(&value) {
                            // A prior turn's success cannot excuse losing the fork identity.
                            self.turn_exit = None;
                            return Err(error);
                        }
                        if value["type"] == "control_response" {
                            if initial.is_some() && !stopping && !shutting
                                && let Some(check) = &mut verification
                                && check.matches(&value) {
                                    if let Some(next) = check.accept(&value)? {
                                        self.write(&next).await?;
                                    } else {
                                        self.admission.check()?;
                                        self.write(&initial.take().ok_or_else(model::unverified)?).await?;
                                    }
                                    continue;
                            }
                            if let Some(id) = value["response"]["request_id"].as_str()
                                && let Some(reply) = self.pending.remove(id) {
                                    let success = value["response"]["subtype"] == "success";
                                    if let Some(reply) = reply { let _ = reply.send(if success { Ok(()) } else { Err(HarnessError::Protocol("native interrupt rejected".into())) }); }
                                }
                        } else if value["type"] == "control_request" {
                            // Unsupported host callbacks must fail, never silently approve.
                            if !shutting {
                                self.write(&json!({"type":"control_response","response":{"subtype":"error","request_id":value["request_id"],"error":"unsupported companion control callback"}})).await?;
                            } else if std::mem::take(&mut own_turn) {
                                // Its input is closed, so the turn it started by itself
                                // would wait for an answer forever: it ends instead.
                                deadline.as_mut().reset(tokio::time::Instant::now() + SHUTDOWN_GRACE);
                            }
                            if !self.state.expected_plan_callback(&value) {
                                self.emit(HarnessEvent::Warning { text:"The agent asked for something this app can't answer yet · refused".into() })?;
                            }
                        } else {
                            model::check_event(self.exact_model.as_deref(), &value)?;
                            // Resumed, Claude Code first reports background work the last
                            // process lost, in a turn of its own. That turn's result is not
                            // the reply to the message still in flight.
                            let notice = self.busy && !own_turn && !resumed_read && value["type"] == "result" && value["origin"]["kind"] == "task-notification";
                            let completed = !notice && value["type"] == "result" && value["parent_tool_use_id"].as_str().is_none_or(str::is_empty);
                            // Busy also includes startup and the gap before Claude
                            // reads a follow-up. Publish the observed main turn before
                            // emitting its start, delivery or completion events.
                            if completed {
                                self.computer_turn.send_replace(None);
                            } else if (self.computer || self.exact_model.is_some()) && starts_turn(&value) && self.computer_turn.borrow().is_none() {
                                self.computer_turn.send_replace(Some(ComputerTurn::fresh()));
                            }
                            // The uuid is this adapter's own, fresh for each message, so it
                            // alone identifies the echo, whatever shape its content takes.
                            if value["type"] == "user"
                                && let Some(message_ref) = value["uuid"].as_str().and_then(|id| self.sent_messages.remove(id).or_else(|| late.remove(id))) {
                                computer_steers.remove(&message_ref);
                                resumed_read |= value["uuid"].as_str() == resumed.as_deref();
                                self.emit(HarnessEvent::MessageDelivery { message_ref, state:DeliveryState::NativeDelivered })?;
                                carried.retain(|id| self.sent_messages.contains_key(id));
                            }
                            // The carried message's turn has begun; it ends like any other.
                            if carry_waiting && !completed && starts_turn(&value) { carry_waiting = false; }
                            if self.parent_ended && !own_turn && !completed && status.is_none() && starts_turn(&value) {
                                if self.admission.check().is_err() {
                                    // After Stop nothing more runs: a turn Claude Code
                                    // starts by itself now ends with its process.
                                    shutting = true; let_go = false;
                                    self.stdin.take();
                                    deadline.as_mut().reset(tokio::time::Instant::now());
                                } else if !shutting || let_go {
                                    // Its own turn, answering background work that
                                    // finished: it ends with its own result.
                                    own_turn = true;
                                    self.background.answer_one();
                                    self.interrupted = false;
                                    self.turn_exit = None;
                                    self.emit(HarnessEvent::LateTurnStarted)?;
                                }
                            }
                            // Its own turn too, taken before the reply still in flight.
                            if notice { self.background.answer_one(); }
                            let background_events = self.background.observe(&value)?;
                            self.background.publish();
                            for event in background_events { self.emit(event)?; }
                            if stopping && value["subtype"] == "background_tasks_changed" {
                                for id in self.background.unrequested() { self.stop_background(&id).await?; }
                            }
                            self.state.interrupted = self.interrupted;
                            if !notice { for event in self.state.parse(&value) { self.emit(event)?; } }
                            if completed {
                                for event in self.state.end_turn_helpers(self.interrupted) { self.emit(event)?; }
                                let stopped = stopping || self.admission.check().is_err();
                                self.busy = false;
                                stopping = false;
                                self.turn_exit = Some(stream::result_exit(&value, self.interrupted));
                                carry_waiting = false;
                                carried_exit = None;
                                let was_own = std::mem::take(&mut own_turn);
                                let answered = std::mem::take(&mut resumed_read);
                                let empty = was_own && !answered && value["num_turns"] == 0;
                                resumed = resumed.filter(|id| self.sent_messages.contains_key(id));
                                if was_own && shutting {
                                    // Its input is already closed: the process is let go now.
                                    deadline.as_mut().reset(tokio::time::Instant::now() + SHUTDOWN_GRACE);
                                }
                                if !computer_steers.is_empty() {
                                    // Stream input has no turn id or retraction. An unread
                                    // correction could run next even after EOF, ahead of any
                                    // held message. End this process without waiting for that
                                    // turn. We can't know if Claude already read the words.
                                    self.admission.close();
                                    io::kill(&mut self.child);
                                    self.withdraw_queue()?;
                                    self.unconfirmed(self.unread())?;
                                    Self::close_messages(&mut normal).await;
                                    return self.turn_exit.clone().ok_or(HarnessError::NotActive);
                                }
                                // A steer that missed this turn's last step: Claude Code
                                // reads it next, in a turn it starts by itself.
                                carried = self.unread();
                                if carried.is_empty() || shutting || status.is_some() {
                                    // Ending now, there is no turn left to read them in.
                                    if !carried.is_empty() { self.give_up_unread(&mut late)?; }
                                    carried.clear();
                                    match self.after_turn(shutting, status.is_some(), empty).await? {
                                        AfterTurn::Wrote => stopping = false,
                                        AfterTurn::Closed => { shutting = true; let_go = true; deadline.as_mut().reset(tokio::time::Instant::now() + SHUTDOWN_GRACE); },
                                        AfterTurn::Nothing => {},
                                    }
                                } else if stopped {
                                    // After Stop nothing more runs. Closing input alone would
                                    // let Claude Code start that turn, so the process ends now;
                                    // the message was written and is never reported withdrawn.
                                    self.withdraw_queue()?;
                                    self.unconfirmed(std::mem::take(&mut carried))?;
                                    shutting = true;
                                    self.stdin.take();
                                    deadline.as_mut().reset(tokio::time::Instant::now());
                                } else {
                                    // Held follow-ups stay queued for the turn end after it.
                                    carried_exit = self.turn_exit.take();
                                    self.busy = true;
                                    self.interrupted = false;
                                    carry_waiting = true;
                                    carry_deadline.as_mut().reset(tokio::time::Instant::now() + CARRY_WAIT);
                                }
                            }
                        }
                    }
                },
                Some(Normal::Send(message_ref, input, joins, expected, reply)) = normal.recv(), if initial.is_none() && self.fork.as_ref().is_none_or(stream::ForkSession::confirmed) && !shutting && status.is_none() => {
                    if let Err(error) = self.admission.check() { let _ = reply.send(Err(error)); continue; }
                    let delivery = match joins {
                        Joins::Turn(delivery) if !self.parent_ended => delivery,
                        Joins::Resumed if self.parent_ended && self.stdin.is_some() && self.sent_messages.len() < 128 => {
                            let mut value = input;
                            let message_id = uuid::Uuid::new_v4().to_string();
                            value["uuid"] = json!(message_id.clone());
                            self.sent_messages.insert(message_id.clone(), message_ref);
                            resumed = Some(message_id);
                            resumed_read = false;
                            // A turn Claude Code is in by itself goes on, and either
                            // reads the message or is followed by the turn that does.
                            self.parent_ended = false;
                            self.busy = true;
                            self.interrupted = false;
                            self.turn_exit = None;
                            self.emit(HarnessEvent::TurnResumed { message_ref })?;
                            self.write_message(message_ref, &value).await?;
                            let _ = reply.send(Ok(DeliveryState::HostAccepted));
                            continue;
                        }
                        // Nothing is written: the caller keeps the message.
                        _ => { let _ = reply.send(Err(HarnessError::NotActive)); continue; }
                    };
                    let correction = (self.computer || expected.is_some()) && delivery == MessageDelivery::Steer;
                    if correction && (!self.busy || self.interrupted || expected.is_none() || expected != *self.computer_turn.borrow()) {
                        let _ = reply.send(Err(HarnessError::NotActive));
                        continue;
                    }
                    if self.sent_messages.len() >= 128 { let _ = reply.send(Err(HarnessError::Protocol("too many unacknowledged user messages".into()))); continue; }
                    if self.busy && delivery != MessageDelivery::Steer && self.queue.len() >= 32 { let _ = reply.send(Err(HarnessError::Protocol("follow-up queue is full".into()))); continue; }
                    let mut value = input;
                    let message_id = uuid::Uuid::new_v4().to_string();
                    value["uuid"] = json!(message_id.clone());
                    self.sent_messages.insert(message_id, message_ref);
                    if self.busy && delivery != MessageDelivery::Steer {
                        if delivery == MessageDelivery::InterruptAndSend { self.interrupt(None).await?; self.queue.push_front((message_ref, value)); } else { self.queue.push_back((message_ref, value)); }
                        let _ = reply.send(Ok(DeliveryState::QueuedForBoundary));
                    } else {
                        self.turn_exit = None;
                        self.write_message(message_ref, &value).await?; self.busy=true; self.interrupted=false;
                        if correction { computer_steers.insert(message_ref); }
                        let _ = reply.send(Ok(DeliveryState::HostAccepted));
                    }
                }
            }
        }
        if initial.is_some() && !stopping && !shutting {
            return Err(model::unverified());
        }
        self.end_carry(
            &mut carry_waiting,
            &mut carried,
            &mut carried_exit,
            &mut late,
        )?;
        let status = status
            .ok_or_else(|| HarnessError::Protocol("native exit status unavailable".into()))?;
        Ok(self.turn_exit.clone().unwrap_or_else(|| {
            if stopping {
                RunExit::Interrupted
            } else if !status.success() {
                RunExit::Failed {
                    reason: format!("Claude Code exited with {status}"),
                }
            } else {
                RunExit::Unknown {
                    reason: "native process exited without a completed turn".into(),
                }
            }
        }))
    }
}

#[cfg(all(test, not(windows)))]
mod tests;
#[cfg(all(test, windows))]
use windows::tests;

#[cfg(test)]
mod send_event_tests {
    use super::*;

    fn warning() -> HarnessEvent {
        HarnessEvent::Warning {
            text: "fixture".into(),
        }
    }

    #[test]
    fn a_closed_receiver_is_ignored_only_after_admission_closes() {
        let (events, receiver) = mpsc::channel(1);
        drop(receiver);
        let admission = private::Admission::default();

        assert!(send_event(&events, &admission, warning()).is_err());
        admission.close();
        assert!(send_event(&events, &admission, warning()).is_ok());

        let (events, _receiver) = mpsc::channel(1);
        events.try_send(warning()).unwrap();
        assert!(send_event(&events, &admission, warning()).is_err());
    }
}
