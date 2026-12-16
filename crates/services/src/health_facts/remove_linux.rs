// SPDX-License-Identifier: Apache-2.0
//! Removal of verified temporary trees. Pathnames select the item once; all
//! mutations are relative to held descriptors and never follow symlinks.

use super::{fs_safety, project_cleanup};
use rustix::{
    fs::{
        Access, AtFlags, CWD, Dir, FileType, FlockOperation, Mode, OFlags, RenameFlags, Statx,
        StatxFlags, accessat, flock, fsync, makedev, mkdirat, openat, renameat_with, statx,
        unlinkat,
    },
    io::Errno,
    process::geteuid,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::{CStr, CString},
    io,
    os::fd::{AsRawFd, OwnedFd},
    os::unix::ffi::OsStrExt,
    path::{Component, Path, PathBuf},
};

const CHANGED: &str = "This folder changed or is now in use. Ophio left it alone.";
const UNSAFE: &str = "Ophio could not verify this folder for safe removal. It was left alone.";
const ENTRY_LIMIT: usize = 250_000;
const DEPTH_LIMIT: usize = 100;
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FIELDS: StatxFlags = StatxFlags::TYPE
    .union(StatxFlags::MODE)
    .union(StatxFlags::NLINK)
    .union(StatxFlags::UID)
    .union(StatxFlags::GID)
    .union(StatxFlags::MTIME)
    .union(StatxFlags::CTIME)
    .union(StatxFlags::INO)
    .union(StatxFlags::SIZE)
    .union(StatxFlags::BLOCKS)
    .union(StatxFlags::MNT_ID);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    device: u64,
    inode: u64,
    mount: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    id: Identity,
    mode: u16,
    links: u32,
    uid: u32,
    gid: u32,
    size: u64,
    blocks: u64,
    mtime: (i64, u32),
    ctime: (i64, u32),
}

impl Stamp {
    fn from_stat(stat: Statx) -> io::Result<Self> {
        if !StatxFlags::from_bits_retain(stat.stx_mask).contains(FIELDS) {
            return Err(ambiguous());
        }
        Ok(Self {
            id: Identity {
                device: makedev(stat.stx_dev_major, stat.stx_dev_minor),
                inode: stat.stx_ino,
                mount: stat.stx_mnt_id,
            },
            mode: stat.stx_mode,
            links: stat.stx_nlink,
            uid: stat.stx_uid,
            gid: stat.stx_gid,
            size: stat.stx_size,
            blocks: stat.stx_blocks,
            mtime: (stat.stx_mtime.tv_sec, stat.stx_mtime.tv_nsec),
            ctime: (stat.stx_ctime.tv_sec, stat.stx_ctime.tv_nsec),
        })
    }

    fn directory(&self) -> bool {
        FileType::from_raw_mode(self.mode.into()) == FileType::Directory
    }

    fn hash(&self, digest: &mut Sha256) {
        digest.update(self.id.device.to_le_bytes());
        digest.update(self.id.inode.to_le_bytes());
        digest.update(self.id.mount.to_le_bytes());
        digest.update(self.mode.to_le_bytes());
        digest.update(self.links.to_le_bytes());
        digest.update(self.uid.to_le_bytes());
        digest.update(self.gid.to_le_bytes());
        digest.update(self.size.to_le_bytes());
        digest.update(self.blocks.to_le_bytes());
        digest.update(self.mtime.0.to_le_bytes());
        digest.update(self.mtime.1.to_le_bytes());
        digest.update(self.ctime.0.to_le_bytes());
        digest.update(self.ctime.1.to_le_bytes());
    }
}

fn ambiguous() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn at(parent: &OwnedFd, name: &CStr) -> io::Result<Stamp> {
    Stamp::from_stat(statx(parent, name, AtFlags::SYMLINK_NOFOLLOW, FIELDS)?)
}

fn this(dir: &OwnedFd) -> io::Result<Stamp> {
    Stamp::from_stat(statx(dir, c"", AtFlags::EMPTY_PATH, FIELDS)?)
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
enum DirectoryProblem {
    #[error("At least one directory in this folder belongs to a different computer account.")]
    Owner,
    #[error(
        "Ophio's computer account cannot read, write to, or enter every directory in this folder."
    )]
    Access,
    #[error("Ophio could not verify its access to every directory in this folder.")]
    Unverified,
}

impl From<DirectoryProblem> for io::Error {
    fn from(problem: DirectoryProblem) -> Self {
        Self::new(io::ErrorKind::PermissionDenied, problem)
    }
}

fn tree_reason(error: io::Error, fallback: &str) -> String {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<DirectoryProblem>())
        .map_or_else(|| fallback.to_owned(), ToString::to_string)
}

#[derive(Clone, Copy)]
enum TreePurpose {
    Removal { uid: u32 },
    VerifyIntegrity,
}

impl TreePurpose {
    fn removal() -> Self {
        Self::Removal {
            uid: geteuid().as_raw(),
        }
    }

    fn check_mode(self, stamp: &Stamp) -> io::Result<()> {
        if let Self::Removal { uid } = self {
            if stamp.uid != uid {
                return Err(DirectoryProblem::Owner.into());
            }
            // Do not let a privileged companion treat restrictive owner
            // permissions as safe just because it can bypass them.
            if stamp.mode & 0o700 != 0o700 {
                return Err(DirectoryProblem::Access.into());
            }
        }
        Ok(())
    }

    fn open_directory(self, parent: &OwnedFd, name: &CStr, stamp: &Stamp) -> io::Result<OwnedFd> {
        if !stamp.directory() {
            return Err(ambiguous());
        }
        // Check before opening so unreadable directories get a plain reason.
        self.check_mode(stamp)?;
        let fd = openat(parent, name, DIR_FLAGS, Mode::empty()).map_err(|err| {
            if matches!(self, Self::Removal { .. }) && matches!(err, Errno::ACCESS | Errno::PERM) {
                DirectoryProblem::Access.into()
            } else {
                io::Error::from(err)
            }
        })?;
        if this(&fd)? != *stamp {
            return Err(ambiguous());
        }
        Ok(fd)
    }

