// SPDX-License-Identifier: Apache-2.0
use crate::{
    antigravity, antigravity_sign_in, error,
    history::{History, HistoryOutcome},
    own::{self, OwnSettings},
    program,
    proxy::{Policy, Proxy},
    relay::Relay,
    setup, sys,
};
use ports::{
    HarnessError,
    sandbox::{
        Applied, Reach, RelayEndpoint, RelayProvider, RelayTotals, Sandbox, SandboxSpec,
        WrapRequest, Wrapped,
    },
};
use protocol::capability::HarnessKind;
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    io::{self, Write},
    net::{SocketAddr, TcpStream},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{FileExt, OpenOptionsExt},
            net::UnixStream,
        },
    },
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Debug)]
struct Run {
    reach: Reach,
    history: Option<History>,
    history_diverged_on_finish: bool,
    session: Option<String>,
    namespaces: Option<sys::Namespaces>,
    /// The candidates that can change during a turn, each held by the
    /// folder it is mounted in (see [`sys::Namespaces::pin`]), or why it
    /// couldn't be.
    pinned: HashMap<PathBuf, io::Result<sys::Pinned>>,
    /// The candidates with another of the sandbox's own mounts inside, as
    /// the agent's settings folder or a program bound read-only under Home.
    /// Those keep their own access, so these change only with a restart.
    holding: Vec<PathBuf>,
    wrapped: bool,
    prepared: bool,
    restart: bool,
}
#[derive(Debug)]
pub(crate) struct LinuxSandbox {
    spec: SandboxSpec,
    shim: PathBuf,
    /// The shim the computer runs to connect into the sandbox, held open:
    /// see [`LinuxSandbox::holding_shim`].
    held_shim: Arc<File>,
    disk: Option<Arc<crate::DiskBudget>>,
    helper: bool,
    proxy: Option<Proxy>,
    relay: Option<Relay>,
    native: Option<Native>,
    info: File,
    gate_read: UnixStream,
    gate_write: Mutex<UnixStream>,
    run: Mutex<Run>,
    /// Where the agent's own settings are, once its command is built.
    own: Mutex<Option<OwnSettings>>,
    /// The sign-in this run was given, carried back once it ends.
    sign_in: Mutex<Option<crate::sign_in::Given>>,
    /// Antigravity's copy of the person's Google sign-in, removed once the
    /// run ends: see [`crate::antigravity_sign_in`].
    google_sign_in: Mutex<Option<PathBuf>>,
    /// A helper's copy of its sign-in as the run left it, kept open from the
    /// end of the run so a renewal saved there is cleared from its answer.
    helper_left: Mutex<Option<io::Result<Option<File>>>>,
    /// Every sign-in a helper's copy held while it ran: see
    /// [`crate::sign_in::Given::held`].
    helper_held: Mutex<Vec<Vec<u8>>>,
    /// What an Antigravity helper was given of the person's Google sign-in,
    /// in a file with no name, so its answer can be cleared of it after the
    /// copy the run saw is gone.
    google_given: Mutex<Option<File>>,
}

/// The settings folder of an agent that keeps no history of its own here.
#[derive(Debug)]
enum Native {
    /// A relayed or offline run's, removed with its sandbox.
    Run(tempfile::TempDir),
    /// A managed helper's, `native` in its state folder, like a chat's: its
    /// copy of a sign-in, and a renewal saved there, is where [`settle`]
    /// finds it, and stays until the state folder is settled and removed by
    /// its owner, not with the sandbox, so a renewal that couldn't go back
    /// yet isn't lost.
    Helper(PathBuf),
}

impl Native {
    fn path(&self) -> &Path {
        match self {
            Native::Run(folder) => folder.path(),
            Native::Helper(folder) => folder,
        }
    }
}

/// A file with no name anywhere, in memory, holding `bytes`, read from the
/// start: what a helper's answer is cleared of, kept so that nothing on disk,
/// its state folder removed or not, is needed to read it.
fn unnamed(bytes: &[u8]) -> io::Result<File> {
    let mut file = sys::memory_file(c"ophio-helper-sign-in")?;
    file.write_all(bytes)?;
    io::Seek::rewind(&mut file)?;
    Ok(file)
}

/// A run that never started, failed to, or ended in a way that skipped
/// [`Sandbox::finished`] (a panic, or its start given up on) leaves no copy
/// of the person's Google sign-in behind.
impl Drop for LinuxSandbox {
    fn drop(&mut self) {
        self.remove_google_sign_in();
    }
}

/// Removes what runs which never finished left of the person's sign-ins in
/// the sandbox state folders under `states`: copies of the Google sign-in,
/// the private folders its renewal used, and copies of a Claude Code or
/// Codex sign-in, whose renewal goes back first by the rule the next run in
/// the conversation would use (see [`crate::sign_in::settle`]). A state
/// folder is one of Øphio's own, so a link in one is removed, never followed.
pub(crate) fn sweep(states: &Path) {
    let Ok(entries) = std::fs::read_dir(states) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        if let Err(e) = settle(&entry.path()) {
            tracing::warn!(error = %e, "couldn't settle a limited chat's sign-in left by a run that never finished");
        }
    }
}

/// [`sweep`] for one state folder, `state`, a chat's or a managed helper's.
/// The error is a renewal that couldn't go back yet, which stays.
pub(crate) fn settle(state: &Path) -> io::Result<()> {
    let copy = state.join("native").join(antigravity_sign_in::FILE);
    match crate::sign_in::remove(&copy) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(error = %e, "couldn't remove a stale copy of a Google sign-in");
        }
    }
    antigravity_sign_in::sweep(state);
    crate::sign_in::settle(state)
}

/// How often a run's sign-in and the person's are brought into step.
const SIGN_IN_STEP: Duration = Duration::from_secs(1);

pub fn runtime_paths() -> &'static [&'static str] {
    &[
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc",
        "/var/lib/pacman/local",
    ]
}

fn canonical(path: &Path) -> Result<PathBuf, HarnessError> {
    if !path.is_absolute() {
        return Err(error("sandbox paths must be absolute"));
    }
    path.canonicalize()
        .map_err(|e| error(format!("{}: {e}", path.display())))
}
fn normalize(mut reach: Reach) -> Result<Reach, HarnessError> {
    reach.read = reach
        .read
        .iter()
        .map(|p| canonical(p))
        .collect::<Result<_, _>>()?;
    reach.write = reach
        .write
        .iter()
        .map(|p| canonical(p))
        .collect::<Result<_, _>>()?;
    reach.read.sort();
    reach.read.dedup();
    reach.write.sort();
    reach.write.dedup();
    reach.whole_read |= reach.whole_write;
    Ok(reach)
}
fn policy(reach: &Reach) -> Policy {
    Policy {
        internet: reach.internet,
        local: reach.internet && reach.local_network,
    }
}
fn level(reach: &Reach, cwd: &Path, path: &Path) -> u8 {
    if reach.whole_write || reach.write.iter().any(|p| path.starts_with(p)) {
        2
    } else if reach.whole_read
        || path.starts_with(cwd)
        || reach.read.iter().any(|p| path.starts_with(p))
    {
        1
    } else {
        0
    }
}

