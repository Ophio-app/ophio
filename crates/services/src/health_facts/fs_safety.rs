// SPDX-License-Identifier: Apache-2.0
//! Linux evidence for a cleanup proposal. This never changes the filesystem.

#![cfg(target_os = "linux")]

use std::{
    collections::HashSet,
    fmt,
    fs::{self, Metadata},
    io::{self, BufRead, BufReader, ErrorKind, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

const LOCK_NAMES: [&str; 3] = [".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"];
const ENTRY_BUDGET: usize = 250_000;
const ARGS_BUDGET: u64 = 1_048_576;
const MAPS_BUDGET: u64 = 16 * 1_048_576;

#[derive(Clone, Copy)]
pub(super) struct TreeEvidence {
    pub bytes: u64,
    pub newest_modified_at: SystemTime,
}

/// None means active, ambiguous, or too large to verify within the scan budget.
/// Do not follow symlinks, cross a device, or test a Cargo lock with a write.
pub(super) fn inspect_tree(path: &Path) -> Option<TreeEvidence> {
    let root = fs::symlink_metadata(path).ok()?;
    if (!root.is_dir() && !root.is_file()) || fs::canonicalize(path).ok()? != path {
        return None;
    }
    if !mounts_clear(path)? {
        return None;
    }
    check_processes(path, None).ok()?;
    let mut evidence = TreeEvidence {
        bytes: 0,
        newest_modified_at: root.modified().ok()?,
    };
    let mut remaining = ENTRY_BUDGET;
    walk(path, &root, root.dev(), 0, &mut remaining, &mut evidence)?;
    let after = fs::symlink_metadata(path).ok()?;
    if !unchanged(&root, &after) || !mounts_clear(path)? {
        return None;
    }
    check_processes(path, None).ok()?;
    Some(evidence)
}

fn unchanged(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.file_type() == b.file_type()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
}

fn walk(
    path: &Path,
    meta: &Metadata,
    device: u64,
    depth: usize,
    remaining: &mut usize,
    evidence: &mut TreeEvidence,
) -> Option<()> {
    if depth > 100 || meta.dev() != device {
        return None;
    }
    *remaining = remaining.checked_sub(1)?;
    evidence.bytes = evidence
        .bytes
        .saturating_add(meta.blocks().saturating_mul(512))
        .min(protocol::MAX_SAFE_INTEGER);
    evidence.newest_modified_at = evidence.newest_modified_at.max(meta.modified().ok()?);

    if path
        .file_name()
        .is_some_and(|name| LOCK_NAMES.iter().any(|lock| name == *lock))
    {
        use rustix::fs::{FlockOperation, Mode, OFlags, fstat};
        if !meta.is_file() {
            return None;
        }
        let fd = rustix::fs::open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let opened = fstat(&fd).ok()?;
        if opened.st_dev != meta.dev() || opened.st_ino != meta.ino() {
            return None;
        }
        rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive).ok()?;
        // The descriptor closes here; a future action must take its own lock.
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            let child = entry.path();
            let info = fs::symlink_metadata(&child).ok()?;
            walk(&child, &info, device, depth + 1, remaining, evidence)?;
        }
        if !unchanged(meta, &fs::symlink_metadata(path).ok()?) {
            return None;
        }
    }
    Some(())
}

// Device numbers alone do not identify same-device bind mounts. Ignore a
// candidate if it is itself a mount point or contains one in our namespace.
pub(super) fn mounts_clear(candidate: &Path) -> Option<bool> {
    mounts_clear_in(candidate, &fs::read("/proc/self/mountinfo").ok()?)
}

fn mounts_clear_in(candidate: &Path, mounts: &[u8]) -> Option<bool> {
    for line in mounts
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
    {
        let field = line.split(|b| *b == b' ').nth(4)?;
        let mount = unescape_mount(field)?;
        if mount.starts_with(candidate) {
            return Some(false);
        }
    }
    Some(true)
}

fn unescape_mount(mut field: &[u8]) -> Option<PathBuf> {
    let mut result = Vec::with_capacity(field.len());
    while let Some((&first, rest)) = field.split_first() {
        if first == b'\\' {
            result.push(match rest.get(..3)? {
                b"011" => b'\t',
                b"012" => b'\n',
                b"040" => b' ',
                b"134" => b'\\',
                _ => return None,
            });
            field = &rest[3..];
        } else {
            result.push(first);
            field = rest;
        }
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&result)))
}

