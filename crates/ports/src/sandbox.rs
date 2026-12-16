// SPDX-License-Identifier: Apache-2.0
//! Holding a conversation's agent to the folders and internet the person let
//! it reach, by the computer rather than by asking the agent. The reach can
//! change while the agent works: what it gains it can use at once, and what
//! it loses it loses at once, or the turn is stopped.
use crate::harness::{Disabled, HarnessError, RunEnv};
use async_trait::async_trait;
use protocol::capability::{Availability, HarnessKind};
use std::ffi::OsString;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a run's agent may reach, in folders on the computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    /// Folders it may read and not change.
    pub read: Vec<PathBuf>,
    /// Folders it may change, and run what is in them.
    pub write: Vec<PathBuf>,
    /// Everything on the computer may be read.
    pub whole_read: bool,
    /// Everything on the computer may be changed.
    pub whole_write: bool,
    /// Any internet host, rather than its provider's alone.
    pub internet: bool,
    /// With the internet, the person's own networks too, such as their
    /// tailnet: private addresses other than this computer's loopback.
    pub local_network: bool,
}

impl Reach {
    /// Nothing is held back, so there is nothing to hold the agent in.
    pub fn unrestricted(&self) -> bool {
        self.whole_read && self.whole_write && self.internet
    }

    /// Whether the agent may change anything.
    pub fn writes(&self) -> bool {
        self.whole_write || !self.write.is_empty()
    }
}

/// Called with what the agent was kept from.
pub type OnBlocked = Arc<dyn Fn(Blocked) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// An internet host while the internet is off.
    Host(String),
    /// A host on the person's own network, such as their tailnet, while
    /// only the internet is on.
    Local(String),
}

/// The provider whose model endpoints a relay serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayProvider {
    Anthropic,
    OpenAi,
}

/// Limits apply to admitted requests and observed provider usage. A deadline
/// also ends requests already in flight.
#[derive(Debug, Clone)]
pub struct RelayBudget {
    pub max_requests: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub deadline: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, Default)]
pub struct RelayPolicy {
    pub allowed_models: Option<Vec<String>>,
    /// Checks max_tokens (Anthropic) or max_output_tokens (OpenAI).
    pub max_output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySignal {
    HijackAttempt,
    BudgetSpent,
}
pub type OnRelaySignal = Arc<dyn Fn(RelaySignal) + Send + Sync>;
/// Return true to refuse a reassembled request body before forwarding it.
pub type InspectRelayBody = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct RelaySpec {
    pub provider: RelayProvider,
    /// Read only by the host relay. Never mounted in the sandbox.
    pub key_file: PathBuf,
    pub budget: RelayBudget,
    pub policy: RelayPolicy,
    pub log: PathBuf,
    pub on_signal: Option<OnRelaySignal>,
    pub inspect: Option<InspectRelayBody>,
    /// Explicit loopback fake provider for containment tests. Never set by user config.
    pub test_upstream: Option<SocketAddr>,
}
impl std::fmt::Debug for RelaySpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelaySpec")
            .field("provider", &self.provider)
            .field("budget", &self.budget)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelayTotals {
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// The only network service reachable from a relay sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayEndpoint {
    pub provider: RelayProvider,
    pub port: u16,
}
impl RelayEndpoint {
    pub fn base_url(self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// One run's sandbox, made before the run starts.
#[derive(Clone)]
pub struct SandboxSpec {
    /// No proxy, relay or outbound socket is mounted, including provider access.
    pub offline: bool,
    pub reach: Reach,
    pub harness: HarnessKind,
    /// Where the run starts, which it may always read.
    pub cwd: PathBuf,
    /// The conversation's own folder in Øphio's data, kept across its
    /// turns: its agent's history, apart from every other conversation's.
    pub state: PathBuf,
    /// Folders and files the run needs whatever its reach, writable: the
    /// task's scratch folder and the tool bridge's socket.
    pub always: Vec<PathBuf>,
    /// Programs the agent starts besides its own, such as the tool
    /// bridge's, which it may run wherever they are installed.
    pub programs: Vec<PathBuf>,
    /// Candidate folders which may be granted during this run. Nested changes
    /// may require restarting the run.
    pub candidates: Vec<PathBuf>,
    /// Host application data that must be masked, even for whole-computer reads.
    pub private: Vec<PathBuf>,
    /// Files and folders the run's accounts name, such as a command-line
    /// tool's sign-in folder, which it may read wherever they are, even
    /// inside `private`.
    pub given: Vec<PathBuf>,
    pub on_blocked: Option<OnBlocked>,
    /// Model-only egress with no provider credential inside the sandbox.
    pub relay: Option<RelaySpec>,
}

impl std::fmt::Debug for SandboxSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxSpec")
            .field("reach", &self.reach)
            .field("harness", &self.harness)
            .field("cwd", &self.cwd)
            .field("state", &self.state)
            .field("always", &self.always)
            .field("programs", &self.programs)
            .field("given", &self.given)
            .finish_non_exhaustive()
    }
}

/// The command that runs an agent inside its sandbox: `program`, then
/// `args`, then the agent's own program and arguments.
#[derive(Clone)]
pub struct Wrapped {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Applied after inherited/account values. Harnesses may then force relay
    /// endpoints and safety switches, preserving only the wrapped local key.
    pub env: Vec<(String, String)>,
    /// Clear the inherited environment and account overrides before applying env.
    pub clear_env: bool,
    /// At least one user skill was selected and placed in the private settings
    /// folder. This is launch evidence, not permission to run outside the sandbox.
    pub shared_skills: bool,
}
impl std::fmt::Debug for Wrapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The wrapped environment can hold a run-local relay capability. Keep
        // names useful for diagnostics without exposing any environment value.
        let names: Vec<&str> = self.env.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("Wrapped")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &names)
            .field("clear_env", &self.clear_env)
            .field("shared_skills", &self.shared_skills)
            .finish()
    }
}

