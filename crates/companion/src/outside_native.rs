// SPDX-License-Identifier: Apache-2.0
//! Read-only discovery of conversations that can be copied into Ophio.
use crate::{
    claude_sessions::{ClaudeSession, find_claude_session, list_outside_claude_sessions},
    observed::{CodexSession, find_codex_session, outside_codex_sessions},
};
use ports::harness::{AgentProcess, AgentProcessTable, OutsideNative, OutsideNativeScan};
use protocol::{capability::HarnessKind, outside::OutsideSource, time::Timestamp};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs::{self, File},
    io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const RECENT: i64 = 30 * 24 * 60 * 60 * 1000;
const FOLDER_BUSY: i64 = 2 * 60 * 1000;
const MAX_CLAUDE_PROCESSES: usize = 64;

#[derive(Clone, Copy)]
pub(crate) enum Selection<'a> {
    // The older process observation feature also accepts pre-UUID fixtures and
    // historical indexes. Outside handoffs only offer verified native files.
    Observed,
    Recent(Timestamp),
    Exact(&'a str),
}

impl Selection<'_> {
    pub(crate) fn is_observed(self) -> bool {
        matches!(self, Self::Observed)
    }

    pub(crate) fn accepts_id(self, id: &str) -> bool {
        match self {
            Self::Observed => !id.is_empty() && id.len() <= 256,
            Self::Recent(_) => canonical_id(id),
            Self::Exact(wanted) => id == wanted,
        }
    }

    pub(crate) fn accepts_modified(self, modified: Option<SystemTime>) -> bool {
        match self {
            Self::Recent(cutoff) => modified
                .and_then(file_timestamp)
                .is_none_or(|at| at >= cutoff),
            _ => true,
        }
    }
}

pub(crate) fn canonical_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

pub(crate) fn supported(harness: HarnessKind, id: &str) -> bool {
    matches!(harness, HarnessKind::ClaudeCode | HarnessKind::Codex) && canonical_id(id)
}

pub(crate) fn lookup_limit() -> io::Error {
    io::Error::other("Ophio could not finish searching for that outside conversation.")
}

pub(crate) fn scan(
    codex_home: Option<&Path>,
    claude_home: Option<&Path>,
    processes: &dyn AgentProcessTable,
    now: Timestamp,
) -> OutsideNativeScan {
    let mut records = Vec::new();
    let mut errors = Vec::new();
    let cutoff = Timestamp(now.0.saturating_sub(RECENT));
    if let Some(config) = claude_home {
        match list_outside_claude_sessions(config, cutoff) {
            Ok(listing) => {
                records.extend(listing.sessions.into_iter().filter_map(claude_native));
                if listing.limited {
                    errors.push("The Claude Code search reached its limit; some conversations may be missing.");
                }
            }
            Err(_) => errors.push("Ophio could not read the Claude Code conversations."),
        }
    }
    if let Some(codex_home) = codex_home {
        match outside_codex_sessions(codex_home, cutoff) {
            Ok((codex, limited)) => {
                records.extend(codex.into_iter().filter_map(codex_native));
                if limited {
                    errors.push(
                        "The Codex search reached its limit; some conversations may be missing.",
                    );
                }
            }
            Err(_) => errors.push("Ophio could not read the Codex conversations."),
        }
    }
    records.retain(|record| record.last_activity >= cutoff);
    records.sort_by(|a, b| {
        b.last_activity
            .cmp(&a.last_activity)
            .then_with(|| a.native_session.cmp(&b.native_session))
    });
    let mut seen = HashSet::new();
    records.retain(|record| seen.insert((record.harness, record.native_session.clone())));
    if !records.is_empty() {
        match processes.processes() {
            Ok(processes) => mark_busy(&mut records, &processes, now),
            Err(_) => errors.push("Ophio could not tell which outside conversations are open."),
        }
    }
    OutsideNativeScan {
        records,
        error: (!errors.is_empty()).then(|| errors.join(" ")),
    }
}

pub(crate) fn find(
    codex_home: Option<&Path>,
    claude_home: Option<&Path>,
    processes: &dyn AgentProcessTable,
    harness: HarnessKind,
    id: &str,
) -> io::Result<Option<(OutsideNative, File)>> {
    let found = match harness {
        HarnessKind::ClaudeCode => match claude_home {
            Some(config) => find_claude_session(config, id)?
                .and_then(|(session, file)| Some((claude_native(session)?, file))),
            None => None,
        },
        HarnessKind::Codex => match codex_home {
            Some(codex_home) => find_codex_session(codex_home, id)?
                .and_then(|(session, file)| Some((codex_native(session)?, file))),
            None => None,
        },
        _ => None,
    };
    let Some((mut record, file)) = found else {
        return Ok(None);
    };
    if let Ok(processes) = processes.processes() {
        mark_busy(
            std::slice::from_mut(&mut record),
            &processes,
            Timestamp::now(),
        );
    }
    Ok(Some((record, file)))
}