fn beneath(link: &Path, candidate: &Path) -> bool {
    if link.starts_with(candidate) {
        return true;
    }
    // Linux appends this to the target of an open, unlinked file or directory.
    link.as_os_str()
        .as_bytes()
        .strip_suffix(b" (deleted)")
        .is_some_and(|path| Path::new(std::ffi::OsStr::from_bytes(path)).starts_with(candidate))
}

type FileIdentity = (u64, u64); // (st_dev, st_ino)

struct ProcessIdentities<'a> {
    exact: &'a HashSet<FileIdentity>,
    inodes: HashSet<u64>,
}

impl<'a> ProcessIdentities<'a> {
    fn new(exact: &'a HashSet<FileIdentity>) -> Self {
        Self {
            exact,
            inodes: exact.iter().map(|&(_, ino)| ino).collect(),
        }
    }

    fn contains_mapping(&self, (dev, ino): FileIdentity) -> bool {
        // On overlay filesystems, maps can report the overlay superblock's
        // anonymous device while stat reports a different device for the
        // same mapped inode. Conservatively block ambiguous inode matches
        // on anonymous devices, even if they came from distinct filesystems.
        ino != 0
            && (self.exact.contains(&(dev, ino))
                || (rustix::fs::major(dev) == 0 && self.inodes.contains(&ino)))
    }
}

fn refers_to(
    path: &Path,
    candidate: &Path,
    identities: Option<&HashSet<FileIdentity>>,
) -> io::Result<bool> {
    let Some(link) = optional(fs::read_link(path))? else {
        return Ok(false);
    };
    if beneath(&link, candidate) {
        return Ok(true);
    }
    if let Some(identities) = identities {
        // Follow the procfs magic link, not its displayed name. That name may
        // be an alias or may no longer resolve in this mount namespace.
        if let Some(meta) = optional(fs::metadata(path))? {
            return Ok(identities.contains(&(meta.dev(), meta.ino())));
        }
    }
    Ok(false)
}

fn maps_entry(mut line: &[u8]) -> Option<(FileIdentity, &[u8])> {
    fn next_field<'a>(line: &mut &'a [u8]) -> Option<&'a [u8]> {
        *line = line.trim_ascii_start();
        let end = line
            .iter()
            .position(u8::is_ascii_whitespace)
            .unwrap_or(line.len());
        let (field, rest) = line.split_at(end);
        *line = rest;
        (!field.is_empty()).then_some(field)
    }
    fn hex(bytes: &[u8]) -> Option<u64> {
        u64::from_str_radix(std::str::from_utf8(bytes).ok()?, 16).ok()
    }
    let range = next_field(&mut line)?;
    let colon = range.iter().position(|&b| b == b'-')?;
    if hex(&range[..colon])? >= hex(&range[colon + 1..])? {
        return None;
    }
    if !matches!(
        next_field(&mut line)?,
        [b'r' | b'-', b'w' | b'-', b'x' | b'-', b'p' | b's']
    ) {
        return None;
    }
    hex(next_field(&mut line)?)?; // Offset within the object.
    let dev = next_field(&mut line)?;
    let colon = dev.iter().position(|&b| b == b':')?;
    let major = hex(&dev[..colon])?.try_into().ok()?;
    let minor = hex(&dev[colon + 1..])?.try_into().ok()?;
    let ino = std::str::from_utf8(next_field(&mut line)?)
        .ok()?
        .parse()
        .ok()?;
    // Only the separating whitespace is discarded. Spaces and non-UTF-8
    // bytes in the pathname are significant, including trailing spaces.
    Some((
        (rustix::fs::makedev(major, minor), ino),
        line.trim_ascii_start(),
    ))
}

fn maps_path_beneath(path: &[u8], candidate: &Path) -> bool {
    let path = Path::new(std::ffi::OsStr::from_bytes(path));
    if !path.is_absolute() {
        return false; // Named anonymous regions, such as [heap].
    }
    if beneath(path, candidate) {
        return true;
    }
    // Proc maps escape newlines but not literal backslashes. Encode the
    // candidate rather than decoding a potentially ambiguous maps pathname.
    let candidate_bytes = candidate.as_os_str().as_bytes();
    if !candidate_bytes.contains(&b'\n') {
        return false;
    }
    let mut escaped = Vec::with_capacity(candidate_bytes.len());
    for &byte in candidate_bytes {
        if byte == b'\n' {
            escaped.extend_from_slice(br"\012");
        } else {
            escaped.push(byte);
        }
    }
    beneath(path, Path::new(std::ffi::OsStr::from_bytes(&escaped)))
}