    fn check_access(self, fd: &OwnedFd, stamp: &Stamp) -> io::Result<()> {
        if matches!(self, Self::Removal { .. }) {
            self.check_mode(stamp)?;
            // Probe this pinned directory, not its name. Both flags require
            // the kernel check on Linux instead of rustix's old-kernel fallback.
            accessat(
                fd,
                c".",
                Access::READ_OK | Access::WRITE_OK | Access::EXEC_OK,
                AtFlags::EACCESS | AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(|err| match err {
                Errno::ACCESS | Errno::PERM | Errno::ROFS => DirectoryProblem::Access,
                _ => DirectoryProblem::Unverified,
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::health_facts) struct Snapshot {
    // Compare names all the way down from the filesystem root. Replacement
    // of any ancestor invalidates the approved name even if the tree returns.
    lineage: Vec<Identity>,
    top: Stamp,
    descendants: [u8; 32],
    git: Option<String>,
}

impl Snapshot {
    pub(super) fn verified_linked_checkout(&self) -> bool {
        self.git.is_some()
    }
}

struct Anchor {
    dirs: Vec<OwnedFd>,
    lineage: Vec<Identity>,
    checkout: Option<PathBuf>,
    name: CString,
}

impl Anchor {
    fn open(path: &Path, expected_root: &Path) -> io::Result<Self> {
        if !path.is_absolute()
            || !expected_root.is_absolute()
            || path == expected_root
            || !path.starts_with(expected_root)
            || expected_root == Path::new("/")
        {
            return Err(ambiguous());
        }
        let canonical = |p: &Path| -> bool {
            p.components().collect::<PathBuf>().as_os_str() == p.as_os_str()
                && p.components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        };
        if !canonical(path) || !canonical(expected_root) {
            return Err(ambiguous());
        }
        let name = CString::new(path.file_name().ok_or_else(ambiguous)?.as_bytes())?;
        let root = openat(CWD, "/", DIR_FLAGS, Mode::empty())?;
        let mut lineage = vec![this(&root)?.id];
        let mut dirs = vec![root];
        let mut current = PathBuf::from("/");
        let mut expected_mount = None;
        let mut project = false;
        let mut checkout = None;
        for step in path.parent().ok_or_else(ambiguous)?.components().skip(1) {
            current.push(step.as_os_str());
            let fd = openat(
                dirs.last().expect("root descriptor"),
                step.as_os_str(),
                DIR_FLAGS,
                Mode::empty(),
            )?;
            let id = this(&fd)?.id;
            if current == expected_root {
                expected_mount = Some(id.mount);
                project = match at(&fd, c".git") {
                    Ok(marker) if marker.directory() && marker.id.mount == id.mount => true,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                    _ => return Err(ambiguous()),
                };
            } else if let Some(mount) = expected_mount {
                if mount != id.mount {
                    return Err(ambiguous());
                }
                if project {
                    match at(&fd, c".git") {
                        Ok(marker)
                            if FileType::from_raw_mode(marker.mode.into())
                                == FileType::RegularFile
                                && marker.links == 1
                                && marker.id.mount == mount
                                && checkout.is_none() =>
                        {
                            checkout = Some(current.clone());
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                        _ => return Err(ambiguous()),
                    }
                }
            }
            lineage.push(id);
            dirs.push(fd);
        }
        if expected_mount.is_none() || (project && checkout.is_none()) {
            return Err(ambiguous());
        }
        Ok(Self {
            dirs,
            lineage,
            checkout,
            name,
        })
    }

    fn parent(&self) -> &OwnedFd {
        self.dirs.last().expect("root descriptor")
    }

    fn verify(&self, path: &Path, root: &Path) -> io::Result<()> {
        let fresh = Self::open(path, root)?;
        if fresh.lineage != self.lineage || fresh.checkout != self.checkout {
            return Err(ambiguous());
        }
        Ok(())
    }

    fn git(&self, root: &Path, path: &Path, before_staging: bool) -> io::Result<Option<String>> {
        self.checkout
            .as_ref()
            .map(|checkout| {
                project_cleanup::build_basis(root, checkout, path, before_staging)
                    .ok_or_else(ambiguous)
            })
            .transpose()
    }
}

struct Node {
    stamp: Stamp,
    children: Vec<(CString, Node)>,
}

struct Tree {
    root: Node,
    hash: [u8; 32],
    identities: HashSet<(u64, u64)>,
    bytes: u64,
}

struct Walk {
    purpose: TreePurpose,
    remaining: usize,
    mount: u64,
    digest: Sha256,
    identities: HashSet<(u64, u64)>,
    bytes: u64,
}

impl Walk {
    fn add(&mut self, info: &Stamp, depth: usize) -> io::Result<()> {
        if depth > DEPTH_LIMIT
            || info.id.mount != self.mount
            || !self.identities.insert((info.id.device, info.id.inode))
        {
            return Err(ambiguous());
        }
        self.remaining = self.remaining.checked_sub(1).ok_or_else(ambiguous)?;
        self.bytes = self.bytes.saturating_add(info.blocks.saturating_mul(512));
        Ok(())
    }

    fn dir(
        &mut self,
        fd: &OwnedFd,
        stamp: Stamp,
        depth: usize,
        lock: &mut dyn FnMut(&OwnedFd, &CStr, &Stamp) -> io::Result<()>,
    ) -> io::Result<Node> {
        self.add(&stamp, depth)?;
        self.purpose.check_access(fd, &stamp)?;
        let mut names = Vec::new();
        for entry in Dir::read_from(fd)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            if names.len() == self.remaining || name.to_bytes().eq_ignore_ascii_case(b".git") {
                return Err(ambiguous());
            }
            names.push(name.to_owned());
        }
        names.sort_unstable();
        // A bare repository has no .git entry. Preserve it too, since it
        // may contain Git history that exists nowhere else.
        let contains = |name: &CStr| {
            names
                .binary_search_by(|entry| entry.as_c_str().cmp(name))
                .is_ok()
        };
        if contains(c"HEAD") && contains(c"objects") && (contains(c"refs") || contains(c"reftable"))
        {
            return Err(ambiguous());
        }
        self.digest.update((names.len() as u64).to_le_bytes());
        let mut children = Vec::with_capacity(names.len());
        for name in names {
            let child = at(fd, &name)?;
            self.digest
                .update((name.to_bytes().len() as u64).to_le_bytes());
            self.digest.update(name.to_bytes());
            child.hash(&mut self.digest);
            let kind = FileType::from_raw_mode(child.mode.into());
            let cargo_lock = is_lock(&name);
            let node = match kind {
                FileType::Directory if !cargo_lock => {
                    if child.id.mount != self.mount {
                        return Err(ambiguous());
                    }
                    let sub = self.purpose.open_directory(fd, &name, &child)?;
                    self.dir(&sub, child, depth + 1, lock)?
                }
                FileType::RegularFile if child.links == 1 => {
                    self.add(&child, depth + 1)?;
                    if cargo_lock {
                        lock(fd, &name, &child)?;
                    }
                    Node {
                        stamp: child,
                        children: Vec::new(),
                    }
                }
                _ => return Err(ambiguous()), // links, special files and shared inodes
            };
            if at(fd, &name)? != node.stamp {
                return Err(ambiguous());
            }
            children.push((name, node));
        }
        if this(fd)? != stamp {
            return Err(ambiguous());
        }
        Ok(Node { stamp, children })
    }
}

fn is_lock(name: &CStr) -> bool {
    matches!(
        name.to_bytes(),
        b".cargo-lock" | b".cargo-build-lock" | b".cargo-artifact-lock"
    )
}

fn tree(
    top: &OwnedFd,
    mount: u64,
    purpose: TreePurpose,
    lock: &mut dyn FnMut(&OwnedFd, &CStr, &Stamp) -> io::Result<()>,
) -> io::Result<Tree> {
    let mut walk = Walk {
        purpose,
        remaining: ENTRY_LIMIT,
        mount,
        digest: Sha256::new(),
        identities: HashSet::new(),
        bytes: 0,
    };
    let root = walk.dir(top, this(top)?, 0, lock)?;
    Ok(Tree {
        root,
        hash: walk.digest.finalize().into(),
        identities: walk.identities,
        bytes: walk.bytes,
    })
}

fn take_lock(parent: &OwnedFd, name: &CStr, stamp: &Stamp) -> io::Result<OwnedFd> {
    // Pin and identify the file without opening a racing FIFO or device.
    // Follow only the kernel link to this exact, still-owned descriptor.
    let pinned = openat(
        parent,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if this(&pinned)? != *stamp {
        return Err(ambiguous());
    }
    let fd = openat(
        CWD,
        format!("/proc/self/fd/{}", pinned.as_raw_fd()),
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if this(&fd)? != *stamp {
        return Err(ambiguous());
    }
    flock(&fd, FlockOperation::NonBlockingLockExclusive)?;
    Ok(fd)
}

fn clear(path: &Path, known: &[i32], tree: &Tree) -> Result<(), String> {
    match fs_safety::mounts_clear(path) {
        Some(true) => (),
        Some(false) => return Err("A filesystem is mounted at or inside this folder.".into()),
        None => {
            return Err("Ophio could not check for filesystems mounted inside this folder.".into());
        }
    }
    fs_safety::processes_clear_except_with_identities(path, known, &tree.identities)
        .map_err(|block| block.to_string())
}

pub(super) fn capture(path: &Path, expected_root: &Path) -> Result<Snapshot, String> {
    let unsafe_tree = |_| UNSAFE.to_owned();
    let unsafe_walk = |err| tree_reason(err, UNSAFE);
    let anchor = Anchor::open(path, expected_root).map_err(unsafe_tree)?;
    let git = anchor.git(expected_root, path, true).map_err(unsafe_tree)?;
    let purpose = TreePurpose::removal();
    let mut locks = Vec::new();
    let named = at(anchor.parent(), &anchor.name).map_err(unsafe_tree)?;
    let top = purpose
        .open_directory(anchor.parent(), &anchor.name, &named)
        .map_err(unsafe_walk)?;
    let parent_mount = this(anchor.parent()).map_err(unsafe_tree)?.id.mount;
    let observed = tree(&top, parent_mount, purpose, &mut |parent, name, stamp| {
        locks.push(take_lock(parent, name, stamp)?);
        Ok(())
    })
    .map_err(unsafe_walk)?;
    let fds: Vec<_> = locks.iter().chain([&top]).map(AsRawFd::as_raw_fd).collect();
    clear(path, &fds, &observed)?;
    if anchor.git(expected_root, path, true).map_err(unsafe_tree)? != git
        || at(anchor.parent(), &anchor.name).map_err(unsafe_tree)? != observed.root.stamp
    {
        return Err(UNSAFE.into());
    }
    anchor.verify(path, expected_root).map_err(unsafe_tree)?;
    let again = tree(&top, parent_mount, purpose, &mut |_, _, _| Ok(())).map_err(unsafe_walk)?;
    if again.hash != observed.hash || again.root.stamp != observed.root.stamp {
        return Err(UNSAFE.into());
    }
    Ok(Snapshot {
        lineage: anchor.lineage,
        top: observed.root.stamp,
        descendants: observed.hash,
        git,
    })
}

/// Saved before the approved tree can be moved. Keep all three names and the
/// private directory's identity together; a matching filename is not enough.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RecoveryStage {
    pub(super) original: PathBuf,
    pub(super) item: PathBuf,
    pub(super) root: PathBuf,
    stage_id: Identity,
    stage_uid: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecoveryOutcome {
    Restored,
    NotMoved,
    /// The exact location to check. An ambiguous case need not prove that the
    /// name still exists, or that the files there are the approved tree.
    Located(PathBuf),
    /// Erasure had started and both recorded locations are now absent.
    Gone,
}

const STAGE_PREFIX: &str = ".ophio-cleanup-";

struct Stage {
    parent_level: usize,
    name: CString,
    fd: OwnedFd,
    record: RecoveryStage,
}

fn stage_parent<'a>(path: &'a Path, root: &'a Path, anchor: &Anchor) -> io::Result<&'a Path> {
    let original_parent = path.parent().ok_or_else(ambiguous)?;
    if anchor.checkout.is_some() {
        Ok(original_parent)
    } else if original_parent == root.join("scratch") {
        // Keep recovery outside scratch, where older background collectors
        // could mistake the staging directory for an abandoned task.
        Ok(root)
    } else {
        Err(ambiguous())
    }
}

fn optional_stamp(parent: &OwnedFd, name: &CStr) -> io::Result<Option<Stamp>> {
    match at(parent, name) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn recorded_container(record: &RecoveryStage) -> io::Result<(&Path, &str)> {
    let container = record.item.parent().ok_or_else(ambiguous)?;
    let basename = container
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(ambiguous)?;
    let token = basename.strip_prefix(STAGE_PREFIX).ok_or_else(ambiguous)?;
    if !uuid::Uuid::parse_str(token).is_ok_and(|id| id.hyphenated().to_string() == token)
        || container.join("item").as_os_str() != record.item.as_os_str()
    {
        return Err(ambiguous());
    }
    Ok((container, basename))
}

impl Stage {
    fn make(path: &Path, root: &Path, anchor: &Anchor) -> io::Result<Self> {
        let name = format!("{STAGE_PREFIX}{}", uuid::Uuid::new_v4());
        let stage_root = stage_parent(path, root, anchor)?;
        let item = stage_root.join(&name).join("item");
        let parent_level = stage_root.components().count() - 1;
        let parent = &anchor.dirs[parent_level];
        let mount = this(anchor.parent())?.id.mount;
        if this(parent)?.id.mount != mount {
            return Err(ambiguous());
        }
        let name = CString::new(name)?;
        mkdirat(parent, &name, Mode::from_raw_mode(0o700))?;
        let fd = openat(parent, &name, DIR_FLAGS, Mode::empty())?;
        let stamp = this(&fd)?;
        let stage = Self {
            parent_level,
            name,
            fd,
            record: RecoveryStage {
                original: path.to_owned(),
                item,
                root: root.to_owned(),
                stage_id: stamp.id,
                stage_uid: stamp.uid,
            },
        };
        if stage.record.stage_id.mount != mount || !stage.private(anchor)? || !empty(&stage.fd)? {
            return Err(ambiguous());
        }
        // The record may survive a reboot, so make the empty private
        // directory durable before giving its identity to the caller.
        if let Err(err) = stage.sync_rename(anchor) {
            let _ = stage.clear_empty(anchor);
            return Err(err);
        }
        Ok(stage)
    }

    fn reopen(record: &RecoveryStage, anchor: &Anchor) -> io::Result<Option<Self>> {
        let stage_root = stage_parent(&record.original, &record.root, anchor)?;
        let (container, basename) = recorded_container(record)?;
        if container.parent() != Some(stage_root)
            || record.stage_id.mount != this(anchor.parent())?.id.mount
        {
            return Err(ambiguous());
        }
        let name = CString::new(basename)?;
        let parent_level = stage_root.components().count() - 1;
        let parent = &anchor.dirs[parent_level];
        let Some(named) = optional_stamp(parent, &name)? else {
            return Ok(None);
        };
        if !Self::matches(record, &named) {
            return Err(ambiguous());
        }
        let stage = Self {
            parent_level,
            fd: openat(parent, &name, DIR_FLAGS, Mode::empty())?,
            name,
            record: record.clone(),
        };
        if !stage.private(anchor)? {
            return Err(ambiguous());
        }
        Ok(Some(stage))
    }

    fn matches(record: &RecoveryStage, stamp: &Stamp) -> bool {
        stamp.directory()
            && stamp.id == record.stage_id
            && stamp.uid == record.stage_uid
            && stamp.mode & 0o777 == 0o700
    }

    fn private(&self, anchor: &Anchor) -> io::Result<bool> {
        let stamp = this(&self.fd)?;
        let named = at(&anchor.dirs[self.parent_level], &self.name)?;
        Ok(Self::matches(&self.record, &stamp) && stamp == named)
    }

    fn sync_rename(&self, anchor: &Anchor) -> io::Result<()> {
        fsync(&self.fd)?;
        fsync(&anchor.dirs[self.parent_level])?;
        // Scratch staging uses two different parent directories.
        if self.parent_level != anchor.dirs.len() - 1 {
            fsync(anchor.parent())?;
        }
        Ok(())
    }

    fn clear_empty(&self, anchor: &Anchor) -> io::Result<()> {
        if !self.private(anchor)? || !empty(&self.fd)? {
            return Err(ambiguous());
        }
        let parent = &anchor.dirs[self.parent_level];
        unlinkat(parent, &self.name, AtFlags::REMOVEDIR)?;
        fsync(parent)?;
        Ok(())
    }

    fn only_item(&self) -> io::Result<bool> {
        let mut found = false;
        for entry in Dir::read_from(&self.fd)? {
            match entry?.file_name().to_bytes() {
                b"." | b".." => (),
                b"item" => found = true,
                _ => return Ok(false),
            }
        }
        Ok(found)
    }

    fn location(&self) -> PathBuf {
        match self.only_item() {
            Ok(false) => self.record.item.parent().expect("stage parent").to_owned(),
            _ => self.record.item.clone(),
        }
    }
}

fn open_absolute_directory(path: &Path) -> io::Result<OwnedFd> {
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir)
        || path.components().collect::<PathBuf>().as_os_str() != path.as_os_str()
    {
        return Err(ambiguous());
    }
    let mut dir = openat(CWD, "/", DIR_FLAGS, Mode::empty())?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(ambiguous());
        };
        dir = openat(&dir, name, DIR_FLAGS, Mode::empty())?;
    }
    Ok(dir)
}

fn generated_stage_name(name: &CStr) -> bool {
    name.to_str()
        .ok()
        .and_then(|name| name.strip_prefix(STAGE_PREFIX))
        .is_some_and(|token| {
            uuid::Uuid::parse_str(token).is_ok_and(|id| {
                id.get_version_num() == 4
                    && id.get_variant() == uuid::Variant::RFC4122
                    && id.hyphenated().to_string() == token
            })
        })
}

/// Only call for the app data directory, or beside a build directory from
/// this scan's verified linked checkouts. Never recurse or follow symlinks.
pub(super) fn sweep_empty_stages(
    root: &Path,
    build: Option<&Path>,
    protected: impl Fn(&Path) -> bool,
) -> io::Result<()> {
    let (parent_path, parent_fd) = if let Some(build) = build {
        let anchor = Anchor::open(build, root)?;
        if anchor.checkout.is_none() {
            return Err(ambiguous());
        }
        let path = stage_parent(build, root, &anchor)?;
        let fd = anchor.dirs.into_iter().last().ok_or_else(ambiguous)?;
        (path, fd)
    } else {
        if root == Path::new("/") {
            return Err(ambiguous());
        }
        (root, open_absolute_directory(root)?)
    };
    let parent = this(&parent_fd)?;
    for entry in Dir::read_from(&parent_fd)? {
        let entry = entry?;
        let name = entry.file_name();
        if !generated_stage_name(name)
            || protected(&parent_path.join(std::ffi::OsStr::from_bytes(name.to_bytes())))
        {
            continue;
        }
        let Ok(named) = at(&parent_fd, name) else {
            continue;
        };
        if !named.directory()
            || named.uid != geteuid().as_raw()
            || named.mode & 0o7777 != 0o700
            || named.id.mount != parent.id.mount
        {
            continue;
        }
        let Ok(fd) = openat(&parent_fd, name, DIR_FLAGS, Mode::empty()) else {
            continue;
        };
        if this(&fd).ok().as_ref() != Some(&named)
            || !empty(&fd).unwrap_or(false)
            || open_absolute_directory(parent_path)
                .and_then(|fd| this(&fd))
                .ok()
                .is_none_or(|fresh| fresh.id != parent.id)
            || at(&parent_fd, name).ok().as_ref() != Some(&named)
        {
            continue;
        }
        // The kernel refuses nonempty directories even if a file appeared
        // after our check. It never follows or removes a symlink here.
        if unlinkat(&parent_fd, name, AtFlags::REMOVEDIR).is_ok() {
            let _ = fsync(&parent_fd);
        }
    }
    Ok(())
}

/// Prove that the exact directory entry is absent. An inaccessible parent,
/// a broken symlink anywhere in the path, or a changed mount is not proof.
pub(super) fn stage_is_missing(record: &RecoveryStage) -> bool {
    let probe = || -> io::Result<bool> {
        let anchor = Anchor::open(&record.original, &record.root)?;
        let parent_path = stage_parent(&record.original, &record.root, &anchor)?;
        let (container, name) = recorded_container(record)?;
        if container.parent() != Some(parent_path) {
            return Ok(false);
        }
        let parent = &anchor.dirs[parent_path.components().count() - 1];
        Ok(this(parent)?.id.mount == record.stage_id.mount
            && optional_stamp(parent, &CString::new(name)?)?.is_none())
    };
    probe().unwrap_or(false)
}

/// Read-only indication that the recorded private directory holds something.
/// This does not identify whatever is inside as the approved tree.
pub(super) fn staged_leftover(record: &RecoveryStage) -> Option<PathBuf> {
    let (container, _) = recorded_container(record).ok()?;
    if !container.is_absolute() {
        return None;
    }
    let fd = openat(CWD, container, DIR_FLAGS, Mode::empty()).ok()?;
    let stamp = this(&fd).ok()?;
    if !Stage::matches(record, &stamp) {
        return None;
    }
    let location = if optional_stamp(&fd, c"item").ok()?.is_some() {
        record.item.clone()
    } else if !empty(&fd).ok()? {
        container.to_owned()
    } else {
        return None;
    };
    // Confirm that the name still points to the same private container.
    let named =
        Stamp::from_stat(statx(CWD, container, AtFlags::SYMLINK_NOFOLLOW, FIELDS).ok()?).ok()?;
    (stamp == named).then_some(location)
}

fn empty(fd: &OwnedFd) -> io::Result<bool> {
    for entry in Dir::read_from(fd)? {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Ok(false);
        }
    }
    Ok(true)
}

fn erase(
    parent: &OwnedFd,
    name: &CStr,
    node: &Node,
    attempted_unlink: &mut bool,
) -> io::Result<()> {
    if at(parent, name)? != node.stamp {
        return Err(ambiguous());
    }
    let flags = if node.stamp.directory() {
        let dir = openat(parent, name, DIR_FLAGS, Mode::empty())?;
        if this(&dir)? != node.stamp {
            return Err(ambiguous());
        }
        for (name, child) in &node.children {
            erase(&dir, name, child, attempted_unlink)?;
        }
        if at(parent, name)?.id != node.stamp.id || !empty(&dir)? {
            return Err(ambiguous());
        }
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    // Once an unlink is attempted, leave the staged location for inspection
    // on failure. Even an error need not prove that nothing was removed.
    *attempted_unlink = true;
    unlinkat(parent, name, flags)?;
    Ok(())
}

fn approved_tree(
    top: &OwnedFd,
    named: &Stamp,
    approved: &Snapshot,
    mount: u64,
    purpose: TreePurpose,
) -> io::Result<Tree> {
    // A rename changes the directory's ctime. Restoring may also be a rename
    // back from staging. Nothing below that directory should have changed.
    let mut stamp = named.clone();
    stamp.ctime = approved.top.ctime;
    if stamp != approved.top || this(top)? != *named {
        return Err(ambiguous());
    }
    let observed = tree(top, mount, purpose, &mut |_, _, _| Ok(()))?;
    if observed.hash != approved.descendants || observed.root.stamp != *named {
        return Err(ambiguous());
    }
    Ok(observed)
}

fn restore(stage: &Stage, anchor: &Anchor, approved: &Snapshot) -> io::Result<RecoveryOutcome> {
    let named = at(&stage.fd, c"item")?;
    let top = openat(&stage.fd, c"item", DIR_FLAGS, Mode::empty())?;
    approved_tree(
        &top,
        &named,
        approved,
        this(anchor.parent())?.id.mount,
        TreePurpose::VerifyIntegrity,
    )?;
    restore_named(stage, anchor, &named)
}

// Only the running removal has the original top directory pinned and knows
// that it has not attempted an unlink. Restart recovery must prove integrity
// with a fresh full tree comparison before it can use restore_named.
fn restore_before_unlink(
    stage: &Stage,
    anchor: &Anchor,
    top: &OwnedFd,
    approved: &Snapshot,
) -> io::Result<RecoveryOutcome> {
    let named = at(&stage.fd, c"item")?;
    if !named.directory() || named.id != approved.top.id || this(top)? != named {
        return Err(ambiguous());
    }
    restore_named(stage, anchor, &named)
}

fn restore_named(stage: &Stage, anchor: &Anchor, named: &Stamp) -> io::Result<RecoveryOutcome> {
    let record = &stage.record;
    if fs_safety::mounts_clear(&record.item) != Some(true)
        || fs_safety::mounts_clear(&record.original) != Some(true)
    {
        return Err(ambiguous());
    }
    anchor.verify(&record.original, &record.root)?;
    if !stage.private(anchor)?
        || !stage.only_item()?
        || at(&stage.fd, c"item")? != *named
        || optional_stamp(anchor.parent(), &anchor.name)?.is_some()
    {
        return Err(ambiguous());
    }
    // This is never a deletion retry. The original name is either vacant or
    // left exactly as found, even if it appeared during the final checks.
    renameat_with(
        &stage.fd,
        c"item",
        anchor.parent(),
        &anchor.name,
        RenameFlags::NOREPLACE,
    )?;
    if stage.sync_rename(anchor).is_err() {
        return Ok(RecoveryOutcome::Located(record.original.clone()));
    }
    let _ = stage.clear_empty(anchor);
    Ok(RecoveryOutcome::Restored)
}

pub(super) fn recover_stage(
    stage: &RecoveryStage,
    approved: &Snapshot,
    erase_started: bool,
) -> RecoveryOutcome {
    let check = || -> io::Result<RecoveryOutcome> {
        let anchor = Anchor::open(&stage.original, &stage.root)?;
        if anchor.lineage != approved.lineage || anchor.checkout.is_some() != approved.git.is_some()
        {
            return Err(ambiguous());
        }
        let stage_dir = Stage::reopen(stage, &anchor)?;
        let original = optional_stamp(anchor.parent(), &anchor.name)?;
        if let Some(dir) = &stage_dir {
            if !dir.private(&anchor)? {
                return Err(ambiguous());
            }
            if optional_stamp(&dir.fd, c"item")?.is_some() {
                // The marker says removal may have begun. A fresh check of
                // every entry can still prove that the tree is intact.
                if original.is_none()
                    && let Ok(outcome) = restore(dir, &anchor, approved)
                {
                    return Ok(outcome);
                }
                return Ok(RecoveryOutcome::Located(dir.location()));
            }
            if !empty(&dir.fd)? {
                return Ok(RecoveryOutcome::Located(dir.location()));
            }
        }
        anchor.verify(&stage.original, &stage.root)?;
        if let Some(stamp) = optional_stamp(anchor.parent(), &anchor.name)? {
            // With no staged item and a matching original tree, there is
            // nothing to restore. This also handles a second crash during
            // recovery after the tree was put back.
            let intact = (|| -> io::Result<()> {
                let top = openat(anchor.parent(), &anchor.name, DIR_FLAGS, Mode::empty())?;
                approved_tree(
                    &top,
                    &stamp,
                    approved,
                    this(anchor.parent())?.id.mount,
                    TreePurpose::VerifyIntegrity,
                )?;
                anchor.verify(&stage.original, &stage.root)?;
                if at(anchor.parent(), &anchor.name)? != stamp {
                    return Err(ambiguous());
                }
                Ok(())
            })();
            if intact.is_err() {
                return Ok(RecoveryOutcome::Located(stage.original.clone()));
            }
            if let Some(dir) = stage_dir
                && dir.clear_empty(&anchor).is_err()
            {
                return Ok(RecoveryOutcome::Located(dir.location()));
            }
            Ok(RecoveryOutcome::NotMoved)
        } else if erase_started {
            if let Some(dir) = stage_dir
                && dir.clear_empty(&anchor).is_err()
            {
                return Ok(RecoveryOutcome::Located(dir.location()));
            }
            Ok(RecoveryOutcome::Gone)
        } else {
            Err(ambiguous())
        }
    };
    check().unwrap_or_else(|_| RecoveryOutcome::Located(stage.item.clone()))
}

pub(super) fn remove_with_hooks(
    path: &Path,
    root: &Path,
    approved: &Snapshot,
    before_stage: impl FnOnce(&RecoveryStage) -> Result<(), String>,
    before_erase: impl FnOnce() -> Result<(), String>,
) -> Result<u64, String> {
    remove_inner(path, root, approved, before_stage, before_erase, || ())
}

fn remove_inner(
    path: &Path,
    root: &Path,
    approved: &Snapshot,
    before_stage: impl FnOnce(&RecoveryStage) -> Result<(), String>,
    before_erase: impl FnOnce() -> Result<(), String>,
    after_stage: impl FnOnce(),
) -> Result<u64, String> {
    let failed = |_| CHANGED.to_owned();
    let failed_walk = |err| tree_reason(err, CHANGED);
    let anchor = Anchor::open(path, root).map_err(failed)?;
    if anchor.lineage != approved.lineage
        || anchor.git(root, path, true).map_err(failed)? != approved.git
    {
        return Err(CHANGED.into());
    }
    let purpose = TreePurpose::removal();
    let named = at(anchor.parent(), &anchor.name).map_err(failed)?;
    let top = purpose
        .open_directory(anchor.parent(), &anchor.name, &named)
        .map_err(failed_walk)?;
    let mount = this(anchor.parent()).map_err(failed)?.id.mount;
    let mut locks = Vec::new();
    let before = tree(&top, mount, purpose, &mut |parent, name, stamp| {
        locks.push(take_lock(parent, name, stamp)?);
        Ok(())
    })
    .map_err(failed_walk)?;
    let mut fds: Vec<_> = locks.iter().chain([&top]).map(AsRawFd::as_raw_fd).collect();
    if before.root.stamp != approved.top || before.hash != approved.descendants {
        return Err(CHANGED.into());
    }
    clear(path, &fds, &before)?;
    let stage = Stage::make(path, root, &anchor).map_err(|_| UNSAFE)?;
    let cutover = || -> Result<(), String> {
        anchor.verify(path, root).map_err(failed)?;
        if anchor.git(root, path, true).map_err(failed)? != approved.git
            || at(anchor.parent(), &anchor.name).map_err(failed)? != approved.top
            || !stage.private(&anchor).map_err(failed)?
        {
            return Err(CHANGED.into());
        }
        // The caller durably records this exact private directory and may
        // still refuse staging, for example if the request ended meanwhile.
        before_stage(&stage.record)?;
        // The callback can wait on durable storage. Recheck all directories
        // before moving, since a deep permission change does not alter the top.
        let current = tree(&top, mount, purpose, &mut |_, _, _| Ok(())).map_err(failed_walk)?;
        anchor.verify(path, root).map_err(failed)?;
        if current.root.stamp != approved.top
            || current.hash != approved.descendants
            || at(anchor.parent(), &anchor.name).map_err(failed)? != approved.top
            || !stage.private(&anchor).map_err(failed)?
            || !empty(&stage.fd).map_err(failed)?
        {
            return Err(CHANGED.into());
        }
        renameat_with(
            anchor.parent(),
            &anchor.name,
            &stage.fd,
            c"item",
            RenameFlags::NOREPLACE,
        )
        .map_err(|_| CHANGED)?;
        Ok(())
    };
    if let Err(reason) = cutover() {
        let _ = stage.clear_empty(&anchor);
        return Err(reason);
    }
    fds.push(stage.fd.as_raw_fd());
    let mut attempted_unlink = false;
    let finish = || -> Result<u64, String> {
        stage
            .sync_rename(&anchor)
            .map_err(|_| "Ophio could not save the move to the recovery folder.".to_owned())?;
        after_stage();
        let staged_stamp = at(&stage.fd, c"item").map_err(failed)?;
        let after =
            approved_tree(&top, &staged_stamp, approved, mount, purpose).map_err(failed_walk)?;
        anchor.verify(path, root).map_err(failed)?;
        if anchor.git(root, path, false).map_err(failed)? != approved.git
            || optional_stamp(anchor.parent(), &anchor.name)
                .map_err(failed)?
                .is_some()
            || !stage.private(&anchor).map_err(failed)?
            || !stage.only_item().map_err(failed)?
        {
            return Err(CHANGED.into());
        }
        clear(path, &fds, &after)?;
        clear(&stage.record.item, &fds, &after)?;
        if !stage.private(&anchor).map_err(failed)?
            || at(&stage.fd, c"item").map_err(failed)? != after.root.stamp
        {
            return Err(CHANGED.into());
        }
        // If the durable erase marker cannot be saved, not even the first
        // file may be unlinked. Most failures here can restore the whole tree.
        before_erase()?;
        // A callback can wait on durable storage. Check the container name
        // again before the descriptor-relative erase checks each member.
        if !stage.private(&anchor).map_err(failed)? {
            return Err(CHANGED.into());
        }
        erase(&stage.fd, c"item", &after.root, &mut attempted_unlink)
            .map_err(|_| "Ophio could not finish removing this folder.".to_owned())?;
        fsync(&stage.fd).map_err(|_| "Ophio could not confirm the removal was saved.")?;
        Ok(after.bytes.min(protocol::MAX_SAFE_INTEGER))
    };
    match finish() {
        Ok(bytes) => {
            let _ = stage.clear_empty(&anchor);
            Ok(bytes)
        }
        Err(reason) => {
            let reason = if reason == CHANGED {
                // The original error says the folder was left alone, which
                // is not true once the approved name has been moved.
                "This folder changed or is now in use. Ophio stopped the removal."
            } else {
                &reason
            };
            let location = if !attempted_unlink {
                match restore_before_unlink(&stage, &anchor, &top, approved) {
                    Ok(RecoveryOutcome::Restored) => {
                        return Err(format!(
                            "{reason} Ophio put the folder back where it was, but cannot confirm its contents are unchanged."
                        ));
                    }
                    Ok(RecoveryOutcome::Located(location)) => location,
                    _ => stage.location(),
                }
            } else {
                stage.location()
            };
            Err(format!(
                "{reason} Check {} for remaining files.",
                location.display()
            ))
        }
    }
}

#[cfg(test)]
fn remove(path: &Path, root: &Path, approved: &Snapshot) -> Result<u64, String> {
    remove_with_hooks(path, root, approved, |_| Ok(()), || Ok(()))
}

#[cfg(test)]
fn remove_checked(
    path: &Path,
    root: &Path,
    approved: &Snapshot,
    after_stage: impl FnOnce(),
) -> Result<u64, String> {
    remove_inner(path, root, approved, |_| Ok(()), || Ok(()), after_stage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        process::Command,
    };

    fn fixture(f: impl FnOnce(&Path, &Path)) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("scratch/sample");
        fs::create_dir_all(path.join("deep/nested")).unwrap();
        fs::write(path.join("deep/nested/data"), b"original").unwrap();
        crate::health_facts::fs_safety::with_test_process_scope(None, || f(&root, &path));
    }

    #[test]
    fn removes_the_approved_tree_and_no_neighbor() {
        fixture(|root, path| {
            let other = path.with_file_name("neighbor");
            fs::write(&other, b"keep me").unwrap();
            let snapshot = capture(path, root).unwrap();
            assert!(remove(path, root, &snapshot).is_ok());
            assert!(!path.exists());
            assert_eq!(fs::read(&other).unwrap(), b"keep me");
            assert_eq!(fs::read_dir(other.parent().unwrap()).unwrap().count(), 1);
        });
    }

    #[test]
    fn rejects_deep_changes_and_inode_replacement() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let new_file = path.join("deep/nested/new-file");
            fs::write(&new_file, b"new").unwrap();
            assert_eq!(remove(path, root, &approved), Err(CHANGED.into()));
            assert!(new_file.is_file());
            let approved = capture(path, root).unwrap();
            let old = path.with_file_name("old");
            fs::rename(path, &old).unwrap();
            fs::create_dir(path).unwrap();
            assert_eq!(remove(path, root, &approved), Err(CHANGED.into()));
            assert!(path.is_dir() && old.join("deep/nested/new-file").is_file());
        });
    }

    #[test]
    fn capture_refuses_directories_without_owner_read_write_and_search() {
        fixture(|root, path| {
            for dir in [path.to_owned(), path.join("deep/nested")] {
                let original = fs::metadata(&dir).unwrap().permissions();
                for mode in [0o500, 0o600, 0o300] {
                    fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
                    let result = capture(path, root);
                    fs::set_permissions(&dir, original.clone()).unwrap();
                    assert_eq!(result, Err(DirectoryProblem::Access.to_string()));
                }
            }
            assert!(path.join("deep/nested/data").is_file());
        });
    }

    #[test]
    fn capture_refuses_a_directory_owned_by_another_account() {
        fixture(|root, path| {
            let dir = path.join("deep/nested");
            let uid = geteuid();
            let fd = openat(CWD, &dir, DIR_FLAGS, Mode::empty()).unwrap();
            let mut stamp = this(&fd).unwrap();
            stamp.uid = if uid.is_root() { 1 } else { 0 };
            let err = TreePurpose::removal().check_mode(&stamp).unwrap_err();
            assert_eq!(
                tree_reason(err, UNSAFE),
                DirectoryProblem::Owner.to_string()
            );
            // Ordinary test users cannot chown even their own throwaway
            // fixtures. Also exercise the whole traversal when allowed.
            if uid.is_root() {
                match rustix::fs::fchown(&fd, Some(rustix::process::Uid::from_raw(stamp.uid)), None)
                {
                    Ok(()) => {
                        let result = capture(path, root);
                        rustix::fs::fchown(&fd, Some(uid), None).unwrap();
                        assert_eq!(result, Err(DirectoryProblem::Owner.to_string()));
                    }
                    Err(Errno::PERM) => (), // Root without CAP_CHOWN.
                    Err(err) => panic!("could not change test directory owner: {err}"),
                }
            }
            assert!(path.join("deep/nested/data").is_file());
        });
    }

    #[test]
    fn permission_change_during_stage_recording_is_refused_before_the_move() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let dir = path.join("deep/nested");
            let original = fs::metadata(&dir).unwrap().permissions();
            let result = remove_with_hooks(
                path,
                root,
                &approved,
                |_| {
                    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
                    Ok(())
                },
                || panic!("erase callback must not run"),
            );
            fs::set_permissions(&dir, original).unwrap();
            assert_eq!(result, Err(DirectoryProblem::Access.to_string()));
            assert!(path.join("deep/nested/data").is_file());
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        });
    }

    #[test]
    fn rejects_symlinks_and_replaced_ancestors() {
        fixture(|root, path| {
            let target = root.join("important");
            fs::write(&target, b"keep me").unwrap();
            let link = path.join("deep/nested/link");
            symlink(&target, &link).unwrap();
            assert!(capture(path, root).is_err());
            fs::remove_file(&link).unwrap();
            let bare = path.join("deep/bare");
            fs::create_dir(&bare).unwrap();
            git(&bare, &["init", "--bare"]);
            assert!(capture(path, root).is_err());
            fs::remove_dir_all(bare).unwrap();
            let approved = capture(path, root).unwrap();
            let parent = path.parent().unwrap();
            let old = parent.with_file_name("renamed");
            fs::rename(parent, &old).unwrap();
            symlink(&old, parent).unwrap();
            assert!(remove(path, root, &approved).is_err());
            assert_eq!(fs::read(target).unwrap(), b"keep me");
            assert!(path.join("deep/nested/data").is_file());
        });
    }

    #[test]
    fn a_new_mount_id_blocks_a_descendant_even_on_the_same_device() {
        fixture(|_, path| {
            let top = openat(CWD, path, DIR_FLAGS, Mode::empty()).unwrap();
            let stamp = this(&top).unwrap();
            let mut descendant = at(&top, c"deep").unwrap();
            assert_eq!(descendant.id.device, stamp.id.device);
            assert_eq!(descendant.id.mount, stamp.id.mount);
            let mut walk = Walk {
                purpose: TreePurpose::VerifyIntegrity,
                remaining: ENTRY_LIMIT,
                mount: stamp.id.mount,
                digest: Sha256::new(),
                identities: HashSet::new(),
                bytes: 0,
            };
            walk.add(&stamp, 0).unwrap();
            descendant.id.mount ^= 1; // A bind mount can share the same device.
            assert!(walk.add(&descendant, 1).is_err());
            assert!(path.join("deep/nested/data").is_file());
        });
    }

    #[test]
    fn refuses_open_files_and_locks_that_are_taken_after_approval() {
        fixture(|root, path| {
            let lock_path = path.join("deep/nested/.cargo-lock");
            fs::write(&lock_path, b"").unwrap();
            let snapshot = capture(path, root).unwrap();
            let lock = fs::File::open(&lock_path).unwrap();
            lock.lock().unwrap();
            assert!(remove(path, root, &snapshot).is_err());
            drop(lock);
            let file = fs::File::open(path.join("deep/nested/data")).unwrap();
            let reason = remove(path, root, &snapshot).unwrap_err();
            assert!(reason.contains("running process"), "{reason}");
            drop(file);
            let outcome = remove_checked(path, root, &snapshot, || {
                let stage = recovery_dir(root);
                let lock = fs::File::open(stage.join("item/deep/nested/.cargo-lock")).unwrap();
                assert!(
                    lock.try_lock().is_err(),
                    "the removal dropped the lock before cutover"
                );
            });
            assert!(outcome.is_ok(), "{outcome:?}");
        });
    }

    #[test]
    fn a_post_cutover_change_keeps_every_file() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let outcome = remove_checked(path, root, &approved, || {
                let stage = recovery_dir(root);
                fs::write(
                    stage.join("item/deep/nested/new"),
                    b"arrived during cutover",
                )
                .unwrap();
                fs::create_dir(path).unwrap(); // rollback must not overwrite it
                fs::write(path.join("replacement"), b"keep me").unwrap();
            });
            assert!(outcome.unwrap_err().contains("remaining files"));
            assert_eq!(fs::read(path.join("replacement")).unwrap(), b"keep me");
            let staged = recovery_dir(root);
            for file in ["data", "new"] {
                assert!(staged.join("item/deep/nested").join(file).is_file());
            }
        });
    }

    #[test]
    fn a_post_cutover_change_is_put_back_if_the_original_is_vacant() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let outcome = remove_checked(path, root, &approved, || {
                let stage = recovery_dir(root);
                fs::write(stage.join("item/deep/nested/new"), b"new data").unwrap();
            });
            let reason = outcome.unwrap_err();
            assert!(reason.contains("put the folder back"), "{reason}");
            assert!(reason.contains("cannot confirm"), "{reason}");
            assert_eq!(
                fs::read(path.join("deep/nested/data")).unwrap(),
                b"original"
            );
            assert_eq!(fs::read(path.join("deep/nested/new")).unwrap(), b"new data");
            assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        });
    }

    #[test]
    fn live_rollback_never_moves_a_replaced_item_or_container() {
        for replace_container in [false, true] {
            fixture(|root, path| {
                let approved = capture(path, root).unwrap();
                let outcome = remove_checked(path, root, &approved, || {
                    let stage = recovery_dir(root);
                    let replace = if replace_container {
                        stage
                    } else {
                        stage.join("item")
                    };
                    fs::rename(&replace, root.join("retained")).unwrap();
                    fs::create_dir(&replace).unwrap();
                    fs::set_permissions(&replace, fs::Permissions::from_mode(0o700)).unwrap();
                    fs::write(replace.join("replacement"), b"another folder").unwrap();
                });
                assert!(outcome.unwrap_err().contains("remaining files"));
                assert!(!path.exists());
                let retained = if replace_container {
                    root.join("retained/item")
                } else {
                    root.join("retained")
                };
                assert_eq!(
                    fs::read(retained.join("deep/nested/data")).unwrap(),
                    b"original"
                );
            });
        }
    }

    #[test]
    fn live_rollback_stops_after_the_first_unlink_attempt() {
        for partial in [false, true] {
            fixture(|root, path| {
                if partial {
                    fs::write(path.join("aaa"), b"first in removal order").unwrap();
                }
                let approved = capture(path, root).unwrap();
                let result = remove_with_hooks(
                    path,
                    root,
                    &approved,
                    |_| Ok(()),
                    || {
                        let stage = recovery_dir(root);
                        // A leaf content change leaves the directory stamps
                        // unchanged so the first sibling can be removed.
                        fs::write(stage.join("item/deep/nested/data"), b"modified").unwrap();
                        Ok(())
                    },
                );
                let reason = result.unwrap_err();
                if partial {
                    assert!(reason.contains("remaining files"), "{reason}");
                    assert!(!path.exists());
                    let staged = recovery_dir(root).join("item");
                    assert!(!staged.join("aaa").exists());
                    assert_eq!(
                        fs::read(staged.join("deep/nested/data")).unwrap(),
                        b"modified"
                    );
                } else {
                    assert!(reason.contains("put the folder back"), "{reason}");
                    assert_eq!(
                        fs::read(path.join("deep/nested/data")).unwrap(),
                        b"modified"
                    );
                    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
                }
            });
        }
    }

    // The callback stores this record before rename; dropping the opened
    // descriptors models the next companion opening only the saved record.
    fn interrupted_stage(root: &Path, path: &Path, moved: bool) -> RecoveryStage {
        let anchor = Anchor::open(path, root).unwrap();
        let stage = Stage::make(path, root, &anchor).unwrap();
        let record = serde_json::to_vec(&stage.record).unwrap();
        if moved {
            renameat_with(
                anchor.parent(),
                &anchor.name,
                &stage.fd,
                c"item",
                RenameFlags::NOREPLACE,
            )
            .unwrap();
            stage.sync_rename(&anchor).unwrap();
        }
        serde_json::from_slice(&record).unwrap()
    }

    #[test]
    fn leftover_report_requires_a_nonempty_verified_container() {
        fixture(|root, path| {
            let stage = interrupted_stage(root, path, false);
            let container = stage.item.parent().unwrap();
            assert_eq!(staged_leftover(&stage), None);
            fs::write(container.join("other"), b"other material").unwrap();
            assert_eq!(staged_leftover(&stage), Some(container.to_owned()));
            fs::rename(path, &stage.item).unwrap();
            // The report does not depend on the original path's ancestry or
            // any current Git eligibility.
            fs::remove_dir(path.parent().unwrap()).unwrap();
            assert_eq!(staged_leftover(&stage), Some(stage.item.clone()));
            let retained = root.join("retained");
            fs::rename(container, &retained).unwrap();
            assert_eq!(staged_leftover(&stage), None);
            fs::create_dir(container).unwrap();
            fs::set_permissions(container, fs::Permissions::from_mode(0o700)).unwrap();
            fs::create_dir(&stage.item).unwrap();
            assert_eq!(staged_leftover(&stage), None);
            assert!(retained.join("item/deep/nested/data").is_file());
        });
    }

    #[test]
    fn recovery_clears_only_an_empty_stage_if_nothing_was_moved() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let stage = interrupted_stage(root, path, false);
            assert!(!stage.item.exists());
            assert!(stage.item.parent().unwrap().is_dir());
            assert_eq!(
                recover_stage(&stage, &approved, false),
                RecoveryOutcome::NotMoved
            );
            assert!(!stage.item.parent().unwrap().exists());
            assert_eq!(
                fs::read(path.join("deep/nested/data")).unwrap(),
                b"original"
            );
            assert_eq!(
                recover_stage(&stage, &approved, false),
                RecoveryOutcome::NotMoved
            );
        });
    }

    #[test]
    fn recovery_restores_the_intact_tree_to_its_original_name() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let stage = interrupted_stage(root, path, true);
            assert!(!path.exists());
            assert_eq!(
                recover_stage(&stage, &approved, false),
                RecoveryOutcome::Restored
            );
            assert!(!stage.item.parent().unwrap().exists());
            assert_eq!(
                fs::read(path.join("deep/nested/data")).unwrap(),
                b"original"
            );
        });
    }

    #[test]
    fn recovery_does_not_overwrite_a_replacement_at_the_original_name() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let stage = interrupted_stage(root, path, true);
            fs::create_dir(path).unwrap();
            fs::write(path.join("replacement"), b"preserve").unwrap();
            assert_eq!(
                recover_stage(&stage, &approved, false),
                RecoveryOutcome::Located(stage.item.clone()),
            );
            assert_eq!(fs::read(path.join("replacement")).unwrap(), b"preserve");
            assert_eq!(
                fs::read(stage.item.join("deep/nested/data")).unwrap(),
                b"original"
            );
        });
    }

    #[test]
    fn recovery_never_resumes_an_erase_and_restores_only_an_intact_tree() {
        for partial in [false, true] {
            fixture(|root, path| {
                let other = path.join("deep/other");
                fs::write(&other, b"keep this too").unwrap();
                let approved = capture(path, root).unwrap();
                let stage = interrupted_stage(root, path, true);
                if partial {
                    fs::remove_file(stage.item.join("deep/other")).unwrap();
                    assert_eq!(
                        recover_stage(&stage, &approved, true),
                        RecoveryOutcome::Located(stage.item.clone()),
                    );
                    assert!(!path.exists());
                    assert_eq!(
                        fs::read(stage.item.join("deep/nested/data")).unwrap(),
                        b"original"
                    );
                } else {
                    assert_eq!(
                        recover_stage(&stage, &approved, true),
                        RecoveryOutcome::Restored
                    );
                    assert_eq!(
                        fs::read(path.join("deep/nested/data")).unwrap(),
                        b"original"
                    );
                    assert_eq!(fs::read(other).unwrap(), b"keep this too");
                    assert_eq!(
                        recover_stage(&stage, &approved, true),
                        RecoveryOutcome::NotMoved
                    );
                }
            });
        }
    }

    #[test]
    fn recovery_leaves_changed_files_and_wrong_private_directory_identities_alone() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let stage = interrupted_stage(root, path, true);
            let mut wrong_identity = stage.clone();
            wrong_identity.stage_id.inode ^= 1;
            assert_eq!(
                recover_stage(&wrong_identity, &approved, false),
                RecoveryOutcome::Located(stage.item.clone()),
            );
            fs::write(stage.item.join("deep/nested/data"), b"different").unwrap();
            assert_eq!(
                recover_stage(&stage, &approved, false),
                RecoveryOutcome::Located(stage.item.clone()),
            );
            assert!(!path.exists());
            assert_eq!(
                fs::read(stage.item.join("deep/nested/data")).unwrap(),
                b"different"
            );
        });
    }

    #[test]
    fn a_refused_stage_hook_does_not_move_anything_or_leave_an_empty_stage() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let recorded = std::cell::OnceCell::new();
            let result = remove_with_hooks(
                path,
                root,
                &approved,
                |stage| {
                    assert_eq!(&stage.original, path);
                    assert!(path.join("deep/nested/data").is_file());
                    assert!(stage.item.parent().unwrap().is_dir());
                    assert!(!stage.item.exists());
                    recorded.set(stage.clone()).unwrap();
                    Err("Could not record the staging directory.".into())
                },
                || panic!("erase callback must not run"),
            );
            assert_eq!(
                result,
                Err("Could not record the staging directory.".into())
            );
            assert!(path.join("deep/nested/data").is_file());
            assert!(!recorded.get().unwrap().item.parent().unwrap().exists());
        });
    }

    #[test]
    fn a_refused_erase_hook_restores_the_whole_tree() {
        fixture(|root, path| {
            let approved = capture(path, root).unwrap();
            let recorded = std::cell::OnceCell::new();
            let result = remove_with_hooks(
                path,
                root,
                &approved,
                |stage| {
                    recorded.set(stage.clone()).unwrap();
                    Ok(())
                },
                || {
                    assert!(!path.exists());
                    assert!(
                        recorded
                            .get()
                            .unwrap()
                            .item
                            .join("deep/nested/data")
                            .is_file()
                    );
                    Err("Could not record the start of removal.".into())
                },
            );
            let reason = result.unwrap_err();
            assert!(reason.starts_with("Could not record the start of removal."));
            assert!(reason.contains("put the folder back"));
            assert_eq!(
                fs::read(path.join("deep/nested/data")).unwrap(),
                b"original"
            );
            assert!(!recorded.get().unwrap().item.parent().unwrap().exists());
        });
    }

    fn recovery_dir(root: &Path) -> PathBuf {
        fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .as_bytes()
                    .starts_with(b".ophio-cleanup-")
            })
            .unwrap()
    }

    fn git(dir: &Path, args: &[&str]) {
        let result = Command::new("/usr/bin/git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=Test",
                "-C",
            ])
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn real_git_verifies_the_commit_branch_and_post_cutover_ignore_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        git(&root, &["init", "-b", "main"]);
        let exclude = root.join(".git/info/exclude");
        fs::write(&exclude, "target/\n").unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        git(&root, &["add", "Cargo.toml"]);
        git(&root, &["commit", "-m", "initial"]);
        git(&root, &["worktree", "add", "-b", "topic", "copies/linked"]);
        let checkout = root.join("copies/linked");
        let target = checkout.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("generated"), b"build output").unwrap();
        crate::health_facts::fs_safety::with_test_process_scope(None, || {
            assert!(capture(&checkout, &root).is_err());
            let approved = capture(&target, &root).unwrap();
            git(&checkout, &["commit", "--allow-empty", "-m", "new commit"]);
            assert!(remove(&target, &root, &approved).is_err());
            assert!(target.join("generated").is_file());
            git(&root, &["merge", "--ff-only", "topic"]);
            let approved = capture(&target, &root).unwrap();
            let outcome = remove_checked(&target, &root, &approved, || {
                fs::write(&exclude, "# no longer ignored\n").unwrap();
            });
            let reason = outcome.unwrap_err();
            assert!(reason.contains("This folder changed"));
            assert!(reason.contains("put the folder back"));
            assert!(target.join("generated").is_file());
            fs::write(&exclude, "target/\n").unwrap();
            let approved = capture(&target, &root).unwrap();
            assert!(remove(&target, &root, &approved).is_ok());
            assert!(checkout.join("Cargo.toml").is_file());
            git(&checkout, &["show-ref", "--verify", "refs/heads/topic"]);
        });
    }
}