fn claude_native(session: ClaudeSession) -> Option<OutsideNative> {
    Some(OutsideNative {
        harness: HarnessKind::ClaudeCode,
        native_session: session.session_id,
        cwd: session.cwd,
        title: session.title,
        branch: session.git_branch,
        last_activity: session.last_activity.or(session.started_at)?,
        source: claude_source(session.entrypoint.as_deref()),
        busy: false,
    })
}

fn codex_native(session: CodexSession) -> Option<OutsideNative> {
    let record = session.record;
    Some(OutsideNative {
        harness: HarnessKind::Codex,
        native_session: record.session_id,
        cwd: record.cwd,
        title: session.title,
        branch: session.branch,
        last_activity: record.last_activity.or(record.started_at)?,
        source: codex_source(session.originator.as_deref(), session.source.as_deref()),
        busy: false,
    })
}

fn claude_source(entrypoint: Option<&str>) -> OutsideSource {
    use OutsideSource::*;
    match entrypoint.map(str::to_ascii_lowercase).as_deref() {
        Some("t3code" | "t3-code" | "t3_code") => T3Code,
        Some("cli" | "cli-print") => Terminal,
        Some("ide" | "vscode" | "claude-vscode" | "claude-code-vscode" | "jetbrains") => Editor,
        Some("desktop" | "claude-desktop" | "sdk") => OtherApp,
        Some(value) if value.starts_with("sdk-") => OtherApp,
        _ => Unknown,
    }
}

fn codex_source(originator: Option<&str>, source: Option<&str>) -> OutsideSource {
    use OutsideSource::*;
    match originator.map(str::to_ascii_lowercase).as_deref() {
        Some("t3code" | "t3-code" | "t3_code") => T3Code,
        Some("codex_vscode" | "codex-vscode" | "vscode" | "codex_jetbrains") => Editor,
        Some("codex desktop" | "codex_desktop" | "codex-desktop" | "codex_app_server") => OtherApp,
        Some("codex_cli_rs" | "codex-cli" | "codex-tui" | "codex_exec") => Terminal,
        _ => match source {
            Some("cli" | "exec") => Terminal,
            Some("vscode" | "ide") => Editor,
            Some("app-server" | "app_server" | "mcp" | "sdk") => OtherApp,
            _ => Unknown,
        },
    }
}

fn mark_busy(records: &mut [OutsideNative], processes: &[AgentProcess], now: Timestamp) {
    let mut claude_ids = HashSet::new();
    if records
        .iter()
        .any(|record| record.harness == HarnessKind::ClaudeCode)
    {
        claude_ids.extend(
            processes
                .iter()
                .filter(|process| process.harness == HarnessKind::ClaudeCode)
                .take(MAX_CLAUDE_PROCESSES)
                .filter_map(claude_process_id),
        );
    }
    let folders = |harness| {
        processes
            .iter()
            .filter(|process| process.harness == harness)
            .filter_map(|process| process.cwd.as_deref())
            .collect::<HashSet<_>>()
    };
    let claude_folders = folders(HarnessKind::ClaudeCode);
    let codex_folders = folders(HarnessKind::Codex);
    for record in records {
        let recent = (0..=FOLDER_BUSY).contains(&now.0.saturating_sub(record.last_activity.0));
        record.busy = match record.harness {
            HarnessKind::ClaudeCode => {
                claude_ids.contains(&record.native_session)
                    || (recent && claude_folders.contains(record.cwd.as_path()))
            }
            HarnessKind::Codex => recent && codex_folders.contains(record.cwd.as_path()),
            _ => false,
        };
    }
}

#[cfg(unix)]
fn claude_id_from_args<'a>(args: impl Iterator<Item = &'a [u8]>) -> Option<String> {
    // Keep only a validated conversation ID. In particular a prompt containing
    // an ID, or a resume into a *fork*, is not evidence it holds the original.
    let mut resume = None;
    let mut session = None;
    let mut fork = false;
    let mut args = args.skip(1).peekable();
    while let Some(arg) = args.next() {
        let (key, joined) = arg
            .iter()
            .position(|b| *b == b'=')
            .map_or((arg, None), |index| {
                (&arg[..index], Some(&arg[index + 1..]))
            });
        let slot = match key {
            b"--" => break,
            b"--fork-session" => {
                fork = true;
                continue;
            }
            b"--session-id" => &mut session,
            b"--resume" | b"-r" => &mut resume,
            _ => continue,
        };
        let value = joined.or_else(|| args.next_if(|next| !next.starts_with(b"-")));
        *slot = value
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .filter(|id| canonical_id(id));
    }
    session
        .or(if fork { None } else { resume })
        .map(str::to_owned)
}