fn maps_refer_to(
    maps: impl Read,
    candidate: &Path,
    identities: &ProcessIdentities<'_>,
) -> io::Result<bool> {
    let mut maps = BufReader::new(maps.take(MAPS_BUDGET + 1));
    let mut line = Vec::new();
    let mut bytes = 0;
    loop {
        line.clear();
        let n = maps.read_until(b'\n', &mut line)?;
        if n == 0 {
            return Ok(false);
        }
        bytes += n as u64;
        if bytes > MAPS_BUDGET || line.pop() != Some(b'\n') {
            return Err(ErrorKind::InvalidData.into());
        }
        let (identity, path) = maps_entry(&line).ok_or(ErrorKind::InvalidData)?;
        if identities.contains_mapping(identity) || maps_path_beneath(path, candidate) {
            return Ok(true);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessField {
    Identity,
    WorkingFolder,
    RootFolder,
    Executable,
    OpenFiles,
    Mappings,
    LaunchArguments,
}

impl ProcessField {
    fn description(self) -> &'static str {
        match self {
            Self::Identity => "user identity",
            Self::WorkingFolder => "working folder",
            Self::RootFolder => "filesystem root",
            Self::Executable => "executable",
            Self::OpenFiles => "open files",
            Self::Mappings => "mapped files",
            Self::LaunchArguments => "launch arguments",
        }
    }

    fn may_be_protected(self, same_user: bool) -> bool {
        match self {
            Self::Identity => false,
            Self::LaunchArguments => !same_user, // Not normally ptrace-gated.
            _ => true,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ProcessBlock {
    process: Option<(u32, ProcessField)>,
    problem: Option<&'static str>, // None means a reference was found.
}

impl ProcessBlock {
    fn setup(problem: &'static str) -> Self {
        Self {
            process: None,
            problem: Some(problem),
        }
    }
}

impl fmt::Display for ProcessBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.process, self.problem) {
            (Some((pid, field)), None) => write!(
                f,
                "A running process (ID {pid}) still refers to these files through its {}.",
                field.description()
            ),
            (Some((pid, field)), Some(problem)) => write!(
                f,
                "Ophio could not check the {} of process {pid}: {problem}.",
                field.description()
            ),
            (None, Some(problem)) => {
                write!(f, "Ophio could not check running processes: {problem}.")
            }
            (None, None) => unreachable!("a reference requires a process"),
        }
    }
}

struct ProcessScan<'a> {
    dir: &'a Path,
    pid: u32,
    own_process: bool,
    same_user: bool,
}

impl ProcessScan<'_> {
    fn read<T>(
        &self,
        field: ProcessField,
        result: io::Result<T>,
    ) -> Result<Option<T>, ProcessBlock> {
        let error = match result {
            Ok(value) => return Ok(Some(value)),
            Err(error) => error,
        };
        // Linux can hide individual procfs views (e.g. for a non-dumpable
        // ssh-agent of our user). A denial here does not identify a reference.
        // Skip only this view, not the process or its other readable evidence.
        if error.kind() == ErrorKind::PermissionDenied
            && !self.own_process
            && field.may_be_protected(self.same_user)
        {
            return Ok(None);
        }
        let missing = error.kind() == ErrorKind::NotFound
            || error.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error());
        if missing
            && matches!(fs::metadata(self.dir), Err(err) if err.kind() == ErrorKind::NotFound)
        {
            return Ok(None); // The process exited, not just one of its views.
        }
        let problem = match error.kind() {
            ErrorKind::PermissionDenied => "Linux denied access",
            ErrorKind::InvalidData => "the information was malformed or too large to check",
            _ if missing => "the information disappeared while the process was still listed",
            _ => "Linux could not read the information",
        };
        Err(ProcessBlock {
            process: Some((self.pid, field)),
            problem: Some(problem),
        })
    }

    fn check(
        &self,
        candidate: &Path,
        own_fds: &[i32],
        identities: Option<&ProcessIdentities<'_>>,
    ) -> Result<(), ProcessBlock> {
        let used = |field| ProcessBlock {
            process: Some((self.pid, field)),
            problem: None,
        };
        let exact = identities.map(|ids| ids.exact);
        for (name, field) in [
            ("cwd", ProcessField::WorkingFolder),
            ("root", ProcessField::RootFolder),
            ("exe", ProcessField::Executable),
        ] {
            if self.read(field, refers_to(&self.dir.join(name), candidate, exact))? == Some(true) {
                return Err(used(field));
            }
        }
        let field = ProcessField::OpenFiles;
        if let Some(files) = self.read(field, fs::read_dir(self.dir.join("fd")))? {
            for file in files {
                let Some(Some(file)) = self.read(field, optional(file))? else {
                    continue;
                };
                if self.own_process
                    && file
                        .file_name()
                        .to_str()
                        .and_then(|s| s.parse::<i32>().ok())
                        .is_some_and(|fd| own_fds.contains(&fd))
                {
                    continue;
                }
                if self.read(field, refers_to(&file.path(), candidate, exact))? == Some(true) {
                    return Err(used(field));
                }
            }
        }
        if let Some(identities) = identities {
            let field = ProcessField::Mappings;
            let maps = fs::File::open(self.dir.join("maps"))
                .and_then(|maps| maps_refer_to(maps, candidate, identities));
            if self.read(field, maps)? == Some(true) {
                return Err(used(field));
            }
        }
        // A server may be launched with an absolute path to its files rather
        // than changing directory or keeping a file open. Never expose argv.
        let field = ProcessField::LaunchArguments;
        let args = fs::File::open(self.dir.join("cmdline"))
            .and_then(|args| args_refer_to(args, candidate));
        if self.read(field, args)? == Some(true) {
            return Err(used(field));
        }
        Ok(())
    }
}

