// SPDX-License-Identifier: Apache-2.0
//! A cgroup v2 of the run's own, made inside the companion's cgroup.
use crate::{END_WITHIN, unconfirmed};
use ports::HarnessError;
use std::{
    collections::BTreeSet,
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

static NEXT: AtomicU64 = AtomicU64::new(0);
/// Released cgroups something still ran in, and those below one that a try
/// didn't reach, removed once empty.
static LEFT: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
/// Most cgroups looked at below one being removed, each time it is tried.
const MOST_NESTED: usize = 1024;
/// The extended attribute on each run's cgroup that says when the companion
/// that made it started, in clock ticks since boot as field 22 of
/// `/proc/<pid>/stat` gives it. A process with the companion's id that started
/// at any other time is a later one the id was given to.
const STARTED: &str = "user.ophio.owner-start-time";
/// How much later than a cgroup without that attribute a process with its
/// companion's id must have started to be taken for a later one. The cgroup's
/// times are on the wall clock and the process's on the clock since boot, so a
/// step of the wall clock forward since the cgroup was made would otherwise
/// make its companion look started after it.
const CLOCK_SLACK: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(crate) struct Cgroup {
    dir: PathBuf,
    /// Opened before any fork, so a new process can move itself in.
    procs: File,
}

impl Cgroup {
    pub(crate) fn limit(&self, limits: crate::ResourceLimits) -> io::Result<()> {
        std::fs::write(self.dir.join("memory.max"), limits.memory_bytes.to_string())?;
        std::fs::write(self.dir.join("memory.swap.max"), "0")?;
        std::fs::write(self.dir.join("pids.max"), limits.processes.to_string())?;
        std::fs::write(
            self.dir.join("cpu.max"),
            format!("{} 100000", u64::from(limits.cpu_millis_per_second) * 100),
        )?;
        Ok(())
    }
    /// The reason is for the person, when the run keeps only its process group.
    pub(crate) fn create() -> Result<Self, String> {
        let own = own().ok_or("this computer doesn’t use cgroup v2")?;
        Self::create_at(&own)
    }
    pub(crate) fn limited(limits: crate::ResourceLimits) -> Result<Self, String> {
        let own = own().ok_or("this computer doesn’t use cgroup v2")?;
        // Domain controllers cannot be enabled below a group holding the supervisor.
        // A delegated unit keeps that process in a named subgroup and jobs beside it.
        let root = if own.file_name().is_some_and(|name| name == "supervisor") {
            let parent = own.parent().ok_or("no delegated resource parent")?;
            let processes = std::fs::read_to_string(parent.join("cgroup.procs"))
                .map_err(|_| "resource parent is unavailable")?;
            if !processes.trim().is_empty() {
                return Err("resource parent must contain no processes".into());
            }
            std::fs::write(parent.join("cgroup.subtree_control"), "+cpu +memory +pids")
                .map_err(|_| "resource controllers are not delegated")?;
            parent
        } else {
            &own
        };
        let group = Self::create_at(root)?;
        group
            .limit(limits)
            .map_err(|_| "resource controllers are not delegated")?;
        Ok(group)
    }
    fn create_at(own: &Path) -> Result<Self, String> {
        sweep(own);
        if !own.join("cgroup.kill").exists() {
            return Err(
                "this Linux kernel can’t end a cgroup at once; that needs 5.14 or later".into(),
            );
        }
        let refused = |e: io::Error| {
            format!(
                "Øphio can’t make a cgroup for the run in {} ({e})",
                own.display()
            )
        };
        // An earlier process given this one's id may have left groups with
        // the names it would make, some still running.
        let mut tries = 0;
        let dir = loop {
            let dir = own.join(format!(
                "{}{}",
                ports::run_cgroup_prefix(std::process::id()),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            tries += 1;
            match std::fs::create_dir(&dir) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < MOST_NESTED => {}
                made => break made.map(|()| dir).map_err(refused)?,
            }
        };
        if let Some(started) = own_start() {
            // Without it, the time the group was made stands in.
            let _ = rustix::fs::setxattr(
                &dir,
                STARTED,
                started.to_string().as_bytes(),
                rustix::fs::XattrFlags::empty(),
            );
        }
        // Moving a process needs write access to the cgroup it leaves as well.
        let opened = rustix::fs::access(own.join("cgroup.procs"), rustix::fs::Access::WRITE_OK)
            .map_err(io::Error::from)
            .and_then(|()| File::options().write(true).open(dir.join("cgroup.procs")));
        match opened {
            Ok(procs) => Ok(Self { dir, procs }),
            Err(e) => {
                let _ = std::fs::remove_dir(&dir);
                Err(refused(e))
            }
        }
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// One that cannot be joined: `procs` refuses every write.
    #[cfg(test)]
    pub(crate) fn unjoinable(dir: PathBuf) -> Self {
        let procs = File::options().write(true).open("/dev/full").unwrap();
        Self { dir, procs }
    }

    /// Have the process `command` starts join the group between fork and exec,
    /// before the program, its loader or anything it starts runs. Should that
    /// fail, the spawn fails and the program never runs. Runs first of the
    /// command's steps between fork and exec that are added after it.
    #[allow(unsafe_code)]
    pub(crate) fn prepare(&self, command: &mut std::process::Command) -> io::Result<()> {
        let procs = self.procs.try_clone()?;
        // SAFETY: between fork and exec the new process only makes one
        // write(2) call, which is async-signal-safe, on a descriptor opened
        // before the fork. Writing 0 moves the writing process itself.
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(command, move || {
                rustix::io::write(&procs, b"0")?;
                Ok(())
            });
        }
        Ok(())
    }

    /// Stop holding it without ending anything inside: it is removed if
    /// empty, and otherwise once what still runs in it has ended.
    pub(crate) fn release(&mut self) {
        let _ = remove(&std::mem::take(&mut self.dir));
    }

    pub(crate) fn has_other_processes(&self, shell: u32) -> io::Result<bool> {
        has_other_processes(&self.dir, shell)
    }

    pub(crate) fn kill(&self) -> Result<(), HarnessError> {
        match std::fs::write(self.dir.join("cgroup.kill"), b"1") {
            // Already ended and removed.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result.map_err(|e| unconfirmed(format!("Ending the run's cgroup: {e}"))),
        }
    }

    pub(crate) async fn end(&self) -> Result<(), HarnessError> {
        self.kill()?;
        let deadline = tokio::time::Instant::now() + END_WITHIN;
        while populated(&self.dir)? {
            if tokio::time::Instant::now() >= deadline {
                return Err(unconfirmed("The run's cgroup still has processes"));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        remove(&self.dir).map_err(|e| unconfirmed(format!("Removing the run's cgroup: {e}")))
    }
}

/// Check the whole terminal container before declaring its shell alone.
fn has_other_processes(root: &Path, shell: u32) -> io::Result<bool> {
    scan_processes(root, shell, |dir| {
        std::fs::read_to_string(dir.join("cgroup.procs"))
    })
}

fn scan_processes(
    root: &Path,
    shell: u32,
    mut read_procs: impl FnMut(&Path) -> io::Result<String>,
) -> io::Result<bool> {
    let mut pending = vec![root.to_owned()];
    let mut seen_shell = false;
    let mut visited = 0;
    while let Some(dir) = pending.pop() {
        visited += 1;
        if visited > MOST_NESTED {
            return Err(io::Error::other("too many nested terminal cgroups"));
        }
        for pid in read_procs(&dir)?.lines() {
            let pid = pid
                .parse::<u32>()
                .map_err(|_| io::Error::other("unreadable terminal process identity"))?;
            if pid != shell {
                return Ok(true);
            }
            seen_shell = true;
        }
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    if !seen_shell {
        return Err(io::Error::other("terminal shell no longer in its cgroup"));
    }
    if visited > 1 {
        // A process can move into a group already read. A positive sighting
        // is useful, but a negative traversal is not a consistent snapshot.
        return Err(io::Error::other("nested terminal membership is uncertain"));
    }
    Ok(false)
}

impl Drop for Cgroup {
    /// An ended cgroup is already gone, and a released one no longer held. One
    /// left behind by a cancelled run is killed, and removed once its processes
    /// have left.
    fn drop(&mut self) {
        if !self.dir.exists() || self.kill().is_err() {
            return;
        }
        let dir = std::mem::take(&mut self.dir);
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + END_WITHIN;
            while populated(&dir).unwrap_or(true) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = remove(&dir);
        });
    }
}

/// Remove the released cgroups that have emptied since, before another is
/// made, so they never use up what the companion may make. Those in `own` that
/// a companion no longer running released, and which have emptied, go too.
fn sweep(own: &Path) {
    let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    retry(&mut left);
    // Without this process's own start, `/proc` can't be read and nothing
    // tells whether another companion still runs.
    let Some(own_start) = own_start() else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(own) else {
        return;
    };
    let ticks = ticks_per_second();
    let mut boot = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(companion) = name.to_str().and_then(ports::run_cgroup_companion) else {
            continue;
        };
        let path = entry.path();
        if left.contains(&path) {
            continue;
        }
        let ours = companion == std::process::id();
        let process = if ours {
            Process::Started(own_start)
        } else {
            process(companion)
        };
        let marker = marker_of(&path);
        // Only needed for a group no companion marked.
        let made = match (process, marker) {
            (Process::Started(_), None) if !ours => {
                (*boot.get_or_insert_with(boot_time)).and_then(|boot| made_since_boot(&path, boot))
            }
            _ => None,
        };
        if left_by_another(process, marker, made, ticks, ours) {
            let _ = remove_empty(&path, &mut left);
        }
    }
}

/// What `/proc` says of the process with a companion's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Process {
    /// None has the id.
    Gone,
    /// One has it, started this many clock ticks after boot.
    Started(u64),
    /// One may have it, but when it started is unknown.
    Unknown,
}

/// Whether the cgroup a companion made with this id was left by one no longer
/// running, given what `/proc` says of the `process` with the id now, when the
/// companion started by the group's `marker`, and when the group was `made`,
/// as time since boot. `ours` is whether the id is this process's own.
///
/// A process that started after the group was made can't be the companion
/// that made it: the id was given to another since. When unsure, the group
/// stays.
fn left_by_another(
    process: Process,
    marker: Option<u64>,
    made: Option<Duration>,
    ticks_per_second: u64,
    ours: bool,
) -> bool {
    match (process, marker) {
        (Process::Gone, _) => true,
        (Process::Unknown, _) => false,
        // The same id and start, within one boot, is the same process.
        (Process::Started(started), Some(marker)) => started != marker,
        // This process marks each group it makes, but one being made may
        // not be marked yet.
        (Process::Started(_), None) if ours => false,
        (Process::Started(started), None) => made.is_some_and(|made| {
            ticks_per_second > 0
                // Ticks are whole, so this is when it started or a little before.
                && u128::from(started) * 1_000_000_000 / u128::from(ticks_per_second)
                    > (made + CLOCK_SLACK).as_nanos()
        }),
    }
}

/// When this process started, in clock ticks since boot.
fn own_start() -> Option<u64> {
    static OWN: OnceLock<Option<u64>> = OnceLock::new();
    *OWN.get_or_init(|| match process(std::process::id()) {
        Process::Started(started) => Some(started),
        Process::Gone | Process::Unknown => None,
    })
}

fn process(pid: u32) -> Process {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => start_ticks(&stat).map_or(Process::Unknown, Process::Started),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Process::Gone,
        Err(_) => Process::Unknown,
    }
}