impl LinuxSandbox {
    /// Runs `held`, the shim as it was when the companion started, when the
    /// computer connects into this sandbox, rather than whatever is at the
    /// shim's path by then. An agent that may write a folder above the shim
    /// can't change the shim itself, which the sandbox holds read-only, but
    /// it can rename that folder on the disk and put a program of its own
    /// where the shim was, which the computer would run outside the sandbox.
    pub(crate) fn holding_shim(mut self, held: Option<Arc<File>>) -> Self {
        if let Some(held) = held {
            self.held_shim = held;
        }
        self
    }
    #[cfg(test)]
    pub(crate) fn new(spec: SandboxSpec, shim: PathBuf) -> Result<Self, HarnessError> {
        Self::with_disk_budget(spec, shim, None)
    }
    pub(crate) fn helper(
        spec: SandboxSpec,
        shim: PathBuf,
        disk: Option<Arc<crate::DiskBudget>>,
    ) -> Result<Self, HarnessError> {
        if spec.offline
            || spec.reach.whole_read
            || spec.reach.whole_write
            || (!spec.reach.write.is_empty() && spec.reach.write.as_slice() != [spec.cwd.as_path()])
            || !spec.reach.read.is_empty()
            || spec.reach.internet
            || spec.reach.local_network
            || !spec.given.is_empty()
            || !spec.always.is_empty()
            || !spec.programs.is_empty()
            || !spec.candidates.is_empty()
            || spec.on_blocked.is_some()
            || spec.relay.is_some()
        {
            return Err(error(
                "helpers require a fresh sandbox limited to the project with no additional grants",
            ));
        }
        Self::build_profile(spec, shim, disk, true)
    }
    pub(crate) fn with_disk_budget(
        spec: SandboxSpec,
        shim: PathBuf,
        disk: Option<Arc<crate::DiskBudget>>,
    ) -> Result<Self, HarnessError> {
        Self::build_profile(spec, shim, disk, false)
    }
    fn build_profile(
        mut spec: SandboxSpec,
        shim: PathBuf,
        disk: Option<Arc<crate::DiskBudget>>,
        helper: bool,
    ) -> Result<Self, HarnessError> {
        if !matches!(
            spec.harness,
            HarnessKind::ClaudeCode | HarnessKind::Codex | HarnessKind::Antigravity
        ) {
            return Err(error("unsupported provider"));
        }
        spec.cwd = canonical(&spec.cwd)?;
        spec.reach = normalize(spec.reach)?;
        if spec.reach.unrestricted() {
            return Err(error("unrestricted runs must bypass sandbox creation"));
        }
        sys::directories(&spec.state).map_err(error)?;
        spec.state = canonical(&spec.state)?;
        spec.always = spec
            .always
            .iter()
            .map(|p| canonical(p))
            .collect::<Result<_, _>>()?;
        spec.candidates.extend(spec.reach.read.iter().cloned());
        spec.candidates.extend(spec.reach.write.iter().cloned());
        spec.candidates.push(spec.cwd.clone());
        spec.candidates = spec
            .candidates
            .iter()
            .map(|p| canonical(p))
            .collect::<Result<_, _>>()?;
        spec.candidates.sort();
        spec.candidates.dedup();
        for path in &spec.candidates {
            if !path.is_dir() {
                return Err(error("candidate grants must be directories"));
            }
            if ["/usr", "/etc", "/bin", "/lib", "/lib64", "/proc", "/dev"]
                .iter()
                .any(|p| Path::new(p).starts_with(path) || path.starts_with(p))
            {
                return Err(error(
                    "project grants may not overlap implicit system runtime paths",
                ));
            }
        }
        let shim = canonical(&shim)?;
        if let Some(relay) = &mut spec.relay {
            if !matches!(
                (spec.harness, relay.provider),
                (HarnessKind::ClaudeCode, RelayProvider::Anthropic)
                    | (HarnessKind::Codex, RelayProvider::OpenAi)
            ) {
                return Err(error("relay provider does not match the harness"));
            }
            if spec.reach.whole_read || spec.reach.whole_write {
                return Err(error("relay runs require explicit folder grants"));
            }
            relay.key_file = canonical(&relay.key_file)?;
            let name = relay
                .log
                .file_name()
                .ok_or_else(|| error("relay log needs a file name"))?;
            relay.log = canonical(
                relay
                    .log
                    .parent()
                    .ok_or_else(|| error("relay log needs a parent"))?,
            )?
            .join(name);
            if relay.log == relay.key_file {
                return Err(error("relay log and credential must be separate files"));
            }
        }
        if spec.offline && (spec.relay.is_some() || spec.reach.internet || spec.reach.local_network)
        {
            return Err(error("offline sandboxes cannot enable network access"));
        }
        let relay = spec
            .relay
            .clone()
            .map(|relay| Relay::start(&spec.state, relay))
            .transpose()
            .map_err(error)?;
        let native = if helper {
            // A helper's state folder is its own and fresh, so there is
            // nothing here yet; anything that is refuses it.
            use std::os::unix::fs::DirBuilderExt;
            let folder = spec.state.join("native");
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&folder)
                .map_err(error)?;
            Some(Native::Helper(folder))
        } else if relay.is_some() || spec.offline {
            Some(Native::Run(
                tempfile::Builder::new()
                    .prefix("relay-native-")
                    .tempdir_in(&spec.state)
                    .map_err(error)?,
            ))
        } else {
            None
        };
        let proxy = if relay.is_none() && !spec.offline {
            Some(
                Proxy::start(
                    &spec.state,
                    spec.harness,
                    policy(&spec.reach),
                    spec.on_blocked.clone(),
                )
                .map_err(error)?,
            )
        } else {
            None
        };
        let (gate_read, gate_write) = UnixStream::pair().map_err(error)?;
        let run = Run {
            reach: spec.reach.clone(),
            history: None,
            history_diverged_on_finish: false,
            session: None,
            namespaces: None,
            pinned: HashMap::new(),
            holding: Vec::new(),
            wrapped: false,
            prepared: false,
            restart: false,
        };
        Ok(Self {
            disk,
            helper,
            spec,
            held_shim: Arc::new(File::open(&shim).map_err(error)?),
            shim,
            proxy,
            relay,
            native,
            info: tempfile::tempfile().map_err(error)?,
            gate_read,
            gate_write: Mutex::new(gate_write),
            run: Mutex::new(run),
            own: Mutex::new(None),
            sign_in: Mutex::new(None),
            google_sign_in: Mutex::new(None),
            helper_left: Mutex::new(None),
            helper_held: Mutex::new(Vec::new()),
            google_given: Mutex::new(None),
        })
    }
    fn wrap_history(
        &self,
        request: WrapRequest<'_>,
        fork: Option<&str>,
    ) -> Result<Wrapped, HarnessError> {
        let mut run = self.run.lock().unwrap();
        if run.wrapped {
            return Err(error("a sandbox is single-use; create one per run"));
        }
        let (wrapped, history) = self.build(request, &run.reach, fork)?;
        run.holding = (self.spec.candidates.iter())
            .filter(|p| holds_mounts(&wrapped.args, p))
            .cloned()
            .collect();
        run.history = history;
        run.wrapped = true;
        Ok(wrapped)
    }

    fn build(
        &self,
        request: WrapRequest<'_>,
        reach: &Reach,
        fork: Option<&str>,
    ) -> Result<(Wrapped, Option<History>), HarnessError> {
        self.build_with_env(
            request,
            reach,
            fork,
            |key| std::env::var(key).ok(),
            crate::sys::sockets_can_be_shut(),
        )
    }
    /// [`Self::build`], with `host_env` for Øphio's environment and
    /// `shut_sockets` for whether the kernel can keep the agent from the
    /// Unix sockets made outside the sandbox.
    fn build_with_env(
        &self,
        request: WrapRequest<'_>,
        reach: &Reach,
        fork: Option<&str>,
        host_env: impl Fn(&str) -> Option<String>,
        shut_sockets: bool,
    ) -> Result<(Wrapped, Option<History>), HarnessError> {
        let env = |key: &str| {
            request
                .env
                .0
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .or_else(|| host_env(key))
        };
        let home = canonical(&PathBuf::from(
            env("HOME").ok_or_else(|| error("HOME is required"))?,
        ))?;
        let config = match self.spec.harness {
            HarnessKind::ClaudeCode => env("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude")),
            HarnessKind::Codex => env("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex")),
            HarnessKind::Antigravity => home.join(antigravity::HOME_DIR),
            _ => return Err(error("unsupported provider")),
        };
        let host_config = config;
        let config = if self.native.is_some() {
            PathBuf::from("/run/ophio-provider")
        } else if fork.is_some() {
            sys::folder(&host_config).map_err(error)?;
            host_config.clone()
        } else {
            // The agent makes its settings folder on first use; a sandboxed
            // first use needs it to exist already, so it is made here, owner-only.
            if !host_config.exists() && host_config.is_absolute() {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&host_config)
                    .map_err(|e| error(format!("{}: {e}", host_config.display())))?;
            }
            canonical(&host_config)?
        };
        let mut private = private_paths(&home)?;
        private.push(self.spec.state.clone());
        private.extend(self.spec.private.iter().cloned());
        if self.helper {
            if request.resume.is_some() || !request.env.0.is_empty() {
                return Err(error(
                    "helpers cannot inherit settings or resume the parent's session",
                ));
            }
            // The only extra files the native adapters can supply are their
            // generated empty tool manifest and local settings overrides.
            if request.visible.iter().any(|path| !helper_config_file(path)) {
                return Err(error("helpers cannot mount additional files"));
            }
            // A project must not be an alias for a broad filesystem grant.
            // In particular, do not mount the real home and try to find all
            // other credentials, sockets, and configuration files under it.
            if home.starts_with(&self.spec.cwd) {
                return Err(error(
                    "helpers need a project folder smaller than the home folder",
                ));
            }
        }
        // A home grant must not expose the other provider's conversations.
        for path in [
            home.join(".claude"),
            home.join(".codex"),
            home.join(antigravity::HOME_DIR),
            env("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude")),
            env("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex")),
        ] {
            if path.exists() {
                let path = canonical(&path)?;
                if path != config {
                    private.push(path);
                }
            }
        }
        private.retain(|p| p.exists());
        private.sort();
        private.dedup();
        if self.helper
            && private
                .iter()
                .any(|p| p.starts_with(&self.spec.cwd) || self.spec.cwd.starts_with(p))
        {
            return Err(error(
                "a helper project cannot include or be part of private application state",
            ));
        }
        let mut t3_private = Vec::new();
        for path in crate::t3_private_paths(&home, env("T3CODE_HOME").as_deref()) {
            match path.canonicalize() {
                Ok(path) => t3_private.push(path),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(error(format!("{}: {e}", path.display()))),
            }
        }
        t3_private.sort();
        t3_private.dedup();
        if self.relay.is_some() {
            let relay = self.spec.relay.as_ref().unwrap();
            let mut protected = vec![
                relay.key_file.clone(),
                relay.log.clone(),
                host_config.clone(),
                home.join(".claude"),
                home.join(".codex"),
                home.join(antigravity::HOME_DIR),
                home.join(".claude.json"),
            ];
            protected.extend(self.spec.given.iter().cloned());
            for key in ["CLAUDE_CONFIG_DIR", "CODEX_HOME"] {
                if let Some(path) = env(key) {
                    protected.push(PathBuf::from(path));
                }
            }
            let mut sources: Vec<PathBuf> = self
                .spec
                .candidates
                .iter()
                .chain(&self.spec.always)
                .chain(request.visible)
                .cloned()
                .collect();
            sources.extend(program::files(request.program, &home).map_err(error)?);
            for program in &self.spec.programs {
                sources.extend(program::files(program, &home).map_err(error)?);
            }
            sources.push(self.shim.clone());
            for root in runtime_paths() {
                if Path::new(root).exists() {
                    sources.push(canonical(Path::new(root))?);
                }
            }
            for source in sources {
                let source = canonical(&source)?;
                for secret in &protected {
                    let secret = if secret.exists() {
                        canonical(secret)?
                    } else {
                        secret.clone()
                    };
                    if source.starts_with(&secret) || secret.starts_with(&source) {
                        return Err(error(
                            "relay mounts must not overlap credentials, audit logs or provider login state",
                        ));
                    }
                }
                // Hard links to the key are just as secret as its configured path.
                use std::os::unix::fs::MetadataExt;
                let key = relay.key_file.metadata().map_err(error)?;
                if source.is_file()
                    && source
                        .metadata()
                        .is_ok_and(|m| m.dev() == key.dev() && m.ino() == key.ino())
                {
                    return Err(error(
                        "relay credential must not be mounted through a hard link",
                    ));
                }
            }
        }
        for path in &self.spec.candidates {
            if private
                .iter()
                .chain(&t3_private)
                .any(|p| path.starts_with(p))
                || path.starts_with(&config)
            {
                return Err(error(
                    "grants must not expose provider configuration or Ophio private data",
                ));
            }
        }
        let mut args: Vec<OsString> = [
            "--unshare-user",
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--die-with-parent",
            // Without a terminal of its own, an agent can't push typed
            // input into the terminal Ophio was started from, which older
            // kernels allow.
            "--new-session",
            "--cap-drop",
            "ALL",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        // agy looks for the keyring on the session bus, by this address or
        // the account's own socket under /run, which is empty here. Neither
        // is reached, and the address isn't passed on to tell of one.
        if self.spec.harness == HarnessKind::Antigravity {
            args.extend(["--unsetenv".into(), "DBUS_SESSION_BUS_ADDRESS".into()]);
        }
        if reach.whole_read {
            bind(
                &mut args,
                if reach.whole_write {
                    "--bind"
                } else {
                    "--ro-bind"
                },
                Path::new("/"),
                Path::new("/"),
            );
        } else {
            // An empty root prevents a project outside HOME from leaking via ro-bind /.
            args.extend(["--tmpfs".into(), "/".into()]);
            let runtime = if self.helper {
                &[
                    "/usr",
                    "/bin",
                    "/sbin",
                    "/lib",
                    "/lib64",
                    "/etc/ssl/certs",
                    "/etc/ca-certificates",
                    "/etc/pki/tls/certs",
                    "/etc/pki/ca-trust/extracted",
                    "/etc/ld.so.cache",
                ][..]
            } else {
                runtime_paths()
            };
            for path in runtime {
                if Path::new(path).exists() {
                    bind(&mut args, "--ro-bind", Path::new(path), Path::new(path));
                }
            }
            args.extend(["--tmpfs".into(), home.as_os_str().into()]);
        }
        args.extend([
            "--tmpfs".into(),
            "/tmp".into(),
            "--tmpfs".into(),
            "/run".into(),
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
        ]);
        for path in &self.spec.candidates {
            let access = level(reach, &self.spec.cwd, path);
            bind(
                &mut args,
                if access == 2 { "--bind" } else { "--ro-bind" },
                path,
                path,
            );
            if access == 0 {
                cover(&mut args, path);
            }
        }
        // Mask private host state before restoring only this run's explicit files.
        for path in &private {
            cover(&mut args, path);
        }
        // The agent is kept from the Unix sockets made outside the sandbox,
        // by the kernel where it can (see `crate::sys::shut_sockets`), and
        // otherwise by hiding the folders that commonly hold them, wherever
        // the run could see them.
        let seen = |path: &PathBuf| {
            (reach.whole_read || self.spec.candidates.iter().any(|c| path.starts_with(c)))
                && !self.spec.candidates.iter().any(|c| c.starts_with(path))
        };
        let (socket_folders, socket_files): (Vec<PathBuf>, Vec<PathBuf>) = if shut_sockets {
            Default::default()
        } else {
            (
                socket_folders(&home).into_iter().filter(seen).collect(),
                socket_files(&home).into_iter().filter(seen).collect(),
            )
        };
        for path in &socket_folders {
            cover(&mut args, path);
        }
        for path in &socket_files {
            bind(&mut args, "--ro-bind", Path::new("/dev/null"), path);
        }
        for path in &self.spec.always {
            bind(&mut args, "--bind", path, path);
        }
        for path in request.visible {
            let path = canonical(path)?;
            bind(&mut args, "--ro-bind", &path, &path);
        }
        // An account signed out since the run was given it leaves nothing.
        for path in self
            .spec
            .given
            .iter()
            .filter(|p| self.relay.is_none() && p.exists())
        {
            let path = canonical(path)?;
            bind(&mut args, "--ro-bind", &path, &path);
        }
        let mut programs = program::files(request.program, &home)
            .map_err(|e| error(format!("agent executable: {e}")))?;
        for other in &self.spec.programs {
            programs.extend(
                program::files(other, &home)
                    .map_err(|e| error(format!("{}: {e}", other.display())))?,
            );
        }
        programs.push(self.shim.clone());
        for path in programs {
            let real = canonical(&path)?;
            if real != path {
                // A path reached through a link (its own name or a folder on
                // the way) must lead to the real file inside the sandbox, not
                // have the file bound onto it: /proc/self/exe would then name
                // the alias, and Codex looks for its helper beside that.
                // The real file is bound by its own entry in this list.
                link(&mut args, &path, &real)?;
                continue;
            }
            if ["/usr", "/bin", "/sbin", "/lib", "/lib64"]
                .iter()
                .any(|root| path.starts_with(root))
            {
                continue;
            }
            bind(&mut args, "--ro-bind", &path, &path);
        }
        let mut shared_check = String::new();
        // Each place in the agent's own settings, as it sees it, and what is there.
        let mut places: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut own_places: Vec<PathBuf> = Vec::new();
        let mut own_files: Vec<PathBuf> = Vec::new();
        let history = if let Some(native) = &self.native {
            if request.resume.is_some() {
                return Err(error("relay runs start with fresh provider state"));
            }
            bind(&mut args, "--bind", native.path(), &config);
            if self.helper && self.spec.harness == HarnessKind::Antigravity {
                // Only ever the access token, in the helper's own empty
                // settings folder: see `give_google_sign_in`.
                self.give_google_sign_in(request.program, &home, &host_config, native.path())?;
            } else if self.helper {
                // Match ordinary sandboxed runs: a copy of its own (see
                // `give_sign_in`). Do not follow a login symlink or read an
                // arbitrary file.
                let file = helper_login_in(self.spec.harness, &host_config)?;
                *self.sign_in.lock().unwrap() = self.give_sign_in(&file, native.path())?;
            }
            places.push((config.clone(), native.path().to_owned()));
            own_places.push(native.path().to_owned());
            None
        } else {
            let history = match fork {
                Some(source) => History::fork(
                    self.spec.harness,
                    &config,
                    &self.spec.state,
                    &self.spec.cwd,
                    source,
                ),
                None => History::isolated(
                    self.spec.harness,
                    &config,
                    &self.spec.state,
                    &self.spec.cwd,
                    request.resume,
                ),
            }
            .map_err(|e| match e.get_ref() {
                Some(unsaved) if unsaved.is::<crate::history::Unsaved>() => error(unsaved),
                _ => error(format!("native history: {e}")),
            })?;
            // Antigravity's sign-in isn't among these: it is given a copy,
            // below, read from the keyring or agy's own file.
            let credential =
                crate::history::credential(self.spec.harness).map(|name| config.join(name));
            // The sign-in is a copy of the run's own, never the person's
            // file mounted: see `give_sign_in`.
            for (source, destination) in &history.binds {
                if credential.as_ref() == Some(destination) {
                    continue;
                }
                bind(&mut args, "--bind", source, destination);
                places.push((destination.clone(), source.clone()));
            }
            if let Some(credential) = &credential {
                *self.sign_in.lock().unwrap() =
                    self.give_sign_in(credential, &self.spec.state.join("native"))?;
            }
            if self.spec.harness == HarnessKind::Antigravity {
                self.give_google_sign_in(
                    request.program,
                    &home,
                    &host_config,
                    &self.spec.state.join("native"),
                )?;
            }
            own_places.extend([
                self.spec.state.join("native"),
                self.spec.state.join("claude-history"),
            ]);
            // The person's own instructions and skills, read-only, over this
            // conversation's settings folder.
            let mut history = history;
            let mut forbidden = private.clone();
            forbidden.push(self.spec.state.clone());
            forbidden.extend(self.spec.given.iter().cloned());
            forbidden.extend(
                ["CLAUDE_CONFIG_DIR", "CODEX_HOME"]
                    .into_iter()
                    .filter_map(|k| env(k).map(PathBuf::from)),
            );
            let forbidden = setup::private(&home, forbidden);
            let cwd = canonical(&self.spec.cwd).unwrap_or_else(|_| self.spec.cwd.clone());
            let withheld = setup::withheld(request.disabled);
            let bounds = setup::Bounds {
                home: &home,
                cwd: &cwd,
                private: &forbidden,
                writes: reach.writes(),
                withheld: &withheld,
            };
            let shared = setup::select(self.spec.harness, &config, &bounds);
            let shared = setup::place(
                &self.spec.state.join("native"),
                &self.spec.state,
                shared,
                false,
            );
            for item in &shared {
                bind(
                    &mut args,
                    "--ro-bind",
                    &item.source,
                    &config.join(&item.relative),
                );
                places.push((config.join(&item.relative), item.source.clone()));
            }
            shared_check = setup::expected(&config, &shared);
            history.shared = shared;
            Some(history)
        };
        // Legacy Claude account/project metadata must not reappear through a
        // home/whole-computer grant. Authentication lives in .credentials.json.
        let legacy = home.join(".claude.json");
        if !self.helper && self.relay.is_none() && legacy.exists() {
            let profile = self.spec.state.join("claude-profile.json");
            let mut file = sys::history_file(&profile, true).map_err(error)?;
            if file.metadata().map_err(error)?.len() == 0 {
                file.write_all(b"{}").map_err(error)?;
            }
            bind(&mut args, "--bind", &profile, &legacy);
            places.push((legacy.clone(), profile.clone()));
            own_places.push(profile);
            own_files.push(legacy);
        }
        // T3 Code has no sign-in or run files to restore. Mask its state last
        // so a broad mount above it can't put that state back.
        for path in &t3_private {
            cover(&mut args, path);
        }
        // Parent masks stay writable only during construction, so nested
        // scratch/program bind destinations can be created. Seal before exec.
        for path in self
            .spec
            .candidates
            .iter()
            .filter(|p| level(reach, &self.spec.cwd, p) == 0)
            .chain(&private)
            .chain(&t3_private)
            .chain(&socket_folders)
        {
            args.extend(["--remount-ro".into(), path.as_os_str().into()]);
        }
        if let Some(socket) = self
            .relay
            .as_ref()
            .map(Relay::socket)
            .or_else(|| self.proxy.as_ref().map(Proxy::socket))
        {
            bind(
                &mut args,
                "--ro-bind",
                &socket,
                Path::new("/run/ophio-connect.sock"),
            );
        }
        if let Some(disk) = &self.disk {
            disk.configure(&mut args).map_err(error)?;
        }
        args.extend([
            "--chdir".into(),
            self.spec.cwd.as_os_str().into(),
            "--info-fd".into(),
            self.info.as_raw_fd().to_string().into(),
            "--block-fd".into(),
            self.gate_read.as_raw_fd().to_string().into(),
            "--".into(),
            self.shim.as_os_str().into(),
            "run".into(),
            if self.spec.offline {
                "-".into()
            } else {
                "/run/ophio-connect.sock".into()
            },
        ]);
        let mut env: Vec<(String, String)> = if self.relay.is_some() || self.spec.offline {
            vec![]
        } else {
            [
                "HTTPS_PROXY",
                "HTTP_PROXY",
                "ALL_PROXY",
                "https_proxy",
                "http_proxy",
                "all_proxy",
            ]
            .into_iter()
            .map(|k| (k.into(), "http://127.0.0.1:18080".into()))
            .collect()
        };
        for key in ["NO_PROXY", "no_proxy"] {
            env.push((key.into(), "localhost,127.0.0.1".into()));
        }
        if self.relay.is_some() || self.spec.offline {
            env.push((
                "PATH".into(),
                std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into()),
            ));
            env.push(("LANG".into(), "C.UTF-8".into()));
        }
        if self.helper {
            env.push(("PATH".into(), "/usr/bin:/bin".into()));
            env.push(("LANG".into(), "C.UTF-8".into()));
        }
        // Always set, empty when nothing is shared, so a copy in Ophio's own
        // environment never reaches the sandbox's check.
        env.push((setup::VARIABLE.into(), shared_check));
        // Always set, for the same reason. The sockets Øphio puts in on
        // purpose, its tool bridge's, stay reachable.
        env.push((
            crate::shim::SOCKETS.into(),
            if shut_sockets {
                crate::shim::sockets_value(self.spec.always.iter().map(PathBuf::as_path).filter(
                    |path| {
                        use std::os::unix::fs::FileTypeExt;
                        std::fs::metadata(path).is_ok_and(|m| m.file_type().is_socket())
                    },
                ))
            } else {
                String::new()
            },
        ));
        env.push(("HOME".into(), home.to_string_lossy().into_owned()));
        let variable = match self.spec.harness {
            HarnessKind::ClaudeCode => "CLAUDE_CONFIG_DIR",
            HarnessKind::Codex => "CODEX_HOME",
            HarnessKind::Antigravity => antigravity::GEMINI_DIR,
            _ => return Err(error("unsupported provider")),
        };
        if self.spec.harness == HarnessKind::Antigravity && config.to_str().is_none() {
            return Err(error("Antigravity's settings path must be valid UTF-8"));
        }
        env.push((variable.into(), config.to_string_lossy().into_owned()));
        if self.spec.harness == HarnessKind::Antigravity {
            // Where the folder agy is told about really is, for Ophio's own
            // checks: a helper's is mounted from its private folder.
            let state = match &self.native {
                Some(native) => native.path().to_owned(),
                None => self.spec.state.join("native"),
            };
            let state = state
                .to_str()
                .ok_or_else(|| error("Antigravity's settings path must be valid UTF-8"))?;
            env.push((antigravity::GEMINI_STATE.into(), state.into()));
        }
        *self.own.lock().unwrap() = Some(OwnSettings {
            harness: self.spec.harness,
            folder: config,
            files: own_files,
            places,
            own: own::real(own_places),
            cwd: self.spec.cwd.clone(),
        });
        Ok((
            Wrapped {
                program: "/usr/bin/bwrap".into(),
                args,
                env,
                clear_env: self.relay.is_some() || self.spec.offline || self.helper,
                shared_skills: history.as_ref().is_some_and(|h| {
                    h.shared.iter().any(|s| {
                        s.relative.starts_with("skills") || antigravity::is_skill(&s.relative)
                    })
                }),
            },
            history,
        ))
    }
}
pub(crate) fn helper_login(harness: HarnessKind) -> Result<PathBuf, HarnessError> {
    let (var, dot) = match harness {
        HarnessKind::ClaudeCode => ("CLAUDE_CONFIG_DIR", ".claude"),
        HarnessKind::Codex => ("CODEX_HOME", ".codex"),
        _ => return Err(error("unsupported helper account")),
    };
    let dir = if let Ok(path) = std::env::var(var) {
        PathBuf::from(path)
    } else {
        let home = std::env::var("HOME").map_err(|_| error("HOME is required"))?;
        PathBuf::from(home).join(dot)
    };
    helper_login_in(harness, &dir)
}
fn helper_login_in(harness: HarnessKind, dir: &Path) -> Result<PathBuf, HarnessError> {
    let name =
        crate::history::credential(harness).ok_or_else(|| error("unsupported helper account"))?;
    let file = canonical(dir)?.join(name);
    if !file.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(error(
            "the native tool's login file is not available for a read-only helper",
        ));
    }
    Ok(file)
}
fn helper_config_file(path: &Path) -> bool {
    path.is_absolute()
        && path.symlink_metadata().is_ok_and(|m| m.is_file())
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name.ends_with(".json")
                    && ["ophio-mcp-", "ophio-settings-"]
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
            })
}
impl LinuxSandbox {
    /// Sets up a run's sign-in: a copy of its part of the person's sign-in
    /// file at `real`, in the folder `native` the agent sees as its settings
    /// folder, with the same name. The person's file is never mounted: a run
    /// could then read and replace all of it, Claude Code's sign-ins for MCP
    /// servers too, with anything at all. Nothing else of the person's folder
    /// is reached.
    ///
    /// While a run lasts, a chat's or a helper's, the copy and the person's
    /// file are kept in step every [`SIGN_IN_STEP`]: a renewal goes back once it is checked to be
    /// one, and a renewal another conversation's run made comes in, so runs
    /// at once never hold a renewal token already used. [`Self::return_sign_in`]
    /// carries the last renewal back once the run ends. See
    /// [`crate::sign_in::Given`].
    fn give_sign_in(
        &self,
        real: &Path,
        native: &Path,
    ) -> Result<Option<crate::sign_in::Given>, HarnessError> {
        let name = real
            .file_name()
            .ok_or_else(|| error("a sign-in file has a name"))?;
        let shape = crate::sign_in::Shape::named(name)
            .ok_or_else(|| error("unsupported sign-in for this agent"))?;
        let given = crate::sign_in::give(
            &self.spec.state.join(crate::sign_in::RECORD),
            real,
            &native.join(name),
            shape,
        )
        .map_err(|e| error(format!("the agent's sign-in: {e}")))?;
        // A helper's answer is cleared of every sign-in its copy held, the
        // ones it was handed mid-run included (see `helper_held_logins`).
        Ok(given.map(|mut given| {
            if self.helper {
                given.remember();
            }
            given.watch(SIGN_IN_STEP);
            given
        }))
    }

