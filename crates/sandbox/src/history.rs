// SPDX-License-Identifier: Apache-2.0
use protocol::capability::HarnessKind;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

const ANTIGRAVITY_CONVERSATIONS: &str = "antigravity-cli/conversations";

pub const DIRECTORIES: &[&str] = &[
    "projects",
    "todos",
    "file-history",
    "shell-snapshots",
    "session-env",
    "debug",
];

/// The agent never saved the conversation a turn would carry on from.
#[derive(Debug)]
pub struct Unsaved;
impl std::fmt::Display for Unsaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The agent didn't save this conversation's earlier turns, so it can't carry on from them. Start a new conversation to go on.")
    }
}
impl std::error::Error for Unsaved {}

#[derive(Debug, PartialEq, Eq)]
pub enum HistoryOutcome {
    Saved,
    /// The split was found during this run.
    Diverged,
    /// An earlier run already found and reported the split.
    AlreadyApart,
}

#[derive(Debug)]
pub struct History {
    pub binds: Vec<(PathBuf, PathBuf)>,
    layout: Layout,
    local: PathBuf,
    real: PathBuf,
    records: PathBuf,
    resume: Option<String>,
    /// The source ID is kept in host-only state, even if a failed run leaves
    /// its seed in the private agent folder. It is never a writeback target.
    fork_source: Option<String>,
    forking: bool,
    diverged: bool,
    /// The split was recorded by an earlier run, which already reported it.
    known_apart: bool,
    /// The person's own instructions and skills this run reads, held open
    /// until it ends. See [`crate::setup`].
    pub shared: Vec<crate::setup::Shared>,
}

#[derive(Debug)]
enum Layout {
    Claude(PathBuf),
    Codex,
    /// Antigravity's conversations stay in the run's own state: ACP checks
    /// the exact session ID, and its layout and shared provider index aren't
    /// verified, so nothing is seeded from or written back to the host.
    Antigravity,
}

impl Layout {
    fn validate_id(&self, id: &str) -> io::Result<()> {
        if id.is_empty()
            || id.len() > 128
            || !id.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || b == b'-'
                    || (b == b'_' && matches!(self, Self::Claude(_) | Self::Antigravity))
            })
        {
            return Err(io::Error::other("invalid native session id"));
        }
        Ok(())
    }

    fn files(&self, root: &Path, id: &str) -> io::Result<Vec<PathBuf>> {
        match self {
            Self::Claude(project) => {
                let path = root.join(project).join(format!("{id}.jsonl"));
                Ok(open_if_present(&path)?.map(|_| path).into_iter().collect())
            }
            Self::Codex => session_files(root, id),
            Self::Antigravity => Ok(Vec::new()),
        }
    }

    fn fork_files(&self, root: &Path, id: &str) -> io::Result<Vec<PathBuf>> {
        match self {
            Self::Claude(_) => {
                // Discovery looks across project folders, which may be named by
                // a different spelling of the same project path. Only look at
                // direct transcript files, never any subagent or index files.
                let projects = root.join("projects");
                let (_directory, entries) = match crate::sys::history_entries(&projects) {
                    Ok(entries) => entries,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
                    Err(e) => return Err(e),
                };
                let name = format!("{id}.jsonl");
                let mut files = Vec::new();
                for entry in entries {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        let path = projects.join(entry.file_name()).join(&name);
                        if open_if_present(&path)?.is_some() {
                            files.push(path);
                        }
                    }
                }
                Ok(files)
            }
            Self::Codex => self.files(root, id),
            Self::Antigravity => Ok(Vec::new()),
        }
    }

    fn is_fork_seed(&self, source: &str, path: &Path) -> bool {
        let Some(name) = path.file_stem().map(OsStrExt::as_bytes) else {
            return false;
        };
        match self {
            Self::Claude(_) => name.eq_ignore_ascii_case(source.as_bytes()),
            Self::Codex => name
                .get(name.len().saturating_sub(source.len() + 1)..)
                .and_then(|suffix| suffix.strip_prefix(b"-"))
                .is_some_and(|id| id.eq_ignore_ascii_case(source.as_bytes())),
            Self::Antigravity => false,
        }
    }

    fn transcript(&self, root: &Path, id: &str) -> io::Result<Option<PathBuf>> {
        let mut files = self.files(root, id)?;
        if files.len() > 1 {
            // A Codex ID identifies one rollout. Don't guess which one to resume.
            return Err(io::Error::other(
                "more than one rollout for this native session",
            ));
        }
        Ok(files.pop())
    }
}

/// Match Claude Code's spelling of the canonical working folder. It replaces
/// each non-ASCII UTF-16 unit (not each Rust character) with a dash. For a
/// long name it appends the base-36 hash of the *original* path, not the slug.
fn claude_project_slug(cwd: &str) -> String {
    const PREFIX: usize = 200;
    let mut slug = String::new();
    let mut hash = 0i32;
    let mut long = false;
    for (index, unit) in cwd.encode_utf16().enumerate() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
        if index < PREFIX {
            let character = u8::try_from(unit)
                .ok()
                .filter(u8::is_ascii_alphanumeric)
                .map_or('-', char::from);
            slug.push(character);
        } else {
            long = true;
        }
    }
    if long {
        let mut value = hash.unsigned_abs();
        let mut reversed = ['0'; 6]; // Even the magnitude of i32::MIN fits.
        let mut length = 0;
        loop {
            reversed[length] = char::from_digit(value % 36, 36).unwrap();
            length += 1;
            value /= 36;
            if value == 0 {
                break;
            }
        }
        slug.push('-');
        slug.extend(reversed[..length].iter().rev());
    }
    slug
}

/// The agent's sign-in file, by its name in the agent's own settings folder.
pub fn credential(kind: HarnessKind) -> Option<&'static str> {
    match kind {
        HarnessKind::Codex => Some("auth.json"),
        HarnessKind::ClaudeCode => Some(".credentials.json"),
        // Antigravity's host login store has no verified file we can share.
        _ => None,
    }
}

impl History {
    /// Native state belongs to this conversation. Only the provider credential
    /// file is shared to write; global sessions, settings, hooks, MCP servers,
    /// plugins and databases are not. The person's own instructions and skills
    /// are shared too, read-only, by [`crate::setup`], placed after these.
    /// The credential's entry names the person's file and where the agent
    /// looks for it: a Mac links it, and Linux mounts it, except that Linux
    /// gives a Codex run a copy of it instead (see [`crate::sign_in::give`]).
    pub fn isolated(
        kind: HarnessKind,
        config: &Path,
        state: &Path,
        cwd: &Path,
        resume: Option<&str>,
    ) -> io::Result<Self> {
        Self::open(kind, config, state, cwd, resume, None)
    }

    pub fn fork(
        kind: HarnessKind,
        config: &Path,
        state: &Path,
        cwd: &Path,
        source: &str,
    ) -> io::Result<Self> {
        Self::open(kind, config, state, cwd, None, Some(source))
    }