/// Field 22 of `/proc/<pid>/stat`, when the process started. The second
/// field, its name in brackets, may itself hold spaces and brackets.
fn start_ticks(stat: &str) -> Option<u64> {
    let (_, after_name) = stat.rsplit_once(')')?;
    // The fields after the name start with the third.
    after_name
        .split_ascii_whitespace()
        .nth(22 - 3)?
        .parse()
        .ok()
}

/// The start a group's companion marked it with.
fn marker_of(group: &Path) -> Option<u64> {
    let mut value = [0u8; 32];
    let length = rustix::fs::getxattr(group, STARTED, &mut value[..]).ok()?;
    std::str::from_utf8(value.get(..length)?).ok()?.parse().ok()
}

/// The clock ticks in a second `/proc` counts in, from the `AT_CLKTCK` entry
/// the kernel gives this process, as `sysconf(_SC_CLK_TCK)` reads it; 0 when
/// unknown.
fn ticks_per_second() -> u64 {
    std::fs::read("/proc/self/auxv").map_or(0, |auxv| clock_ticks(&auxv))
}

/// The `AT_CLKTCK` entry of an auxiliary vector: pairs of native words, a
/// type and its value.
fn clock_ticks(auxv: &[u8]) -> u64 {
    const AT_CLKTCK: usize = 17;
    const WORD: usize = std::mem::size_of::<usize>();
    let (words, _) = auxv.as_chunks::<WORD>();
    let (pairs, _) = words.as_chunks::<2>();
    pairs
        .iter()
        .map(|[kind, value]| (usize::from_ne_bytes(*kind), usize::from_ne_bytes(*value)))
        .take_while(|&(kind, _)| kind != 0)
        .find(|&(kind, _)| kind == AT_CLKTCK)
        .map_or(0, |(_, ticks)| u64::try_from(ticks).unwrap_or(0))
}

