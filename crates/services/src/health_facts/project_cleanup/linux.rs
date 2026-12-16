// SPDX-License-Identifier: Apache-2.0
//! Git enumeration uses read-only plumbing only. In particular, neither `status`
//! nor a worktree `diff` is safe here: comparing a tracked file can run a clean
//! filter supplied by the project. Compare index, tree, and raw file bytes instead.
//!
//! Git never reads a repository's own settings file here, nor anything it
//! includes: every call goes through the stand-in of [`crate::git::Repository`],
//! and where a repository's checkouts are is read from its files rather than
//! asked of Git, which would read the settings to answer.

use crate::git::Repository;
use crate::health_facts::fs_safety::{TreeEvidence, inspect_tree};
use protocol::health_facts::{CleanupCandidate, CleanupClass, CleanupEvidence, CleanupKind};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, open, openat, readlinkat, statat};
use sha1_checked::{Digest, Sha1};
use sha2::Sha256;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    rc::Rc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const DAY: u64 = 86_400;
const IDLE: u64 = 14 * DAY;
const MAX_GIT_OUTPUT: u64 = 8 * 1024 * 1024;
const MAX_REFS: usize = 4096;
const MAX_INTEGRATION_REFS: usize = 16;
const MAX_WORKTREES: usize = 128;
const MAX_HASH_BYTES: u64 = 512 * 1024 * 1024;
const HEADS: &str = "refs/heads/";
const REMOTES: &str = "refs/remotes/";
const REF_FORMAT: &str = "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(committerdate:unix)%00%(symref)%00%(upstream)";

thread_local! {
    /// The repository of each checkout a scan has read, opened once per scan.
    static OPENED: RefCell<Option<BTreeMap<PathBuf, Option<Rc<Repository>>>>> =
        const { RefCell::new(None) };
}

/// Runs `step` keeping each repository it opens until it ends.
fn keeping_repositories<T>(step: impl FnOnce() -> T) -> T {
    struct Forget(bool);
    impl Drop for Forget {
        fn drop(&mut self) {
            if self.0 {
                OPENED.with_borrow_mut(|opened| *opened = None);
            }
        }
    }
    let _forget = Forget(OPENED.with_borrow_mut(|opened| {
        opened.is_none() && {
            *opened = Some(BTreeMap::new());
            true
        }
    }));
    step()
}

/// The repository the checkout at `path` belongs to, read through a stand-in
/// that holds none of its own settings.
fn opened(path: &Path) -> Option<Rc<Repository>> {
    if let Some(known) = OPENED.with_borrow(|opened| opened.as_ref()?.get(path).cloned()) {
        return known;
    }
    let repository = Repository::open_blocking(path).map(Rc::new);
    OPENED.with_borrow_mut(|opened| {
        if let Some(opened) = opened {
            opened.insert(path.to_owned(), repository.clone());
        }
    });
    repository
}