    /// Gives an Antigravity run its part of the person's Google sign-in, in
    /// the conversation's own settings folder where agy looks for it when it
    /// has no keyring, owner-only: the access token alone, renewed first by
    /// `agy` if it runs out soon. `gemini` is the person's agy settings
    /// folder, under `home`; agy's keyring entry is read only for the
    /// account's own home. `native` is the folder the run sees as its own
    /// settings folder. A copy an earlier run left is removed first, so a
    /// run refused here leaves none, and so does a person signed out.
    /// Whatever the agent left in the copy's place is replaced, not followed.
    /// A helper is refused when the person is signed out, and keeps what it
    /// was given for [`Sandbox::helper_renewed_login`].
    /// See [`crate::antigravity_sign_in`].
    fn give_google_sign_in(
        &self,
        agy: &Path,
        home: &Path,
        gemini: &Path,
        native: &Path,
    ) -> Result<(), HarnessError> {
        let failed = |e: io::Error| error(format!("your Google sign-in for Antigravity: {e}"));
        let (folder, name) = antigravity_sign_in::FILE
            .split_once('/')
            .expect("agy's sign-in is in a folder");
        let copy = native.join(folder).join(name);
        let parent = sys::folder(native).map_err(failed)?;
        match sys::folder_at(&parent, folder.as_ref(), false) {
            Ok(_) => crate::sign_in::remove(&copy).map_err(failed)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // Something the agent left in the folder's place goes aside.
            Err(_) => setup::aside(&parent, folder.as_ref()).map_err(failed)?,
        }
        let keyring = antigravity_sign_in::own_home(home);
        let Some(person) = antigravity_sign_in::person(gemini, keyring).map_err(failed)? else {
            if self.helper {
                return Err(error(
                    "Antigravity isn’t signed in with Google on this computer",
                ));
            }
            return Ok(());
        };
        let given =
            antigravity_sign_in::for_sandbox(agy, &person, &self.spec.state).map_err(failed)?;
        drop(person);
        if self.helper {
            *self.google_given.lock().unwrap() = Some(unnamed(&given).map_err(failed)?);
        }
        drop(sys::folder_at(&parent, folder.as_ref(), true).map_err(failed)?);
        // Noted before it is written, so a failure part way still removes it.
        *self.google_sign_in.lock().unwrap() = Some(copy.clone());
        crate::sign_in::place(&copy, &given).map_err(failed)
    }

    /// Removes the copy of the person's Google sign-in an Antigravity run was
    /// given. Nothing goes back: see [`crate::antigravity_sign_in`].
    fn remove_google_sign_in(&self) {
        // Also called while a panic unwinds, so a poisoned lock is no reason
        // to keep the copy.
        let copy = self
            .google_sign_in
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(copy) = copy
            && let Err(e) = crate::sign_in::remove(&copy)
        {
            // The next run in this chat replaces it.
            tracing::warn!(error = %e, "couldn't remove a limited chat's copy of a Google sign-in");
        }
    }