/// What the harness gives [`Sandbox::wrap`].
#[derive(Debug, Clone, Copy)]
pub struct WrapRequest<'a> {
    /// The agent's own program.
    pub program: &'a Path,
    /// Files the harness made for the run, such as its tool configuration
    /// and images, which the agent reads.
    pub visible: &'a [PathBuf],
    /// The run's environment from the computer's accounts, which can name
    /// the agent's own folder.
    pub env: &'a RunEnv,
    /// The native session the run resumes.
    pub resume: Option<&'a str>,
    /// What the run is told to leave out. None of the person's own
    /// instructions or skills given to a sandboxed run is one of these, holds
    /// one or leads to one: the agent finds what is given in the sandbox's
    /// copy of its settings folder, where a disabled file's path wouldn't
    /// match.
    pub disabled: &'a Disabled,
}

/// Whether a change of reach reached the running agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The agent works with the new reach from now on.
    Applied,
    /// The agent can't be moved to it while it runs; stop the turn, and the
    /// next one starts with it. Says why.
    NeedsRestart(String),
}

#[async_trait]
pub trait Sandboxes: Send + Sync + std::fmt::Debug {
    /// Whether this computer can hold agents in, and if not, what the
    /// person can do about it.
    fn availability(&self) -> Availability;
    fn create(&self, spec: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError>;
    /// Managed helpers require an immutable, fresh project-only sandbox.
    fn helper_availability(&self, _harness: HarnessKind) -> Availability {
        Availability::Unsupported {
            reason: "This computer cannot isolate read-only helpers.".into(),
        }
    }
    fn create_helper(&self, _spec: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError> {
        Err(HarnessError::Unsupported(
            "This computer cannot isolate read-only helpers.".into(),
        ))
    }
    /// Removes what runs that ended without cleaning up, as when the
    /// computer's companion stopped mid-run, left in their sandboxes' state
    /// folders under `states` (each a [`SandboxSpec::state`]) that must not
    /// outlast a run, such as a copy of a sign-in. Called once as the
    /// companion starts, before any run.
    fn sweep(&self, _states: &Path) {}
    /// Settles what a run left in one state folder, `state` (a
    /// [`SandboxSpec::state`]), before the folder is removed: a renewed
    /// sign-in goes back, and copies that must not outlast a run go. An error
    /// is a renewal that couldn't go back yet: the folder must be kept, so a
    /// later try finds it.
    fn settle(&self, _state: &Path) -> std::io::Result<()> {
        Ok(())
    }
}

#[async_trait]
pub trait Sandbox: Send + Sync + std::fmt::Debug {
    fn is_managed_helper(&self) -> bool {
        false
    }
    fn managed_helper_writes(&self) -> bool {
        false
    }
    /// Open the one native sign-in file this helper sees so the companion can
    /// redact its response. Never available for an ordinary sandbox.
    fn helper_login_file(&self) -> Option<std::fs::File> {
        None
    }
    /// The helper's own copy of its sign-in as the run left it, when it was
    /// given a copy rather than the person's file, so a renewal saved there
    /// is redacted too. `Ok(None)` when there is none. An error is a copy
    /// that couldn't be read safely: the answer must not be sent.
    fn helper_renewed_login(&self) -> std::io::Result<Option<std::fs::File>> {
        Ok(None)
    }
    /// Every other sign-in the helper's copy held while it ran, as one file
    /// each, such as one handed to it mid-run when another run renewed the
    /// person's: its answer is cleared of these too. An error is one that
    /// couldn't be kept safely: the answer must not be sent.
    fn helper_held_logins(&self) -> std::io::Result<Vec<std::fs::File>> {
        Ok(Vec::new())
    }
    fn relay(&self) -> Option<RelayEndpoint> {
        None
    }
    fn relay_totals(&self) -> Option<RelayTotals> {
        None
    }
    /// A name only this sandbox's profile lets a program look up, by which
    /// the system tells, for any process, whether this sandbox holds it, so
    /// the run's container can end every one, even one that started a
    /// session of its own. `None` where the sandbox has none, and off a Mac.
    fn process_marker(&self) -> Option<String> {
        None
    }
    /// The command line that starts the agent's program held in.
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError>;
    /// Start a fresh sandbox with a private, read-for-copy seed of the outside
    /// conversation. `request.resume` is unset. The seed must never be written
    /// back to the original; only the fork ID registered by `session_started`
    /// may be persisted. A sandbox without this separation must refuse.
    fn wrap_fork(&self, _request: WrapRequest<'_>, _source: &str) -> Result<Wrapped, HarnessError> {
        Err(HarnessError::Unsupported(
            "This sandbox cannot safely copy outside conversations.".into(),
        ))
    }
    /// Whether a file the agent reports writing at `path`, as the agent
    /// names it, is only this conversation's own copy of the agent's settings
    /// folder: a file nothing of the person's is, holds or leads to, which is
    /// never carried back to their real folder. A receipt leaves such a file
    /// out, since listing it would claim a change to the person's files that
    /// didn't happen. Anything not known for certain, as before
    /// [`Sandbox::wrap`], is not: the receipt lists it.
    fn own_settings_file(&self, _path: &Path) -> bool {
        false
    }
    /// Lets the wrapped command keep what the sandbox hands it. Call before
    /// spawning, and [`Sandbox::started`] once it has.
    fn prepare(&self, command: &mut std::process::Command) -> std::io::Result<()>;
    /// Finishes setting the sandbox up and lets the agent's program run.
    /// On an error, end the process the command started.
    async fn started(&self) -> Result<(), HarnessError>;
    /// Moves the running agent to `reach`.
    async fn update(&self, reach: Reach) -> Applied;
    /// Whether the agent may reach the internet right now: what the latest
    /// [`Sandbox::update`] left, so a harness deciding about something the
    /// sandbox's network can't see, such as a search an agent runs at its
    /// own provider, follows a change made during the turn. `None` when the
    /// sandbox doesn't say; the run's starting setting holds then.
    fn internet(&self) -> Option<bool> {
        None
    }
    /// Record the native identity, so only this conversation's transcript is
    /// persisted after its processes end.
    fn session_started(&self, _id: &str) -> Result<(), HarnessError> {
        Ok(())
    }
    /// Whether this run found that the conversation's private history and
    /// the agent's history on this computer must now be kept separate. A
    /// split an earlier run already reported is not reported again. Check
    /// after `wrap` and again after `finished`, which may find it on writeback.
    fn session_history_diverged(&self) -> bool {
        false
    }
    /// Called after containment confirms all run processes have ended.
    /// Persists the resumed native history, if any.
    async fn finished(&self) -> Result<(), HarnessError> {
        Ok(())
    }
    /// A connection to a server the agent runs in the sandbox, such as the
    /// page it shows the person, at the first of `addresses` on the
    /// sandbox's own loopback that answers. The sandbox's network is its
    /// own, so the computer's loopback doesn't reach that server.
    async fn connect(&self, _addresses: &[SocketAddr]) -> Result<TcpStream, HarnessError> {
        Err(HarnessError::Unsupported(
            "This sandbox can't be reached from the computer".into(),
        ))
    }
}

/// For a run whose spec has no sandbox: what [`Sandbox::wrap`] would leave.
pub fn unwrapped(program: &Path) -> Wrapped {
    Wrapped {
        program: program.to_path_buf(),
        args: Vec::new(),
        env: Vec::new(),
        clear_env: false,
        shared_skills: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_debug_keeps_environment_names_and_never_values() {
        let mut wrapped = unwrapped(Path::new("/usr/bin/fixture-agent"));
        wrapped.env = vec![
            (
                "ANTHROPIC_API_KEY".into(),
                "fixture-local-capability".into(),
            ),
            (
                "OPHIO_RELAY_DUMMY_KEY".into(),
                "fixture-other-capability".into(),
            ),
            ("PATH".into(), "fixture-private-runtime-path".into()),
        ];
        wrapped.clear_env = true;
        // Container/derived Debug implementations must remain safe too, not
        // just direct formatting of the launch wrapper.
        for debug in [
            format!("{wrapped:?}"),
            format!("{wrapped:#?}"),
            format!("{:?}", Some(vec![wrapped.clone()])),
        ] {
            for (name, value) in &wrapped.env {
                assert!(debug.contains(name));
                assert!(!debug.contains(value));
            }
            assert!(debug.contains("fixture-agent"));
        }
        let env = RunEnv(wrapped.env);
        let request = WrapRequest {
            program: Path::new("/usr/bin/fixture-agent"),
            visible: &[],
            env: &env,
            resume: None,
            disabled: &Disabled::default(),
        };
        let debug = format!("{request:?}");
        for (name, value) in &env.0 {
            assert!(debug.contains(name));
            assert!(!debug.contains(value));
        }
    }
}
