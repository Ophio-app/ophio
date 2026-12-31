// SPDX-License-Identifier: Apache-2.0
//! Interfaces between the companion's services and the outside world: native
//! agent harnesses, desktop capture/input backends, media encoding, library
//! files, terminals, speech recognition, the computer-use bridge and time.
//! Services depend only on these traits; concrete adapters are wired
//! together in the companion binary.

pub mod accounts;
pub mod agent_browser;
pub mod agent_copy;
pub mod agent_logins;
pub mod agent_program;
pub mod bridge;
pub mod checks;
pub mod claude_checks;
pub mod clock;
pub mod desktop;
pub mod github;
pub mod harness;
pub mod library;
pub mod media;
pub mod model_name;
pub mod program_facts;
pub mod releases;
pub mod request_facts;
pub mod sandbox;
pub mod servers;
pub mod speech;
pub mod step_words;
pub mod system;
pub mod tailscale;
pub mod terminal;
pub mod tool_approval;

pub use clock::{Clock, SystemClock};
pub use desktop::{
    CapturedFrame, DesktopBackend, DesktopCapabilities, FrameStream, InputSink, LaunchCheck,
    PixelFormat, PlatformError, UnlockOutcome,
};
pub use harness::{
    ActivityEvidence, Containment, Disabled, DisabledEntry, FeedbackInput, HELPER_STEP,
    HarnessAdapter, HarnessError, HarnessEvent, ImageInput, MediaInput, MediaKind, MessageRef,
    NativeApproval, NativeEntry, NativeHelper, PromptInput, PromptPart, RunControl, RunEnv,
    RunExit, RunSpec, RunStart, RunStarted, RunStarter, SCRATCH_ENV, TASK_ENV, TerminalBlock,
    ToolBridge,
};
pub use library::{LibraryChange, LibraryError, LibraryFs, RootSpec, SaveRequest, TrashEntry};
pub use media::{
    EncodedOut, EncodedStill, EncodedStream, EncodedStreamControl, MediaEncoder, StillFormat,
};
pub use speech::{SpeechEngine, SpeechError, SpeechSession};
pub use terminal::{Replay, TerminalError, TerminalEvent, TerminalHost, TerminalSpec};

pub mod windows;

/// The product's name as people see it.
pub const PRODUCT_NAME: &str = "Øphio";
/// The program on the computer: the command people type, its login service and
/// its settings and data directories.
pub const PROGRAM_NAME: &str = "ophio";
/// The program as typed in a terminal on this computer. The Windows archive is
/// not put on `PATH`, so there it runs from its own folder.
pub const COMMAND: &str = if cfg!(windows) {
    ".\\ophio.exe"
} else {
    PROGRAM_NAME
};
/// The start of the name of each cgroup the companion with process id
/// `companion` makes for an agent run, inside its own.
pub fn run_cgroup_prefix(companion: u32) -> String {
    format!("{PROGRAM_NAME}-run-{companion}-")
}
/// The companion that made the cgroup named `name`, when a companion made it:
/// the name is [`run_cgroup_prefix`] and a number, exactly.
pub fn run_cgroup_companion(name: &str) -> Option<u32> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (companion, number) = name
        .strip_prefix(PROGRAM_NAME)?
        .strip_prefix("-run-")?
        .split_once('-')?;
    (digits(companion) && digits(number))
        .then(|| companion.parse().ok())
        .flatten()
}
/// The start of the name of the scope an app opened for an agent runs in,
/// beside the person's own apps: what runs in one is the agent's doing,
/// never the person's. The person's own launches are `app-ophio-…`.
pub fn agent_app_scope_prefix() -> String {
    format!("app-{PROGRAM_NAME}agent-")
}
/// Whether the cgroup named `name` is the scope of an app opened for an
/// agent: [`agent_app_scope_prefix`], then anything, then `.scope`.
pub fn agent_app_scope(name: &str) -> bool {
    name.strip_prefix(&agent_app_scope_prefix())
        .is_some_and(|rest| rest.len() > ".scope".len() && rest.ends_with(".scope"))
}
/// The program's name before the product was named. An earlier install keeps
/// its settings, data and login startup under it until they move.
pub const EARLIER_PROGRAM_NAME: &str = "companion";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agents_app_scope_is_never_the_persons() {
        assert!(agent_app_scope("app-ophioagent-firefox-0a1b.scope"));
        for other in [
            "app-ophio-firefox-0a1b.scope",
            "app-ophio-agent-firefox-0a1b.scope",
            "app-ophioagent-.scope",
            "app-ophioagent-firefox-0a1b.service",
            "xapp-ophioagent-firefox.scope",
        ] {
            assert!(!agent_app_scope(other), "{other}");
        }
    }

    #[test]
    fn a_run_cgroup_names_the_companion_that_made_it() {
        let name = format!("{}7", run_cgroup_prefix(1234));
        assert_eq!(run_cgroup_companion(&name), Some(1234));
        for other in [
            "ophio-run-1234-",
            "ophio-run--7",
            "ophio-run-12a-7",
            "ophio-run-12-7b",
            "ophio-run-12-7-1",
            "xophio-run-12-7",
            "ophio-runs-12-7",
            "ophio-run-99999999999-7",
        ] {
            assert_eq!(run_cgroup_companion(other), None, "{other}");
        }
    }
}