    /// Carries a sign-in the run renewed back over the person's, only over
    /// the one the run was given. One that can't go back yet stays for the
    /// conversation's next run, which tries again.
    fn return_sign_in(&self) -> Result<(), HarnessError> {
        let Some(given) = self.sign_in.lock().unwrap().take() else {
            return Ok(());
        };
        let finished = if self.helper {
            *self.helper_left.lock().unwrap() = Some(given.left());
            let (finished, held) = given.finish_held();
            *self.helper_held.lock().unwrap() = held;
            finished
        } else {
            given.finish()
        };
        finished.map_err(|e| {
            error(if self.helper {
                format!(
                    "Øphio couldn't put the helper's renewed sign-in back on this computer yet ({e}). \
                     It is kept, and Øphio tries again as it next starts."
                )
            } else {
                format!(
                    "Øphio couldn't put the agent's renewed sign-in back on this computer yet ({e}). \
                     It stays for this chat, and its next reply tries again."
                )
            })
        })
    }
}
fn bind(args: &mut Vec<OsString>, mode: &str, source: &Path, destination: &Path) {
    args.extend([
        mode.into(),
        source.as_os_str().into(),
        destination.as_os_str().into(),
    ]);
}
fn cover(args: &mut Vec<OsString>, path: &Path) {
    args.extend(["--tmpfs".into(), path.as_os_str().into()]);
}
/// What the sandbox will have at `path` once bubblewrap has applied `args`.
/// `path`'s folders must be real ones (no links), which is how [`link`] asks.
#[derive(Debug, PartialEq)]
enum Shown {
    /// The host's own entry, through a folder bound onto itself.
    Host,
    /// An entry these arguments make there themselves: a link, a folder or
    /// a mount point.
    Made,
    /// Nothing: the path lies under a covering empty folder.
    Absent,
    /// Something other than the host's entry, under a folder bound from
    /// elsewhere. Nothing may be created there.
    Foreign,
}
fn shown(args: &[OsString], path: &Path) -> Shown {
    let mut shown = Shown::Absent;
    let mut i = 0;
    while i < args.len() {
        let operands = |n: usize| args.get(i + 1..i + 1 + n).unwrap_or_default();
        // Operands of these options are absolute paths, never option names,
        // and the other options' operands ("ALL", descriptor numbers) are
        // not these names either, so stepping one word otherwise is exact.
        let step = match args[i].to_str() {
            Some(
                "--bind" | "--ro-bind" | "--dev-bind" | "--bind-try" | "--ro-bind-try"
                | "--dev-bind-try",
            ) => {
                if let [source, destination] = operands(2)
                    && path.starts_with(destination)
                {
                    shown = if source == destination {
                        Shown::Host
                    } else if path == Path::new(destination) {
                        Shown::Made
                    } else {
                        Shown::Foreign
                    };
                }
                3
            }
            Some("--tmpfs" | "--proc" | "--dev" | "--mqueue" | "--dir") => {
                if let [destination] = operands(1)
                    && path.starts_with(destination)
                {
                    shown = if path == Path::new(destination) {
                        Shown::Made
                    } else {
                        Shown::Absent
                    };
                }
                2
            }
            Some("--symlink") => {
                if let [_, destination] = operands(2)
                    && path.starts_with(destination)
                {
                    shown = if path == Path::new(destination) {
                        Shown::Made
                    } else {
                        Shown::Foreign
                    };
                }
                3
            }
            _ => 1,
        };
        i += step;
    }
    shown
}
/// Make `path`, which the host resolves to `real` through one or more links,
/// resolve the same way inside the sandbox.
///
/// The host's own resolution is walked one name at a time. A link the
/// sandbox will already show (the folder holding it is readable) is left
/// alone and followed, so nothing is placed on top of it; a link it will
/// not show is created there, pointing at that link's real target. Links are
/// only ever created in folders whose own path has no links, under an empty
/// covering folder, so bubblewrap never meets an existing destination, never
/// creates folders through a link, and never writes into a host folder. No
/// file or folder becomes readable that was not already: the real file is
/// bound by its own entry.
fn link(args: &mut Vec<OsString>, path: &Path, real: &Path) -> Result<(), HarnessError> {
    use std::path::Component;
    let failed = |e: io::Error| error(format!("{}: {e}", path.display()));
    let mut at = PathBuf::from("/");
    let mut rest: std::collections::VecDeque<PathBuf> = path
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut hops = 0;
    while let Some(part) = rest.pop_front() {
        match part.components().next() {
            Some(Component::RootDir) => at = PathBuf::from("/"),
            Some(Component::ParentDir) => {
                // Going up needs the folder itself to exist in the sandbox.
                if matches!(shown(args, &at), Shown::Absent) {
                    args.extend(["--dir".into(), at.as_os_str().into()]);
                }
                at.pop();
            }
            Some(Component::Normal(name)) => {
                let entry = at.join(name);
                if !std::fs::symlink_metadata(&entry)
                    .map_err(failed)?
                    .file_type()
                    .is_symlink()
                {
                    at = entry;
                    continue;
                }
                match shown(args, &entry) {
                    Shown::Host => {
                        hops += 1;
                        if hops > 40 {
                            return Err(error(format!("{}: too many links", path.display())));
                        }
                        let text = std::fs::read_link(&entry).map_err(failed)?;
                        for part in text.components().rev() {
                            rest.push_front(PathBuf::from(part.as_os_str()));
                        }
                    }
                    Shown::Made => at = canonical(&entry)?,
                    Shown::Absent => {
                        let target = canonical(&entry)?;
                        bind(args, "--symlink", &target, &entry);
                        at = target;
                    }
                    Shown::Foreign => {
                        return Err(error(format!(
                            "{}: the agent program is reached through a folder the sandbox replaces",
                            path.display()
                        )));
                    }
                }
            }
            _ => {}
        }
    }
    if at != real {
        return Err(error(format!(
            "{}: the agent program changed while its sandbox was prepared",
            path.display()
        )));
    }
    Ok(())
}
/// The folders, in their real spelling, where programs that act as the
/// person commonly keep their Unix sockets: SSH and GnuPG agents and
/// connection sharing, Docker Desktop, Colima, Lima, Rancher Desktop,
/// 1Password's SSH agent, LXD and Incus. Those under `/run` and `/tmp` need
/// none: a sandbox has its own of both.
fn socket_folders(home: &Path) -> Vec<PathBuf> {
    let in_home = [
        ".ssh",
        ".gnupg",
        ".docker",
        ".colima",
        ".lima",
        ".rd",
        ".1password",
    ];
    let elsewhere = ["/var/lib/incus", "/var/lib/lxd", "/var/snap/lxd/common/lxd"];
    let mut folders: Vec<PathBuf> = (in_home.iter().map(|name| home.join(name)))
        .chain(elsewhere.iter().map(PathBuf::from))
        .filter_map(|path| path.canonicalize().ok())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    folders.dedup();
    folders
}
/// The Unix sockets right in the home folder, in their real spelling, such
/// as Bitwarden's SSH agent's.
fn socket_files(home: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    let Ok(home) = home.canonicalize() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&home) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_socket()))
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files
}
fn private_paths(home: &Path) -> Result<Vec<PathBuf>, HarnessError> {
    let mut paths = vec![
        home.join(".local/share/ophio"),
        home.join(".cache/ophio"),
        home.join(".config/ophio"),
    ];
    if let Ok(entries) = std::fs::read_dir(home.join(".config")) {
        for entry in entries {
            let entry = entry.map_err(error)?;
            if entry.file_name().as_encoded_bytes().starts_with(b"ophio") {
                paths.push(entry.path());
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}
/// Whether `args` mount anything strictly inside `path`. A change to
/// `path`'s access during the turn reaches every mount below it, so one
/// placed there with access of its own, such as a read-only program under a
/// writable Home or the agent's writable settings under a read-only one,
/// would lose it.
fn holds_mounts(args: &[OsString], path: &Path) -> bool {
    let mut i = 0;
    while i < args.len() {
        let operands = |n: usize| args.get(i + 1..i + 1 + n).unwrap_or_default();
        // As in `shown`, operands are paths or numbers, never option names.
        let (destination, step) = match args[i].to_str() {
            Some(
                "--bind" | "--ro-bind" | "--dev-bind" | "--bind-try" | "--ro-bind-try"
                | "--dev-bind-try",
            ) => (operands(2).get(1), 3),
            Some("--tmpfs" | "--proc" | "--dev" | "--mqueue" | "--remount-ro") => {
                (operands(1).first(), 2)
            }
            _ => (None, 1),
        };
        if destination.is_some_and(|d| Path::new(d) != path && Path::new(d).starts_with(path)) {
            return true;
        }
        i += step;
    }
    false
}
fn restart(reason: impl ToString) -> Applied {
    Applied::NeedsRestart(reason.to_string())
}
fn mount_failure(e: io::Error) -> Applied {
    if e.raw_os_error() == Some(libc::EBUSY) {
        restart(
            "An open writer prevents a read-only remount. Stop the contained turn to close its descriptors; SIGSTOP alone cannot clear EBUSY.",
        )
    } else if e.raw_os_error() == Some(libc::ENOSYS) {
        // mount_setattr arrived in Linux 5.12.
        restart(
            "This computer's Linux is too old to change a folder's access during a turn (5.12 or newer can), so the change takes effect when the turn ends.",
        )
    } else {
        restart(format!("Mount change failed; stop the contained turn: {e}"))
    }
}

/// The folder `pinned` holds, or why it can't change during the turn.
fn held(pinned: Option<&io::Result<sys::Pinned>>) -> Result<&sys::Pinned, Applied> {
    match pinned {
        Some(Ok(pinned)) => Ok(pinned),
        // openat2 arrived in Linux 5.6, before mount_setattr.
        Some(Err(e)) if e.raw_os_error() == Some(libc::ENOSYS) => {
            Err(mount_failure(io::Error::from_raw_os_error(libc::ENOSYS)))
        }
        _ => Err(restart(
            "this folder could not be held open to change during the turn",
        )),
    }
}

#[async_trait::async_trait]
impl Sandbox for LinuxSandbox {
    fn internet(&self) -> Option<bool> {
        // What the proxy was last told: `update` moves both together.
        Some(!self.spec.offline && self.run.lock().unwrap().reach.internet)
    }
    fn is_managed_helper(&self) -> bool {
        self.helper
    }
    fn managed_helper_writes(&self) -> bool {
        self.helper && self.spec.reach.writes()
    }
    fn helper_login_file(&self) -> Option<File> {
        if !self.helper {
            return None;
        }
        let source = helper_login(self.spec.harness).ok()?;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)
            .ok()?;
        file.metadata().ok()?.is_file().then_some(file)
    }
    fn helper_held_logins(&self) -> io::Result<Vec<File>> {
        if !self.helper {
            return Ok(Vec::new());
        }
        let held = match &*self.sign_in.lock().unwrap() {
            // Asked before the run's end.
            Some(given) => given.held(),
            None => self.helper_held.lock().unwrap().clone(),
        };
        // Asked after the run's end, once its state folder may be gone.
        held.iter().map(|sign_in| unnamed(sign_in)).collect()
    }
    fn helper_renewed_login(&self) -> io::Result<Option<File>> {
        if let Some(left) = self.helper_left.lock().unwrap().take() {
            return left;
        }
        // Antigravity's helper can't renew what it was given: it has no
        // renewal token. What it was given is all it could reveal.
        if let Some(given) = &*self.google_given.lock().unwrap() {
            let mut given = given.try_clone()?;
            io::Seek::rewind(&mut given)?;
            return Ok(Some(given));
        }
        // Asked before the run's end: the copy is still where it was given.
        match &*self.sign_in.lock().unwrap() {
            Some(given) if self.helper => given.left(),
            _ => Ok(None),
        }
    }
    fn relay(&self) -> Option<RelayEndpoint> {
        self.spec.relay.as_ref().map(|relay| RelayEndpoint {
            provider: relay.provider,
            port: 18080,
        })
    }
    fn relay_totals(&self) -> Option<RelayTotals> {
        self.relay.as_ref().map(Relay::totals)
    }
    fn wrap(&self, request: WrapRequest<'_>) -> Result<Wrapped, HarnessError> {
        self.wrap_history(request, None)
    }
    fn wrap_fork(&self, request: WrapRequest<'_>, source: &str) -> Result<Wrapped, HarnessError> {
        if request.resume.is_some() {
            return Err(error("an outside conversation must be copied, not resumed"));
        }
        if self.native.is_some() || self.helper {
            return Err(HarnessError::Unsupported(
                "This sandbox cannot safely copy outside conversations.".into(),
            ));
        }
        self.wrap_history(request, Some(source))
    }
    fn own_settings_file(&self, path: &Path) -> bool {
        self.own
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|own| own.holds(path))
    }
    fn prepare(&self, command: &mut Command) -> io::Result<()> {
        let mut run = self.run.lock().unwrap();
        if !run.wrapped || run.prepared {
            return Err(io::Error::other("wrap then prepare exactly once"));
        }
        sys::inherit(
            command,
            vec![self.info.as_raw_fd(), self.gate_read.as_raw_fd()],
        );
        run.prepared = true;
        Ok(())
    }
    async fn started(&self) -> Result<(), HarnessError> {
        if !self.run.lock().unwrap().prepared {
            return Err(error("prepare must precede started"));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut bytes = [0; 4096];
            let count = self.info.read_at(&mut bytes, 0).map_err(error)?;
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes[..count]) {
                let pid = value["child-pid"]
                    .as_u64()
                    .and_then(|p| u32::try_from(p).ok())
                    .filter(|p| *p > 0)
                    .ok_or_else(|| error("bwrap did not report a child pid"))?;
                // bubblewrap reports its pid before it builds the sandbox.
                // The sandbox's root, and everything found through it, is
                // only the sandbox's once that is done, and the agent can't
                // start until the gate below opens.
                while !sys::built(pid).map_err(error)? {
                    if Instant::now() >= deadline {
                        return Err(error("timed out waiting for bwrap namespace setup"));
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let namespaces = sys::Namespaces::open(pid).map_err(error)?;
                if let Some(disk) = &self.disk {
                    disk.attach(namespaces.root()).map_err(error)?;
                }
                // Only a candidate with none inside it or around it changes
                // without a restart; see `update`.
                let candidates = &self.spec.candidates;
                let mut run = self.run.lock().unwrap();
                let pinned = candidates
                    .iter()
                    .filter(|p| {
                        !candidates
                            .iter()
                            .any(|q| q != *p && (q.starts_with(p) || p.starts_with(q)))
                            && !run.holding.contains(p)
                    })
                    .map(|p| (p.clone(), namespaces.pin(p)))
                    .collect();
                run.namespaces = Some(namespaces);
                run.pinned = pinned;
                drop(run);
                self.gate_write
                    .lock()
                    .unwrap()
                    .write_all(b"1")
                    .map_err(error)?;
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(error("timed out waiting for bwrap namespace setup"));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    async fn update(&self, reach: Reach) -> Applied {
        if self.helper {
            return if reach == self.spec.reach {
                Applied::Applied
            } else {
                restart("A helper's project access cannot change during its run")
            };
        }
        if self.spec.offline
            && (reach.internet || reach.local_network || reach.whole_read || reach.whole_write)
        {
            return Applied::NeedsRestart(
                "Offline sandboxes cannot gain network or whole-computer access".into(),
            );
        }
        let reach = match normalize(reach) {
            Ok(r) => r,
            Err(e) => return restart(e),
        };
        let mut run = self.run.lock().unwrap();
        if self.relay.is_some() && (reach.whole_read || reach.whole_write) {
            return restart("relay runs require explicit folder grants");
        }
        if let Some(proxy) = &self.proxy {
            proxy.update(policy(&reach));
        }
        run.reach.internet = reach.internet;
        run.reach.local_network = reach.local_network;
        if run.restart {
            return restart("a previous filesystem change requires this turn to end");
        }
        if reach.whole_read != run.reach.whole_read || reach.whole_write != run.reach.whole_write {
            run.restart = true;
            return restart("whole-computer access changes require rebuilding the root filesystem");
        }
        if reach
            .read
            .iter()
            .chain(&reach.write)
            .any(|p| !self.spec.candidates.contains(p))
        {
            run.restart = true;
            return restart("folder was not pre-bound as a candidate");
        }
        for path in &self.spec.candidates {
            if level(&reach, &self.spec.cwd, path) == 0
                && level(&run.reach, &self.spec.cwd, path) > 0
            {
                run.restart = true;
                return restart(
                    "read revocation requires ending the contained turn: a cover cannot revoke open descriptors, cwd, or mapped files",
                );
            }
        }
        if run.namespaces.is_none() {
            return restart("sandbox has not started");
        }
        for parent in &self.spec.candidates {
            if self
                .spec
                .candidates
                .iter()
                .any(|p| p != parent && p.starts_with(parent))
                && self.spec.candidates.iter().any(|p| {
                    p.starts_with(parent)
                        && level(&reach, &self.spec.cwd, p) != level(&run.reach, &self.spec.cwd, p)
                })
            {
                run.restart = true;
                return restart("nested project grants require rebuilding mounts");
            }
        }
        for path in &self.spec.candidates {
            let before = level(&run.reach, &self.spec.cwd, path);
            let after = level(&reach, &self.spec.cwd, path);
            use sys::Change::{Read, Uncover, Write};
            let changes: &[sys::Change] = match (before, after) {
                (0, 1) => &[Uncover],
                (0, 2) => &[Uncover, Write],
                (1, 2) => &[Write],
                (2, 1) => &[Read],
                _ => &[],
            };
            if changes.is_empty() {
                continue;
            }
            if run.holding.contains(path) {
                run.restart = true;
                return restart(
                    "this folder holds folders and files the sandbox placed with their own access, so it changes when the turn ends",
                );
            }
            let pinned = match held(run.pinned.get(path)) {
                Ok(pinned) => pinned,
                Err(applied) => {
                    run.restart = true;
                    return applied;
                }
            };
            for change in changes {
                if let Err(e) = run.namespaces.as_ref().unwrap().change(pinned, *change) {
                    run.restart = true;
                    return mount_failure(e);
                }
            }
        }
        run.reach = reach;
        Applied::Applied
    }
    fn session_started(&self, id: &str) -> Result<(), HarnessError> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(error("invalid native session id"));
        }
        let mut run = self.run.lock().unwrap();
        if let Some(history) = &run.history {
            history
                .check_started(id, run.session.as_deref())
                .map_err(error)?;
        }
        run.session = Some(id.into());
        Ok(())
    }
    fn session_history_diverged(&self) -> bool {
        let run = self.run.lock().unwrap();
        run.history_diverged_on_finish || run.history.as_ref().is_some_and(History::newly_diverged)
    }
    async fn finished(&self) -> Result<(), HarnessError> {
        self.remove_google_sign_in();
        let sign_in = self.return_sign_in();
        let mut run = self.run.lock().unwrap();
        if let Some(history) = &run.history {
            let outcome = history.finished(run.session.as_deref()).map_err(|e| {
                error(format!(
                    "Øphio couldn't copy this turn into the agent's own history on this computer ({e})."
                ))
            })?;
            run.history_diverged_on_finish |= matches!(outcome, HistoryOutcome::Diverged);
        }
        sign_in
    }
    async fn connect(&self, addresses: &[SocketAddr]) -> Result<TcpStream, HarnessError> {
        if self.helper {
            return Err(HarnessError::Unsupported(
                "The computer cannot connect to a helper's network.".into(),
            ));
        }
        if addresses.is_empty() || !addresses.iter().all(|a| a.ip().is_loopback()) {
            return Err(error("only the sandbox's own loopback can be reached"));
        }
        let namespaces = match &self.run.lock().unwrap().namespaces {
            Some(namespaces) => namespaces.try_clone().map_err(error)?,
            None => return Err(error("sandbox has not started")),
        };
        let shim = self.held_shim.clone();
        let addresses = addresses.to_vec();
        tokio::task::spawn_blocking(move || namespaces.connect(&shim, &addresses))
            .await
            .map_err(error)?
            .map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A managed helper's own fresh state folder, in `parent`, as its owner
    /// makes one for each helper.
    fn helper_state(parent: &Path) -> PathBuf {
        std::fs::create_dir_all(parent).unwrap();
        tempfile::Builder::new()
            .prefix("helper-")
            .tempdir_in(parent)
            .unwrap()
            .keep()
    }

    fn reach() -> Reach {
        Reach {
            read: vec![],
            write: vec![],
            whole_read: false,
            whole_write: false,
            internet: false,
            local_network: false,
        }
    }
    struct RelayFixture {
        _root: tempfile::TempDir,
        spec: SandboxSpec,
        env: ports::RunEnv,
    }
    impl RelayFixture {
        fn new() -> Self {
            use ports::sandbox::{RelayBudget, RelayPolicy, RelaySpec};
            let root = tempfile::tempdir().unwrap();
            let home = root.path().join("home");
            let cwd = home.join("project");
            let given = home.join("account");
            for path in [&cwd, &given, &home.join(".claude"), &home.join(".codex")] {
                std::fs::create_dir_all(path).unwrap();
            }
            std::fs::write(given.join("auth.json"), "fixture-account-key").unwrap();
            std::fs::write(
                home.join(".claude/.credentials.json"),
                crate::sign_in::shape::fixtures::claude("fixture"),
            )
            .unwrap();
            let key_file = root.path().join("key");
            std::fs::write(&key_file, "fixture-provider-key").unwrap();
            let spec = SandboxSpec {
                offline: false,
                reach: reach(),
                harness: HarnessKind::ClaudeCode,
                cwd,
                state: root.path().join("state"),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![given],
                on_blocked: None,
                relay: Some(RelaySpec {
                    provider: RelayProvider::Anthropic,
                    key_file,
                    budget: RelayBudget {
                        max_requests: 10,
                        max_input_tokens: 1000,
                        max_output_tokens: 1000,
                        deadline: None,
                    },
                    policy: RelayPolicy::default(),
                    log: root.path().join("audit.jsonl"),
                    on_signal: None,
                    inspect: None,
                    test_upstream: None,
                }),
            };
            let env = ports::RunEnv(vec![
                ("HOME".into(), home.to_str().unwrap().into()),
                ("ANTHROPIC_API_KEY".into(), "fixture-account-key".into()),
            ]);
            Self {
                _root: root,
                spec,
                env,
            }
        }
    }
    #[test]
    fn helper_mounts_only_its_project_and_own_writable_sign_in() {
        use std::io::Read;
        let f = RelayFixture::new();
        let home = f.spec.cwd.parent().unwrap();
        let off_project = home.join("account");
        let provider_dirs = [home.join(".claude"), home.join(".codex")];
        let user_skill = provider_dirs[0].join("skills/private-recipe");
        // The configured T3 data sits inside an otherwise legitimate project.
        // Mounting the project must not reveal it, even to a writable helper.
        let custom_t3 = f.spec.cwd.join("custom-t3");
        let t3_private = [home.join(".t3"), custom_t3.clone()].map(|root| {
            ["userdata", "dev", "caches"].map(|folder| {
                let path = root.join(folder);
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("private"), "fixture").unwrap();
                path
            })
        });
        std::fs::create_dir_all(&user_skill).unwrap();
        std::fs::write(provider_dirs[0].join("settings.json"), "fixture-settings").unwrap();
        use crate::sign_in::shape::fixtures::{claude, claude_renewed, codex};
        std::fs::write(provider_dirs[1].join("auth.json"), codex("acct", "u", "a")).unwrap();
        std::fs::write(provider_dirs[1].join("config.toml"), "fixture-settings").unwrap();
        for (harness, provider_dir, writes) in [
            (HarnessKind::ClaudeCode, &provider_dirs[0], false),
            (HarnessKind::ClaudeCode, &provider_dirs[0], true),
            (HarnessKind::Codex, &provider_dirs[1], false),
            (HarnessKind::Codex, &provider_dirs[1], true),
        ] {
            let mut spec = f.spec.clone();
            spec.state = helper_state(&f.spec.state);
            let state = spec.state.clone();
            spec.harness = harness;
            spec.relay = None;
            spec.given.clear();
            if writes {
                spec.reach.write.push(spec.cwd.clone());
            }
            let box_ = LinuxSandbox::helper(spec, "/usr/bin/true".into(), None).unwrap();
            assert!(box_.is_managed_helper());
            assert_eq!(box_.managed_helper_writes(), writes);
            assert!(matches!(
                box_.wrap_fork(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/usr/bin/true"),
                        visible: &[],
                        env: &ports::RunEnv::default(),
                        resume: None,
                    },
                    "outside-source",
                ),
                Err(HarnessError::Unsupported(_))
            ));
            let (wrapped, history) = box_
                .build_with_env(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/usr/bin/true"),
                        visible: &[],
                        env: &ports::RunEnv::default(),
                        resume: None,
                    },
                    &box_.spec.reach,
                    None,
                    |key| match key {
                        "HOME" => home.to_str().map(str::to_owned),
                        "T3CODE_HOME" => custom_t3.to_str().map(str::to_owned),
                        "OPENAI_API_KEY" | "OPHIO_OWNER_SOCKET" => Some("fixture-secret".into()),
                        _ => None,
                    },
                    true,
                )
                .unwrap();
            assert!(wrapped.clear_env);
            assert!(history.is_none() && !wrapped.shared_skills);
            assert!(!wrapped.env.iter().any(|(_, v)| v == "fixture-secret"));
            let bindings: Vec<_> = wrapped
                .args
                .windows(3)
                .filter(|w| w[0] == "--bind" || w[0] == "--ro-bind")
                .collect();
            let provider_bindings: Vec<_> = bindings
                .iter()
                .filter(|w| {
                    provider_dirs
                        .iter()
                        .any(|dir| Path::new(&w[1]).starts_with(dir))
                })
                .collect();
            let auth = crate::history::credential(harness).unwrap();
            let (person, given, renewed) = match harness {
                HarnessKind::Codex => (
                    codex("acct", "u", "a"),
                    codex("acct", "u", "a"),
                    codex("acct", "u", "b"),
                ),
                _ => (
                    claude("fixture"),
                    claude_renewed("fixture"),
                    claude_renewed("renewed"),
                ),
            };
            // The person's sign-in file is never mounted: the helper is
            // given a copy of its part of it, in its own folder.
            assert!(provider_bindings.is_empty(), "writes={writes}");
            let native = bindings
                .iter()
                .find(|w| w[0] == "--bind" && w[2] == "/run/ophio-provider")
                .unwrap();
            // Where `settle` finds it.
            assert_eq!(Path::new(&native[1]), state.join("native"));
            let copy = Path::new(&native[1]).join(auth);
            assert_eq!(std::fs::read(&copy).unwrap(), given);
            let mut left = Vec::new();
            box_.helper_renewed_login()
                .unwrap()
                .unwrap()
                .read_to_end(&mut left)
                .unwrap();
            assert_eq!(left, given);
            // Kept in step like a chat: another run's renewal is handed to
            // it, and its answer is cleared of that one too.
            let (handed_person, handed) = match harness {
                HarnessKind::Codex => (codex("acct", "u", "h"), codex("acct", "u", "h")),
                _ => (claude("handed"), claude_renewed("handed")),
            };
            let real = provider_dir.join(auth);
            std::fs::write(&real, &handed_person).unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while std::fs::read(&copy).unwrap() != handed {
                assert!(std::time::Instant::now() < deadline, "never handed");
                std::thread::sleep(Duration::from_millis(50));
            }
            let held: Vec<Vec<u8>> = box_
                .helper_held_logins()
                .unwrap()
                .into_iter()
                .map(|mut file| {
                    let mut held = Vec::new();
                    file.read_to_end(&mut held).unwrap();
                    held
                })
                .collect();
            assert_eq!(held, [given.clone(), handed.clone()]);
            // Codex renews by renaming a new file over its copy; the end
            // of the run carries it back, and keeps the copy readable
            // for the helper's answer to be cleared of it.
            let renewing = Path::new(&native[1]).join("renewing");
            std::fs::write(&renewing, &renewed).unwrap();
            std::fs::rename(&renewing, &copy).unwrap();
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(box_.finished())
                .unwrap();
            assert!(!copy.exists());
            // Then, as the helper's owner does before the answer goes out,
            // its state folder is settled and removed: what the answer is
            // cleared of doesn't need it.
            settle(&state).unwrap();
            std::fs::remove_dir_all(&state).unwrap();
            let back: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&real).unwrap()).unwrap();
            let renewed_json: serde_json::Value = serde_json::from_slice(&renewed).unwrap();
            match harness {
                HarnessKind::Codex => assert_eq!(back["tokens"], renewed_json["tokens"]),
                _ => {
                    assert_eq!(back["claudeAiOauth"], renewed_json["claudeAiOauth"]);
                    assert!(back.get("mcpOAuth").is_some(), "the person's others stay");
                }
            }
            let mut left = Vec::new();
            box_.helper_renewed_login()
                .unwrap()
                .unwrap()
                .read_to_end(&mut left)
                .unwrap();
            assert_eq!(left, renewed);
            let held: Vec<Vec<u8>> = box_
                .helper_held_logins()
                .unwrap()
                .into_iter()
                .map(|mut file| {
                    let mut held = Vec::new();
                    file.read_to_end(&mut held).unwrap();
                    held
                })
                .collect();
            // The last renewal too, which is also what the run left.
            assert_eq!(held, [given.clone(), handed.clone(), renewed.clone()]);
            std::fs::write(&real, &person).unwrap();
            let project_bind = wrapped
                .args
                .windows(3)
                .position(|w| {
                    w[0] == if writes { "--bind" } else { "--ro-bind" }
                        && w[1] == box_.spec.cwd.as_os_str()
                        && w[2] == box_.spec.cwd.as_os_str()
                })
                .unwrap();
            for path in t3_private.iter().flatten() {
                let where_arg = |flag| {
                    wrapped
                        .args
                        .windows(2)
                        .position(|w| w[0] == flag && w[1] == path.as_os_str())
                        .unwrap_or_else(|| panic!("missing {flag} for {}", path.display()))
                };
                let mask = where_arg("--tmpfs");
                let seal = where_arg("--remount-ro");
                assert!(project_bind < mask && mask < seal, "{}", path.display());
            }
            for dir in &provider_dirs {
                assert!(
                    wrapped
                        .args
                        .windows(2)
                        .any(|w| { w[0] == "--tmpfs" && w[1] == dir.as_os_str() })
                );
            }
            assert!(!bindings.iter().any(|w| {
                Path::new(&w[1]).starts_with(&off_project)
                    || Path::new(&w[1]) == Path::new("/etc")
                    || Path::new(&w[1]) == Path::new("/etc/passwd")
            }));
        }
    }

    /// A helper's renewal that can't go back as it ends waits in its state
    /// folder, where settling it finds it, through its sandbox going, until
    /// it can.
    #[test]
    fn a_helpers_renewal_that_cant_go_back_yet_waits_in_its_state_to_be_settled() {
        use crate::sign_in::shape::fixtures::codex;
        use std::os::unix::fs::PermissionsExt;
        let f = RelayFixture::new();
        let home = f.spec.cwd.parent().unwrap();
        let real = home.join(".codex/auth.json");
        std::fs::write(&real, codex("acct", "u", "a")).unwrap();
        std::fs::write(home.join(".codex/config.toml"), "fixture-settings").unwrap();
        let mut spec = f.spec.clone();
        spec.harness = HarnessKind::Codex;
        spec.relay = None;
        spec.given.clear();
        spec.state = helper_state(&f.spec.state);
        let state = spec.state.clone();
        let box_ = LinuxSandbox::helper(spec, "/usr/bin/true".into(), None).unwrap();
        box_.build_with_env(
            WrapRequest {
                disabled: &ports::Disabled::default(),
                program: Path::new("/usr/bin/true"),
                visible: &[],
                env: &ports::RunEnv::default(),
                resume: None,
            },
            &box_.spec.reach,
            None,
            |key| match key {
                "HOME" => home.to_str().map(str::to_owned),
                _ => None,
            },
            true,
        )
        .unwrap();
        let copy = state.join("native/auth.json");
        assert_eq!(std::fs::read(&copy).unwrap(), codex("acct", "u", "a"));
        // The person's file can't be read as the helper renews and ends.
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&real).is_ok() {
            // Run with the power to read anything: nothing to show here.
            return;
        }
        let renewed = codex("acct", "u", "b");
        std::fs::write(&copy, &renewed).unwrap();
        let ended = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(box_.finished())
            .unwrap_err()
            .to_string();
        assert!(ended.contains("the helper's renewed sign-in"), "{ended}");
        // Neither settling it while it still can't, nor the sandbox going,
        // loses it.
        assert!(settle(&state).is_err());
        drop(box_);
        assert_eq!(std::fs::read(&copy).unwrap(), renewed);
        assert!(state.join(crate::sign_in::RECORD).exists());
        // Once it can, settling carries it back and leaves no copy.
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        settle(&state).unwrap();
        let back: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&real).unwrap()).unwrap();
        let renewed: serde_json::Value = serde_json::from_slice(&renewed).unwrap();
        assert_eq!(back["tokens"], renewed["tokens"]);
        assert!(!copy.exists());
        assert!(!state.join(crate::sign_in::RECORD).exists());
    }

    #[tokio::test]
    async fn helper_refuses_extra_grants_and_cannot_be_widened() {
        let f = RelayFixture::new();
        let mut spec = f.spec.clone();
        spec.relay = None;
        spec.given.clear();
        let mut extra = spec.clone();
        extra
            .reach
            .write
            .push(f.spec.cwd.parent().unwrap().to_owned());
        assert!(LinuxSandbox::helper(extra, "/usr/bin/true".into(), None).is_err());
        let box_ = LinuxSandbox::helper(spec, "/usr/bin/true".into(), None).unwrap();
        let mut greater = reach();
        greater.write.push(f.spec.cwd.clone());
        assert!(matches!(
            box_.update(greater).await,
            Applied::NeedsRestart(_)
        ));
        let mut greater = reach();
        greater.internet = true;
        assert!(matches!(
            box_.update(greater).await,
            Applied::NeedsRestart(_)
        ));
    }

    #[test]
    fn antigravity_helper_reads_only_its_project_with_only_an_access_token() {
        use std::io::Read;
        let f = RelayFixture::new();
        let home = f.spec.cwd.parent().unwrap().to_owned();
        let gemini = home.join(antigravity::HOME_DIR);
        std::fs::create_dir_all(gemini.join("antigravity-cli")).unwrap();
        let real = gemini.join(antigravity_sign_in::FILE);
        let token =
            br#"{"token":{"access_token":"fixture-access","refresh_token":"fixture-renewal"}}"#;
        std::fs::write(&real, token).unwrap();
        let mut spec = f.spec.clone();
        spec.harness = HarnessKind::Antigravity;
        spec.relay = None;
        spec.given.clear();
        let build = |sandbox: &LinuxSandbox| {
            sandbox.build_with_env(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &ports::RunEnv::default(),
                    resume: None,
                },
                &sandbox.spec.reach,
                None,
                |key| match key {
                    "HOME" => home.to_str().map(str::to_owned),
                    "GEMINI_API_KEY" | "OPHIO_OWNER_SOCKET" => Some("fixture-secret".into()),
                    _ => None,
                },
                true,
            )
        };
        let mut first = spec.clone();
        first.state = helper_state(&spec.state);
        let box_ = LinuxSandbox::helper(first, "/usr/bin/true".into(), None).unwrap();
        assert!(box_.is_managed_helper() && !box_.managed_helper_writes());
        let (wrapped, history) = build(&box_).unwrap();
        assert!(wrapped.clear_env && history.is_none());
        assert!(!wrapped.env.iter().any(|(_, v)| v == "fixture-secret"));
        let bindings: Vec<_> = wrapped
            .args
            .windows(3)
            .filter(|w| w[0] == "--bind" || w[0] == "--ro-bind")
            .collect();
        // The project, read-only, and nothing of the person's agy folder.
        assert!(bindings.iter().any(|w| w[0] == "--ro-bind"
            && w[1] == box_.spec.cwd.as_os_str()
            && w[2] == box_.spec.cwd.as_os_str()));
        assert!(
            !bindings
                .iter()
                .any(|w| w[0] == "--bind" && w[1] == box_.spec.cwd.as_os_str())
        );
        assert!(
            !bindings
                .iter()
                .any(|w| Path::new(&w[1]).starts_with(&gemini))
        );
        // agy is told its own empty folder, and Ophio checks where that is.
        let native = bindings
            .iter()
            .find(|w| w[0] == "--bind" && w[2] == "/run/ophio-provider")
            .map(|w| PathBuf::from(&w[1]))
            .unwrap();
        let told = |key: &str| {
            wrapped
                .env
                .iter()
                .rev()
                .find(|(k, _)| k == key)
                .map(|(_, v)| PathBuf::from(v))
        };
        assert_eq!(
            told(antigravity::GEMINI_DIR).unwrap(),
            Path::new("/run/ophio-provider")
        );
        assert_eq!(told(antigravity::GEMINI_STATE).unwrap(), native);
        // The access token alone, never the renewal token.
        let given = br#"{"token":{"access_token":"fixture-access"}}"#;
        let copy = native.join(antigravity_sign_in::FILE);
        assert_eq!(std::fs::read(&copy).unwrap(), given);
        let left = || {
            let mut text = Vec::new();
            box_.helper_renewed_login()
                .unwrap()
                .expect("what the helper was given")
                .read_to_end(&mut text)
                .unwrap();
            text
        };
        assert_eq!(left(), given);
        // Whatever agy leaves in the copy's place, what it was given is still
        // known once the copy is gone, and the person's sign-in is untouched.
        std::fs::write(&copy, b"fixture-other").unwrap();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(box_.finished())
            .unwrap();
        assert!(!copy.exists());
        assert_eq!(left(), given);
        assert_eq!(std::fs::read(&real).unwrap(), token);

        // Signed out, a helper doesn't start without a sign-in.
        std::fs::remove_file(&real).unwrap();
        let mut spec = spec;
        spec.state = helper_state(&spec.state);
        let box_ = LinuxSandbox::helper(spec, "/usr/bin/true".into(), None).unwrap();
        let refused = build(&box_).unwrap_err();
        assert!(refused.to_string().contains("isn’t signed in"), "{refused}");
        assert!(box_.helper_renewed_login().unwrap().is_none());
    }

    #[test]
    fn antigravity_cannot_use_another_providers_model_relay() {
        for provider in [RelayProvider::Anthropic, RelayProvider::OpenAi] {
            let f = RelayFixture::new();
            let mut spec = f.spec;
            spec.harness = HarnessKind::Antigravity;
            spec.relay.as_mut().unwrap().provider = provider;
            let error = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap_err();
            assert!(error.to_string().contains("relay provider does not match"));
        }
    }
    #[test]
    fn offline_mounts_no_egress_socket_and_uses_fresh_provider_state() {
        let f = RelayFixture::new();
        let mut spec = f.spec.clone();
        spec.offline = true;
        spec.relay = None;
        spec.given.clear();
        let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap();
        assert!(sandbox.proxy.is_none());
        assert!(sandbox.relay.is_none());
        let (wrapped, history) = sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/bin/sh"),
                    visible: &[],
                    env: &f.env,
                    resume: None,
                },
                &reach(),
                None,
            )
            .unwrap();
        assert!(history.is_none());
        assert!(wrapped.clear_env);
        assert!(!wrapped.args.iter().any(|a| a == "/run/ophio-connect.sock"));
        assert!(
            !wrapped
                .env
                .iter()
                .any(|(k, _)| k.contains("PROXY") && k != "NO_PROXY")
        );
    }
    #[test]
    fn offline_starts_with_no_provider_directory_in_a_fresh_home() {
        let f = RelayFixture::new();
        let home = f._root.path().join("fresh-home");
        std::fs::create_dir(&home).unwrap();
        for harness in [
            HarnessKind::Codex,
            HarnessKind::ClaudeCode,
            HarnessKind::Antigravity,
        ] {
            let mut spec = f.spec.clone();
            spec.offline = true;
            spec.relay = None;
            spec.given.clear();
            spec.harness = harness;
            let env = ports::RunEnv(vec![
                ("HOME".into(), home.to_string_lossy().into_owned()),
                (
                    "CODEX_HOME".into(),
                    home.join(".codex").to_string_lossy().into_owned(),
                ),
                (
                    "CLAUDE_CONFIG_DIR".into(),
                    home.join(".claude").to_string_lossy().into_owned(),
                ),
            ]);
            let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap();
            let (wrapped, history) = sandbox
                .build(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/bin/sh"),
                        visible: &[],
                        env: &env,
                        resume: None,
                    },
                    &reach(),
                    None,
                )
                .unwrap();
            assert!(history.is_none());
            let expected = match harness {
                HarnessKind::ClaudeCode => "CLAUDE_CONFIG_DIR",
                HarnessKind::Codex => "CODEX_HOME",
                HarnessKind::Antigravity => antigravity::GEMINI_DIR,
                _ => unreachable!(),
            };
            assert!(
                wrapped
                    .env
                    .iter()
                    .any(|(key, value)| { key == expected && value == "/run/ophio-provider" })
            );
            // Nothing is shared, and the check list says so whatever Ophio's
            // own environment holds.
            assert!(
                wrapped
                    .env
                    .iter()
                    .any(|(key, value)| key == setup::VARIABLE && value.is_empty())
            );
        }
        assert!(!home.join(".codex").exists());
        assert!(!home.join(".claude").exists());
        assert!(!home.join(antigravity::HOME_DIR).exists());
    }
    #[test]
    fn relay_mounts_no_accounts_login_folders_key_or_log_and_has_no_proxy() {
        let f = RelayFixture::new();
        let mut spec = f.spec.clone();
        spec.reach.internet = true;
        spec.reach.local_network = true;
        let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap();
        assert!(sandbox.proxy.is_none());
        assert!(sandbox.relay.is_some());
        assert_eq!(sandbox.relay().unwrap().port, 18080);
        let (wrapped, history) = sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &f.env,
                    resume: None,
                },
                &f.spec.reach,
                None,
            )
            .unwrap();
        assert!(history.is_none());
        assert!(wrapped.clear_env);
        assert!(
            !wrapped
                .env
                .iter()
                .any(|(k, _)| k.ends_with("API_KEY") || k == "HTTPS_PROXY")
        );
        assert!(
            wrapped
                .env
                .iter()
                .any(|(k, v)| k == "CLAUDE_CONFIG_DIR" && v == "/run/ophio-provider")
        );
        let relay = f.spec.relay.as_ref().unwrap();
        let args: Vec<_> = wrapped.args.iter().map(PathBuf::from).collect();
        for bind in args
            .windows(3)
            .filter(|w| w[0] == Path::new("--bind") || w[0] == Path::new("--ro-bind"))
        {
            for secret in [&relay.key_file, &relay.log, &f.spec.given[0]] {
                assert!(
                    !secret.starts_with(&bind[1]),
                    "{} exposes {}",
                    bind[1].display(),
                    secret.display()
                );
            }
            assert!(!bind[1].ends_with(".credentials.json"));
            assert!(!bind[1].ends_with("auth.json"));
        }
    }
    #[test]
    fn relay_refuses_explicit_or_parent_mounts_exposing_credentials_or_logs() {
        for kind in [
            "key",
            "key-parent",
            "log",
            "given",
            "provider",
            "visible",
            "whole",
        ] {
            let f = RelayFixture::new();
            let mut spec = f.spec.clone();
            let key = spec.relay.as_ref().unwrap().key_file.clone();
            let mut visible = vec![];
            match kind {
                "key" => spec.always.push(key.clone()),
                "key-parent" => spec.always.push(key.parent().unwrap().to_owned()),
                "log" => {
                    let log = spec.relay.as_ref().unwrap().log.clone();
                    std::fs::write(&log, "").unwrap();
                    spec.always.push(log);
                }
                "given" => spec.always.extend(spec.given.clone()),
                "provider" => spec.always.push(spec.cwd.parent().unwrap().join(".claude")),
                "visible" => visible.push(key),
                _ => spec.reach.whole_read = true,
            }
            let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into());
            if kind == "whole" {
                assert!(sandbox.is_err());
                continue;
            }
            assert!(
                sandbox
                    .unwrap()
                    .build(
                        WrapRequest {
                            disabled: &ports::Disabled::default(),
                            program: Path::new("/usr/bin/true"),
                            visible: &visible,
                            env: &f.env,
                            resume: None,
                        },
                        &f.spec.reach,
                        None,
                    )
                    .is_err(),
                "{kind}"
            );
        }
    }
    #[test]
    fn cwd_is_always_readable_and_write_implies_read() {
        let cwd = Path::new("/project");
        let mut r = reach();
        assert_eq!(level(&r, cwd, cwd), 1);
        assert_eq!(level(&r, cwd, Path::new("/project/child")), 1);
        assert_eq!(level(&r, cwd, Path::new("/other")), 0);
        r.write.push("/other".into());
        assert_eq!(level(&r, cwd, Path::new("/other/sub")), 2);
    }
    #[test]
    fn busy_requires_closing_writers_not_suspending_them() {
        assert!(
            matches!(mount_failure(io::Error::from_raw_os_error(libc::EBUSY)), Applied::NeedsRestart(reason) if reason.contains("SIGSTOP") && reason.contains("close"))
        );
    }
    #[test]
    fn unsaved_resume_keeps_plain_words_and_other_history_errors_keep_detail() {
        for kind in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
            let f = RelayFixture::new();
            let mut spec = f.spec.clone();
            spec.relay = None;
            spec.harness = kind;
            let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
            let build = || {
                sandbox.build(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/usr/bin/true"),
                        visible: &[],
                        env: &f.env,
                        resume: Some("one"),
                    },
                    &reach(),
                    None,
                )
            };
            let HarnessError::SpawnFailed(why) = build().unwrap_err() else {
                panic!("expected a start refusal");
            };
            assert_eq!(why, crate::history::Unsaved.to_string());
            let broken = f.spec.state.join(if kind == HarnessKind::ClaudeCode {
                "claude-history/projects"
            } else {
                "native/sessions"
            });
            if broken.exists() {
                std::fs::remove_dir_all(&broken).unwrap();
            }
            std::os::unix::fs::symlink("missing", &broken).unwrap();
            let HarnessError::SpawnFailed(why) = build().unwrap_err() else {
                panic!("expected a start refusal");
            };
            assert!(why.starts_with("native history: "), "{why}");
            assert!(!why.contains(&crate::history::Unsaved.to_string()));
        }
    }
    #[test]
    fn a_missing_agent_settings_folder_is_made_owner_only() {
        missing_settings_folder(".claude", HarnessKind::ClaudeCode, "CLAUDE_CONFIG_DIR");
    }

    #[test]
    fn missing_parents_of_agent_settings_are_made_owner_only() {
        missing_settings_folder(
            "settings/claude",
            HarnessKind::ClaudeCode,
            "CLAUDE_CONFIG_DIR",
        );
        missing_settings_folder("settings/codex", HarnessKind::Codex, "CODEX_HOME");
    }

    fn missing_settings_folder(relative: &str, harness: HarnessKind, variable: &str) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let config = home.join(relative);
        let cwd = dir.path().join("project");
        for path in [&home, &cwd] {
            std::fs::create_dir_all(path).unwrap();
        }
        let spec = SandboxSpec {
            offline: false,
            reach: reach(),
            harness,
            cwd: cwd.clone(),
            state: dir.path().join("state"),
            always: vec![],
            programs: vec![],
            candidates: vec![],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        };
        let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
        let env = ports::harness::RunEnv(vec![
            ("HOME".into(), home.to_str().unwrap().into()),
            (variable.into(), config.to_str().unwrap().into()),
        ]);
        sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &env,
                    resume: None,
                },
                &reach(),
                None,
            )
            .unwrap();
        for folder in config.ancestors().take_while(|p| *p != home) {
            let mode = std::fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
    #[test]
    fn only_what_the_agent_writes_in_its_own_settings_is_its_own() {
        for harness in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
            let dir = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(dir.path()).unwrap();
            let home = root.join("home");
            let claude = harness == HarnessKind::ClaudeCode;
            let config = home.join(if claude { ".claude" } else { ".codex" });
            let cwd = root.join("project");
            let state = root.join("state");
            for path in [&config, &cwd] {
                std::fs::create_dir_all(path).unwrap();
            }
            let instructions = if claude { "CLAUDE.md" } else { "AGENTS.md" };
            std::fs::write(config.join(instructions), "the person's own").unwrap();
            let credential = crate::history::credential(harness).unwrap();
            std::fs::write(config.join(credential), "{}").unwrap();
            std::fs::write(home.join(".claude.json"), "{}").unwrap();
            let spec = SandboxSpec {
                offline: false,
                reach: reach(),
                harness,
                cwd: cwd.clone(),
                state: state.clone(),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![],
                relay: None,
                on_blocked: None,
            };
            let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
            // As the agent names it, and where it really lands.
            let (note, kept) = if claude {
                (
                    config.join("projects/-p/memory/note.md"),
                    state.join("claude-history/projects/-p/memory/note.md"),
                )
            } else {
                (
                    config.join("memories/note.md"),
                    state.join("native/memories/note.md"),
                )
            };
            std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
            std::fs::write(&kept, "remember this").unwrap();
            assert!(
                !sandbox.own_settings_file(&note),
                "not known before it is built"
            );
            let env = ports::harness::RunEnv(vec![("HOME".into(), home.to_str().unwrap().into())]);
            let (_, history) = sandbox
                .build(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/usr/bin/true"),
                        visible: &[],
                        env: &env,
                        resume: None,
                    },
                    &reach(),
                    None,
                )
                .unwrap();
            assert!(
                history
                    .unwrap()
                    .shared
                    .iter()
                    .any(|s| s.relative == Path::new(instructions))
            );
            // What bubblewrap leaves where it mounts a file of the person's.
            for name in [instructions, credential] {
                std::fs::write(state.join("native").join(name), "").unwrap();
            }
            std::fs::write(cwd.join("lib.rs"), "fn main() {}").unwrap();
            assert!(sandbox.own_settings_file(&note), "{harness:?}");
            assert!(sandbox.own_settings_file(&home.join(".claude.json")));
            for path in [
                config.join(instructions),
                config.join(credential),
                cwd.join("lib.rs"),
                config.join("missing.md"),
            ] {
                assert!(!sandbox.own_settings_file(&path), "{}", path.display());
            }
        }
    }
    #[tokio::test]
    async fn antigravity_is_given_a_copy_of_the_google_sign_in_and_no_session_bus() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let gemini = home.join(antigravity::HOME_DIR);
        let cwd = root.join("project");
        let state = root.join("state");
        let token = br#"{"token":{"access_token":"a","refresh_token":"r"}}"#;
        std::fs::create_dir_all(gemini.join("antigravity-cli")).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        let real = gemini.join(antigravity_sign_in::FILE);
        std::fs::write(&real, token).unwrap();
        let copy = state.join("native").join(antigravity_sign_in::FILE);
        let run = |planted: Option<&dyn Fn()>| {
            let spec = SandboxSpec {
                offline: false,
                reach: reach(),
                harness: HarnessKind::Antigravity,
                cwd: cwd.clone(),
                state: state.clone(),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![],
                relay: None,
                on_blocked: None,
            };
            let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
            if let Some(plant) = planted {
                plant();
            }
            let env = ports::harness::RunEnv(vec![
                ("HOME".into(), home.to_str().unwrap().into()),
                (
                    "DBUS_SESSION_BUS_ADDRESS".into(),
                    "unix:path=/run/user/1/bus".into(),
                ),
            ]);
            let (wrapped, _) = sandbox
                .build(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: Path::new("/usr/bin/true"),
                        visible: &[],
                        env: &env,
                        resume: None,
                    },
                    &reach(),
                    None,
                )
                .unwrap();
            assert!(
                wrapped
                    .args
                    .windows(2)
                    .any(|w| w[0] == "--unsetenv" && w[1] == "DBUS_SESSION_BUS_ADDRESS"),
                "the bus's address isn't passed on"
            );
            // Where agy's settings really are, for the adapter to check.
            assert!(wrapped.env.iter().any(
                |(k, v)| k == antigravity::GEMINI_STATE && Path::new(v) == state.join("native")
            ));
            // Nothing of the person's settings folder is mounted: the
            // conversation's own is, where agy looks.
            assert!(!wrapped.args.windows(2).any(|w| {
                ["--bind", "--ro-bind"].iter().any(|f| w[0] == *f)
                    && Path::new(&w[1]).starts_with(&gemini)
            }));
            sandbox
        };
        // The access token alone: never the renewal token.
        let given = br#"{"token":{"access_token":"a"}}"#;
        let sandbox = run(None);
        assert_eq!(std::fs::read(&copy).unwrap(), given);
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "owner-only");
        // Whatever agy writes there, nothing goes back, and the copy goes.
        std::fs::write(&copy, br#"{"token":{"access_token":"b"}}"#).unwrap();
        sandbox.finished().await.unwrap();
        assert!(!copy.exists());
        assert_eq!(std::fs::read(&real).unwrap(), token);

        // A run that never gets to finish, refused or given up on after its
        // command was made, leaves none either.
        let sandbox = run(None);
        assert!(copy.exists());
        drop(sandbox);
        assert!(!copy.exists(), "dropped without finishing");

        // Nor does one refused while the copy is made: an earlier run's
        // goes first.
        std::fs::write(&real, b"not a sign-in").unwrap();
        std::fs::write(&copy, given).unwrap();
        let sandbox = LinuxSandbox::new(
            SandboxSpec {
                offline: false,
                reach: reach(),
                harness: HarnessKind::Antigravity,
                cwd: cwd.clone(),
                state: state.clone(),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![],
                relay: None,
                on_blocked: None,
            },
            PathBuf::from("/usr/bin/true"),
        )
        .unwrap();
        let refused = sandbox.build(
            WrapRequest {
                disabled: &ports::Disabled::default(),
                program: Path::new("/usr/bin/true"),
                visible: &[],
                env: &ports::harness::RunEnv(vec![("HOME".into(), home.to_str().unwrap().into())]),
                resume: None,
            },
            &reach(),
            None,
        );
        assert!(refused.is_err(), "a sign-in agy couldn't use is refused");
        assert!(!copy.exists(), "and leaves no earlier copy behind");
        drop(sandbox);
        std::fs::write(&real, token).unwrap();

        // A link the agent left where the copy goes is replaced, not followed.
        let elsewhere = root.join("elsewhere");
        std::fs::write(&elsewhere, "the agent's").unwrap();
        let plant = || std::os::unix::fs::symlink(&elsewhere, &copy).unwrap();
        let sandbox = run(Some(&plant));
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"the agent's");
        assert!(!std::fs::symlink_metadata(&copy).unwrap().is_symlink());
        sandbox.finished().await.unwrap();
        assert!(elsewhere.exists());

        // So is a file in place of agy's settings folder for it.
        let folder = state.join("native/antigravity-cli");
        let plant = || {
            std::fs::remove_dir_all(&folder).unwrap();
            std::fs::write(&folder, "not a folder").unwrap();
        };
        let sandbox = run(Some(&plant));
        assert_eq!(std::fs::read(&copy).unwrap(), given);
        sandbox.finished().await.unwrap();

        // Signed out: a copy an unfinished run left doesn't keep the chat
        // signed in.
        std::fs::remove_file(&real).unwrap();
        let plant = || std::fs::write(&copy, token).unwrap();
        let sandbox = run(Some(&plant));
        assert!(!copy.exists());
        sandbox.finished().await.unwrap();
    }

    /// A copy a run left when the companion stopped mid-run is removed as
    /// the companion starts again; nothing else in the state folders is, and
    /// a link there isn't followed.
    #[test]
    fn stale_copies_of_the_google_sign_in_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        let states = dir.path().join("sandboxes");
        let copy = |task: &str| {
            states
                .join(task)
                .join("native")
                .join(antigravity_sign_in::FILE)
        };
        for task in ["one", "two"] {
            std::fs::create_dir_all(copy(task).parent().unwrap()).unwrap();
        }
        std::fs::write(copy("one"), "sign-in").unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&elsewhere, "the person's").unwrap();
        std::os::unix::fs::symlink(&elsewhere, copy("two")).unwrap();
        let kept = states.join("one/native/antigravity-cli/history.db");
        std::fs::write(&kept, "kept").unwrap();
        std::fs::write(states.join("not-a-folder"), "kept").unwrap();
        sweep(&states);
        assert!(!copy("one").exists());
        assert!(std::fs::symlink_metadata(copy("two")).is_err());
        assert_eq!(std::fs::read(&elsewhere).unwrap(), b"the person's");
        assert!(kept.exists());
        sweep(&dir.path().join("none"));
    }
    #[test]
    fn command_masks_candidates_and_binds_only_native_history() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let config = home.join(".claude");
        let cwd = dir.path().join("project");
        let other = dir.path().join("other");
        for path in [&config, &cwd, &other] {
            std::fs::create_dir_all(path).unwrap();
        }
        let spec = SandboxSpec {
            offline: false,
            reach: reach(),
            harness: HarnessKind::ClaudeCode,
            cwd: cwd.clone(),
            state: dir.path().join("state"),
            always: vec![],
            programs: vec![],
            candidates: vec![other.clone()],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        };
        let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
        let env = ports::harness::RunEnv(vec![
            ("HOME".into(), home.to_str().unwrap().into()),
            ("CLAUDE_CONFIG_DIR".into(), config.to_str().unwrap().into()),
        ]);
        let (wrapped, history) = sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &env,
                    resume: None,
                },
                &reach(),
                None,
            )
            .unwrap();
        let args: Vec<_> = wrapped
            .args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(3)
                .any(|w| w == ["--ro-bind", cwd.to_str().unwrap(), cwd.to_str().unwrap()])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--tmpfs", other.to_str().unwrap()])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--remount-ro", other.to_str().unwrap()])
        );
        assert!(!args.windows(3).any(|w| w == ["--ro-bind", "/", "/"]));
        assert!(args.iter().any(|s| s == "--unshare-net"));
        assert!(args.iter().any(|s| s == "--info-fd"));
        assert!(
            history
                .unwrap()
                .binds
                .iter()
                .any(|(_, p)| p == &config.join("projects"))
        );
        assert_eq!(
            wrapped
                .env
                .iter()
                .filter(|(k, _)| k.to_ascii_lowercase().ends_with("_proxy"))
                .count(),
            8
        );
        assert!(
            sandbox
                .wrap(WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &env,
                    resume: None
                })
                .is_ok()
        );
        assert!(
            sandbox
                .wrap(WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &env,
                    resume: None
                })
                .is_err()
        );
    }
    #[test]
    fn given_account_folders_show_through_private_data() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let config = home.join(".claude");
        let cwd = dir.path().join("project");
        let data = dir.path().join("data");
        let github = data.join("accounts/config/github");
        let gone = data.join("accounts/runs/signed-out.json");
        for path in [&config, &cwd, &github] {
            std::fs::create_dir_all(path).unwrap();
        }
        let spec = SandboxSpec {
            offline: false,
            reach: reach(),
            harness: HarnessKind::ClaudeCode,
            cwd,
            state: dir.path().join("state"),
            always: vec![],
            programs: vec![],
            candidates: vec![],
            private: vec![data.clone()],
            given: vec![github.clone(), gone.clone()],
            relay: None,
            on_blocked: None,
        };
        let sandbox = LinuxSandbox::new(spec, PathBuf::from("/usr/bin/true")).unwrap();
        let env = ports::harness::RunEnv(vec![
            ("HOME".into(), home.to_str().unwrap().into()),
            ("CLAUDE_CONFIG_DIR".into(), config.to_str().unwrap().into()),
        ]);
        let (wrapped, _) = sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: Path::new("/usr/bin/true"),
                    visible: &[],
                    env: &env,
                    resume: None,
                },
                &reach(),
                None,
            )
            .unwrap();
        let args: Vec<_> = wrapped
            .args
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let at = |w: &[&str]| args.windows(w.len()).position(|x| x == w);
        let github = github.to_str().unwrap();
        let masked = at(&["--tmpfs", data.to_str().unwrap()]).expect("private data masked");
        let shown = at(&["--ro-bind", github, github]).expect("sign-in folder shown");
        assert!(
            masked < shown,
            "shown after the mask, so the mask can't hide it"
        );
        assert!(!args.iter().any(|a| a == gone.to_str().unwrap()));
    }
    #[test]
    fn symlinked_codex_keeps_its_native_helper_beside_the_executed_binary() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let cwd = home.join("project");
        let native = dir.path().join("install/bin");
        let alias_dir = home.join("bin");
        for path in [&cwd, &native, &alias_dir] {
            std::fs::create_dir_all(path).unwrap();
        }
        let codex = native.join("codex");
        let helper = native.join("codex-code-mode-host");
        for executable in [&codex, &helper] {
            std::fs::write(executable, b"native executable fixture").unwrap();
            std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let alias = alias_dir.join("codex");
        symlink(&codex, &alias).unwrap();
        let spec = SandboxSpec {
            offline: true,
            reach: reach(),
            harness: HarnessKind::Codex,
            cwd,
            state: dir.path().join("state"),
            always: vec![],
            programs: vec![],
            candidates: vec![],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        };
        let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap();
        let env = ports::RunEnv(vec![("HOME".into(), home.to_string_lossy().into_owned())]);
        let (wrapped, _) = sandbox
            .build(
                WrapRequest {
                    disabled: &ports::Disabled::default(),
                    program: &alias,
                    visible: &[],
                    env: &env,
                    resume: None,
                },
                &reach(),
                None,
            )
            .unwrap();
        let args: Vec<_> = wrapped.args.iter().map(PathBuf::from).collect();
        assert!(
            args.windows(3)
                .any(|w| { w[0] == Path::new("--symlink") && w[1] == codex && w[2] == alias })
        );
        assert!(
            args.windows(3)
                .any(|w| { w[0] == Path::new("--ro-bind") && w[1] == helper && w[2] == helper })
        );
        assert!(
            !args
                .windows(3)
                .any(|w| { w[0] == Path::new("--ro-bind") && w[1] == codex && w[2] == alias })
        );
    }
    /// A Codex install with its helper, and a home folder to reach it from.
    struct Install {
        _dir: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
        codex: PathBuf,
        helper: PathBuf,
    }
    impl Install {
        fn new() -> Self {
            Self::within(&std::env::temp_dir())
        }
        fn within(base: &Path) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir_in(base).unwrap();
            let root = dir.path().canonicalize().unwrap();
            let home = root.join("home");
            let native = root.join("install/bin");
            for path in [&home.join("project"), &home.join("bin"), &native] {
                std::fs::create_dir_all(path).unwrap();
            }
            let codex = native.join("codex");
            let helper = native.join("codex-code-mode-host");
            for executable in [&codex, &helper] {
                std::fs::write(executable, b"native executable fixture").unwrap();
                std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            Self {
                _dir: dir,
                root,
                home,
                codex,
                helper,
            }
        }
        fn args(&self, reach: Reach, program: &Path) -> Vec<PathBuf> {
            let spec = SandboxSpec {
                offline: true,
                reach: reach.clone(),
                harness: HarnessKind::Codex,
                cwd: self.home.join("project"),
                state: self.root.join("state"),
                always: vec![],
                programs: vec![],
                candidates: vec![],
                private: vec![],
                given: vec![],
                relay: None,
                on_blocked: None,
            };
            let sandbox = LinuxSandbox::new(spec, "/usr/bin/true".into()).unwrap();
            let env = ports::RunEnv(vec![(
                "HOME".into(),
                self.home.to_string_lossy().into_owned(),
            )]);
            let (wrapped, _) = sandbox
                .build(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program,
                        visible: &[],
                        env: &env,
                        resume: None,
                    },
                    &sandbox.spec.reach,
                    None,
                )
                .unwrap();
            wrapped.args.iter().map(PathBuf::from).collect()
        }
    }
    fn has(args: &[PathBuf], op: &str, source: &Path, destination: &Path) -> bool {
        args.windows(3)
            .any(|w| w[0] == Path::new(op) && w[1] == source && w[2] == destination)
    }
    /// Whether any operation puts something at `path`.
    fn touches(args: &[PathBuf], path: &Path) -> bool {
        args.windows(3).any(|w| {
            ["--symlink", "--ro-bind", "--bind"]
                .iter()
                .any(|op| w[0] == Path::new(op))
                && w[2] == path
        })
    }
    fn reading(folder: &Path) -> Reach {
        Reach {
            read: vec![folder.to_owned()],
            ..reach()
        }
    }
    #[test]
    fn the_agent_is_kept_from_sockets_made_outside_by_the_kernel_or_hidden_folders() {
        let f = Install::new();
        for folder in [".ssh", ".docker/run", ".1password"] {
            std::fs::create_dir_all(f.home.join(folder)).unwrap();
        }
        let agent = f.home.join(".bitwarden-ssh-agent.sock");
        let _agent = std::os::unix::net::UnixListener::bind(&agent).unwrap();
        let bridge = f.root.join("bridge.sock");
        let _bridge = std::os::unix::net::UnixListener::bind(&bridge).unwrap();
        // A folder the person granted on its own is theirs to share.
        let granted = f.home.join(".1password");
        let spec = SandboxSpec {
            offline: true,
            reach: reading(&f.home),
            harness: HarnessKind::Codex,
            cwd: f.home.join("project"),
            state: f.root.join("state"),
            always: vec![bridge.clone()],
            programs: vec![],
            candidates: vec![f.home.clone(), granted.clone()],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        };
        let env = ports::RunEnv(vec![("HOME".into(), f.home.to_string_lossy().into_owned())]);
        for shut in [true, false] {
            let sandbox = LinuxSandbox::new(spec.clone(), "/usr/bin/true".into()).unwrap();
            let (wrapped, _) = sandbox
                .build_with_env(
                    WrapRequest {
                        disabled: &ports::Disabled::default(),
                        program: &f.codex,
                        visible: &[],
                        env: &env,
                        resume: None,
                    },
                    &sandbox.spec.reach,
                    None,
                    |_| None,
                    shut,
                )
                .unwrap();
            let sockets = wrapped
                .env
                .iter()
                .find(|(key, _)| key == crate::shim::SOCKETS)
                .map(|(_, value)| value.as_str());
            let hidden = |path: &Path| {
                wrapped
                    .args
                    .windows(2)
                    .any(|w| w[0] == "--tmpfs" && w[1] == path.as_os_str())
                    && wrapped
                        .args
                        .windows(2)
                        .any(|w| w[0] == "--remount-ro" && w[1] == path.as_os_str())
            };
            let nulled = wrapped
                .args
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/dev/null" && w[2] == agent.as_os_str());
            if shut {
                // The tool bridge's socket, put in on purpose, stays reachable.
                assert_eq!(sockets, Some(format!("own\n{}", bridge.display()).as_str()));
                assert!(!hidden(&f.home.join(".ssh")) && !hidden(&f.home.join(".docker")));
                assert!(!nulled);
            } else {
                assert_eq!(sockets, Some(""));
                assert!(hidden(&f.home.join(".ssh")) && hidden(&f.home.join(".docker")));
                assert!(!hidden(&granted));
                assert!(nulled, "a socket right in the home folder is covered");
            }
        }
    }
    #[test]
    fn a_shortcut_in_a_readable_folder_is_left_to_the_hosts_own_link() {
        use std::os::unix::fs::symlink;
        for relative in [false, true] {
            let f = Install::new();
            let alias = f.home.join("bin/codex");
            if relative {
                symlink("../../install/bin/codex", &alias).unwrap();
            } else {
                symlink(&f.codex, &alias).unwrap();
            }
            let args = f.args(reading(&f.home), &alias);
            // A link or a bind there meets the host's own link and stops the run.
            assert!(!touches(&args, &alias), "relative {relative}: {args:?}");
            assert!(has(&args, "--ro-bind", &f.codex, &f.codex));
            assert!(has(&args, "--ro-bind", &f.helper, &f.helper));
        }
    }
    #[test]
    fn a_shortcut_under_whole_computer_read_is_left_to_the_hosts_own_link() {
        use std::os::unix::fs::symlink;
        // Whole-computer read still masks these host folders. Choose a writable
        // location independently of the test binary, which may itself be in /tmp.
        // Canonicalize first so a symlink into a masked folder cannot qualify.
        let masked = ["/tmp", "/run", "/dev", "/proc"];
        let base = [
            Some(std::env::temp_dir()),
            std::env::var_os("HOME").map(PathBuf::from),
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
            Some(PathBuf::from("/var/tmp")),
        ]
        .into_iter()
        .flatten()
        .find_map(|candidate| {
            let candidate = candidate.canonicalize().ok()?;
            if masked.iter().any(|p| candidate.starts_with(p)) {
                return None;
            }
            tempfile::tempdir_in(candidate).ok()
        })
        .expect("whole-computer read fixture needs a writable, unmasked host folder");
        assert!(!masked.iter().any(|p| base.path().starts_with(p)));
        let f = Install::within(base.path());
        let alias = f.home.join("bin/codex");
        symlink("../../install/bin/codex", &alias).unwrap();
        let whole = Reach {
            whole_read: true,
            ..reach()
        };
        let args = f.args(whole, &alias);
        assert!(!touches(&args, &alias), "{args:?}");
        assert!(has(&args, "--ro-bind", &f.codex, &f.codex));
    }
    #[test]
    fn a_real_file_reached_through_a_folder_link_runs_as_the_real_file() {
        use std::os::unix::fs::symlink;
        let f = Install::new();
        let tools = f.home.join("tools");
        symlink(f.root.join("install"), &tools).unwrap();
        let program = tools.join("bin/codex");
        // Hidden: the folder link is made, not the file bound onto the alias.
        let args = f.args(reach(), &program);
        assert!(has(&args, "--symlink", &f.root.join("install"), &tools));
        assert!(!touches(&args, &program), "{args:?}");
        assert!(has(&args, "--ro-bind", &f.codex, &f.codex));
        assert!(has(&args, "--ro-bind", &f.helper, &f.helper));
        // Readable: the host's own folder link is already there.
        let args = f.args(reading(&f.home), &program);
        assert!(!touches(&args, &tools) && !touches(&args, &program));
        assert!(has(&args, "--ro-bind", &f.codex, &f.codex));
    }
    #[test]
    fn a_shown_shortcut_whose_way_passes_a_hidden_link_gets_only_that_link() {
        use std::os::unix::fs::symlink;
        let f = Install::new();
        let versions = f.root.join("opt");
        std::fs::create_dir_all(&versions).unwrap();
        std::fs::rename(f.root.join("install"), versions.join("1.0")).unwrap();
        let current = versions.join("current");
        symlink("1.0", &current).unwrap();
        let alias = f.home.join("bin/codex");
        symlink(current.join("bin/codex"), &alias).unwrap();
        let codex = versions.join("1.0/bin/codex");
        let args = f.args(reading(&f.home), &alias);
        assert!(!touches(&args, &alias), "{args:?}");
        assert!(has(&args, "--symlink", &versions.join("1.0"), &current));
        assert!(has(&args, "--ro-bind", &codex, &codex));
    }
    #[test]
    fn a_shortcut_behind_private_data_is_made_there_and_not_left_dangling() {
        use std::os::unix::fs::symlink;
        // Read: Home, but the shortcut sits under a folder kept private.
        let f = Install::new();
        let private = f.home.join(".local/share/ophio/agents");
        std::fs::create_dir_all(&private).unwrap();
        let alias = private.join("codex");
        symlink(&f.codex, &alias).unwrap();
        let args = f.args(reading(&f.home), &alias);
        assert!(has(&args, "--symlink", &f.codex, &alias), "{args:?}");
    }
    #[test]
    fn what_the_sandbox_shows_follows_the_last_operation_over_a_path() {
        let args: Vec<OsString> = [
            "--tmpfs",
            "/",
            "--ro-bind",
            "/h",
            "/h",
            "--tmpfs",
            "/h/p",
            "--ro-bind",
            "/h/p/s",
            "/h/p/s",
            "--bind",
            "/x",
            "/h/y",
            "--symlink",
            "/t",
            "/h/p/l",
            "--cap-drop",
            "ALL",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        for (path, expected) in [
            ("/a", Shown::Absent),
            ("/h", Shown::Host),
            ("/h/q", Shown::Host),
            ("/h/p", Shown::Made),
            ("/h/p/q", Shown::Absent),
            ("/h/p/s/q", Shown::Host),
            ("/h/y", Shown::Made),
            ("/h/y/q", Shown::Foreign),
            ("/h/p/l", Shown::Made),
        ] {
            assert_eq!(shown(&args, Path::new(path)), expected, "{path}");
        }
    }
    #[test]
    fn a_kernel_without_live_mount_changes_says_so() {
        let Applied::NeedsRestart(reason) =
            mount_failure(io::Error::from_raw_os_error(libc::ENOSYS))
        else {
            panic!("a failed change must end the turn");
        };
        assert!(reason.contains("too old"), "{reason}");
        // Nor can it hold a folder open to change it.
        let failed = Err(io::Error::from_raw_os_error(libc::ENOSYS));
        let Err(Applied::NeedsRestart(reason)) = held(Some(&failed)) else {
            panic!("a folder that wasn't held can't change");
        };
        assert!(reason.contains("too old"), "{reason}");
        let failed = Err(io::Error::from_raw_os_error(libc::ENOENT));
        let Err(Applied::NeedsRestart(reason)) = held(Some(&failed)) else {
            panic!("a folder that wasn't held can't change");
        };
        assert!(reason.contains("could not be held open"), "{reason}");
    }
    #[test]
    fn a_folder_holds_only_mounts_strictly_inside_it() {
        let args: Vec<OsString> = [
            "--ro-bind",
            "/home/you/a",
            "/home/you/a",
            "--ro-bind",
            "/data/f",
            "/home/you/a/f",
            "--tmpfs",
            "/home/you/b",
            "--chdir",
            "/home/you/c/d",
        ]
        .map(OsString::from)
        .to_vec();
        assert!(holds_mounts(&args, Path::new("/home/you/a")));
        assert!(holds_mounts(&args, Path::new("/home/you")));
        assert!(!holds_mounts(&args, Path::new("/home/you/a/f")));
        assert!(!holds_mounts(&args, Path::new("/home/you/b")));
        assert!(!holds_mounts(&args, Path::new("/home/you/c")));
        assert!(!holds_mounts(&args, Path::new("/home/you/ab")));
    }
    #[test]
    fn accepts_nested_candidates_for_restart_based_changes() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let spec = SandboxSpec {
            offline: false,
            reach: reach(),
            harness: HarnessKind::Codex,
            cwd: nested,
            state: dir.path().join("state"),
            always: vec![],
            programs: vec![],
            candidates: vec![dir.path().to_owned()],
            private: vec![],
            given: vec![],
            relay: None,
            on_blocked: None,
        };
        assert!(LinuxSandbox::new(spec, "/usr/bin/true".into()).is_ok());
    }
}
