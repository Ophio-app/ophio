// SPDX-License-Identifier: Apache-2.0
//! One disk flush shared by everyone waiting for one.
//!
//! SQLite's `synchronous=FULL` flushes the log inside each commit, so whoever
//! holds the store waits for the disk, and so does everyone behind them. On a
//! busy computer one flush can take seconds. Here SQLite only appends to the
//! log (`synchronous=NORMAL`); the writer lets go of the store and then waits
//! for a flush of the same file. A flush that starts after several commits
//! covers them all.
//!
//! The promise to a caller is unchanged: its write is on disk once its wait
//! returns. SQLite still flushes what only it knows about: the log's header
//! when the log starts again, and both files around a checkpoint. After a
//! power cut the log is read up to its last whole commit, so only writes
//! nobody was told had finished can be missing.
use rusqlite::Connection;
#[cfg(any(test, feature = "testing"))]
use std::sync::mpsc;
use std::{
    fs::File,
    io,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

/// Pages the log may hold before a commit checkpoints it itself. The owner of
/// the store checkpoints far sooner, off the store's lock; this only bounds
/// the log if that stops happening.
const LOG_LIMIT_PAGES: u32 = 16_384;

#[derive(Debug)]
pub(crate) struct Flusher {
    log: File,
    state: Mutex<State>,
    finished: Condvar,
    #[cfg(any(test, feature = "testing"))]
    pub(crate) hooks: Hooks,
}
#[derive(Debug, Default)]
struct State {
    /// Commits appended to the log, and how many of them are on disk.
    committed: u64,
    durable: u64,
    running: bool,
    /// A flush failed. The system may have dropped what it could not write,
    /// so a later flush that succeeds says nothing about these commits.
    broken: bool,
}

/// A commit that isn't promised to be on disk until `wait` returns.
#[derive(Debug)]
#[must_use = "the write may be lost in a power cut until this has been waited for"]
pub struct Pending(Option<(Arc<Flusher>, u64)>);

/// The log could not be flushed. `Store::settle` finds out whether the write
/// can still be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unflushed;

impl Pending {
    /// For a commit SQLite flushed itself.
    pub(crate) fn done() -> Self {
        Self(None)
    }
    /// Block until the write is on disk. Call it with the store released.
    pub fn wait(self) -> Result<(), Unflushed> {
        match self.0 {
            Some((flusher, commit)) => flusher.wait(commit),
            None => Ok(()),
        }
    }
}

impl Flusher {
    /// Hand flushing over from SQLite. `None` leaves the connection as it
    /// was, flushing inside each commit.
    pub(crate) fn take_over(connection: &Connection) -> rusqlite::Result<Option<Arc<Self>>> {
        let Some(path) = connection.path().filter(|path| !path.is_empty()) else {
            return Ok(None);
        };
        let log = PathBuf::from(format!("{path}-wal"));
        // A commit SQLite flushes itself, so that the log exists and its name
        // in the folder is on disk too.
        let version: u32 = connection.pragma_query_value(None, "user_version", |r| r.get(0))?;
        connection.pragma_update(None, "user_version", version)?;
        let mut options = File::options();
        options.read(true);
        // Windows flushes only through a handle that may write.
        #[cfg(windows)]
        options.write(true);
        let Ok(log) = options.open(log) else {
            return Ok(None);
        };
        connection.pragma_update(None, "wal_autocheckpoint", LOG_LIMIT_PAGES)?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(Some(Arc::new(Self {
            log,
            state: Mutex::default(),
            finished: Condvar::new(),
            #[cfg(any(test, feature = "testing"))]
            hooks: Hooks::default(),
        })))
    }
    /// Give flushing back to SQLite.
    pub(crate) fn hand_back(connection: &Connection) -> rusqlite::Result<()> {
        connection.pragma_update(None, "synchronous", "FULL")
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    /// Note a commit already in the log. Its caller still holds the store, so
    /// commits are counted in the order the log has them.
    pub(crate) fn committed(self: &Arc<Self>) -> Pending {
        let mut state = self.state();
        state.committed += 1;
        Pending(Some((self.clone(), state.committed)))
    }
    /// Every commit so far, whoever made it. Its caller holds the store.
    pub(crate) fn so_far(self: &Arc<Self>) -> Pending {
        let committed = self.state().committed;
        Pending(Some((self.clone(), committed)))
    }
    fn wait(&self, commit: u64) -> Result<(), Unflushed> {
        let mut state = self.state();
        loop {
            if state.durable >= commit {
                return Ok(());
            }
            if state.broken {
                return Err(Unflushed);
            }
            if state.running {
                state = self
                    .finished
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            // Everything counted so far is in the file, so this flush covers
            // it. What is appended while it runs waits for the next one.
            state.running = true;
            let covered = state.committed;
            drop(state);
            let flushed = self.flush();
            state = self.state();
            state.running = false;
            match flushed {
                Ok(()) => state.durable = covered,
                Err(_) => state.broken = true,
            }
            self.finished.notify_all();
        }
    }
    fn flush(&self) -> io::Result<()> {
        #[cfg(any(test, feature = "testing"))]
        self.hooks.flushing()?;
        // The same call SQLite makes, so the promise is the one it gave.
        loop {
            #[cfg(target_vendor = "apple")]
            let flushed = rustix::fs::fsync(&self.log).map_err(io::Error::from);
            #[cfg(all(unix, not(target_vendor = "apple")))]
            let flushed = rustix::fs::fdatasync(&self.log).map_err(io::Error::from);
            #[cfg(not(unix))]
            let flushed = self.log.sync_data();
            match flushed {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                flushed => return flushed,
            }
        }
    }
}

/// Copies the log back into the database on a connection of its own, so that
/// neither readers nor writers wait for it.
#[derive(Debug)]
pub struct Checkpointer(Connection);
impl Checkpointer {
    pub fn open(path: impl AsRef<std::path::Path>) -> crate::Result<Self> {
        // Never creates the database: there is nothing to copy without one.
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "synchronous", "FULL")?;
        Ok(Self(connection))
    }
    /// Copy what can be copied without making anyone wait. True once nothing
    /// was left, which lets the next write start the log again.
    pub fn run(&self) -> crate::Result<bool> {
        let (busy, logged, copied): (i64, i64, i64) =
            self.0
                .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        Ok(busy == 0 && logged == copied)
    }
}

/// Everything in the log, copied into the database and flushed there, and the
/// log emptied. SQLite refuses at once while a `Checkpointer` is at work, so
/// this asks again for as long as the connection waits for anyone else.
pub(crate) fn copy_all(connection: &Connection) -> crate::Result<()> {
    const PAUSE: Duration = Duration::from_millis(20);
    let patience: u32 = connection.pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
    let started = std::time::Instant::now();
    let mut failures = 0;
    loop {
        match connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(0) => return Ok(()),
            Ok(_) if started.elapsed() >= Duration::from_millis(patience.into()) => {
                return Err(io::Error::other("the database log could not be copied back").into());
            }
            Ok(_) => {}
            // The system tells each open file once of a flush that failed, so
            // SQLite may only now hear of the one that led here.
            Err(e) if failures == 2 => return Err(e.into()),
            Err(_) => failures += 1,
        }
        std::thread::sleep(PAUSE);
    }
}

/// What a test does to flushes: count them, hold one, or refuse them.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default)]
pub(crate) struct Hooks {
    pub(crate) flushes: std::sync::atomic::AtomicUsize,
    refuse: std::sync::atomic::AtomicBool,
    pub(crate) refuse_copy: std::sync::atomic::AtomicBool,
    hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}
#[cfg(any(test, feature = "testing"))]
impl Hooks {
    fn flushing(&self) -> io::Result<()> {
        use std::sync::atomic::Ordering;
        let held = self.hold.lock().unwrap().take();
        if let Some((started, go_on)) = held {
            started.send(()).unwrap();
            go_on.recv().unwrap();
        }
        self.flushes.fetch_add(1, Ordering::SeqCst);
        if self.refuse.load(Ordering::SeqCst) {
            return Err(io::Error::other("the disk refused"));
        }
        Ok(())
    }
}
#[cfg(any(test, feature = "testing"))]
impl crate::Store {
    /// Hold the next shared flush. The receiver hears that it has started,
    /// and it goes on once the sender says so.
    pub fn hold_next_flush(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (started, has_started) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel();
        let flusher = self.flusher.as_ref().expect("flushes must be shared");
        *flusher.hooks.hold.lock().unwrap() = Some((started, may_go_on));
        (has_started, go_on)
    }
    pub fn refuse_flushes(&self, refuse: bool) {
        let flusher = self.flusher.as_ref().expect("flushes must be shared");
        flusher
            .hooks
            .refuse
            .store(refuse, std::sync::atomic::Ordering::SeqCst);
    }
    /// Refuse the next `settle`, as a disk does that can't write at all.
    pub fn refuse_next_settle(&self) {
        let flusher = self.flusher.as_ref().expect("flushes must be shared");
        flusher
            .hooks
            .refuse_copy
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn shares_flushes(&self) -> bool {
        self.flusher.is_some()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Retention, Store, flush::Checkpointer};
    use protocol::time::Timestamp;
    use std::{
        path::Path,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    fn sharing(folder: &Path) -> Store {
        let mut store = Store::open(folder.join("db.sqlite"), Retention::default()).unwrap();
        store.share_flushes().unwrap();
        assert!(store.flusher.is_some());
        store
    }
    fn synchronous(store: &Store) -> i64 {
        store
            .connection
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap()
    }
    /// The last one to close the database removes the log altogether.
    fn log_size(folder: &Path) -> u64 {
        std::fs::metadata(folder.join("db.sqlite-wal")).map_or(0, |log| log.len())
    }
    /// Another copy of the log, under way until `finish`: SQLite waits in it
    /// for a writer, and refuses every further copy at once meanwhile.
    struct Copying(rusqlite::Connection, std::thread::JoinHandle<()>);
    impl Copying {
        fn start(folder: &Path) -> Self {
            let path = folder.join("db.sqlite");
            let writer = rusqlite::Connection::open(&path).unwrap();
            writer.execute_batch("BEGIN IMMEDIATE").unwrap();
            let copier = rusqlite::Connection::open(&path).unwrap();
            copier.busy_timeout(Duration::from_secs(60)).unwrap();
            let copying = std::thread::spawn(move || {
                // Refused only when it meets one of the looks taken below.
                while copier
                    .query_row("PRAGMA wal_checkpoint(FULL)", [], |r| r.get::<_, i64>(0))
                    .unwrap()
                    != 0
                {}
            });
            let other = Checkpointer::open(&path).unwrap();
            let busy = || -> i64 {
                other
                    .0
                    .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| r.get(0))
                    .unwrap()
            };
            while busy() == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            Self(writer, copying)
        }
        fn finish(self) {
            self.0.execute_batch("ROLLBACK").unwrap();
            self.1.join().unwrap();
        }
    }
    fn put(store: &mut Store, id: u32) -> crate::Pending {
        store
            .write_soon(Timestamp(1), |tx| tx.put("meta", id, &id))
            .unwrap()
            .1
    }

    #[test]
    fn writes_waiting_together_share_one_flush() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        let flusher = store.flusher.clone().unwrap();
        let (has_started, go_on) = store.hold_next_flush();
        let first = put(&mut store, 0);
        let first = std::thread::spawn(move || first.wait());
        has_started.recv().unwrap();
        // The store is free while the disk works.
        let rest: Vec<_> = (1..=5).map(|id| put(&mut store, id)).collect();
        assert_eq!(
            store.read(|r| r.get::<u32>("meta", 5)).unwrap(),
            Some(5),
            "a read waits for no flush"
        );
        let rest: Vec<_> = rest
            .into_iter()
            .map(|pending| std::thread::spawn(move || pending.wait()))
            .collect();
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            rest.iter().all(|waiting| !waiting.is_finished()),
            "a flush that began before a commit says nothing about it"
        );
        go_on.send(()).unwrap();
        first.join().unwrap().unwrap();
        for waiting in rest {
            waiting.join().unwrap().unwrap();
        }
        assert_eq!(flusher.hooks.flushes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_plain_write_is_flushed_before_it_returns() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        let flusher = store.flusher.clone().unwrap();
        for id in 0..3 {
            store
                .write(Timestamp(1), |tx| tx.put("meta", id, &id))
                .unwrap();
            assert_eq!(
                flusher.hooks.flushes.load(Ordering::SeqCst),
                id as usize + 1
            );
        }
    }

    #[test]
    fn a_refused_flush_keeps_the_write_by_copying_it_into_the_database() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        let flusher = store.flusher.clone().unwrap();
        store.refuse_flushes(true);
        let first = put(&mut store, 1);
        let second = put(&mut store, 2);
        assert_eq!(first.wait(), Err(super::Unflushed));
        store.settle().unwrap();
        // A flush that would work now proves nothing about a commit the
        // system may already have dropped.
        flusher.hooks.refuse.store(false, Ordering::SeqCst);
        assert_eq!(second.wait(), Err(super::Unflushed));
        store.settle().unwrap();
        assert!(store.flusher.is_none());
        assert_eq!(synchronous(&store), 2, "SQLite flushes each commit again");
        // The database file alone now holds both.
        let copy = folder.path().join("copy.sqlite");
        std::fs::copy(folder.path().join("db.sqlite"), &copy).unwrap();
        let mut copy = Store::open(copy, Retention::default()).unwrap();
        assert_eq!(copy.read(|r| r.list::<u32>("meta")).unwrap(), [1, 2]);
        store
            .write(Timestamp(1), |tx| tx.put("meta", 3, &3))
            .unwrap();
    }

    #[test]
    fn a_write_is_refused_while_an_earlier_one_cannot_be_kept() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("db.sqlite");
        let mut store = sharing(folder.path());
        store
            .connection
            .busy_timeout(Duration::from_millis(1))
            .unwrap();
        store.refuse_flushes(true);
        // A reader of the log keeps it from being copied back in full.
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM documents;")
            .unwrap();
        assert!(
            store
                .write(Timestamp(1), |tx| tx.put("meta", 1, &1))
                .is_err()
        );
        assert!(
            store
                .write(Timestamp(1), |tx| tx.put("meta", 2, &2))
                .is_err(),
            "nothing is built on a write that may be lost"
        );
        reader.execute_batch("COMMIT").unwrap();
        store
            .write(Timestamp(1), |tx| tx.put("meta", 3, &3))
            .unwrap();
        assert_eq!(store.read(|r| r.list::<u32>("meta")).unwrap(), [1, 3]);
    }

    #[test]
    fn a_write_is_kept_although_a_copy_was_under_way() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        store.refuse_flushes(true);
        let pending = put(&mut store, 1);
        assert_eq!(pending.wait(), Err(super::Unflushed));
        let copying = Copying::start(folder.path());
        let settled = std::thread::spawn(move || {
            store.settle().unwrap();
            store
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!settled.is_finished(), "it waits for the other copy");
        copying.finish();
        let mut store = settled.join().unwrap();
        assert_eq!(store.read(|r| r.get::<u32>("meta", 1)).unwrap(), Some(1));
        assert_eq!(log_size(folder.path()), 0);
    }

    #[test]
    fn a_withdrawn_report_leaves_the_log_although_a_copy_was_under_way() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        put(&mut store, 1).wait().unwrap();
        let copying = Copying::start(folder.path());
        let forgotten = std::thread::spawn(move || store.forget_report_bytes());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!forgotten.is_finished(), "it waits for the other copy");
        assert!(log_size(folder.path()) > 0);
        copying.finish();
        forgotten.join().unwrap().unwrap();
        assert_eq!(log_size(folder.path()), 0);
    }

    #[test]
    fn everything_written_so_far_can_be_waited_for() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = sharing(folder.path());
        let flusher = store.flusher.clone().unwrap();
        let mine = put(&mut store, 1);
        let (has_started, go_on) = store.hold_next_flush();
        let kept = store.kept_so_far().unwrap();
        let waiting = std::thread::spawn(move || kept.wait());
        has_started.recv().unwrap();
        assert!(!waiting.is_finished(), "someone else's write counts too");
        go_on.send(()).unwrap();
        waiting.join().unwrap().unwrap();
        mine.wait().unwrap();
        store.kept_so_far().unwrap().wait().unwrap();
        assert_eq!(
            flusher.hooks.flushes.load(Ordering::SeqCst),
            1,
            "nothing new was written"
        );
    }

    #[test]
    fn the_log_is_copied_back_beside_the_store_and_starts_again() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("db.sqlite");
        let log = folder.path().join("db.sqlite-wal");
        let mut store = sharing(folder.path());
        let copier = Checkpointer::open(&path).unwrap();
        let text = "x".repeat(20_000);
        let mut largest = 0;
        for round in 0..20 {
            for id in 0..20 {
                store
                    .write(Timestamp(1), |tx| tx.put("meta", id, &(round, &text)))
                    .unwrap();
            }
            assert!(copier.run().unwrap(), "nothing was writing meanwhile");
            let size = std::fs::metadata(&log).unwrap().len();
            if round == 1 {
                largest = size;
            }
            assert!(round < 2 || size <= largest * 2, "{size} after {largest}");
        }
    }

    #[test]
    fn writers_readers_and_copies_run_side_by_side() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("db.sqlite");
        let store = Arc::new(Mutex::new(sharing(folder.path())));
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let writers: Vec<_> = (0..4_u32)
                .map(|writer| {
                    let store = &store;
                    scope.spawn(move || {
                        for n in 0..50 {
                            let id = writer * 1000 + n;
                            let pending = put(&mut store.lock().unwrap(), id);
                            pending.wait().unwrap();
                        }
                    })
                })
                .collect();
            scope.spawn(|| {
                let copier = Checkpointer::open(&path).unwrap();
                while !done.load(Ordering::SeqCst) {
                    copier.run().unwrap();
                }
            });
            for writer in writers {
                writer.join().unwrap();
            }
            done.store(true, Ordering::SeqCst);
        });
        // What a power cut now would leave: both files as they are.
        for name in ["db.sqlite", "db.sqlite-wal"] {
            std::fs::copy(
                folder.path().join(name),
                folder.path().join(format!("cut-{name}")),
            )
            .unwrap();
        }
        let mut left =
            Store::open(folder.path().join("cut-db.sqlite"), Retention::default()).unwrap();
        assert_eq!(left.read(|r| r.list::<u32>("meta")).unwrap().len(), 200);
    }

    #[test]
    fn a_store_that_does_not_ask_flushes_inside_each_commit() {
        let folder = tempfile::tempdir().unwrap();
        let mut store = Store::open(folder.path().join("db.sqlite"), Retention::default()).unwrap();
        assert_eq!(synchronous(&store), 2);
        assert_eq!(put(&mut store, 1).wait(), Ok(()));
    }
}