    fn open(
        kind: HarnessKind,
        config: &Path,
        state: &Path,
        cwd: &Path,
        resume: Option<&str>,
        fork: Option<&str>,
    ) -> io::Result<Self> {
        if fork.is_some() && (config.starts_with(state) || state.starts_with(config)) {
            return Err(io::Error::other(
                "the provider folder overlaps the private conversation state",
            ));
        }
        if !matches!(
            kind,
            HarnessKind::ClaudeCode | HarnessKind::Codex | HarnessKind::Antigravity
        ) {
            return Err(io::Error::other("no native history policy for this agent"));
        }
        if fork.is_some() && kind == HarnessKind::Antigravity {
            // Antigravity has no hand-off from outside conversations.
            return Err(io::Error::other(
                "Antigravity conversations can't be copied in",
            ));
        }
        let native = state.join("native");
        crate::sys::directories(&native)?;
        let mut binds = vec![(native.clone(), config.to_owned())];
        if let Some(name) = credential(kind) {
            let auth = config.join(name);
            if auth.exists() {
                // Validate the file without reading its contents.
                drop(crate::sys::history_file(&auth, false)?);
                binds.push((auth, config.join(name)));
            }
        }
        if kind == HarnessKind::Antigravity {
            if let Some(id) = resume {
                Layout::Antigravity.validate_id(id)?;
                // Carrying on needs this conversation's own private copy.
                drop(
                    crate::sys::folder(&native.join(ANTIGRAVITY_CONVERSATIONS)).map_err(|e| {
                        if e.kind() == io::ErrorKind::NotFound {
                            io::Error::new(e.kind(), Unsaved)
                        } else {
                            e
                        }
                    })?,
                );
            }
            return Ok(Self {
                binds,
                layout: Layout::Antigravity,
                local: native.clone(),
                real: config.to_owned(),
                records: state.join("native-history-writeback/antigravity"),
                resume: None,
                fork_source: None,
                forking: false,
                diverged: false,
                known_apart: false,
                shared: Vec::new(),
            });
        }
        let mut history = if kind == HarnessKind::ClaudeCode {
            let mut history = Self::claude(config, state, cwd, resume)?;
            binds.append(&mut history.binds);
            history.binds = binds;
            history
        } else {
            // Keep Codex's sqlite index and rollouts in `native`. Seed only
            // the requested rollout, never its database.
            Self {
                binds,
                layout: Layout::Codex,
                local: native.join("sessions"),
                real: config.join("sessions"),
                records: state.join("native-history-writeback/codex"),
                resume: resume.map(str::to_owned),
                fork_source: None,
                forking: false,
                diverged: false,
                known_apart: false,
                shared: Vec::new(),
            }
        };
        let record = state.join("native-history-writeback/.fork-source");
        history.fork_source = history.read_fork_source(&record)?;
        if let Some(source) = fork {
            history.seed_fork(source, &record)?;
            return Ok(history);
        }
        // The ordinary turn does not need the outside transcript. Clean up
        // any seed left by a process that ended before normal writeback.
        history.discard_seed();
        history.prepare()
    }

    fn claude(config: &Path, state: &Path, cwd: &Path, resume: Option<&str>) -> io::Result<Self> {
        let local = state.join("claude-history");
        let mut binds = Vec::new();
        for name in DIRECTORIES {
            let source = local.join(name);
            crate::sys::directories(&source)?;
            binds.push((source, config.join(name)));
        }
        let history = local.join("history.jsonl");
        drop(crate::sys::history_file(&history, true)?);
        binds.push((history, config.join("history.jsonl")));
        let slug = claude_project_slug(&cwd.to_string_lossy());
        // Records live outside the folders mounted for the agent.
        let records = state.join("native-history-writeback/claude").join(&slug);
        Ok(Self {
            binds,
            layout: Layout::Claude(PathBuf::from("projects").join(slug)),
            local,
            real: config.to_owned(),
            records,
            resume: resume.map(str::to_owned),
            fork_source: None,
            forking: false,
            diverged: false,
            known_apart: false,
            shared: Vec::new(),
        })
    }

    fn read_fork_source(&self, record: &Path) -> io::Result<Option<String>> {
        let Some(file) = open_if_present(record)? else {
            return Ok(None);
        };
        let mut id = String::new();
        file.take(129).read_to_string(&mut id)?;
        self.layout.validate_id(&id)?;
        Ok(Some(id))
    }

