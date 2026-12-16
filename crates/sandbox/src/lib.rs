// SPDX-License-Identifier: Apache-2.0
//! Conversation isolation on Linux and on a Mac. Windows has none yet, and
//! says so. See the crate README for deployment and limits.
use ports::HarnessError;
#[cfg(target_os = "linux")]
use ports::sandbox::{Sandbox, SandboxSpec, Sandboxes};
#[cfg(target_os = "linux")]
use protocol::capability::Availability;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::{Arc, OnceLock};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod antigravity;
#[cfg(target_os = "linux")]
mod antigravity_sign_in;
#[cfg(target_os = "linux")]
mod disk;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod history;
#[cfg(target_os = "linux")]
pub use disk::DiskBudget;
#[cfg(target_os = "linux")]
mod linux;
/// Host runtime trees mounted by explicit-grant Linux sandboxes.
#[cfg(target_os = "linux")]
pub use linux::runtime_paths;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Seatbelt, runtime_paths};
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn runtime_paths() -> &'static [&'static str] {
    &[]
}
/// Files mounted for an executable, including resolved aliases and wrapper targets.
pub fn program_paths(
    program: &std::path::Path,
    home: &std::path::Path,
) -> std::io::Result<Vec<PathBuf>> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return program::files(program, home);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = home;
        Ok(vec![program.canonicalize()?])
    }
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod backoff;
mod leftovers;
pub use leftovers::sweep_leftovers;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod own;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod program;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod proxy;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod relay;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod setup;
#[cfg(target_os = "linux")]
pub mod shim;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod sign_in;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(unsafe_code)]
mod sys;

/// T3 Code stores its databases, secrets and server state under userdata or
/// dev, and its provider cache under caches. Leave worktrees as ordinary code.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn t3_private_paths(home: &std::path::Path, configured: Option<&str>) -> Vec<PathBuf> {
    let mut roots = vec![home.join(".t3")];
    if let Some(path) = configured.map(str::trim).filter(|path| !path.is_empty()) {
        if path == "~" {
            roots.push(home.to_owned());
        } else if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
            roots.push(home.join(rest));
        } else if let Ok(path) = std::path::absolute(path) {
            roots.push(path);
        }
    }
    // A T3 home set to the person's home itself would hide ordinary folders
    // such as ~/dev, so only a dedicated folder is masked.
    roots.retain(|root| root != home);
    roots.sort();
    roots.dedup();
    roots
        .into_iter()
        .flat_map(|root| ["userdata", "dev", "caches"].map(|folder| root.join(folder)))
        .collect()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod t3_tests {
    use std::path::Path;

    #[test]
    fn a_t3_home_set_to_the_persons_home_does_not_hide_their_folders() {
        let home = Path::new("/home/you");
        let paths = super::t3_private_paths(home, Some("~"));
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().all(|path| path.starts_with("/home/you/.t3")));
        assert!(!paths.contains(&home.join("dev")));
        let custom = super::t3_private_paths(home, Some("~/t3-data"));
        assert!(custom.contains(&home.join("t3-data/dev")));
    }
}

pub mod checks;

mod on_windows;
pub use on_windows::NoWindowsSandbox;