fn args_refer_to(args: impl Read, candidate: &Path) -> io::Result<bool> {
    let mut bytes = Vec::new();
    args.take(ARGS_BUDGET + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > ARGS_BUDGET {
        return Err(ErrorKind::InvalidData.into());
    }
    let needle = candidate.as_os_str().as_bytes();
    Ok(bytes.split(|b| *b == 0).any(|arg| {
        arg.windows(needle.len()).enumerate().any(|(i, part)| {
            part == needle
                && arg
                    .get(i + needle.len())
                    .is_none_or(|next| matches!(next, b'/' | b' ' | b'\'' | b'"' | b':' | b','))
        })
    }))
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(v) => Ok(Some(v)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Action-time process check, including file mappings after their FDs close.
/// Include the root and every descendant to detect references using aliases
/// outside the tree. Only exempt descriptors the action still holds open.
pub(super) fn processes_clear_except_with_identities(
    candidate: &Path,
    own_fds: &[i32],
    identities: &HashSet<(u64, u64)>,
) -> Result<(), ProcessBlock> {
    check_processes(
        candidate,
        Some((own_fds, &ProcessIdentities::new(identities))),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UserIdentity {
    effective: u32,
    filesystem: u32,
}

impl UserIdentity {
    fn from_status(status: &[u8]) -> io::Result<Self> {
        let mut lines = status
            .split(|&b| b == b'\n')
            .filter_map(|line| line.strip_prefix(b"Uid:"));
        let values = lines.next().ok_or(ErrorKind::InvalidData)?;
        let mut fields = std::str::from_utf8(values)
            .map_err(|_| ErrorKind::InvalidData)?
            .split_ascii_whitespace();
        let mut uids = [0; 4];
        for uid in &mut uids {
            *uid = fields
                .next()
                .filter(|value| value.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|value| value.parse().ok())
                .ok_or(ErrorKind::InvalidData)?;
        }
        if fields.next().is_some() || lines.next().is_some() {
            return Err(ErrorKind::InvalidData.into());
        }
        // Real/saved IDs are not the identity currently in use. The owner of
        // the proc directory can also be root even for our own account.
        Ok(Self {
            effective: uids[1],
            filesystem: uids[3],
        })
    }

    fn read(dir: &Path) -> io::Result<Self> {
        Self::from_status(&fs::read(dir.join("status"))?)
    }
}

fn check_processes(
    candidate: &Path,
    action: Option<(&[i32], &ProcessIdentities<'_>)>,
) -> Result<(), ProcessBlock> {
    if !candidate.is_absolute() {
        return Err(ProcessBlock::setup("the folder path is not absolute"));
    }
    let (own_fds, identities) = action.map_or((&[][..], None), |(fds, ids)| (fds, Some(ids)));
    let me = Path::new("/proc/self");
    let my_identity = UserIdentity::read(me)
        .map_err(|_| ProcessBlock::setup("Linux did not provide Ophio's user identity"))?;
    // Use the actual PID exposed in this procfs mount; getpid() may instead
    // return a PID in a nested namespace.
    let own_pid = fs::read_link(me)
        .map_err(|_| ProcessBlock::setup("Linux did not provide Ophio's process ID"))?;
    let list = fs::read_dir("/proc")
        .map_err(|_| ProcessBlock::setup("Linux did not provide the process list"))?;
    for proc in list {
        let proc =
            proc.map_err(|_| ProcessBlock::setup("Linux did not provide a complete process list"))?;
        let name = proc.file_name();
        if !name.as_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        #[cfg(test)]
        if !in_fixture_scope(candidate, &name) {
            continue;
        }
        let pid = name
            .to_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| ProcessBlock::setup("Linux listed an invalid process ID"))?;
        let dir = proc.path();
        let mut scan = ProcessScan {
            dir: &dir,
            pid,
            own_process: name == own_pid.as_os_str(),
            same_user: true,
        };
        let Some(user) = scan.read(ProcessField::Identity, UserIdentity::read(&dir))? else {
            continue;
        };
        scan.same_user = my_identity == user;
        scan.check(candidate, own_fds, identities)?;
    }
    Ok(())
}

#[cfg(test)]
thread_local! {
    static PROCESS_FIXTURE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Tests use real /proc links for the runner and any child they start, but
/// cannot require visibility of unrelated processes of the same OS user.
#[cfg(test)]
pub(super) fn with_test_process_scope<T>(child: Option<u32>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<u32>);
    impl Drop for Restore {
        fn drop(&mut self) {
            PROCESS_FIXTURE.set(self.0);
        }
    }
    let _restore = Restore(PROCESS_FIXTURE.replace(Some(child.unwrap_or(0))));
    f()
}

#[cfg(test)]
static PROCESS_FIXTURE_ROOTS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Scope process checks for a throwaway integration fixture across Tokio's
/// blocking workers without changing how any other test scans its folders.
#[cfg(test)]
pub(crate) fn test_process_fixture(path: &Path) -> impl Drop + use<> {
    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            PROCESS_FIXTURE_ROOTS
                .lock()
                .unwrap()
                .retain(|p| p != &self.0);
        }
    }
    let path = path.canonicalize().unwrap();
    let mut roots = PROCESS_FIXTURE_ROOTS.lock().unwrap();
    assert!(!roots.contains(&path));
    roots.push(path.clone());
    Restore(path)
}

#[cfg(test)]
fn in_fixture_scope(candidate: &Path, name: &std::ffi::OsStr) -> bool {
    PROCESS_FIXTURE
        .get()
        .or_else(|| {
            PROCESS_FIXTURE_ROOTS
                .lock()
                .unwrap()
                .iter()
                .any(|root| candidate.starts_with(root))
                .then_some(0)
        })
        .is_none_or(|child| {
            name.to_str()
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|pid| pid == child || pid == std::process::id())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_held_cargo_lock_blocks_the_whole_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let target = root.join("target/debug");
        fs::create_dir_all(&target).unwrap();
        let lock = fs::File::create(target.join(".cargo-build-lock")).unwrap();
        lock.lock().unwrap();
        let meta = fs::symlink_metadata(&root).unwrap();
        let mut evidence = TreeEvidence {
            bytes: 0,
            newest_modified_at: meta.modified().unwrap(),
        };
        let mut remaining = ENTRY_BUDGET;
        assert!(walk(&root, &meta, meta.dev(), 0, &mut remaining, &mut evidence).is_none());
        with_test_process_scope(None, || {
            assert!(inspect_tree(&root).is_none());
            drop(lock);
            assert!(inspect_tree(&root).is_some());
        });
    }

    #[test]
    fn a_process_working_under_a_candidate_blocks_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let child_dir = root.join("child");
        fs::create_dir(&child_dir).unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .current_dir(&child_dir)
            .spawn()
            .unwrap();
        let observed = with_test_process_scope(Some(child.id()), || check_processes(&root, None));
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(
            observed.unwrap_err().process.unwrap().1,
            ProcessField::WorkingFolder
        );
        assert!(with_test_process_scope(None, || inspect_tree(&root)).is_some());
    }

    #[test]
    fn only_listed_fds_of_this_process_are_exempt() {
        use std::os::fd::AsRawFd;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("artifact");
        let owned = fs::File::create(&path).unwrap();
        let other = fs::File::open(&path).unwrap();
        let meta = fs::symlink_metadata(&root).unwrap();
        let ids = HashSet::from([(meta.dev(), meta.ino())]);
        let check = |fds: &[i32]| processes_clear_except_with_identities(&root, fds, &ids);
        with_test_process_scope(None, || {
            let blocked = check(&[owned.as_raw_fd()]).unwrap_err();
            assert_eq!(blocked.process.unwrap().1, ProcessField::OpenFiles);
            assert!(blocked.problem.is_none());
            drop(other);
            assert_eq!(check(&[owned.as_raw_fd()]), Ok(()));
            assert!(check(&[]).is_err());
        });
    }

    #[test]
    fn an_open_alias_outside_the_tree_blocks_with_anchored_identities() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("cache");
        fs::create_dir(&root).unwrap();
        let path = root.join("artifact");
        fs::write(&path, b"artifact").unwrap();
        let alias = root.with_file_name("alias");
        fs::hard_link(&path, &alias).unwrap();
        let open = fs::File::open(&alias).unwrap();
        let meta = open.metadata().unwrap();
        let identities = HashSet::from([(meta.dev(), meta.ino())]);
        with_test_process_scope(None, || {
            let check = || processes_clear_except_with_identities(&root, &[], &identities);
            let blocked = check().unwrap_err();
            assert_eq!(blocked.process.unwrap().1, ProcessField::OpenFiles);
            assert!(blocked.problem.is_none());
            drop(open);
            assert_eq!(check(), Ok(()));
        });
    }

    #[test]
    fn maps_parse_device_inode_and_byte_path() {
        let line = b"7f00-8000 r--p 00000000 103:02 456     /cache/bad\xff name (deleted)";
        let (identity, path) = maps_entry(line).unwrap();
        assert_eq!(identity, (rustix::fs::makedev(0x103, 2), 456));
        assert_eq!(path, b"/cache/bad\xff name (deleted)");
        assert!(maps_path_beneath(
            path,
            Path::new(std::ffi::OsStr::from_bytes(b"/cache/bad\xff name"))
        ));
        assert!(!maps_path_beneath(path, Path::new("/cache/bad")));
        assert!(maps_path_beneath(
            br"/a\012b\012c/file",
            Path::new("/a\nb\\012c")
        ));
        assert!(
            !maps_refer_to(
                &b"1000-2000 rw-p 00000000 00:00 0 [heap]\n"[..],
                Path::new("/cache"),
                &ProcessIdentities::new(&HashSet::new())
            )
            .unwrap()
        );
        assert!(
            maps_refer_to(
                &b"1000-2000 rw-p 00000000 invalid 123\n"[..],
                Path::new("/cache"),
                &ProcessIdentities::new(&HashSet::new())
            )
            .is_err()
        );
    }

    #[test]
    fn maps_alone_can_block_by_path_or_alias_and_must_be_readable() {
        let proc = tempfile::tempdir().unwrap();
        fs::create_dir(proc.path().join("fd")).unwrap(); // No descriptors are open.
        let candidate = Path::new("/cache");
        let known = HashSet::from([(rustix::fs::makedev(8, 1), 42)]);
        let identities = ProcessIdentities::new(&known);
        let scan = ProcessScan {
            dir: proc.path(),
            pid: 1,
            own_process: false,
            same_user: true,
        };
        let check =
            |identities: &ProcessIdentities<'_>| scan.check(candidate, &[], Some(identities));
        let missing = check(&identities).unwrap_err();
        assert_eq!(missing.process.unwrap().1, ProcessField::Mappings);
        assert!(
            missing
                .to_string()
                .contains("disappeared while the process was still listed")
        );
        fs::write(proc.path().join("cmdline"), b"").unwrap();
        fs::write(
            proc.path().join("maps"),
            b"1000-2000 r--p 0 08:01 42 /alias (deleted)\n",
        )
        .unwrap();
        let mapped = check(&identities).unwrap_err();
        assert_eq!(mapped.process.unwrap().1, ProcessField::Mappings);
        assert!(mapped.problem.is_none());
        let none = HashSet::new();
        let empty = ProcessIdentities::new(&none);
        assert_eq!(check(&empty), Ok(()));
        // Overlay maps may report a different device from the anchored stat.
        fs::write(
            proc.path().join("maps"),
            b"1000-2000 r--p 0 00:1f 42 /alias (deleted)\n",
        )
        .unwrap();
        assert!(check(&identities).unwrap_err().problem.is_none());
        fs::write(
            proc.path().join("maps"),
            b"1000-2000 r--p 0 08:01 42 /cache/artifact\n",
        )
        .unwrap();
        assert!(check(&empty).unwrap_err().problem.is_none());
        fs::write(proc.path().join("maps"), b"malformed\n").unwrap();
        let malformed = check(&empty).unwrap_err();
        assert_eq!(malformed.process.unwrap().1, ProcessField::Mappings);
        assert!(malformed.to_string().contains("malformed"));
    }

    #[test]
    fn effective_and_filesystem_ids_identify_the_account_not_real_or_saved_ids() {
        let ours = UserIdentity::from_status(b"Uid:\t1000 1000 1000 1000\n").unwrap();
        for (status, same_user) in [
            (&b"Uid:\t1000 65534 65534 65534\n"[..], false),
            (&b"Uid:\t1000 0 1000 0\n"[..], false),
            (&b"Uid:\t0 1000 0 0\n"[..], false),
            (&b"Uid:\t0 0 0 1000\n"[..], false),
            (&b"Uid:\t0 1000 0 1000\n"[..], true),
        ] {
            assert_eq!(
                ours == UserIdentity::from_status(status).unwrap(),
                same_user
            );
        }
        for status in [
            &b"Name:\tfixture\n"[..],
            &b"Uid:\t1 2 3\n"[..],
            &b"Uid:\t1 2 3 4 5\n"[..],
            &b"Uid:\t1 2 +3 4\n"[..],
            &b"Uid:\t1 2 3 4\nUid:\t1 2 3 4\n"[..],
        ] {
            assert_eq!(
                UserIdentity::from_status(status).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn permission_denials_only_exempt_individual_protected_views() {
        let proc = tempfile::tempdir().unwrap();
        let dir = proc.path().to_path_buf();
        let scan = ProcessScan {
            dir: &dir,
            pid: 42,
            own_process: false,
            same_user: true,
        };
        let denied = || Err::<(), _>(ErrorKind::PermissionDenied.into());
        for field in [
            ProcessField::WorkingFolder,
            ProcessField::RootFolder,
            ProcessField::Executable,
            ProcessField::OpenFiles,
            ProcessField::Mappings,
        ] {
            assert_eq!(scan.read(field, denied()), Ok(None));
        }
        let identity = scan.read(ProcessField::Identity, denied()).unwrap_err();
        assert!(
            identity
                .to_string()
                .contains("user identity of process 42: Linux denied access")
        );
        let args = scan
            .read(ProcessField::LaunchArguments, denied())
            .unwrap_err();
        assert!(
            args.to_string()
                .contains("launch arguments of process 42: Linux denied access")
        );
        let foreign = ProcessScan {
            same_user: false,
            ..scan
        };
        assert_eq!(
            foreign.read(ProcessField::LaunchArguments, denied()),
            Ok(None)
        );
        let own = ProcessScan {
            own_process: true,
            ..scan
        };
        assert!(own.read(ProcessField::OpenFiles, denied()).is_err());
        assert!(
            scan.read::<()>(ProcessField::OpenFiles, Err(ErrorKind::InvalidData.into()))
                .is_err()
        );
        assert!(
            scan.read::<()>(ProcessField::OpenFiles, Err(ErrorKind::NotFound.into()))
                .is_err()
        );
        drop(proc);
        assert_eq!(
            scan.read::<()>(ProcessField::OpenFiles, Err(ErrorKind::NotFound.into())),
            Ok(None)
        );
    }

    #[test]
    fn inaccessible_open_files_do_not_hide_a_readable_reference() {
        use std::os::unix::fs::PermissionsExt;

        let proc = tempfile::tempdir().unwrap();
        let candidate = proc.path().join("candidate");
        let fd_dir = proc.path().join("fd");
        fs::create_dir(&fd_dir).unwrap();
        fs::set_permissions(&fd_dir, fs::Permissions::from_mode(0o000)).unwrap();
        let mut args = b"fixture\0--folder=".to_vec();
        args.extend_from_slice(candidate.as_os_str().as_bytes());
        args.extend_from_slice(b"/artifact\0");
        fs::write(proc.path().join("cmdline"), args).unwrap();
        let scan = ProcessScan {
            dir: proc.path(),
            pid: 42,
            own_process: false,
            same_user: true,
        };
        let result = scan.check(&candidate, &[], None);
        fs::set_permissions(fd_dir, fs::Permissions::from_mode(0o700)).unwrap();
        let block = result.unwrap_err();
        assert_eq!(block.process, Some((42, ProcessField::LaunchArguments)));
        assert!(block.problem.is_none());
        assert!(!block.to_string().contains(candidate.to_str().unwrap()));
    }

    #[test]
    fn live_maps_match_an_executable_by_identity() {
        let meta = fs::metadata("/proc/self/exe").unwrap();
        let identities = HashSet::from([(meta.dev(), meta.ino())]);
        assert!(
            maps_refer_to(
                fs::File::open("/proc/self/maps").unwrap(),
                Path::new("/not-the-executable-path"),
                &ProcessIdentities::new(&identities)
            )
            .unwrap()
        );
    }

    #[test]
    #[ignore = "run deliberately on a Linux host with its real, unfiltered process list"]
    fn production_process_scan_offers_idle_build_folder() {
        use protocol::health_facts::{CleanupClass, CleanupKind};
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        let checkout = repo.join("saved-checkout");
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .arg("-C")
                .arg(&repo)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@invalid.example",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {:?}", output.stderr);
        };
        git(&["init", "-q", "-b", "main"]);
        fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(repo.join(".gitignore"), "/target/\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "fixture"]);
        git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "saved",
            checkout.to_str().unwrap(),
        ]);
        let target = checkout.join("target");
        fs::create_dir_all(target.join("debug/deps")).unwrap();
        fs::create_dir_all(target.join("debug/.fingerprint")).unwrap();
        let artifact = target.join("debug/deps/libfixture.rlib");
        fs::write(&artifact, b"rebuildable").unwrap();

        // Use the actual process list, including processes of desktop users.
        // The two explicit checks supply a diagnostic if either mode fails.
        assert!(PROCESS_FIXTURE.get().is_none());
        assert!(
            PROCESS_FIXTURE_ROOTS
                .lock()
                .unwrap()
                .iter()
                .all(|p| !target.starts_with(p))
        );
        check_processes(&checkout, None).unwrap_or_else(|error| panic!("{error}"));
        let identities = [&target, &artifact].map(|path| {
            let meta = fs::symlink_metadata(path).unwrap();
            (meta.dev(), meta.ino())
        });
        processes_clear_except_with_identities(&target, &[], &HashSet::from(identities))
            .unwrap_or_else(|error| panic!("{error}"));
        let offered = super::super::project_cleanup::project_candidates(
            vec![repo.clone()],
            SystemTime::now() + Duration::from_secs(20 * 24 * 60 * 60),
        );
        assert!(offered.iter().any(|candidate| {
            candidate.kind == CleanupKind::BuildFolder
                && candidate.class == CleanupClass::ProjectApproval
                && Path::new(&candidate.location) == target
        }));
        let capture = super::super::remove_linux::capture(&target, &repo)
            .unwrap_or_else(|error| panic!("the receipt could not offer this folder: {error}"));
        assert!(capture.verified_linked_checkout());
        assert_eq!(fs::read(artifact).unwrap(), b"rebuildable");
    }

    #[test]
    fn mounted_paths_are_not_candidates() {
        assert_eq!(mounts_clear(Path::new("/proc")), Some(false));
        let same_device_bind = br"77 5 8:1 /other /cache\040root/child rw - ext4 /dev/disk rw";
        assert_eq!(
            mounts_clear_in(Path::new("/cache root"), same_device_bind),
            Some(false)
        );
        assert_eq!(
            mounts_clear_in(Path::new("/cache"), same_device_bind),
            Some(true)
        );
        assert_eq!(
            mounts_clear_in(Path::new("/cache"), b"unreadable entry"),
            None
        );
        assert_eq!(
            unescape_mount(br"/a\040b\134c")
                .unwrap()
                .as_os_str()
                .as_bytes(),
            br"/a b\c"
        );
    }

    #[test]
    fn symlinks_never_supply_evidence_for_another_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink("/", &link).unwrap();
        assert!(inspect_tree(&link).is_none());
        assert!(with_test_process_scope(None, || inspect_tree(&root)).is_some());
    }
}