    fn seed_fork(&mut self, id: &str, record: &Path) -> io::Result<()> {
        self.layout.validate_id(id)?;
        let mut sources = self.layout.fork_files(&self.real, id)?;
        if sources.len() > 1 {
            return Err(io::Error::other(
                "more than one transcript for this outside session",
            ));
        }
        let source = sources
            .pop()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, Unsaved))?;
        let input = crate::sys::history_file(&source, false)?;
        let source_len = input.metadata()?.len();
        let target = match &self.layout {
            Layout::Claude(project) => self.local.join(project).join(format!("{id}.jsonl")),
            Layout::Codex => self
                .local
                .join(source.strip_prefix(&self.real).map_err(io::Error::other)?),
            // Never reached: opening refuses to copy one in.
            Layout::Antigravity => {
                return Err(io::Error::other(
                    "Antigravity conversations can't be copied in",
                ));
            }
        };
        // Persist the prohibition before the seed becomes visible to any run.
        crate::sys::directories(record.parent().unwrap())?;
        if self.fork_source.is_none() {
            create_history_if(record, |file| file.write_all(id.as_bytes()), || Ok(true))?;
            self.fork_source = self.read_fork_source(record)?;
        }
        if self.fork_source.as_deref() != Some(id) {
            return Err(io::Error::other(
                "this conversation already has a different outside source",
            ));
        }
        self.clear_seed()?;
        crate::sys::directories(target.parent().unwrap())?;
        if !create_history_if(
            &target,
            |output| {
                // The outside agent may keep appending. Seed only the bytes
                // present at open, then let both copies progress separately.
                if copy_bytes(input.take(source_len), output)?.len != source_len {
                    return Err(io::Error::other(
                        "the outside transcript was shortened while it was copied",
                    ));
                }
                Ok(())
            },
            || Ok(true),
        )? {
            return Err(io::Error::other("the private seed path is already in use"));
        }
        self.forking = true;
        Ok(())
    }

    fn clear_seed(&self) -> io::Result<()> {
        let Some(id) = &self.fork_source else {
            return Ok(());
        };
        for path in self.layout.fork_files(&self.local, id)? {
            let parent = crate::sys::folder(path.parent().unwrap())?;
            match crate::sys::remove_at(&parent, path.file_name().unwrap(), false) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        Ok(())
    }

    pub fn check_started(&self, id: &str, previous: Option<&str>) -> io::Result<()> {
        self.check_session(id)?;
        if self.forking {
            if previous.is_some_and(|previous| previous != id) {
                return Err(io::Error::other("the agent changed the copied session ID"));
            }
            if previous.is_none() && !self.outside_fork_absent(id)? {
                return Err(io::Error::other(
                    "the copied session ID is already in use outside Øphio",
                ));
            }
        }
        Ok(())
    }

    fn check_session(&self, id: &str) -> io::Result<()> {
        self.layout.validate_id(id)?;
        if self
            .fork_source
            .as_ref()
            .is_some_and(|source| source.eq_ignore_ascii_case(id))
        {
            return Err(io::Error::other(
                "the original outside session cannot be used as the copy",
            ));
        }
        Ok(())
    }

    fn check_seed_path(&self, path: &Path) -> io::Result<()> {
        if self
            .fork_source
            .as_ref()
            .is_some_and(|id| self.layout.is_fork_seed(id, path))
        {
            // A partial Codex ID can match the same rollout filename.
            return Err(io::Error::other(
                "refusing to use the outside session seed as a copy",
            ));
        }
        Ok(())
    }

    fn prepare(mut self) -> io::Result<Self> {
        let Some(id) = &self.resume else {
            return Ok(self);
        };
        self.check_session(id)?;
        let record = self.records.join(id);
        let baseline = Baseline::read(&record)?;
        let local = self.layout.transcript(&self.local, id)?;
        if let Some(local) = &local {
            self.check_seed_path(local)?;
        }
        if baseline == Some(Baseline::Diverged) {
            if local.is_none() {
                return Err(io::Error::new(io::ErrorKind::NotFound, Unsaved));
            }
            self.diverged = true;
            self.known_apart = true;
        } else if let Some(local) = local {
            let destination = self
                .real
                .join(local.strip_prefix(&self.local).map_err(io::Error::other)?);
            let current = self.current(id, &destination)?;
            // Older private copies have no baseline. Only an exact match can
            // establish one without risking someone's unrecorded outside turns.
            let baseline = match (baseline, &current) {
                (None, Current::Present(real))
                    if Fingerprint::read(crate::sys::history_file(&local, false)?)? == *real =>
                {
                    let baseline = Baseline::Known(*real);
                    baseline.save(&record)?;
                    Some(baseline)
                }
                (baseline, _) => baseline,
            };
            if !current.allows(baseline) {
                Baseline::Diverged.save(&record)?;
                self.diverged = true;
            }
        } else {
            let source = self
                .layout
                .transcript(&self.real, id)?
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, Unsaved))?;
            self.check_seed_path(&source)?;
            let target = self
                .local
                .join(source.strip_prefix(&self.real).map_err(io::Error::other)?);
            let input = crate::sys::history_file(&source, false).map_err(|e| match e.kind() {
                io::ErrorKind::NotFound => io::Error::new(e.kind(), Unsaved),
                _ => e,
            })?;
            crate::sys::directories(target.parent().unwrap())?;
            let fingerprint = copy_file(input, &target, || Ok(true))?.unwrap();
            Baseline::Known(fingerprint).save(&record)?;
        }
        Ok(self)
    }

    #[cfg(test)]
    pub fn diverged(&self) -> bool {
        self.diverged
    }

    /// Whether this run is the first to find the split, so the person is
    /// told once rather than on every later turn.
    pub fn newly_diverged(&self) -> bool {
        self.diverged && !self.known_apart
    }

    pub fn finished(&self, session: Option<&str>) -> io::Result<HistoryOutcome> {
        let result = self.save(session);
        if self.forking {
            self.discard_seed();
        }
        result
    }

    fn discard_seed(&self) {
        if let Err(e) = self.clear_seed() {
            // The host-only record still prevents any future export of the
            // source even if we couldn't remove the sandbox's copy.
            tracing::warn!(error = %e, "couldn't remove the private outside-history seed");
        }
    }

    fn save(&self, session: Option<&str>) -> io::Result<HistoryOutcome> {
        // Claude writes to the requested resume ID; Codex announces the ID
        // its app server actually opened, and does not export without one.
        // A fork is not a resume: both must announce the new ID.
        let resume = self.resume.as_deref();
        let id = match self.layout {
            Layout::Claude(_) => resume.or(session),
            Layout::Codex => session,
            // Kept only in the conversation's own state; see `Layout`.
            Layout::Antigravity => return Ok(HistoryOutcome::Saved),
        };
        if self.diverged && (id.is_none() || id == resume) {
            return Ok(if self.known_apart {
                HistoryOutcome::AlreadyApart
            } else {
                HistoryOutcome::Diverged
            });
        }
        let Some(id) = id else {
            return Ok(HistoryOutcome::Saved);
        };
        self.check_session(id)?;
        let record = self.records.join(id);
        let baseline = Baseline::read(&record)?;
        if baseline == Some(Baseline::Diverged) {
            return Ok(HistoryOutcome::AlreadyApart);
        }
        let Some(source) = self.layout.transcript(&self.local, id)? else {
            return if Some(id) == resume {
                // A resumed turn had a transcript before launch. Its loss is
                // an export failure, not a first turn that saved nothing.
                Err(io::Error::other("native session history not found"))
            } else {
                Ok(HistoryOutcome::Saved)
            };
        };
        self.check_seed_path(&source)?;
        let relative = source.strip_prefix(&self.local).map_err(io::Error::other)?;
        let destination = self.real.join(relative);
        if self.forking {
            return self.save_fork(id, &source, &destination, &record);
        }
        let unchanged = || Ok(self.current(id, &destination)?.allows(baseline));
        if unchanged()? {
            crate::sys::directories(destination.parent().unwrap())?;
            let input = crate::sys::history_file(&source, false)?;
            // A long copy may itself overlap an outside turn. Check again after
            // staging, immediately before publishing the replacement.
            if let Some(fingerprint) = copy_file(input, &destination, unchanged)? {
                Baseline::Known(fingerprint).save(&record)?;
                return Ok(HistoryOutcome::Saved);
            }
        }
        Baseline::Diverged.save(&record)?;
        Ok(HistoryOutcome::Diverged)
    }

    fn save_fork(
        &self,
        id: &str,
        source: &Path,
        destination: &Path,
        record: &Path,
    ) -> io::Result<HistoryOutcome> {
        let absent = || self.outside_fork_absent(id);
        if absent()? {
            crate::sys::directories(destination.parent().unwrap())?;
            let input = crate::sys::history_file(source, false)?;
            let mut fingerprint = None;
            if create_history_if(
                destination,
                |output| {
                    fingerprint = Some(copy_bytes(input, output)?);
                    Ok(())
                },
                absent,
            )? {
                Baseline::Known(fingerprint.unwrap()).save(record)?;
                return Ok(HistoryOutcome::Saved);
            }
        }
        // Continue from our own copy, not from someone else's transcript with
        // the same ID. The usual divergence notice explains the split.
        Baseline::Diverged.save(record)?;
        Ok(HistoryOutcome::Diverged)
    }

    fn outside_fork_absent(&self, id: &str) -> io::Result<bool> {
        if !self.layout.fork_files(&self.real, id)?.is_empty() {
            return Ok(false);
        }
        if matches!(self.layout, Layout::Codex) {
            let archived = self.real.with_file_name("archived_sessions");
            if !self.layout.fork_files(&archived, id)?.is_empty() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn current(&self, id: &str, destination: &Path) -> io::Result<Current> {
        if matches!(self.layout, Layout::Codex) {
            // Codex can find a rollout for this ID under another date or name.
            // Don't create a competing rollout or replace just one of several.
            let files = self.layout.files(&self.real, id)?;
            if !files.is_empty() && files != [destination] {
                return Ok(Current::OtherRollout);
            }
        }
        match open_if_present(destination)? {
            Some(file) => Fingerprint::read(file).map(Current::Present),
            None => Ok(Current::Absent),
        }
    }
}

fn open_if_present(path: &Path) -> io::Result<Option<File>> {
    match crate::sys::history_file(path, false) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
    len: u64,
    hash: [u8; 32],
}

impl Fingerprint {
    fn read(mut file: File) -> io::Result<Self> {
        let mut hash = Sha256::new();
        let len = io::copy(&mut file, &mut hash)?;
        Ok(Self {
            len,
            hash: hash.finalize().into(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Baseline {
    Known(Fingerprint),
    Diverged,
}

impl Baseline {
    fn read(path: &Path) -> io::Result<Option<Self>> {
        let Some(file) = open_if_present(path)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(41).read_to_end(&mut bytes)?;
        match bytes.as_slice() {
            b"diverged" => Ok(Some(Self::Diverged)),
            bytes if bytes.len() == 40 => Ok(Some(Self::Known(Fingerprint {
                len: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                hash: bytes[8..].try_into().unwrap(),
            }))),
            _ => Err(io::Error::other("invalid native session writeback record")),
        }
    }

    fn save(self, path: &Path) -> io::Result<()> {
        crate::sys::directories(path.parent().unwrap())?;
        crate::sys::replace_history(path, |file| match self {
            Self::Known(fingerprint) => {
                file.write_all(&fingerprint.len.to_le_bytes())?;
                file.write_all(&fingerprint.hash)
            }
            Self::Diverged => file.write_all(b"diverged"),
        })
    }
}

enum Current {
    Absent,
    Present(Fingerprint),
    OtherRollout,
}

impl Current {
    fn allows(&self, baseline: Option<Baseline>) -> bool {
        match self {
            Self::Absent => true,
            Self::Present(actual) => baseline == Some(Baseline::Known(*actual)),
            Self::OtherRollout => false,
        }
    }
}

/// How many folders deep a Codex session may be found. Codex files them
/// by year, month and day; the rest is room for a change in that layout.
/// The agent controls this folder, and each level walked holds descriptors
/// the whole companion shares, so a deeper chain is never followed.
const SESSION_DEPTH: usize = 6;

/// Only an absent top-level session directory means nothing was saved.
/// Once discovered, disappearing subdirectories and files are real errors.
fn session_files(root: &Path, id: &str) -> io::Result<Vec<PathBuf>> {
    fn collect(
        root: &Path,
        entries: std::fs::ReadDir,
        suffix: &str,
        depth: usize,
        files: &mut Vec<PathBuf>,
    ) -> io::Result<()> {
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = root.join(entry.file_name());
            if entry.file_name().to_string_lossy().ends_with(suffix) {
                // Matching links and non-regular files are errors, not absence.
                drop(crate::sys::history_file(&path, false)?);
                files.push(path);
            } else if kind.is_dir() && depth < SESSION_DEPTH {
                let (_directory, entries) = crate::sys::history_entries(&path)?;
                collect(&path, entries, suffix, depth + 1, files)?;
            }
        }
        Ok(())
    }
    let (_directory, entries) = match crate::sys::history_entries(root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    collect(root, entries, &format!("-{id}.jsonl"), 0, &mut files)?;
    Ok(files)
}
#[cfg(test)]
fn copy(source: &Path, destination: &Path) -> io::Result<()> {
    copy_file(
        crate::sys::history_file(source, false)?,
        destination,
        || Ok(true),
    )
    .map(drop)
}

/// Hash the bytes we actually copy, not the file someone else might change
/// immediately after we have read or published it.
fn copy_file(
    input: File,
    destination: &Path,
    publish: impl FnOnce() -> io::Result<bool>,
) -> io::Result<Option<Fingerprint>> {
    let mut fingerprint = None;
    let published = crate::sys::replace_history_if(
        destination,
        |output| {
            fingerprint = Some(copy_bytes(input, output)?);
            Ok(())
        },
        publish,
    )?;
    Ok(fingerprint.filter(|_| published))
}

fn copy_bytes(mut input: impl Read, output: &mut File) -> io::Result<Fingerprint> {
    #[cfg(test)]
    if let Some(room) = tests::ROOM.get() {
        io::copy(&mut Read::take(&mut input, room), output)?;
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut hash = Sha256::new();
    let mut len = 0;
    let mut buf = [0; 16 * 1024];
    loop {
        let read = match input.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            return Ok(Fingerprint {
                len,
                hash: hash.finalize().into(),
            });
        }
        let bytes = &buf[..read];
        output.write_all(bytes)?;
        hash.update(bytes);
        len += read as u64;
    }
}

fn create_history_if(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    publish: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    crate::sys::create_history_if(path, write, || {
        if !publish()? {
            return Ok(false);
        }
        #[cfg(test)]
        if let Some(hook) = tests::BEFORE_FORK_RENAME.take() {
            hook();
        }
        Ok(true)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    thread_local! {
        /// The disk fills after this many bytes of a copy on this thread.
        pub(super) static ROOM: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
        pub(super) static BEFORE_FORK_RENAME: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    }
    /// A temporary folder under its real path. History is reached through
    /// no link, and macOS keeps temporary folders behind one (`/var`).
    struct Scratch {
        _dir: tempfile::TempDir,
        path: PathBuf,
    }
    impl Scratch {
        fn path(&self) -> &Path {
            &self.path
        }
    }
    fn scratch() -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        Scratch {
            _dir: dir,
            path: real,
        }
    }
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    #[test]
    fn a_turn_stopped_before_the_agent_saved_anything_has_nothing_to_keep() {
        let dir = scratch();
        let config = dir.path().join("config");
        for kind in [
            protocol::capability::HarnessKind::ClaudeCode,
            protocol::capability::HarnessKind::Codex,
        ] {
            let state = dir.path().join(format!("{kind:?}"));
            let history =
                History::isolated(kind, &config, &state, Path::new("/repo"), None).unwrap();
            history.finished(None).unwrap();
            history.finished(Some("one")).unwrap();
            assert!(!config.exists());
        }
        assert!(!config.join("projects").exists());
        assert!(!config.join("sessions").exists());
    }
    #[test]
    fn carrying_on_from_a_conversation_never_saved_says_so() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        let error = History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.get_ref().is_some_and(|e| e.is::<Unsaved>()));
        fs::create_dir_all(config.join("projects/-repo")).unwrap();
        fs::write(config.join("projects/-repo/one.jsonl"), "saved\n").unwrap();
        History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
    }
    #[test]
    fn codex_missing_resume_reports_unsaved_with_or_without_other_sessions() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        for other in [false, true] {
            if other {
                fs::create_dir_all(config.join("sessions/date")).unwrap();
                fs::write(config.join("sessions/date/rollout-other.jsonl"), "other").unwrap();
            }
            let error = History::isolated(
                protocol::capability::HarnessKind::Codex,
                &config,
                &state,
                Path::new("/repo"),
                Some("one"),
            )
            .unwrap_err();
            assert!(
                error.get_ref().is_some_and(|e| e.is::<Unsaved>()),
                "{error}"
            );
        }
    }
    #[test]
    fn codex_export_reports_history_lookup_errors() {
        let dir = scratch();
        let state = dir.path().join("state");
        let config = dir.path().join("config");
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state,
            Path::new("/repo"),
            None,
        )
        .unwrap();
        std::os::unix::fs::symlink("sessions", state.join("native/sessions")).unwrap();
        assert_eq!(
            history.finished(Some("one")).unwrap_err().raw_os_error(),
            Some(libc::ENOTDIR)
        );
        fs::remove_file(state.join("native/sessions")).unwrap();
        std::os::unix::fs::symlink("missing", state.join("native/sessions")).unwrap();
        assert!(history.finished(Some("one")).is_err());
        assert!(!config.exists());
    }
    #[test]
    fn codex_resumed_history_disappearing_is_not_an_unsaved_first_turn() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("sessions/date")).unwrap();
        let relative = "sessions/date/rollout-one.jsonl";
        fs::write(config.join(relative), "host").unwrap();
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
        fs::remove_file(state.join("native").join(relative)).unwrap();
        assert!(history.finished(Some("one")).is_err());
        assert_eq!(fs::read_to_string(config.join(relative)).unwrap(), "host");
    }
    const AGENTS: [HarnessKind; 2] = [HarnessKind::ClaudeCode, HarnessKind::Codex];

    struct Conversation {
        _dir: Scratch,
        kind: HarnessKind,
        config: PathBuf,
        state: PathBuf,
        host: PathBuf,
        local: PathBuf,
    }

    impl Conversation {
        fn new(kind: HarnessKind) -> Self {
            let dir = scratch();
            let config = dir.path().join("config");
            let state = dir.path().join("state");
            let (relative, private) = if kind == HarnessKind::ClaudeCode {
                ("projects/-repo/one.jsonl", "claude-history")
            } else {
                ("sessions/date/rollout-one.jsonl", "native")
            };
            let host = config.join(relative);
            let local = state.join(private).join(relative);
            fs::create_dir_all(host.parent().unwrap()).unwrap();
            Self {
                _dir: dir,
                kind,
                config,
                state,
                host,
                local,
            }
        }

        fn open(&self, resume: Option<&str>) -> History {
            History::isolated(
                self.kind,
                &self.config,
                &self.state,
                Path::new("/repo"),
                resume,
            )
            .unwrap()
        }

        fn resume(&self) -> History {
            self.open(Some("one"))
        }

        fn fork(&self, source: &str) -> io::Result<History> {
            History::fork(
                self.kind,
                &self.config,
                &self.state,
                Path::new("/repo"),
                source,
            )
        }

        fn second(&self) -> (PathBuf, PathBuf) {
            let name = if self.kind == HarnessKind::ClaudeCode {
                "two.jsonl"
            } else {
                "rollout-two.jsonl"
            };
            (
                self.host.with_file_name(name),
                self.local.with_file_name(name),
            )
        }
    }

    #[test]
    fn claude_project_names_use_utf16_and_hash_the_original_long_path() {
        assert_eq!(claude_project_slug("/Repo/One_A.b- C"), "-Repo-One-A-b--C");
        assert_eq!(claude_project_slug("/Repo/pre-é-字"), "-Repo-pre----");
        assert_eq!(
            claude_project_slug("/Repo/pre-e\u{301}-字"),
            "-Repo-pre-e---"
        );
        assert_eq!(claude_project_slug("/Repo/pre-😀-X"), "-Repo-pre----X");
        let longest_plain = format!("/{}", "a".repeat(199));
        let prefix = format!("-{}", "a".repeat(199));
        assert_eq!(claude_project_slug(&longest_plain), prefix);
        assert_eq!(
            claude_project_slug(&format!("{longest_plain}Z")),
            format!("{prefix}-b6ymvs")
        );
        assert_eq!(
            claude_project_slug(&format!("/{}😀/repo", "a".repeat(198))),
            // Unlike Rust's scalar iterator, JavaScript can cut between surrogates.
            format!("-{}--ceyvtd", "a".repeat(198))
        );
    }

    #[test]
    fn claude_fork_seeds_the_native_long_path_and_keeps_the_source_chain_intact() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        // A 256-unit folder path with each file-system component well below 255.
        let cwd = format!("/{}/{}é", "a".repeat(180), "b".repeat(73));
        // This is the directory Claude opens, independent of the production helper.
        let native_project = format!("-{}-{}-5uog6f", "a".repeat(180), "b".repeat(18));
        let relative = Path::new("projects").join(native_project);
        let source = config.join(&relative).join("outside.jsonl");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        let entry = |kind, uuid, parent, text| {
            serde_json::json!({"type":kind,"uuid":uuid,"parentUuid":parent,"cwd":cwd,
                "sessionId":"outside","message":{"role":kind,"content":text}})
        };
        let original: String = [
            entry("user", "first", None, "A previous instruction"),
            entry("assistant", "second", Some("first"), "I read it"),
            entry("user", "third", Some("second"), "A second instruction"),
        ]
        .into_iter()
        .map(|line| format!("{line}\n"))
        .collect();
        fs::write(&source, &original).unwrap();

        let fork = History::fork(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new(&cwd),
            "outside",
        )
        .unwrap();
        let private = state.join("claude-history").join(&relative);
        let seed = private.join("outside.jsonl");
        // Byte equality proves cwd, parentUuid, order and content all survive seeding.
        assert_eq!(fs::read(&seed).unwrap(), original.as_bytes());
        let copied = format!("{original}{{\"type\":\"result\"}}\n");
        fs::write(private.join("copied.jsonl"), &copied).unwrap();
        assert_eq!(
            fork.finished(Some("copied")).unwrap(),
            HistoryOutcome::Saved
        );
        assert_eq!(fs::read(&source).unwrap(), original.as_bytes());
        assert!(!seed.exists());
        assert_eq!(
            fs::read(config.join(relative).join("copied.jsonl")).unwrap(),
            copied.as_bytes()
        );

        // Exercise ordinary resume from the exported copy, instead of retaining
        // the just-created private file in this test.
        fs::remove_file(private.join("copied.jsonl")).unwrap();
        History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new(&cwd),
            Some("copied"),
        )
        .unwrap();
        assert_eq!(
            fs::read(private.join("copied.jsonl")).unwrap(),
            copied.as_bytes()
        );
    }

    #[test]
    fn fork_copies_only_the_new_history_back_and_can_resume_it() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "outside transcript\n").unwrap();
            let (host_fork, local_fork) = chat.second();
            fs::write(
                chat.host.with_file_name("unrelated.jsonl"),
                "not for this chat",
            )
            .unwrap();
            let fork = chat.fork("one").unwrap();
            assert_eq!(
                fs::read_to_string(&chat.local).unwrap(),
                "outside transcript\n"
            );
            assert_eq!(names(chat.local.parent().unwrap()).len(), 1);
            assert!(fork.check_started("ONE", None).is_err());
            assert!(fork.check_started("two", None).is_ok());
            assert!(fork.check_started("another", Some("two")).is_err());
            fs::write(&chat.local, "agent changed the private seed\n").unwrap();
            fs::write(&local_fork, "outside transcript\nfirst fork turn\n").unwrap();
            assert_eq!(fork.finished(Some("two")).unwrap(), HistoryOutcome::Saved);
            assert_eq!(
                fs::read_to_string(&chat.host).unwrap(),
                "outside transcript\n"
            );
            assert!(!chat.local.exists());
            assert_eq!(
                fs::read_to_string(&host_fork).unwrap(),
                "outside transcript\nfirst fork turn\n"
            );

            let resumed = chat.open(Some("two"));
            assert!(!resumed.diverged());
            fs::write(
                &local_fork,
                "outside transcript\nfirst fork turn\nsecond fork turn\n",
            )
            .unwrap();
            assert_eq!(
                resumed.finished(Some("two")).unwrap(),
                HistoryOutcome::Saved
            );
            assert_eq!(
                fs::read_to_string(&host_fork).unwrap(),
                "outside transcript\nfirst fork turn\nsecond fork turn\n"
            );
            assert_eq!(
                fs::read_to_string(&chat.host).unwrap(),
                "outside transcript\n"
            );
        }
    }

    #[test]
    fn fork_cannot_export_the_seed_even_without_an_outside_copy_or_after_restart() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "outside").unwrap();
            let fork = chat.fork("one").unwrap();
            fs::write(&chat.local, "changed private seed").unwrap();
            fs::remove_file(&chat.host).unwrap();
            assert!(fork.finished(Some("one")).is_err());
            assert!(!chat.host.exists());
            // Simulate a leftover seed from a run that did not get to finish.
            fs::write(&chat.local, "leftover seed").unwrap();
            let later = chat.open(None);
            assert!(!chat.local.exists());
            assert!(later.finished(Some("one")).is_err());
            assert!(!chat.host.exists());
        }
    }

    #[test]
    fn a_fork_without_an_announced_id_exports_nothing() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "outside").unwrap();
            let fork = chat.fork("one").unwrap();
            let (host_fork, local_fork) = chat.second();
            fs::write(&chat.local, "changed private seed").unwrap();
            fs::write(local_fork, "unconfirmed transcript").unwrap();
            assert_eq!(fork.finished(None).unwrap(), HistoryOutcome::Saved);
            assert_eq!(fs::read_to_string(&chat.host).unwrap(), "outside");
            assert!(!host_fork.exists());
            assert!(!chat.local.exists());
        }
    }

    #[test]
    fn a_fork_keeps_an_outside_collision_at_the_same_or_another_path() {
        for kind in AGENTS {
            for at_last_moment in [false, true] {
                let chat = Conversation::new(kind);
                fs::write(&chat.host, "outside").unwrap();
                let fork = chat.fork("one").unwrap();
                let (host_fork, local_fork) = chat.second();
                fs::write(&local_fork, "Ophio's fork").unwrap();
                let collision = if at_last_moment {
                    let path = host_fork.clone();
                    BEFORE_FORK_RENAME.set(Some(Box::new(move || {
                        fs::write(path, "other conversation").unwrap()
                    })));
                    host_fork.clone()
                } else {
                    let sibling = host_fork.parent().unwrap().with_file_name("another");
                    fs::create_dir_all(&sibling).unwrap();
                    let path = sibling.join(host_fork.file_name().unwrap());
                    fs::write(&path, "other conversation").unwrap();
                    path
                };
                assert_eq!(
                    fork.finished(Some("two")).unwrap(),
                    HistoryOutcome::Diverged
                );
                assert_eq!(fs::read_to_string(collision).unwrap(), "other conversation");
                assert_eq!(fs::read_to_string(&chat.host).unwrap(), "outside");
                assert_eq!(fs::read_to_string(&local_fork).unwrap(), "Ophio's fork");
                assert_eq!(host_fork.exists(), at_last_moment);
                assert!(chat.open(Some("two")).diverged());
            }
        }
    }

    #[test]
    fn a_fork_does_not_register_an_id_that_is_already_in_use() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "outside").unwrap();
            let (mut host_fork, local_fork) = chat.second();
            if kind == HarnessKind::Codex {
                let archive = chat.config.join("archived_sessions");
                fs::create_dir(&archive).unwrap();
                host_fork = archive.join(host_fork.file_name().unwrap());
            }
            fs::write(&host_fork, "other conversation").unwrap();
            let fork = chat.fork("one").unwrap();
            fs::write(local_fork, "unconfirmed fork").unwrap();
            assert!(fork.check_started("two", None).is_err());
            assert_eq!(fork.finished(None).unwrap(), HistoryOutcome::Saved);
            assert_eq!(fs::read_to_string(host_fork).unwrap(), "other conversation");
        }
    }

    #[test]
    fn outside_seed_refuses_linked_transcripts_and_linked_project_folders() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            let unrelated = chat.state.with_file_name("unrelated.txt");
            fs::write(&unrelated, "not transcript data").unwrap();
            std::os::unix::fs::symlink(&unrelated, &chat.host).unwrap();
            assert!(chat.fork("one").is_err());
            assert!(!chat.local.exists());
            fs::remove_file(&chat.host).unwrap();
            fs::hard_link(&unrelated, &chat.host).unwrap();
            assert!(chat.fork("one").is_err());
            assert!(!chat.local.exists());
            fs::remove_file(&chat.host).unwrap();
            let project = chat.host.parent().unwrap();
            let elsewhere = chat.state.with_file_name("outside-folder");
            fs::create_dir(&elsewhere).unwrap();
            fs::write(
                elsewhere.join(chat.host.file_name().unwrap()),
                "not in the provider folder",
            )
            .unwrap();
            fs::remove_dir(project).unwrap();
            std::os::unix::fs::symlink(elsewhere, project).unwrap();
            assert!(chat.fork("one").is_err());
            assert!(!chat.local.exists());
        }
    }

    #[test]
    fn a_partial_codex_id_cannot_publish_the_seed() {
        let chat = Conversation::new(HarnessKind::Codex);
        let source = chat.host.with_file_name("rollout-outside-one.jsonl");
        fs::write(&source, "outside original").unwrap();
        let fork = chat.fork("outside-one").unwrap();
        assert!(fork.finished(Some("one")).is_err());
        assert_eq!(fs::read_to_string(source).unwrap(), "outside original");
    }

    #[test]
    fn new_and_resumed_turns_write_back_until_the_host_changes() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            let first = chat.open(None);
            fs::create_dir_all(chat.local.parent().unwrap()).unwrap();
            fs::write(&chat.local, "first turn\n").unwrap();
            assert_eq!(first.finished(Some("one")).unwrap(), HistoryOutcome::Saved);
            assert_eq!(fs::read_to_string(&chat.host).unwrap(), "first turn\n");

            let next = chat.resume();
            assert!(!next.diverged());
            fs::write(&chat.local, "first turn\nsecond turn\n").unwrap();
            assert_eq!(next.finished(Some("one")).unwrap(), HistoryOutcome::Saved);
            assert_eq!(
                fs::read_to_string(&chat.host).unwrap(),
                "first turn\nsecond turn\n"
            );
            assert!(!chat.resume().diverged());
        }
    }

    #[test]
    fn an_outside_append_is_reported_before_resume_and_both_histories_are_kept() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "first\n").unwrap();
            let first = chat.resume();
            fs::write(&chat.local, "first\nOphio\n").unwrap();
            assert_eq!(first.finished(Some("one")).unwrap(), HistoryOutcome::Saved);
            fs::OpenOptions::new()
                .append(true)
                .open(&chat.host)
                .unwrap()
                .write_all(b"outside\n")
                .unwrap();

            let next = chat.resume();
            assert!(next.diverged());
            assert!(next.newly_diverged());
            fs::OpenOptions::new()
                .append(true)
                .open(&chat.local)
                .unwrap()
                .write_all(b"Ophio again\n")
                .unwrap();
            assert_eq!(
                next.finished(Some("one")).unwrap(),
                HistoryOutcome::Diverged
            );
            assert_eq!(
                fs::read_to_string(&chat.host).unwrap(),
                "first\nOphio\noutside\n"
            );
            assert_eq!(
                fs::read_to_string(&chat.local).unwrap(),
                "first\nOphio\nOphio again\n"
            );

            // Divergence stays in effect even if the outside version is later deleted.
            fs::remove_file(&chat.host).unwrap();
            let later = chat.resume();
            assert!(later.diverged());
            // Already reported on the turn that found it; not said again.
            assert!(!later.newly_diverged());
            assert_eq!(
                later.finished(Some("one")).unwrap(),
                HistoryOutcome::AlreadyApart
            );
            assert!(!chat.host.exists());
            assert_eq!(
                fs::read_to_string(&chat.local).unwrap(),
                "first\nOphio\nOphio again\n"
            );
        }
    }

    #[test]
    fn a_same_length_edit_during_staging_is_detected_before_publishing() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "first\n").unwrap();
            let history = chat.resume();
            assert!(!history.diverged());
            fs::write(&chat.local, "first\nOphio\n").unwrap();
            let host = chat.host.clone();
            crate::sys::BEFORE_LOCK
                .set(Some(Box::new(move || fs::write(host, "other\n").unwrap())));
            assert_eq!(
                history.finished(Some("one")).unwrap(),
                HistoryOutcome::Diverged
            );
            assert_eq!(fs::read_to_string(&chat.host).unwrap(), "other\n");
            assert_eq!(fs::read_to_string(&chat.local).unwrap(), "first\nOphio\n");
            assert_eq!(names(chat.host.parent().unwrap()).len(), 1);
            assert!(chat.resume().diverged());
        }
    }

    #[test]
    fn an_absent_host_transcript_can_be_restored_if_it_never_diverged() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            fs::write(&chat.host, "first\n").unwrap();
            let history = chat.resume();
            fs::remove_file(&chat.host).unwrap();
            fs::write(&chat.local, "first\nOphio\n").unwrap();
            assert!(!chat.resume().diverged());
            assert_eq!(
                history.finished(Some("one")).unwrap(),
                HistoryOutcome::Saved
            );
            assert_eq!(fs::read_to_string(&chat.host).unwrap(), "first\nOphio\n");
        }
    }

    #[test]
    fn legacy_copies_without_a_baseline_are_only_trusted_when_they_match() {
        for kind in AGENTS {
            for same in [true, false] {
                let chat = Conversation::new(kind);
                fs::write(&chat.host, "outside\n").unwrap();
                fs::create_dir_all(chat.local.parent().unwrap()).unwrap();
                fs::write(&chat.local, if same { "outside\n" } else { "Ophio\n" }).unwrap();
                let resumed = chat.resume();
                assert_eq!(resumed.diverged(), !same);
                fs::write(&chat.local, "Ophio continues\n").unwrap();
                assert_eq!(
                    resumed.finished(Some("one")).unwrap(),
                    if same {
                        HistoryOutcome::Saved
                    } else {
                        HistoryOutcome::Diverged
                    }
                );
                assert_eq!(
                    fs::read_to_string(&chat.host).unwrap(),
                    if same {
                        "Ophio continues\n"
                    } else {
                        "outside\n"
                    }
                );
            }
        }
    }

    #[test]
    fn a_first_turn_does_not_replace_an_existing_host_history() {
        for kind in AGENTS {
            let chat = Conversation::new(kind);
            let first = chat.open(None);
            fs::create_dir_all(chat.local.parent().unwrap()).unwrap();
            fs::write(&chat.local, "Ophio\n").unwrap();
            fs::write(&chat.host, "outside\n").unwrap();
            assert_eq!(
                first.finished(Some("one")).unwrap(),
                HistoryOutcome::Diverged
            );
            assert_eq!(fs::read_to_string(&chat.host).unwrap(), "outside\n");
            assert!(chat.resume().diverged());
        }
    }

    #[test]
    fn codex_does_not_create_a_second_rollout_if_the_host_moves_its_copy() {
        let chat = Conversation::new(HarnessKind::Codex);
        fs::write(&chat.host, "first\n").unwrap();
        chat.resume();
        let moved = chat.host.with_file_name("rollout-moved-one.jsonl");
        fs::rename(&chat.host, &moved).unwrap();
        let history = chat.resume();
        assert!(history.diverged());
        fs::write(&chat.local, "first\nOphio\n").unwrap();
        assert_eq!(
            history.finished(Some("one")).unwrap(),
            HistoryOutcome::Diverged
        );
        assert!(!chat.host.exists());
        assert_eq!(fs::read_to_string(moved).unwrap(), "first\n");
    }
    #[test]
    fn codex_history_permission_errors_are_not_absence() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = scratch();
        // Root bypasses file permissions; the companion runs as its owner.
        if dir.path().metadata().unwrap().uid() == 0 {
            return;
        }
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state,
            Path::new("/repo"),
            None,
        )
        .unwrap();
        let native = state.join("native");
        fs::create_dir(native.join("sessions")).unwrap();
        fs::set_permissions(&native, fs::Permissions::from_mode(0o000)).unwrap();
        let result = history.finished(Some("one"));
        fs::set_permissions(native, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert!(!config.exists());
    }
    #[test]
    fn codex_sessions_are_found_by_date_but_not_down_an_endless_chain() {
        let dir = scratch();
        let dated = dir.path().join("2026/12/11");
        fs::create_dir_all(&dated).unwrap();
        fs::write(dated.join("rollout-x-one.jsonl"), b"{}").unwrap();
        let mut deep = dir.path().to_path_buf();
        for _ in 0..=SESSION_DEPTH {
            deep.push("d");
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("rollout-x-one.jsonl"), b"{}").unwrap();
        assert_eq!(
            session_files(dir.path(), "one").unwrap(),
            vec![dated.join("rollout-x-one.jsonl")]
        );
    }
    #[test]
    fn codex_matching_links_and_non_regular_files_are_not_missing_history() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state,
            Path::new("/repo"),
            None,
        )
        .unwrap();
        let sessions = state.join("native/sessions");
        fs::create_dir(&sessions).unwrap();
        let source = sessions.join("rollout-one.jsonl");
        std::os::unix::fs::symlink("missing", &source).unwrap();
        assert!(history.finished(Some("one")).is_err());
        fs::remove_file(&source).unwrap();
        fs::create_dir(&source).unwrap();
        assert!(history.finished(Some("one")).is_err());
        assert!(!config.exists());
    }
    #[test]
    fn finishing_a_new_claude_turn_still_rejects_links_and_non_regular_files() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        let history = History::isolated(
            protocol::capability::HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            None,
        )
        .unwrap();
        let project = state.join("claude-history/projects/-repo");
        fs::create_dir(&project).unwrap();
        let source = project.join("one.jsonl");
        std::os::unix::fs::symlink("missing", &source).unwrap();
        assert!(history.finished(Some("one")).is_err());
        fs::remove_file(&source).unwrap();
        fs::create_dir(&source).unwrap();
        assert!(history.finished(Some("one")).is_err());
        assert!(!config.exists());
    }
    #[test]
    fn missing_seed_destination_is_not_reported_as_an_unsaved_conversation() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("projects/-repo")).unwrap();
        fs::write(config.join("projects/-repo/one.jsonl"), "saved").unwrap();
        let local = state.join("claude-history/projects/-repo");
        crate::sys::BEFORE_LOCK.set(Some(Box::new(move || fs::remove_dir_all(local).unwrap())));
        let error = History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!error.get_ref().is_some_and(|e| e.is::<Unsaved>()));
        assert_eq!(
            fs::read_to_string(config.join("projects/-repo/one.jsonl")).unwrap(),
            "saved"
        );
    }
    #[test]
    fn interrupted_claude_seed_is_copied_again() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("projects/-repo")).unwrap();
        fs::write(config.join("projects/-repo/one.jsonl"), "first\nsecond\n").unwrap();
        ROOM.set(Some(4));
        assert!(
            History::isolated(
                HarnessKind::ClaudeCode,
                &config,
                &state,
                Path::new("/repo"),
                Some("one")
            )
            .is_err()
        );
        let local = state.join("claude-history/projects/-repo");
        assert!(names(&local).is_empty());
        ROOM.set(None);
        History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
        assert_eq!(names(&local), ["one.jsonl"]);
        assert_eq!(
            fs::read_to_string(local.join("one.jsonl")).unwrap(),
            "first\nsecond\n"
        );
    }
    #[test]
    fn interrupted_codex_seed_is_copied_again() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("sessions/2026/10/11")).unwrap();
        let relative = "sessions/2026/10/11/rollout-date-one.jsonl";
        fs::write(config.join(relative), "first\nsecond\n").unwrap();
        let isolated = || {
            History::isolated(
                protocol::capability::HarnessKind::Codex,
                &config,
                &state,
                Path::new("/repo"),
                Some("one"),
            )
        };
        ROOM.set(Some(4));
        assert!(isolated().is_err());
        let local = state.join("native/sessions/2026/10/11");
        assert!(names(&local).is_empty());
        ROOM.set(None);
        isolated().unwrap();
        assert_eq!(names(&local), ["rollout-date-one.jsonl"]);
        assert_eq!(
            fs::read_to_string(state.join("native").join(relative)).unwrap(),
            "first\nsecond\n"
        );
    }
    #[test]
    fn failed_export_keeps_the_host_transcript() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("projects/-repo")).unwrap();
        let host = config.join("projects/-repo/one.jsonl");
        fs::write(&host, "host\n").unwrap();
        let history = History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
        fs::write(
            state.join("claude-history/projects/-repo/one.jsonl"),
            "host\nrestricted turn\n",
        )
        .unwrap();
        ROOM.set(Some(3));
        assert!(history.finished(None).is_err());
        assert_eq!(fs::read_to_string(&host).unwrap(), "host\n");
        assert_eq!(names(&config.join("projects/-repo")), ["one.jsonl"]);
        ROOM.set(None);
        history.finished(None).unwrap();
        assert_eq!(
            fs::read_to_string(&host).unwrap(),
            "host\nrestricted turn\n"
        );

        fs::create_dir_all(config.join("sessions/2026/10/11")).unwrap();
        let relative = "sessions/2026/10/11/rollout-date-two.jsonl";
        fs::write(config.join(relative), "host\n").unwrap();
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state.join("codex"),
            Path::new("/repo"),
            Some("two"),
        )
        .unwrap();
        fs::write(state.join("codex/native").join(relative), "host\nturn\n").unwrap();
        ROOM.set(Some(3));
        assert!(history.finished(Some("two")).is_err());
        assert_eq!(fs::read_to_string(config.join(relative)).unwrap(), "host\n");
        assert_eq!(
            names(&config.join("sessions/2026/10/11")),
            ["rollout-date-two.jsonl"]
        );
    }
    #[test]
    fn staging_left_by_a_killed_copy_is_removed_unless_in_use() {
        let dir = scratch();
        let source = dir.path().join("source.jsonl");
        fs::write(&source, "whole").unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let killed = out.join(".one.jsonl.1.0.ophio-partial");
        let live = out.join(".one.jsonl.2.0.ophio-partial");
        let unrelated = out.join(".notes.ophio-partial");
        for path in [&killed, &live, &unrelated] {
            fs::write(path, "part").unwrap();
        }
        let held = fs::File::open(&live).unwrap();
        held.lock().unwrap();
        copy(&source, &out.join("one.jsonl")).unwrap();
        assert_eq!(fs::read_to_string(out.join("one.jsonl")).unwrap(), "whole");
        assert_eq!(
            names(&out),
            [
                ".notes.ophio-partial",
                ".one.jsonl.2.0.ophio-partial",
                "one.jsonl"
            ]
        );
    }
    #[test]
    fn a_copy_whose_staging_is_swept_before_it_locks_still_publishes() {
        let dir = scratch();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let destination = out.join("one.jsonl");
        let other = (second.clone(), destination.clone());
        crate::sys::BEFORE_LOCK.set(Some(Box::new(move || copy(&other.0, &other.1).unwrap())));
        copy(&first, &destination).unwrap();
        assert_eq!(fs::read_to_string(&destination).unwrap(), "first");
        assert_eq!(names(&out), ["one.jsonl"]);
    }
    #[test]
    fn export_replaces_a_planted_link_instead_of_writing_through_it() {
        let dir = scratch();
        let source = dir.path().join("source.jsonl");
        fs::write(&source, "transcript").unwrap();
        let other = dir.path().join("other");
        fs::write(&other, "keep").unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::hard_link(&other, out.join("hard.jsonl")).unwrap();
        std::os::unix::fs::symlink(&other, out.join("soft.jsonl")).unwrap();
        copy(&source, &out.join("hard.jsonl")).unwrap();
        copy(&source, &out.join("soft.jsonl")).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        assert_eq!(
            fs::read_to_string(out.join("hard.jsonl")).unwrap(),
            "transcript"
        );
        assert!(
            fs::symlink_metadata(out.join("soft.jsonl"))
                .unwrap()
                .is_file()
        );
    }
    #[test]
    fn only_resumed_transcript_is_seeded_and_persisted() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("projects/-repo")).unwrap();
        fs::write(config.join("projects/-repo/one.jsonl"), "one").unwrap();
        fs::write(config.join("projects/-repo/two.jsonl"), "two").unwrap();
        let history = History::isolated(
            HarnessKind::ClaudeCode,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
        let local = state.join("claude-history/projects/-repo/one.jsonl");
        assert_eq!(fs::read_to_string(&local).unwrap(), "one");
        assert!(!local.with_file_name("two.jsonl").exists());
        fs::write(&local, "changed").unwrap();
        history.finished(None).unwrap();
        assert_eq!(
            fs::read_to_string(config.join("projects/-repo/one.jsonl")).unwrap(),
            "changed"
        );
        assert!(
            History::isolated(
                HarnessKind::ClaudeCode,
                &config,
                &state,
                Path::new("/repo"),
                Some("../bad")
            )
            .is_err()
        );
    }
    #[test]
    fn codex_isolates_native_state_and_exports_only_the_named_session() {
        let dir = scratch();
        let config = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(config.join("sessions/2026/10/11")).unwrap();
        fs::write(config.join("auth.json"), "fixture login").unwrap();
        let relative = "sessions/2026/10/11/rollout-date-one.jsonl";
        fs::write(config.join(relative), "one").unwrap();
        let other = "sessions/2026/10/11/rollout-date-two.jsonl";
        fs::write(config.join(other), "two").unwrap();
        let history = History::isolated(
            protocol::capability::HarnessKind::Codex,
            &config,
            &state,
            Path::new("/repo"),
            Some("one"),
        )
        .unwrap();
        assert_eq!(history.binds[0], (state.join("native"), config.clone()));
        assert!(!state.join("native").join(other).exists());
        fs::write(state.join("native").join(relative), "changed").unwrap();
        fs::write(state.join("native").join(other), "must not export").unwrap();
        history.finished(Some("one")).unwrap();
        assert_eq!(
            fs::read_to_string(config.join(relative)).unwrap(),
            "changed"
        );
        assert_eq!(fs::read_to_string(config.join(other)).unwrap(), "two");
    }
    #[test]
    fn antigravity_only_resumes_from_its_private_native_home() {
        let dir = scratch();
        let config = dir.path().join(".gemini");
        let state = dir.path().join("state");
        let host_history = config.join(ANTIGRAVITY_CONVERSATIONS);
        fs::create_dir_all(&host_history).unwrap();
        fs::write(host_history.join("other"), "host only").unwrap();
        fs::write(config.join(".credentials.json"), "not an Antigravity bind").unwrap();
        let run = |resume| {
            History::isolated(
                HarnessKind::Antigravity,
                &config,
                &state,
                Path::new("/repo"),
                resume,
            )
        };
        let fresh = run(None).unwrap();
        assert_eq!(fresh.binds, [(state.join("native"), config.clone())]);
        let error = run(Some("other")).unwrap_err();
        assert!(error.get_ref().is_some_and(|e| e.is::<Unsaved>()));
        assert!(run(Some("../other")).is_err());
        let local_history = state.join("native").join(ANTIGRAVITY_CONVERSATIONS);
        fs::create_dir_all(local_history.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&host_history, &local_history).unwrap();
        assert!(run(Some("other")).is_err());
        fs::remove_file(&local_history).unwrap();
        fs::create_dir(&local_history).unwrap();
        fs::write(local_history.join("one"), "private only").unwrap();
        run(Some("one")).unwrap().finished(Some("one")).unwrap();
        assert_eq!(
            fs::read_to_string(local_history.join("one")).unwrap(),
            "private only"
        );
        assert_eq!(names(&host_history), ["other"]);
    }

    #[test]
    fn symlinked_history_is_rejected() {
        let dir = scratch();
        let root = dir.path().join("state/claude-history");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(dir.path(), root.join("projects")).unwrap();
        assert!(
            History::claude(
                &dir.path().join("config"),
                &dir.path().join("state"),
                Path::new("/repo"),
                None
            )
            .is_err()
        );
    }
}