/// When the computer started, as time since the Unix epoch on the wall clock
/// now.
fn boot_time() -> Option<Duration> {
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?;
    let uptime = Duration::try_from_secs_f64(uptime.split(' ').next()?.parse().ok()?).ok()?;
    now.checked_sub(uptime)
}

/// When `group` was made, as time since boot, given the wall-clock time of
/// boot: the earliest of its times. Adding or removing what is inside moves
/// its modification and change times later, never earlier. One that looks
/// made before boot can't be placed.
fn made_since_boot(group: &Path, boot: Duration) -> Option<Duration> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(group).ok()?;
    let (seconds, nanos) = [
        (meta.atime(), meta.atime_nsec()),
        (meta.mtime(), meta.mtime_nsec()),
        (meta.ctime(), meta.ctime_nsec()),
    ]
    .into_iter()
    .min()?;
    Duration::new(u64::try_from(seconds).ok()?, u32::try_from(nanos).ok()?).checked_sub(boot)
}

/// Remove `dir` as [`remove_empty`] does, keeping what is still to go to be
/// tried again before another is made.
fn remove(dir: &Path) -> io::Result<()> {
    let mut left = BTreeSet::new();
    let result = remove_empty(dir, &mut left);
    LEFT.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .append(&mut left);
    result
}