#[cfg(target_os = "linux")]
fn claude_process_id(process: &AgentProcess) -> Option<String> {
    use rustix::fs::{Mode, OFlags, fstat, open, openat};
    use std::io::Read;
    const MAX_ARGS: u64 = 8192;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = open(
        format!("/proc/{}", process.pid),
        flags | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .ok()?;
    if fstat(&directory).ok()?.st_uid != rustix::process::getuid().as_raw() {
        return None;
    }
    let read = |name| {
        openat(&directory, name, flags, Mode::empty())
            .ok()
            .map(File::from)
    };
    let same_process = || {
        let mut text = String::new();
        read("stat")?.take(4096).read_to_string(&mut text).ok()?;
        let current = crate::observed::process_stat(&text)?;
        (!current.zombie && current.start.to_string() == process.start_key).then_some(())
    };
    same_process()?;
    let mut bytes = Vec::new();
    read("cmdline")?
        .take(MAX_ARGS + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    // If incomplete, even a complete resume option could be followed by a fork.
    let complete = bytes
        .strip_suffix(b"\0")
        .filter(|_| bytes.len() as u64 <= MAX_ARGS)?;
    let id = claude_id_from_args(complete.split(|byte| *byte == 0))?;
    same_process()?;
    Some(id)
}

#[cfg(target_os = "macos")]
fn claude_process_id(process: &AgentProcess) -> Option<String> {
    use platform_macos::process as native;
    use std::os::unix::ffi::OsStrExt;
    let pid = i32::try_from(process.pid).ok()?;
    let same_process = || {
        let current = native::read(pid)?;
        let start_key = format!("{}.{:06}", current.start_seconds, current.start_micros);
        (!current.zombie
            && current.uid == rustix::process::getuid().as_raw()
            && start_key == process.start_key)
            .then_some(())
    };
    same_process()?;
    // Uses the kernel argument-size limit and returns arguments only, never
    // the environment. The arguments are discarded in this function.
    let args = native::arguments(pid).ok()?;
    let id = claude_id_from_args(args.iter().map(|arg| arg.as_bytes()))?;
    same_process()?;
    Some(id)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn claude_process_id(_: &AgentProcess) -> Option<String> {
    None
}

pub(crate) fn plain_directory(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) => Ok(metadata.is_dir() && !is_link(&metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn plain_file(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && !is_link(metadata)
}

fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions, not just symlinks.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// Open a regular file beneath the configured directory, using only names
/// returned by directory listings or fixed components. Keep this same file
/// handle for verification and preview; never reopen by pathname for text.
pub(crate) fn open_regular(root: &Path, folders: &[&OsStr], name: &OsStr) -> io::Result<File> {
    use std::path::Component;
    if !root.is_absolute()
        || !folders.iter().copied().chain([name]).all(|part| {
            let mut components = Path::new(part).components();
            matches!(components.next(), Some(Component::Normal(value)) if value == part)
                && components.next().is_none()
        })
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let file = open_child(root, folders, name)?;
    let metadata = file.metadata()?;
    if !plain_file(&metadata) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    // A regular-looking transcript can be another file's second name.
    // Check the opened handle rather than trusting the directory listing.
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&metadata) != 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    #[cfg(windows)]
    platform_windows::fs::verify_regular_file(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn open_child(root: &Path, folders: &[&OsStr], name: &OsStr) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    // Resolve each component from its open parent. A path swapped between
    // discovery and open cannot redirect the read through a symlink. Opening
    // nonblocking and checking the opened handle also rejects swapped FIFOs.
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut at = open(root, directory, Mode::empty())?;
    for folder in folders {
        at = openat(&at, *folder, directory, Mode::empty())?;
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(openat(&at, name, flags, Mode::empty())?.into())
}

#[cfg(windows)]
fn open_child(root: &Path, folders: &[&OsStr], name: &OsStr) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000; // Open a directory handle.
    const READ_ATTRIBUTES: u32 = 0x80;
    const SHARE_READ_WRITE: u32 = 0x3; // Deliberately do not share DELETE access.

    let mut path = root.to_owned();
    let mut parents = Vec::with_capacity(folders.len() + 1);
    for part in std::iter::once(None).chain(folders.iter().copied().map(Some)) {
        if let Some(part) = part {
            path.push(part);
        }
        // Refuse junctions and keep open handles that prevent a directory
        // from being renamed or replaced while resolving the next segment.
        let directory = fs::OpenOptions::new()
            .access_mode(READ_ATTRIBUTES)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(&path)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || is_link(&metadata) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        parents.push(directory);
    }
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path.join(name))
}

#[cfg(not(any(unix, windows)))]
fn open_child(root: &Path, folders: &[&OsStr], name: &OsStr) -> io::Result<File> {
    let mut path = root.to_owned();
    if !plain_directory(&path)? {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    for folder in folders {
        path.push(folder);
        if !plain_directory(&path)? {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
    }
    let path = path.join(name);
    if !plain_file(&path.symlink_metadata()?) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    File::open(path)
}

pub(crate) fn file_timestamp(time: SystemTime) -> Option<Timestamp> {
    i64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis())
        .ok()
        .map(Timestamp)
}

#[cfg(test)]
#[path = "outside_native_tests.rs"]
mod tests;