/// Runs agents in bubblewrap. [`Bubblewrap::new`] takes the shim's absolute
/// path; the shim is installed alongside the ophio program.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub struct Bubblewrap {
    shim: PathBuf,
    /// The shim as it was when the companion started, which is the one the
    /// computer itself runs: see [`linux::LinuxSandbox::holding_shim`].
    held_shim: Option<Arc<std::fs::File>>,
    probe: OnceLock<Availability>,
    disk: Option<Arc<DiskBudget>>,
}
#[cfg(target_os = "linux")]
impl Bubblewrap {
    pub fn new(shim: impl Into<PathBuf>) -> Self {
        let shim = shim.into();
        Self {
            held_shim: std::fs::File::open(&shim).ok().map(Arc::new),
            shim,
            probe: OnceLock::new(),
            disk: None,
        }
    }
    pub fn with_disk_budget(mut self, budget: Arc<DiskBudget>) -> Self {
        self.disk = Some(budget);
        self
    }
}
#[cfg(target_os = "linux")]
#[async_trait::async_trait]
impl Sandboxes for Bubblewrap {
    fn availability(&self) -> Availability {
        self.probe.get_or_init(|| probe(&self.shim)).clone()
    }
    fn helper_availability(&self, harness: protocol::capability::HarnessKind) -> Availability {
        let sandbox = self.availability();
        if !sandbox.is_available() {
            return sandbox;
        }
        // Antigravity's helper is given part of the person's Google sign-in
        // as it starts, as a limited chat is, so there is no file to find.
        if harness != protocol::capability::HarnessKind::Antigravity
            && linux::helper_login(harness).is_err()
        {
            return Availability::Unsupported { reason: "Sign in to the native tool using its local sign-in file to use it for read-only helpers.".into() };
        }
        Availability::Available
    }
    fn create_helper(&self, spec: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError> {
        if !self.helper_availability(spec.harness).is_available() {
            return Err(error("read-only helper sandbox unavailable"));
        }
        Ok(Arc::new(
            linux::LinuxSandbox::helper(spec, self.shim.clone(), self.disk.clone())?
                .holding_shim(self.held_shim.clone()),
        ))
    }
    fn sweep(&self, states: &std::path::Path) {
        linux::sweep(states);
        leftovers::sweep_states(states);
    }
    fn settle(&self, state: &std::path::Path) -> std::io::Result<()> {
        linux::settle(state)
    }
    fn create(&self, spec: SandboxSpec) -> Result<Arc<dyn Sandbox>, HarnessError> {
        if spec.reach.unrestricted() {
            return Err(error("unrestricted runs must not create a sandbox"));
        }
        if !self.availability().is_available() {
            return Err(error(format!(
                "sandbox unavailable: {:?}",
                self.availability()
            )));
        }
        Ok(Arc::new(
            linux::LinuxSandbox::with_disk_budget(spec, self.shim.clone(), self.disk.clone())?
                .holding_shim(self.held_shim.clone()),
        ))
    }
}
fn error(message: impl ToString) -> HarnessError {
    HarnessError::SpawnFailed(message.to_string())
}
/// What to do when bubblewrap is installed but cannot start a sandbox. The
/// AppArmor switch is a troubleshooting hint, not proof of what blocked it.
#[cfg(target_os = "linux")]
fn blocked_remedy(said: &str, apparmor_restricts: bool) -> String {
    let hint = if apparmor_restricts {
        " On Ubuntu, its AppArmor security setting is the usual cause."
    } else {
        ""
    };
    format!(
        "Something on this computer stops bubblewrap, which Øphio runs limited chats in, from starting (it said: {said}).{hint} See \"Chat access controls\" in the INSTALL.md that came with Øphio, then restart Øphio as described there. Until then, chats can't be limited to a project or kept off the internet."
    )
}
#[cfg(target_os = "linux")]
fn probe(shim: &std::path::Path) -> Availability {
    use std::os::unix::fs::PermissionsExt;
    if !shim
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    {
        return Availability::Unsupported {
            reason: "Install ophio-sandbox-shim alongside the ophio program".into(),
        };
    }
    match std::process::Command::new("/usr/bin/bwrap")
        .args([
            "--unshare-user",
            "--unshare-pid",
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "/usr/bin/true",
        ])
        .output()
    {
        Ok(output) if output.status.success() => Availability::Available,
        Ok(output) => Availability::PermissionMissing {
            remedy: blocked_remedy(
                String::from_utf8_lossy(&output.stderr).trim(),
                std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
                    .is_ok_and(|v| v.trim() == "1"),
            ),
        },
        Err(e) => Availability::Unsupported {
            reason: format!(
                "Install bubblewrap 0.9 or newer from your distribution's bubblewrap package; Øphio runs it from /usr/bin/bwrap ({e})"
            ),
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::blocked_remedy;

    #[test]
    fn blocked_remedy_keeps_the_error_with_or_without_apparmor() {
        let said = "bwrap: Creating new namespace failed: No space left on device";
        for restricted in [false, true] {
            let remedy = blocked_remedy(said, restricted);
            assert!(remedy.contains(said));
            assert!(remedy.contains("restart Øphio as described there"));
            assert!(!remedy.contains("systemctl"));
            assert_eq!(
                remedy.contains("On Ubuntu, its AppArmor security setting is the usual cause."),
                restricted
            );
        }
    }

    #[test]
    fn blocked_remedy_treats_apparmor_as_a_possible_cause() {
        let remedy = blocked_remedy("Operation not permitted", true);
        assert!(remedy.contains("is the usual cause"));
        assert!(!remedy.contains("Ubuntu's AppArmor stops"));
    }
}