/// Try again each kept in `left`, those furthest down first, so each above
/// them can go in the same try.
fn retry(left: &mut BTreeSet<PathBuf>) {
    for dir in std::mem::take(left).into_iter().rev() {
        let _ = remove_empty(&dir, left);
    }
}

/// Remove `dir` and every empty cgroup below it, those furthest down first.
/// One that something still runs in stays, and so does each above it. At most
/// [`MOST_NESTED`] are looked at each try. What stays goes in `left`, with
/// those below that the try didn't reach, so trying each of those in turn
/// removes the rest however deep it goes.
fn remove_empty(dir: &Path, left: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_owned()];
    while found.len() < MOST_NESTED {
        let Some(group) = pending.pop() else {
            break;
        };
        if let Ok(entries) = std::fs::read_dir(&group) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(entry.path());
                }
            }
        }
        found.push(group);
    }
    // Each is found after the one above it.
    for group in found.iter().skip(1).rev() {
        let _ = std::fs::remove_dir(group);
    }
    left.extend(pending);
    match std::fs::remove_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            left.insert(dir.to_owned());
            Err(e)
        }
        Ok(()) => Ok(()),
    }
}

/// Whether any process is still inside. A removed cgroup has none.
fn populated(dir: &Path) -> Result<bool, HarnessError> {
    match std::fs::read_to_string(dir.join("cgroup.events")) {
        Ok(events) => events
            .lines()
            .find_map(|line| line.strip_prefix("populated "))
            .map(|value| value.trim() != "0")
            .ok_or_else(|| unconfirmed("The run's cgroup doesn’t say whether it is empty")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(unconfirmed(format!("Reading the run's cgroup: {e}"))),
    }
}

/// The companion's own cgroup directory, from its unified-hierarchy entry and
/// the cgroup2 mount.
fn own() -> Option<PathBuf> {
    let entry = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = entry.lines().find_map(|line| line.strip_prefix("0::"))?;
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mount = cgroup2_mount(&mounts)?;
    let dir = Path::new(mount).join(path.trim_start_matches('/'));
    dir.is_dir().then_some(dir)
}

/// The mount point of a cgroup2 mount of the whole hierarchy.
fn cgroup2_mount(mountinfo: &str) -> Option<&str> {
    mountinfo.lines().find_map(|line| {
        let (mount, filesystem) = line.split_once(" - ")?;
        if filesystem.split(' ').next()? != "cgroup2" {
            return None;
        }
        let mut fields = mount.split(' ').skip(3);
        (fields.next()? == "/").then_some(())?;
        fields.next()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_limits_include_swap_and_every_descendant() {
        let dir = tempfile::tempdir().unwrap();
        let group = Cgroup::unjoinable(dir.path().join("group"));
        std::fs::create_dir(&group.dir).unwrap();
        group
            .limit(crate::ResourceLimits {
                memory_bytes: 1024,
                cpu_millis_per_second: 4000,
                processes: 256,
            })
            .unwrap();
        for (name, value) in [
            ("memory.max", "1024"),
            ("memory.swap.max", "0"),
            ("pids.max", "256"),
            ("cpu.max", "400000 100000"),
        ] {
            assert_eq!(
                std::fs::read_to_string(group.dir.join(name)).unwrap(),
                value
            );
        }
    }

    #[test]
    fn migration_to_an_already_scanned_group_cannot_prove_app_exit() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("app");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(root.path().join("cgroup.procs"), "101\n").unwrap();
        std::fs::write(nested.join("cgroup.procs"), "202\n").unwrap();
        let mut migrated = false;
        let result = scan_processes(root.path(), 101, |dir| {
            if dir == nested {
                // The app remains alive throughout, but moves into the root
                // after it was read and before its old nested group is read.
                std::fs::write(root.path().join("cgroup.procs"), "101\n202\n")?;
                std::fs::write(nested.join("cgroup.procs"), "")?;
                migrated = true;
            }
            std::fs::read_to_string(dir.join("cgroup.procs"))
        });
        assert!(migrated);
        assert!(
            result.is_err(),
            "a negative nested scan is unknown: {result:?}"
        );
    }

    #[test]
    fn a_terminal_shell_alone_is_distinct_from_live_or_detached_children() {
        let root = tempfile::tempdir().unwrap();
        let procs = root.path().join("cgroup.procs");
        std::fs::write(&procs, "101\n").unwrap();
        assert!(!has_other_processes(root.path(), 101).unwrap());

        // cgroup membership does not depend on the app's parent or session.
        std::fs::write(&procs, "101\n202\n").unwrap();
        assert!(has_other_processes(root.path(), 101).unwrap());
        std::fs::write(&procs, "101\n").unwrap();
        let nested = root.path().join("app");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(nested.join("cgroup.procs"), "202\n").unwrap();
        assert!(has_other_processes(root.path(), 101).unwrap());
        std::fs::write(nested.join("cgroup.procs"), "").unwrap();
        assert!(has_other_processes(root.path(), 101).is_err());

        // Missing or unreadable membership is unknown, never proof of exit.
        std::fs::write(&procs, "").unwrap();
        assert!(has_other_processes(root.path(), 101).is_err());
        std::fs::write(&procs, "101\n").unwrap();
        std::fs::remove_file(nested.join("cgroup.procs")).unwrap();
        assert!(has_other_processes(root.path(), 101).is_err());
        std::fs::write(nested.join("cgroup.procs"), "invalid\n").unwrap();
        assert!(has_other_processes(root.path(), 101).is_err());
    }

    #[test]
    fn a_process_started_after_a_group_was_made_did_not_make_it() {
        use Process::{Gone, Started, Unknown};
        let ticks = 100;
        let made = Some(Duration::from_secs(1000));
        // At 1000 s, 1060 s and 1060.01 s after boot.
        let (before, at_slack, after) = (100_000, 106_000, 106_001);
        let cases = [
            // No process has the id: its companion has ended.
            (Gone, None, None, false, true),
            (Gone, Some(before), made, false, true),
            // Unknown, the group stays.
            (Unknown, None, made, false, false),
            (Unknown, Some(before), made, false, false),
            // The companion's mark decides: the same start is the same process.
            (Started(before), Some(before), made, false, false),
            (Started(after), Some(after), made, false, false),
            (Started(before + 1), Some(before), made, false, true),
            (Started(after), Some(before), made, false, true),
            // An earlier process with this process's own id marked it.
            (Started(before), Some(before - 1), None, true, true),
            (Started(before), Some(before), None, true, false),
            // Unmarked, by the time it was made, with room for the wall
            // clock having stepped forward.
            (Started(before), None, made, false, false),
            (Started(at_slack), None, made, false, false),
            (Started(after), None, made, false, true),
            (Started(after), None, None, false, false),
            // One of this process's own is marked just after it is made.
            (Started(after), None, made, true, false),
        ];
        for (process, marker, made, ours, ended) in cases {
            assert_eq!(
                left_by_another(process, marker, made, ticks, ours),
                ended,
                "{process:?} {marker:?} {made:?} ours {ours}"
            );
        }
        // Without the tick rate nothing is known of when it started.
        assert!(!left_by_another(Started(after), None, made, 0, false));
    }

    #[test]
    fn when_a_process_started_is_read_past_any_name() {
        let fields = (3..=21)
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        for name in ["sleep", "a) b (c", "))", "x 22 y"] {
            let stat = format!("4242 ({name}) {fields} 98765 23 24\n");
            assert_eq!(start_ticks(&stat), Some(98765), "{name}");
        }
        assert_eq!(start_ticks("4242 (sleep) S 1 2"), None);
        assert_eq!(start_ticks("4242 sleep"), None);
        let own = own_start().unwrap();
        assert_eq!(process(std::process::id()), Process::Started(own));
        assert!(STARTED.starts_with(&format!("user.{}.", ports::PROGRAM_NAME)));
        // Linux counts in hundredths of a second on all its common machines.
        assert_eq!(ticks_per_second(), 100);
        let auxv = |pairs: &[(usize, usize)]| {
            pairs
                .iter()
                .flat_map(|&(kind, value)| [kind.to_ne_bytes(), value.to_ne_bytes()])
                .flatten()
                .collect::<Vec<u8>>()
        };
        assert_eq!(clock_ticks(&auxv(&[(6, 4096), (17, 250), (0, 0)])), 250);
        assert_eq!(clock_ticks(&auxv(&[(6, 4096), (0, 0), (17, 250)])), 0);
        assert_eq!(clock_ticks(&[1, 2, 3]), 0);
        assert!(own > 0);
    }

    #[test]
    fn groups_whose_id_now_belongs_to_a_later_process_are_removed() {
        // Plain directories stand in for cgroups, as above.
        let root = tempfile::tempdir().unwrap();
        let mut running = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let Process::Started(started) = process(running.id()) else {
            panic!("no start for a running process");
        };
        let group = |companion: u32, n: u32| {
            let dir = root
                .path()
                .join(format!("{}{n}", ports::run_cgroup_prefix(companion)));
            std::fs::create_dir(&dir).unwrap();
            dir
        };
        let mark = |dir: &Path, started: u64| {
            rustix::fs::setxattr(
                dir,
                STARTED,
                started.to_string().as_bytes(),
                rustix::fs::XattrFlags::empty(),
            )
        };
        let backdate = |dir: &Path| {
            let then = SystemTime::now() - Duration::from_secs(3600);
            File::open(dir)
                .unwrap()
                .set_times(
                    std::fs::FileTimes::new()
                        .set_accessed(then)
                        .set_modified(then),
                )
                .unwrap();
        };
        // Made before the process with its companion's id started.
        let earlier = group(running.id(), 0);
        backdate(&earlier);
        // Made after it started: it may be that process's.
        let fresh = group(running.id(), 1);
        let ours = group(std::process::id(), 2);
        backdate(&ours);
        let marked = if mark(&fresh, started).is_ok() {
            let other = group(running.id(), 3);
            mark(&other, started + 1).unwrap();
            let earlier_ours = group(std::process::id(), 4);
            mark(&earlier_ours, own_start().unwrap() - 1).unwrap();
            let marked_ours = group(std::process::id(), 5);
            mark(&marked_ours, own_start().unwrap()).unwrap();
            backdate(&marked_ours);
            Some((other, earlier_ours, marked_ours))
        } else {
            println!("skipped marked groups: no user extended attributes here");
            None
        };
        sweep(root.path());
        running.kill().unwrap();
        running.wait().unwrap();
        assert!(!earlier.exists(), "made before its id's process started");
        assert!(fresh.exists(), "made after its id's process started");
        assert!(ours.exists(), "unmarked, of this process's own id");
        if let Some((other, earlier_ours, marked_ours)) = marked {
            assert!(!other.exists(), "marked by another process");
            assert!(!earlier_ours.exists(), "marked by an earlier process");
            assert!(marked_ours.exists(), "marked by this process");
        }
    }

    #[test]
    fn a_group_made_here_is_marked_and_skips_names_left_by_an_earlier_process() {
        let Some(own) = own() else {
            println!("skipped: no cgroup v2 here");
            return;
        };
        let next = NEXT.load(Ordering::Relaxed);
        let taken = (next..next + 3)
            .map(|n| {
                own.join(format!(
                    "{}{n}",
                    ports::run_cgroup_prefix(std::process::id())
                ))
            })
            .collect::<Vec<_>>();
        if taken.iter().any(|dir| std::fs::create_dir(dir).is_err()) {
            for dir in &taken {
                let _ = std::fs::remove_dir(dir);
            }
            println!("skipped: can't make cgroups here");
            return;
        }
        let made = Cgroup::create_at(&own);
        let kept = taken.iter().all(|dir| dir.exists());
        for dir in &taken {
            let _ = std::fs::remove_dir(dir);
        }
        let made = match made {
            Ok(made) => made,
            Err(e) if e.contains("5.14") => return println!("skipped: {e}"),
            Err(e) => panic!("{e}"),
        };
        assert!(
            kept,
            "unmarked groups of this process's own id were removed"
        );
        assert!(!taken.contains(&made.dir));
        if rustix::fs::getxattr(&made.dir, STARTED, &mut [0u8; 32][..]).is_ok() {
            assert_eq!(marker_of(&made.dir), own_start());
        } else {
            println!("skipped the mark: no user extended attributes on cgroups here");
        }
    }

    #[test]
    fn the_hierarchy_is_found_where_cgroup2_is_mounted_whole() {
        let mounts = "\
24 1 0:22 / /proc rw,nosuid shared:13 - proc proc rw
30 29 0:26 /sub /mnt/part rw shared:9 - cgroup2 cgroup2 rw
31 24 0:27 / /sys/fs/cgroup rw,nosuid,nodev,noexec shared:10 - cgroup2 cgroup2 rw,nsdelegate
";
        assert_eq!(cgroup2_mount(mounts), Some("/sys/fs/cgroup"));
        assert_eq!(
            cgroup2_mount("25 1 0:23 / /sys/fs/cgroup/memory rw - cgroup cgroup rw,memory"),
            None
        );
    }

    #[test]
    fn removing_a_directory_removes_what_is_below_it_first() {
        // Plain directories stand in for cgroups: both are removed with
        // rmdir, which refuses one that is not empty.
        let root = tempfile::tempdir().unwrap();
        let group = root.path().join("group");
        let mut left = BTreeSet::new();
        std::fs::create_dir_all(group.join("a/b/c")).unwrap();
        std::fs::create_dir_all(group.join("d")).unwrap();
        remove_empty(&group, &mut left).unwrap();
        assert!(!group.exists());
        assert!(left.is_empty());
        // Something still in one keeps it and everything above it.
        std::fs::create_dir_all(group.join("a/b")).unwrap();
        std::fs::create_dir_all(group.join("e")).unwrap();
        std::fs::write(group.join("a/b/running"), b"").unwrap();
        assert!(remove_empty(&group, &mut left).is_err());
        assert!(group.join("a/b").exists());
        assert!(!group.join("e").exists());
        assert_eq!(left, BTreeSet::from([group.clone()]));
        std::fs::remove_file(group.join("a/b/running")).unwrap();
        retry(&mut left);
        assert!(!group.exists());
        assert!(left.is_empty());
        remove_empty(&group, &mut left).unwrap();
    }

    #[test]
    fn more_below_than_one_try_reaches_go_when_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let mut left = BTreeSet::new();
        // Half as deep again as one try reaches, within the longest path.
        let deep = root.path().join("deep");
        let mut deepest = deep.clone();
        for _ in 0..MOST_NESTED + MOST_NESTED / 2 {
            deepest.push("n");
        }
        std::fs::create_dir_all(&deepest).unwrap();
        assert!(remove_empty(&deep, &mut left).is_err());
        assert!(deep.exists());
        assert_eq!(left.len(), 2);
        retry(&mut left);
        assert!(!deep.exists());
        assert!(left.is_empty());
        // Wider than one try reaches.
        let wide = root.path().join("wide");
        for n in 0..MOST_NESTED + 10 {
            std::fs::create_dir_all(wide.join(n.to_string())).unwrap();
        }
        assert!(remove_empty(&wide, &mut left).is_err());
        assert!(wide.exists());
        retry(&mut left);
        assert!(!wide.exists());
        assert!(left.is_empty());
    }
}