fn git_command(path: &Path) -> Command {
    // An absolute executable, a clean environment, and no process-wide chdir.
    // The caller points it at the repository's stand-in, so the repository
    // cannot enlist an executable or access a remote via any command we use.
    let mut cmd = Command::new("/usr/bin/git");
    cmd.current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", "/dev/null")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-optional-locks",
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.excludesFile=/dev/null",
            "-c",
            "core.ignorecase=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "-C",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

fn git_result(path: &Path, args: &[&str]) -> Option<(ExitStatus, String)> {
    let repository = opened(path)?;
    let mut command = git_command(path);
    repository.point(&mut command);
    run(command.args(args))
}

/// `git` with `args` in the checkout of `repository` whose Git folder is
/// `git_dir`, if it succeeds.
fn git_in(repository: &Repository, git_dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = git_command(repository.work_tree());
    repository.point_in(&mut command, git_dir);
    let (status, text) = run(command.args(args))?;
    status.success().then_some(text)
}

fn run(command: &mut Command) -> Option<(ExitStatus, String)> {
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take().expect("Git stdout is piped");
    let (status, bytes) = thread::scope(|s| {
        let reader = s.spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .take(MAX_GIT_OUTPUT + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            (bytes.len() as u64 <= MAX_GIT_OUTPUT).then_some(bytes)
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if started.elapsed() < Duration::from_secs(3) => {
                    thread::sleep(Duration::from_millis(4));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        (status, reader.join().ok().flatten())
    });
    Some((status?, String::from_utf8(bytes?).ok()?))
}

fn git(path: &Path, args: &[&str]) -> Option<String> {
    let (status, text) = git_result(path, args)?;
    status.success().then_some(text)
}

fn line(path: &Path, args: &[&str]) -> Option<String> {
    let text = git(path, args)?;
    let value = text.strip_suffix('\n')?;
    (!value.contains(['\n', '\0']) && !value.is_empty()).then(|| value.to_owned())
}

fn oid_ok(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64)
        && oid
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn age(now: SystemTime, seen: SystemTime) -> Option<u64> {
    Some(now.duration_since(seen).ok()?.as_secs())
}

fn path_safe(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|p| !p.chars().any(char::is_control))
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Worktree {
    path: PathBuf,
    branch: Option<String>,
    oid: Option<String>,
    detached: bool,
    inactive: bool,
}

/// The repository's checkouts as `git worktree list` gives them, the primary
/// one first, read from the repository's files: Git would read its settings
/// to list them. A checkout whose `HEAD` names no commit yet is inactive.
fn checkouts(root: &Path) -> Option<Vec<Worktree>> {
    let repository = opened(root)?;
    let common = repository.common_dir().canonicalize().ok()?;
    if common.file_name()? != ".git" {
        return None;
    }
    let mut result = vec![checkout(&repository, common.parent()?, &common, false)?];
    let linked = common.join("worktrees");
    let mut ids = Vec::new();
    match fs::read_dir(&linked) {
        Ok(entries) => {
            for entry in entries {
                ids.push(entry.ok()?.file_name());
                if ids.len() > MAX_WORKTREES {
                    return None;
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return None,
    }
    ids.sort();
    for id in ids {
        let dir = linked.join(id);
        // Git leaves out a checkout whose record names no folder.
        let Some(named) = small_file(&dir.join("gitdir")) else {
            continue;
        };
        let named = named.trim_end();
        let file = Path::new(named.strip_suffix("/.git").unwrap_or(named));
        let path = if file.is_absolute() {
            file.to_owned()
        } else {
            dir.join(file)
                .canonicalize()
                .unwrap_or_else(|_| dir.join(file))
        };
        // Locked, or its folder is gone so Git would prune it.
        let inactive = !absent(&dir.join("locked")) || fs::metadata(path.join(".git")).is_err();
        result.push(checkout(&repository, &path, &dir, inactive)?);
    }
    let mut paths = BTreeSet::new();
    result
        .iter()
        .all(|wt| wt.path.is_absolute() && path_safe(&wt.path) && paths.insert(&wt.path))
        .then_some(result)
}

/// The checkout at `path` whose Git folder is `dir`, with what its `HEAD`
/// names.
fn checkout(repository: &Repository, path: &Path, dir: &Path, inactive: bool) -> Option<Worktree> {
    let mut wt = Worktree {
        path: path.to_owned(),
        inactive,
        ..Worktree::default()
    };
    let Some(head) = git_in(
        repository,
        dir,
        &["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"],
    ) else {
        wt.inactive = true;
        return Some(wt);
    };
    let [oid, name] = head.lines().collect::<Vec<_>>().try_into().ok()?;
    if !oid_ok(oid) {
        return None;
    }
    wt.oid = Some(oid.to_owned());
    if name == "HEAD" {
        wt.detached = true;
    } else if name
        .strip_prefix(HEADS)
        .is_some_and(crate::git::branch_name_ok)
    {
        wt.branch = Some(name.to_owned());
    } else {
        return None;
    }
    Some(wt)
}

/// The text of the small regular file at `path`, never following a link.
fn small_file(path: &Path) -> Option<String> {
    let file = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text).ok()?;
    (text.len() <= 4096).then_some(text)
}

#[derive(Debug)]
struct Ref<'a> {
    oid: &'a str,
    time: SystemTime,
    symref: &'a str,
    upstream: &'a str,
}

fn refs(text: &str) -> Option<BTreeMap<&str, Ref<'_>>> {
    let mut refs = BTreeMap::new();
    for row in text.lines() {
        let [name, oid, kind, timestamp, symref, upstream] =
            row.split('\0').collect::<Vec<_>>().try_into().ok()?;
        if !(name.starts_with(HEADS) || name.starts_with(REMOTES))
            || !oid_ok(oid)
            || kind != "commit"
        {
            return None;
        }
        let time = UNIX_EPOCH.checked_add(Duration::from_secs(timestamp.parse().ok()?))?;
        if refs
            .insert(
                name,
                Ref {
                    oid,
                    time,
                    symref,
                    upstream,
                },
            )
            .is_some()
            || refs.len() > MAX_REFS
        {
            return None;
        }
    }
    Some(refs)
}

/// No guess based on the current primary checkout: the user might have checked
/// out a topic there. A nonstandard default needs a locally known remote HEAD.
fn integration_refs<'a>(refs: &BTreeMap<&'a str, Ref<'a>>) -> BTreeSet<&'a str> {
    let mut names = BTreeSet::new();
    for name in ["refs/heads/main", "refs/heads/master"] {
        if let Some((&name, r)) = refs.get_key_value(name)
            && r.symref.is_empty()
        {
            names.insert(name);
        }
    }
    for (&name, r) in refs {
        if let Some(remote) = name
            .strip_prefix(REMOTES)
            .and_then(|s| s.strip_suffix("/HEAD"))
            && let Some((target, tip)) = r
                .symref
                .strip_prefix(REMOTES)
                .and_then(|s| s.split_once('/'))
            && remote == target
            && let Some((&remote_ref, rr)) = refs.get_key_value(r.symref)
            && rr.symref.is_empty()
            && r.oid == rr.oid
        {
            names.insert(remote_ref);
            if let Some((&local, r)) = refs.get_key_value(format!("{HEADS}{tip}").as_str())
                && r.symref.is_empty()
            {
                names.insert(local);
            }
        }
    }
    names
}

/// Git computes reachability in batches, so the scan does not spawn multiple
/// processes for every local branch. An omitted tip is never treated as saved.
fn integrated<'a>(
    root: &Path,
    refs: &BTreeMap<&'a str, Ref<'a>>,
    integration: &BTreeSet<&'a str>,
) -> Option<BTreeMap<&'a str, &'a str>> {
    if integration.len() > MAX_INTEGRATION_REFS {
        return None;
    }
    let mut merged = BTreeMap::new();
    for &base in integration {
        let oid = refs.get(base)?.oid;
        let text = git(
            root,
            &[
                "for-each-ref",
                "--merged",
                oid,
                "--format=%(refname)",
                HEADS,
            ],
        )?;
        for name in text.lines() {
            let (&name, _) = refs.get_key_value(name)?;
            if !integration.contains(name) {
                merged.entry(name).or_insert(base);
            }
        }
    }
    Some(merged)
}

fn no_remote_copy(root: &Path) -> Option<BTreeSet<String>> {
    let output = git(root, &["rev-list", "--branches", "--not", "--remotes"])?;
    output
        .lines()
        .map(|oid| oid_ok(oid).then(|| oid.to_owned()))
        .collect()
}

fn ref_activity(common: &Path, full: &str, mut seen: SystemTime) -> Option<SystemTime> {
    for rel in [full.to_owned(), format!("logs/{full}")] {
        match fs::symlink_metadata(common.join(rel)) {
            Ok(meta) if meta.is_file() => seen = seen.max(meta.modified().ok()?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (), // packed refs or reflogs off
            _ => return None,
        }
    }
    Some(seen)
}

#[derive(Debug, PartialEq, Eq)]
struct Fingerprint {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl From<&Metadata> for Fingerprint {
    fn from(m: &Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn head_matches(wt: &Worktree, dir: &Path) -> Option<()> {
    let mut head = String::new();
    let f = File::from(
        open(
            dir.join("HEAD"),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .ok()?,
    );
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    f.take(1024).read_to_string(&mut head).ok()?;
    let expected = match &wt.branch {
        Some(branch) => format!("ref: {branch}\n"),
        None => format!("{}\n", wt.oid.as_deref()?),
    };
    (head == expected).then_some(())
}

fn tree_location(path: &Path, common: &Path, is_primary: bool) -> Option<PathBuf> {
    let repository = opened(path)?;
    if path.canonicalize().ok()? != path || repository.work_tree() != path {
        return None;
    }
    let dot_git = fs::symlink_metadata(path.join(".git")).ok()?;
    let dir = repository.git_dir().canonicalize().ok()?;
    if !path_safe(&dir) || !dir.is_absolute() {
        return None;
    }
    if is_primary {
        return (dir == common && dot_git.is_dir() && path.join(".git") == common).then_some(dir);
    }
    (dot_git.is_file()
        && dir.parent()? == common.join("worktrees")
        && repository.common_dir().canonicalize().ok()? == common)
        .then_some(dir)
}

fn git_activity(dir: &Path) -> Option<SystemTime> {
    let mut seen = fs::symlink_metadata(dir).ok()?.modified().ok()?;
    for rel in ["HEAD", "index", "logs/HEAD"] {
        match fs::symlink_metadata(dir.join(rel)) {
            Ok(m) if m.is_file() => seen = seen.max(m.modified().ok()?),
            Err(e) if e.kind() == io::ErrorKind::NotFound && rel == "logs/HEAD" => (),
            _ => return None,
        }
    }
    Some(seen)
}

fn git_idle(dir: &Path) -> bool {
    [
        "index.lock",
        "HEAD.lock",
        "locked",
        "MERGE_HEAD",
        "AUTO_MERGE",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "sequencer",
        "rebase-apply",
        "rebase-merge",
        "BISECT_LOG",
    ]
    .iter()
    .all(|name| absent(&dir.join(name)))
}

#[derive(Debug, PartialEq, Eq)]
struct Entry<'a> {
    mode: &'a str,
    oid: &'a str,
}

fn records(text: &str) -> Option<impl Iterator<Item = &str>> {
    Some(if text.is_empty() {
        "".split_terminator('\0')
    } else {
        text.strip_suffix('\0')?;
        text.split_terminator('\0')
    })
}

fn entries(text: &str, index: bool) -> Option<(BTreeMap<&str, Entry<'_>>, bool)> {
    let mut result = BTreeMap::new();
    let mut conflicts = false;
    for row in records(text)? {
        let (entry, name) = row.split_once('\t')?;
        let path = Path::new(name);
        if path.is_absolute() || !path_safe(path) || name.is_empty() {
            return None;
        }
        let [mode, second, third] = entry.split(' ').collect::<Vec<_>>().try_into().ok()?;
        let oid = if index { second } else { third };
        if !oid_ok(oid) || !matches!(mode, "100644" | "100755" | "120000" | "160000") {
            return None;
        }
        if index && matches!(third, "1" | "2" | "3") {
            conflicts = true;
            continue;
        }
        if (index && third != "0")
            || (!index
                && !matches!(
                    (mode, second),
                    ("160000", "commit") | ("100644" | "100755" | "120000", "blob")
                ))
        {
            return None;
        }
        if result.insert(name, Entry { mode, oid }).is_some() {
            return None;
        }
    }
    Some((result, conflicts))
}

fn hash_blob(mut reader: impl Read, len: u64, oid: &str) -> Option<bool> {
    fn consume<D: Digest>(reader: &mut impl Read, len: u64, hash: &mut D) -> Option<()> {
        hash.update(format!("blob {len}\0").as_bytes());
        let mut left = len;
        let mut buf = [0; 64 * 1024];
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            reader.read_exact(&mut buf[..n]).ok()?;
            hash.update(&buf[..n]);
            left -= n as u64;
        }
        (reader.read(&mut buf[..1]).ok()? == 0).then_some(())
    }
    let matches = |hash: &[u8]| {
        hash.iter()
            .zip(oid.as_bytes().as_chunks::<2>().0)
            .all(|(b, pair)| {
                fn nibble(c: u8) -> u8 {
                    if c.is_ascii_digit() {
                        c - b'0'
                    } else {
                        c - b'a' + 10
                    }
                }
                *b == (nibble(pair[0]) << 4) | nibble(pair[1])
            })
    };
    match oid.len() {
        40 => {
            let mut hash = Sha1::new();
            consume(&mut reader, len, &mut hash)?;
            let digest = hash.try_finalize();
            (!digest.has_collision()).then(|| matches(digest.hash().as_ref()))
        }
        64 => {
            let mut hash = Sha256::new();
            consume(&mut reader, len, &mut hash)?;
            Some(matches(hash.finalize().as_ref()))
        }
        _ => None,
    }
}

/// None means unverifiable. `Some(false)` is definite raw divergence; even if
/// line ending normalization could account for it, we never propose removal.
fn matches_file(root: &File, path: &Path, entry: &Entry<'_>, budget: &mut u64) -> Option<bool> {
    let mut parent = root.try_clone().ok()?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let name = part.as_os_str();
        if parts.peek().is_some() {
            match openat(
                &parent,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => parent = File::from(fd),
                Err(rustix::io::Errno::NOENT) => return Some(false),
                Err(_) => return None,
            }
            continue;
        }
        let stat = match statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(m) => m,
            Err(rustix::io::Errno::NOENT) => return Some(false),
            Err(_) => return None,
        };
        return match (FileType::from_raw_mode(stat.st_mode), entry.mode) {
            (FileType::Symlink, "120000") => {
                let target = readlinkat(&parent, name, Vec::new()).ok()?;
                hash_blob(target.as_bytes(), target.as_bytes().len() as u64, entry.oid)
            }
            (FileType::RegularFile, "100644" | "100755") => {
                let mut f = File::from(
                    openat(
                        &parent,
                        name,
                        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .ok()?,
                );
                let before = f.metadata().ok()?;
                if !before.is_file() || before.ino() != stat.st_ino || before.dev() != stat.st_dev {
                    return None;
                }
                if (before.mode() & 0o100 != 0) != (entry.mode == "100755") {
                    return Some(false);
                }
                *budget = budget.checked_sub(before.len())?;
                let same = hash_blob(&mut f, before.len(), entry.oid)?;
                (Fingerprint::from(&before) == Fingerprint::from(&f.metadata().ok()?))
                    .then_some(same)
            }
            // A submodule has its own worktree and data. Do not inspect it.
            (_, "160000") => None,
            (FileType::RegularFile | FileType::Directory | FileType::Symlink, _) => Some(false),
            _ => None,
        };
    }
    None
}

struct Status {
    dirty: bool,
    definite_dirty: bool,
    seen: SystemTime,
    generated_only: bool,
    build_dirs: Vec<PathBuf>,
}

/// Recognize ignored build/cache directories, not arbitrary ignored user data.
/// Build folders must sit next to a manifest in the Git snapshot. Parent Cargo
/// workspaces may also declare an ignored target dir inside a member project.
fn generated(path: &Path, committed: &BTreeMap<&str, Entry<'_>>) -> (bool, bool) {
    let Some(parent) = path.parent() else {
        return (false, false);
    };
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return (false, false);
    };
    let tracked = |name: &str| {
        parent.join(name).to_str().is_some_and(|p| {
            committed
                .get(p)
                .is_some_and(|entry| matches!(entry.mode, "100644" | "100755"))
        })
    };
    let build = match name {
        "target" => tracked("Cargo.toml"),
        "node_modules" => tracked("package.json"),
        _ => false,
    };
    let other = match name {
        "dist" | "tsconfig.tsbuildinfo" => tracked("package.json"),
        "graphify-out" => parent.as_os_str().is_empty(),
        "__pycache__" | ".ruff_cache" | ".pytest_cache" | ".mypy_cache" => true,
        _ => false,
    };
    (build || other, build)
}

fn checkout_status(
    path: &Path,
    oid: &str,
    mut seen: SystemTime,
    examine_ignored: bool,
) -> Option<Status> {
    let dir = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    let tree = git(path, &["ls-tree", "-r", "--full-tree", "-z", oid])?;
    let index = git(path, &["ls-files", "--stage", "-z"])?;
    let (committed, _) = entries(&tree, false)?;
    let (staged, conflicts) = entries(&index, true)?;
    let mut definite_dirty = conflicts || committed != staged;
    let mut raw_diverges = false;
    let mut budget = MAX_HASH_BYTES;
    for (name, entry) in &staged {
        if !matches_file(&dir, Path::new(name), entry, &mut budget)? {
            raw_diverges = true;
            // A deletion has no mtime, so use the nearest known parent activity.
            let file = path.join(name);
            let meta = file
                .ancestors()
                .take_while(|p| p.starts_with(path))
                .find_map(|p| fs::symlink_metadata(p).ok())?;
            seen = seen.max(meta.modified().ok()?);
        }
    }
    let untracked = git(path, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in records(&untracked)? {
        let rel = Path::new(name);
        if rel.is_absolute() || !path_safe(rel) || name.is_empty() {
            return None;
        }
        let meta = fs::symlink_metadata(path.join(rel)).ok()?;
        if meta.is_dir() {
            // Git may collapse an embedded repository into one entry. Its
            // display name alone does not establish how old its work is.
            return None;
        }
        definite_dirty = true;
        seen = seen.max(meta.modified().ok()?);
    }
    let dirty = definite_dirty || raw_diverges;
    let mut generated_only = false;
    let mut build_dirs = Vec::new();
    if !dirty && examine_ignored {
        generated_only = true;
        let ignored = git(
            path,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
            ],
        )?;
        for name in records(&ignored)? {
            let rel = Path::new(name);
            if rel.is_absolute() || !path_safe(rel) || name.is_empty() {
                return None;
            }
            let (safe, build) = generated(rel, &committed);
            // Require an actually ignored directory, not a single ignored file
            // whose name happens to be `target` or `node_modules`.
            if !safe
                || (!name.ends_with('/')
                    && !name.ends_with("/tsconfig.tsbuildinfo")
                    && name != "tsconfig.tsbuildinfo")
            {
                generated_only = false;
                break;
            }
            if build
                && name.ends_with('/')
                && !committed
                    .range(name..)
                    .next()
                    .is_some_and(|(next, _)| next.starts_with(name))
            {
                let dir = path.join(rel);
                let canonical = dir.canonicalize().ok()?;
                if canonical != dir || !fs::symlink_metadata(&canonical).ok()?.is_dir() {
                    return None;
                }
                build_dirs.push(canonical);
            }
        }
        if generated_only && !ignored.is_empty() {
            // Collapsing ignored paths into directories hides a Git repo nested
            // inside a cache. In the non-collapsed output, Git still emits
            // embedded repositories with a trailing slash. Never propose those.
            let detail = git(
                path,
                &[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "-z",
                ],
            )?;
            generated_only = !records(&detail)?.any(|entry| entry.ends_with('/'));
        }
    }
    Some(Status {
        dirty,
        definite_dirty,
        seen,
        generated_only,
        build_dirs,
    })
}

fn warning(
    kind: CleanupKind,
    location: String,
    idle: u64,
    reason: &str,
    evidence: CleanupEvidence,
) -> CleanupCandidate {
    CleanupCandidate {
        kind,
        class: CleanupClass::WarnOnly,
        location,
        bytes: None,
        idle_seconds: idle,
        reason: reason.to_owned(),
        evidence,
    }
}

fn proposal(
    kind: CleanupKind,
    path: &Path,
    now: SystemTime,
    tree: TreeEvidence,
    seen: SystemTime,
    reason: &str,
    evidence: CleanupEvidence,
) -> Option<CleanupCandidate> {
    let idle = age(now, seen.max(tree.newest_modified_at))?;
    (idle >= IDLE).then(|| CleanupCandidate {
        kind,
        class: CleanupClass::ProjectApproval,
        location: path.display().to_string(),
        bytes: Some(tree.bytes),
        idle_seconds: idle,
        reason: reason.to_owned(),
        evidence,
    })
}

fn scan_worktree(
    wt: &Worktree,
    dir: &Path,
    saved: Option<&str>,
    now: SystemTime,
    results: &mut Vec<CleanupCandidate>,
) -> Option<SystemTime> {
    head_matches(wt, dir)?;
    let activity = git_activity(dir)?.max(fs::symlink_metadata(&wt.path).ok()?.modified().ok()?);
    let idle = age(now, activity)? >= IDLE;
    if !idle {
        // A recent Git operation or root change already rules out all old-work
        // findings for this checkout; do not read every file unnecessarily.
        return Some(activity);
    }
    let might_remove = saved.is_some() && git_idle(dir);
    let index = || -> Option<Fingerprint> {
        Some(Fingerprint::from(
            &fs::symlink_metadata(dir.join("index")).ok()?,
        ))
    };
    let before = index()?;
    let status = checkout_status(&wt.path, wt.oid.as_deref()?, activity, might_remove)?;
    if before != index()? || head_matches(wt, dir).is_none() {
        return None;
    }
    let evidence = CleanupEvidence {
        commit: wt.oid.clone(),
        branch: wt
            .branch
            .as_deref()
            .and_then(|n| n.strip_prefix(HEADS))
            .map(str::to_owned),
        // A project can intentionally transform checked-out file bytes. We
        // do not run its transforms to distinguish that from an edit.
        clean: if status.definite_dirty {
            Some(false)
        } else if status.dirty {
            None
        } else {
            Some(true)
        },
        ..CleanupEvidence::default()
    };
    if status.dirty {
        if let Some(idle) = age(now, status.seen).filter(|idle| *idle >= IDLE) {
            results.push(warning(CleanupKind::UncommittedWork, wt.path.display().to_string(), idle,
                "This checkout has old files or index entries that differ from its recorded Git snapshot. Check whether the work needs saving.", evidence));
        }
        return Some(status.seen);
    }
    if !might_remove || !status.generated_only {
        return Some(status.seen);
    }
    let Some(tree) = inspect_tree(&wt.path) else {
        return Some(status.seen);
    };
    let evidence = CleanupEvidence {
        cargo_locks_clear: Some(true),
        processes_clear: Some(true),
        saved_ref: saved.map(str::to_owned),
        ..evidence
    };
    let Some(whole) = proposal(
        CleanupKind::GitWorktree,
        &wt.path,
        now,
        tree,
        status.seen,
        "Idle secondary checkout. Its commit is in a known integration branch, and only tracked files and recognized ignored caches were found.",
        evidence.clone(),
    ) else {
        return Some(status.seen);
    };
    let mut proposals = vec![whole];
    for dir in status.build_dirs {
        if let Some(tree) = inspect_tree(&dir)
            && let Some(candidate) = proposal(
                CleanupKind::BuildFolder,
                &dir,
                now,
                tree,
                status.seen,
                "Ophio recognized this ignored build or dependency folder in an idle checkout. The checkout and branch are not offered for removal.",
                evidence.clone(),
            )
        {
            proposals.push(candidate);
        }
    }
    if before == index()? && head_matches(wt, dir).is_some() && git_idle(dir) {
        results.extend(proposals);
    }
    Some(status.seen)
}

/// Whether the repository's own settings let Ophio read it as its owner's
/// Git would. Older Git can lazily fetch in a promisor repo even if the
/// no-fetch env flag is unknown, so never do object/ancestry inspection in
/// such a repo. Ophio reads none of the settings a repository includes from
/// another file, nor a checkout's own settings, nor a work tree named
/// elsewhere, so it leaves a repository that has any of those alone too.
fn plain_settings(path: &Path) -> Option<()> {
    let values = opened(path)?.own_values(
        "^(extensions\\.(partialclone|worktreeconfig)|remote\\..*\\.promisor|core\\.(worktree|bare)|include\\.path|includeif\\..*\\.path)$",
    )?;
    values
        .iter()
        .all(|(key, value)| {
            matches!(key.as_str(), "core.bare" | "extensions.worktreeconfig")
                && matches!(
                    value.to_ascii_lowercase().as_str(),
                    "false" | "no" | "off" | "0"
                )
        })
        .then_some(())
}

/// Find the parents where removal can stage a recognized build directory.
/// Creating an empty stage changes a checkout's timestamp, so this cannot
/// depend on the checkout qualifying for an idle-folder removal proposal.
fn stage_build_paths(wt: &Worktree, dir: &Path, oid: &str) -> Option<Vec<PathBuf>> {
    head_matches(wt, dir)?;
    let tree = git(&wt.path, &["ls-tree", "-r", "--full-tree", "-z", oid])?;
    let (committed, _) = entries(&tree, false)?;
    let ignored = git(
        &wt.path,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
    )?;
    let mut locations = Vec::new();
    for name in records(&ignored)? {
        let relative = Path::new(name);
        if !name.ends_with('/')
            || relative.is_absolute()
            || !path_safe(relative)
            || !generated(relative, &committed).1
            || committed
                .range(name..)
                .next()
                .is_some_and(|(next, _)| next.starts_with(name))
        {
            continue;
        }
        let path = wt.path.join(relative.components().collect::<PathBuf>());
        if path.canonicalize().ok().as_ref() == Some(&path)
            && fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir())
        {
            locations.push(path);
        }
    }
    head_matches(wt, dir)?;
    Some(locations)
}

fn scan_repo(
    root: &Path,
    registered: &BTreeSet<PathBuf>,
    now: SystemTime,
    find_stages: bool,
) -> Option<(PathBuf, Vec<CleanupCandidate>, Vec<PathBuf>)> {
    if opened(root)?.work_tree() != root {
        return None;
    }
    let wts = checkouts(root)?;
    let primary = wts.first()?;
    if primary.inactive || !wts.iter().any(|wt| wt.path == root) {
        return None;
    }
    let common = primary.path.join(".git");
    tree_location(&primary.path, &common, true)?;
    plain_settings(root)?;
    if line(root, &["rev-parse", "--is-shallow-repository"])? != "false" {
        // Missing ancestry can make both merged and remote-copy evidence
        // incomplete. Leave the repository alone rather than guessing.
        return None;
    }
    let ref_cmd = ["for-each-ref", REF_FORMAT, HEADS, REMOTES];
    let ref_snapshot = git(root, &ref_cmd)?;
    let refs = refs(&ref_snapshot)?;
    let integration = integration_refs(&refs);
    let merged = integrated(root, &refs, &integration)?;
    let occupied: BTreeSet<&str> = wts.iter().filter_map(|wt| wt.branch.as_deref()).collect();
    let mut results = Vec::new();
    let mut stage_builds = Vec::new();
    let mut activity = BTreeMap::new();
    for (i, wt) in wts.iter().enumerate() {
        let Some(oid) = wt.oid.as_deref() else {
            continue;
        };
        let branch = wt.branch.as_deref().unwrap_or_default();
        if wt.inactive
            || (!wt.detached
                && refs
                    .get(branch)
                    .is_none_or(|r| r.oid != oid || !r.symref.is_empty()))
        {
            continue;
        }
        let Some(dir) = tree_location(&wt.path, &common, i == 0) else {
            continue;
        };
        let saved = if i != 0
            && !wt.detached
            && !registered.contains(&wt.path)
            && !integration.contains(branch)
            && !primary.path.starts_with(&wt.path)
            && !registered.iter().any(|p| p.starts_with(&wt.path))
        {
            merged.get(branch).copied()
        } else {
            None
        };
        if wt.path != root && plain_settings(&wt.path).is_none() {
            continue;
        }
        if find_stages
            && saved.is_some()
            && root == primary.path
            && wt.path.starts_with(root)
            && let Some(locations) = stage_build_paths(wt, &dir, oid)
        {
            stage_builds.extend(locations);
        }
        if let Some(seen) = scan_worktree(wt, &dir, saved, now, &mut results) {
            if wt.detached {
                if let Some(idle) = age(now, seen).filter(|idle| *idle >= IDLE)
                    && let Some(preserved) = git(
                        root,
                        &[
                            "for-each-ref",
                            "--contains",
                            oid,
                            "--count=1",
                            "--format=%(refname)",
                            HEADS,
                            REMOTES,
                            "refs/tags/",
                        ],
                    )
                    && preserved.is_empty()
                {
                    results.push(warning(CleanupKind::UnpushedWork, wt.path.display().to_string(), idle,
                        "This old detached checkout has a commit that no known branch or tag preserves. Consider saving it to a branch.",
                        CleanupEvidence { commit: Some(oid.to_owned()), ..CleanupEvidence::default() }));
                }
            } else {
                activity
                    .entry(branch)
                    .and_modify(|prior: &mut SystemTime| *prior = (*prior).max(seen))
                    .or_insert(seen);
            }
        }
    }
    let unsaved = std::cell::OnceCell::new();
    for (&full, r) in &refs {
        let Some(branch) = full.strip_prefix(HEADS) else {
            continue;
        };
        if !r.symref.is_empty() || !crate::git::branch_name_ok(branch) {
            continue;
        }
        let seen = activity.get(full).copied().unwrap_or(r.time).max(r.time);
        let Some(idle) = ref_activity(&common, full, seen).and_then(|seen| age(now, seen)) else {
            continue;
        };
        let location = format!("{} ({branch})", primary.path.display());
        let evidence = CleanupEvidence {
            commit: Some(r.oid.to_owned()),
            branch: Some(branch.to_owned()),
            ..CleanupEvidence::default()
        };
        if let Some(&saved) = merged.get(full) {
            if idle >= IDLE && !occupied.contains(full) && !integration.contains(full) {
                results.push(warning(CleanupKind::MergedLocalBranch, location, idle,
                    "This local branch is not checked out and its commit is contained in a known integration branch. No branch will be deleted.",
                    CleanupEvidence { saved_ref: Some(saved.to_owned()), ..evidence }));
            }
        } else if idle >= IDLE && (!occupied.contains(full) || activity.contains_key(full)) {
            // Check all local remote-tracking refs, not just a configured upstream:
            // a differently named remote branch can also preserve this commit.
            if unsaved
                .get_or_init(|| no_remote_copy(root))
                .as_ref()
                .is_some_and(|local| local.contains(r.oid))
            {
                let reason = if r.upstream.is_empty() {
                    "This old local branch has no upstream and its commit is not in any locally known remote-tracking branch. No remote was contacted."
                } else {
                    "This old local branch has commits not found in locally known remote-tracking branches. No remote was contacted."
                };
                results.push(warning(
                    CleanupKind::UnpushedWork,
                    location,
                    idle,
                    reason,
                    evidence,
                ));
            }
        }
    }
    // Discard a snapshot assembled across a ref or worktree change.
    if checkouts(root)? != wts || git(root, &ref_cmd)? != ref_snapshot {
        return None;
    }
    Some((common, results, stage_builds))
}

/// Recheck the particular linked checkout's registration, commit, index and
/// saved branch. After staging the build directory its old name is absent, so
/// only its ignored path and the same Git basis are checked again; the remover
/// verifies the tree itself.
pub(in crate::health_facts) fn build_basis(
    root: &Path,
    checkout: &Path,
    build: &Path,
    before_staging: bool,
) -> Option<String> {
    keeping_repositories(|| basis(root, checkout, build, before_staging))
}

fn basis(root: &Path, checkout: &Path, build: &Path, before_staging: bool) -> Option<String> {
    if checkout == root || !checkout.starts_with(root) {
        return None;
    }
    let entries = checkouts(root)?;
    let primary = entries.first()?;
    if primary.inactive || primary.path != root {
        return None;
    }
    let wt = entries
        .iter()
        .find(|wt| wt.path == checkout && !wt.inactive && !wt.detached)?;
    let branch = wt.branch.as_deref()?;
    let oid = wt.oid.as_deref()?;
    let common = root.join(".git");
    tree_location(root, &common, true)?;
    let dir = tree_location(checkout, &common, false)?;
    plain_settings(root)?;
    plain_settings(checkout)?;
    if line(root, &["rev-parse", "--is-shallow-repository"])? != "false" || !git_idle(&dir) {
        return None;
    }
    head_matches(wt, &dir)?;
    let files = [
        checkout.join(".git"),
        dir.join("gitdir"),
        dir.join("commondir"),
        dir.join("HEAD"),
        dir.join("index"),
    ];
    let fingerprint = || -> Option<Vec<Fingerprint>> {
        files
            .iter()
            .map(|file| {
                let meta = fs::symlink_metadata(file).ok()?;
                meta.is_file().then(|| Fingerprint::from(&meta))
            })
            .collect()
    };
    let before = fingerprint()?;
    let ref_cmd = ["for-each-ref", REF_FORMAT, HEADS, REMOTES];
    let ref_snapshot = git(root, &ref_cmd)?;
    let refs = refs(&ref_snapshot)?;
    if refs
        .get(branch)
        .is_none_or(|r| r.oid != oid || !r.symref.is_empty())
    {
        return None;
    }
    let bases = integration_refs(&refs);
    let ancestors = integrated(root, &refs, &bases)?;
    let saved = ancestors.get(branch)?;
    // `check-ignore` still works regardless of whether the directory exists.
    // Keep the trailing slash to check directory-only ignore rules, and use
    // the same restricted Git environment as the scanner.
    let relative = build.strip_prefix(checkout).ok()?;
    if relative.as_os_str().is_empty() || !path_safe(relative) {
        return None;
    }
    let directory = format!("{}/", relative.to_str()?);
    let ignored = || {
        git_result(
            checkout,
            &["check-ignore", "--quiet", "--no-index", "--", &directory],
        )
        .is_some_and(|(status, _)| status.success())
    };
    if !ignored() {
        return None;
    }
    if before_staging {
        let status = checkout_status(checkout, oid, git_activity(&dir)?, true)?;
        if status.dirty
            || !status.generated_only
            || !status.build_dirs.iter().any(|path| path == build)
        {
            return None;
        }
    }
    if fingerprint()? != before
        || !git_idle(&dir)
        || checkouts(root)? != entries
        || git(root, &ref_cmd)? != ref_snapshot
    {
        return None;
    }
    if !ignored() {
        return None;
    }
    Some(format!(
        "{dir:?}\n{branch}\n{oid}\n{saved}\n{}\n{before:?}",
        refs.get(saved)?.oid
    ))
}

pub(super) fn scan(project_roots: Vec<PathBuf>, now: SystemTime) -> Vec<CleanupCandidate> {
    scan_with_staging(project_roots, now, false).0
}

pub(super) fn scan_with_staging(
    project_roots: Vec<PathBuf>,
    now: SystemTime,
    find_stages: bool,
) -> (Vec<CleanupCandidate>, Vec<PathBuf>) {
    keeping_repositories(|| scan_roots(project_roots, now, find_stages))
}

fn scan_roots(
    project_roots: Vec<PathBuf>,
    now: SystemTime,
    find_stages: bool,
) -> (Vec<CleanupCandidate>, Vec<PathBuf>) {
    let registered: BTreeSet<PathBuf> = project_roots
        .into_iter()
        .filter(|p| p.is_absolute() && path_safe(p))
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| path_safe(p))
        .collect();
    let mut scanned = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut stage_builds = Vec::new();
    for root in &registered {
        let common = opened(root).and_then(|r| r.common_dir().canonicalize().ok());
        // A registered secondary checkout may sort before the primary.
        // For sweep discovery still visit the primary, where stages are allowed.
        let primary = root.join(".git").is_dir();
        if common.is_some_and(|dir| scanned.contains(&dir)) && !(find_stages && primary) {
            continue;
        }
        if let Some((common, found, builds)) = scan_repo(root, &registered, now, find_stages) {
            if scanned.insert(common) {
                candidates.extend(found);
            }
            stage_builds.extend(builds);
        }
    }
    (candidates, stage_builds)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
