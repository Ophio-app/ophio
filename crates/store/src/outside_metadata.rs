// SPDX-License-Identifier: Apache-2.0
//! Optional metadata from T3 Code's local projections. Native files remain the
//! authority for whether a conversation exists and where it worked.

use std::{
    collections::HashMap,
    env,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use protocol::{
    capability::HarnessKind,
    outside::{OutsideProject, OutsideSource, OutsideStatus},
};
use rusqlite::{Connection, OpenFlags, config::DbConfig};

const DATABASE: &str = "statev2.sqlite";
const WAL: &str = "statev2.sqlite-wal";
const JOURNAL: &str = "statev2.sqlite-journal";
const ENVIRONMENT_ID: &str = "environment-id";
const SCHEMA_ERROR: &str =
    "This version of T3 Code stores conversations in a format Øphio does not recognize.";
const READ_ERROR: &str = "Øphio could not read T3 Code’s conversation database.";
const BUSY_ERROR: &str = "T3 Code’s conversation database is changing. Try again in a moment.";
// Do not let an optional lookup copy an arbitrarily large database to disk.
const MAX_COPY_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct T3Snapshot {
    threads: HashMap<HarnessKind, HashMap<String, T3Thread>>,
    pub projects: Vec<OutsideProject>,
}

impl T3Snapshot {
    pub fn lookup(&self, harness: HarnessKind, native_id: &str) -> Option<&T3Thread> {
        self.threads.get(&harness)?.get(native_id)
    }
}

#[derive(Debug)]
pub struct T3Thread {
    pub source: OutsideSource,
    pub title: Option<String>,
    pub status: Option<OutsideStatus>,
    pub open_link: Option<String>,
}

/// A missing install is not an error. An unreadable or unfamiliar database
/// does not prevent the caller from offering native conversations without T3 metadata.
pub fn read() -> Result<T3Snapshot, String> {
    let home = env::var_os("T3CODE_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".t3")));
    home.map_or_else(
        || Ok(T3Snapshot::default()),
        |home| read_at(&home.join("userdata")),
    )
}

fn read_at(userdata: &Path) -> Result<T3Snapshot, String> {
    let Some(copy) = copy_database(userdata).map_err(str::to_owned)? else {
        return Ok(T3Snapshot::default());
    };
    let connection =
        Connection::open_with_flags(copy.path().join(DATABASE), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| READ_ERROR)?;
    connection
        .busy_timeout(Duration::ZERO)
        .map_err(|_| READ_ERROR)?;
    connection
        .set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(|_| READ_ERROR)?;
    let environment_id = read_environment_id(userdata);
    read_projections(&connection, environment_id.as_deref()).map_err(str::to_owned)
}

// Even a SQLite read-only connection may create or update WAL/SHM sidecars.
// Never give SQLite the live paths. Copy only the main file and WAL into our own temporary directory, with no SQLite locks on T3's files.
// If either input changed during the copy, discard it instead of guessing
// whether a concurrent write, checkpoint, or close produced a coherent pair.
fn copy_database(userdata: &Path) -> Result<Option<SnapshotDir>, &'static str> {
    let db_path = userdata.join(DATABASE);
    let wal_path = userdata.join(WAL);
    let journal_path = userdata.join(JOURNAL);
    let Some(db) = open_input(&db_path).map_err(|_| READ_ERROR)? else {
        return Ok(None);
    };
    let wal = open_input(&wal_path).map_err(|_| READ_ERROR)?;
    if metadata_if_present(&journal_path)
        .map_err(|_| READ_ERROR)?
        .is_some()
    {
        return Err(BUSY_ERROR);
    }
    if db
        .metadata
        .len()
        .saturating_add(wal.as_ref().map_or(0, |wal| wal.metadata.len()))
        > MAX_COPY_BYTES
    {
        return Err("T3 Code’s conversation database is too large for Øphio to read safely.");
    }
    let copy = SnapshotDir::create().map_err(|_| READ_ERROR)?;
    let copied = copy_file(&db, &copy.path().join(DATABASE)).and_then(|()| {
        wal.as_ref()
            .map_or(Ok(()), |wal| copy_file(wal, &copy.path().join(WAL)))
    });
    // Windows may delay updating the write timestamp while T3 still has a
    // file open. Check the contents in reverse copy order as well there.
    #[cfg(not(unix))]
    if copied.is_ok() {
        if let Some(wal) = &wal {
            verify_copy(wal, &copy.path().join(WAL)).map_err(|_| BUSY_ERROR)?;
        }
        verify_copy(&db, &copy.path().join(DATABASE)).map_err(|_| BUSY_ERROR)?;
    }
    let current_db = metadata_if_present(&db_path).map_err(|_| READ_ERROR)?;
    let current_wal = metadata_if_present(&wal_path).map_err(|_| READ_ERROR)?;
    let stable = current_db.is_some_and(|current| same_file(&db.metadata, &current))
        && match (&wal, &current_wal) {
            (None, None) => true,
            (Some(old), Some(current)) => same_file(&old.metadata, current),
            _ => false,
        }
        && journal_path
            .metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
    if !stable {
        return Err(BUSY_ERROR);
    }
    copied.map_err(|_| READ_ERROR)?;
    Ok(Some(copy))
}

/// The snapshot may contain private T3 settings. Create the directory with
/// private permissions before opening any copy, and clean it up on every path.
struct SnapshotDir(PathBuf);

impl SnapshotDir {
    fn create() -> io::Result<Self> {
        let path = env::temp_dir().join(format!("ophio-t3-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SnapshotDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn metadata_if_present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct Input {
    file: File,
    metadata: Metadata,
}

fn open_input(path: &Path) -> io::Result<Option<Input>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    Ok(Some(Input { file, metadata }))
}

fn same_file(before: &Metadata, after: &Metadata) -> bool {
    if !after.is_file()
        || before.len() != after.len()
        || !before
            .modified()
            .is_ok_and(|before| after.modified().is_ok_and(|after| before == after))
    {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        before.dev() == after.dev()
            && before.ino() == after.ino()
            && before.ctime() == after.ctime()
            && before.ctime_nsec() == after.ctime_nsec()
    }
    #[cfg(not(unix))]
    {
        before
            .created()
            .is_ok_and(|before| after.created().is_ok_and(|after| before == after))
    }
}

fn copy_file(input: &Input, destination: &Path) -> io::Result<()> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut destination = options.open(destination)?;
    #[cfg(target_os = "linux")]
    if rustix::fs::ioctl_ficlone(&destination, &input.file).is_ok() {
        if destination.metadata()?.len() != input.metadata.len() {
            return Err(io::Error::other("Source size changed"));
        }
        return Ok(());
    }
    // Only copy the length captured at open, even if a writer grows the WAL.
    let copied = io::copy(
        &mut (&input.file).take(input.metadata.len()),
        &mut destination,
    )?;
    if copied != input.metadata.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn verify_copy(input: &Input, destination: &Path) -> io::Result<()> {
    use std::io::Seek;

    let mut live = &input.file;
    live.rewind()?;
    let mut copy = File::open(destination)?;
    let mut remaining = input.metadata.len();
    let mut live_buffer = [0u8; 16 * 1024];
    let mut copied_buffer = [0u8; 16 * 1024];
    while remaining > 0 {
        let len = remaining.min(live_buffer.len() as u64) as usize;
        live.read_exact(&mut live_buffer[..len])?;
        copy.read_exact(&mut copied_buffer[..len])?;
        if live_buffer[..len] != copied_buffer[..len] {
            return Err(io::Error::other("Source contents changed"));
        }
        remaining -= len as u64;
    }
    Ok(())
}

// Migration 55 creates the V2 tables (including the Foundation driver column),
// and migration 76 adds project archiving. Accept newer or additive schemas as
// long as the projection tables and the columns we use still match.
const MIGRATIONS: &str = "SELECT count(*) FROM effect_sql_migrations
    WHERE (migration_id = 55 AND name = 'OrchestrationV2')
       OR (migration_id = 76 AND name = 'ProjectionProjectsPinArchive')";
const TABLES: &str = "SELECT count(*) FROM pragma_table_list
    WHERE schema = 'main' AND type = 'table' AND name IN (
        'effect_sql_migrations', 'projection_projects',
        'orchestration_v2_projection_threads', 'orchestration_v2_projection_provider_threads',
        'orchestration_v2_projection_runs', 'orchestration_v2_projection_runtime_requests')";
const PROJECTS: &str = "SELECT p.workspace_root, p.title FROM projection_projects AS p
    WHERE p.deleted_at IS NULL AND p.archived_at IS NULL
      AND length(p.workspace_root) <= 4096 AND length(p.title) <= 4096
    ORDER BY p.title COLLATE NOCASE, p.workspace_root, p.project_id LIMIT 512";
const THREADS: &str = "SELECT t.thread_id, t.title, p.driver, p.payload_json,
    (SELECT r.status FROM orchestration_v2_projection_runs AS r
        WHERE r.provider_thread_id = p.provider_thread_id AND r.thread_id = t.thread_id
        ORDER BY r.ordinal DESC LIMIT 1),
    COALESCE(p.provider_thread_id = t.active_provider_thread_id AND EXISTS (
        SELECT 1 FROM orchestration_v2_projection_runtime_requests AS q
        WHERE q.thread_id = t.thread_id AND q.status = 'pending'
          AND q.kind IN ('command', 'file-read', 'file-change', 'mcp-elicitation', 'permission', 'user_input')
    ), 0), p.status, t.archived_at IS NOT NULL
    FROM orchestration_v2_projection_provider_threads AS p
    JOIN orchestration_v2_projection_threads AS t ON t.thread_id = p.thread_id
    WHERE p.driver IN ('claudeAgent', 'codex') AND p.owner_node_id IS NULL
      AND length(p.payload_json) <= 65536 AND length(t.title) <= 4096
      AND length(t.thread_id) <= 256
      AND t.deleted_at IS NULL
    ORDER BY COALESCE(p.provider_thread_id = t.active_provider_thread_id, 0) DESC,
        t.updated_at DESC, p.updated_at DESC, t.thread_id, p.provider_thread_id LIMIT 4096";

fn read_projections(
    connection: &Connection,
    environment_id: Option<&str>,
) -> Result<T3Snapshot, &'static str> {
    let count = |sql| {
        connection
            .query_row(sql, [], |row| row.get::<_, u32>(0))
            .map_err(|_| SCHEMA_ERROR)
    };
    if count(TABLES)? != 6 || count(MIGRATIONS)? != 2 {
        return Err(SCHEMA_ERROR);
    }
    let mut projects = connection.prepare(PROJECTS).map_err(|_| SCHEMA_ERROR)?;
    let mut threads = connection.prepare(THREADS).map_err(|_| SCHEMA_ERROR)?;
    let mut snapshot = T3Snapshot::default();
    for project in projects
        .query_map([], |row| {
            Ok(OutsideProject {
                host_path: row.get(0)?,
                name: row.get(1)?,
                source: OutsideSource::T3Code,
            })
        })
        .map_err(|_| READ_ERROR)?
    {
        let project = project.map_err(|_| READ_ERROR)?;
        if Path::new(&project.host_path).is_absolute() && !project.name.trim().is_empty() {
            snapshot.projects.push(project);
        }
    }
    let rows = threads
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, bool>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, bool>(7)?,
            ))
        })
        .map_err(|_| READ_ERROR)?;
    for row in rows {
        let (id, title, driver, payload, run, pending, provider_status, archived) =
            row.map_err(|_| READ_ERROR)?;
        let harness = match driver.as_str() {
            "claudeAgent" => HarnessKind::ClaudeCode,
            "codex" => HarnessKind::Codex,
            _ => continue,
        };
        let Ok(payload) = serde_json::from_str::<serde_json::Value>(&payload) else {
            continue;
        };
        let Some(native_id) = payload
            .pointer("/nativeThreadRef/nativeId")
            .and_then(|id| id.as_str())
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        // The first row wins: prefer an app's active binding, then its newest
        // thread if the same native conversation was attached more than once.
        snapshot
            .threads
            .entry(harness)
            .or_default()
            .entry(native_id.to_owned())
            .or_insert_with(|| T3Thread {
                source: OutsideSource::T3Code,
                title: (!title.trim().is_empty()).then_some(title),
                status: status(run.as_deref(), pending, &provider_status, archived),
                open_link: environment_id
                    .and_then(|environment_id| hosted_link(environment_id, &id)),
            });
    }
    Ok(snapshot)
}

fn status(
    run: Option<&str>,
    pending: bool,
    provider: &str,
    archived: bool,
) -> Option<OutsideStatus> {
    match (archived, pending, run, provider) {
        (true, _, _, _) => Some(OutsideStatus::Finished),
        (_, true, _, _) | (_, _, Some("waiting"), _) => Some(OutsideStatus::WaitingForYou),
        (_, _, Some("preparing" | "queued" | "starting" | "running"), _) => {
            Some(OutsideStatus::Working)
        }
        (_, _, Some("completed" | "interrupted" | "failed" | "cancelled" | "rolled_back"), _) => {
            Some(OutsideStatus::Finished)
        }
        (_, _, None, "active") => Some(OutsideStatus::Working),
        (_, _, None, "not_loaded" | "idle" | "archived" | "closed" | "error") => {
            Some(OutsideStatus::Finished)
        }
        _ => None,
    }
}

fn read_environment_id(userdata: &Path) -> Option<String> {
    let input = open_input(&userdata.join(ENVIRONMENT_ID)).ok()??;
    // T3 normally writes a UUID here. Do not read an unbounded custom file.
    let mut id = String::new();
    if input.file.take(257).read_to_string(&mut id).ok()? > 256 {
        return None;
    }
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn hosted_link(environment_id: &str, thread_id: &str) -> Option<String> {
    use std::fmt::Write;

    // T3 percent-encodes punctuation even when URL-safe. Reject dot-only
    // paths since a URL parser would normalize away those encoded segments.
    fn push_segment(mut url: String, segment: &str) -> Option<String> {
        if segment.is_empty() || matches!(segment, "." | "..") || segment.contains(char::is_control)
        {
            return None;
        }
        for byte in segment.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
                url.push(char::from(byte));
            } else {
                write!(url, "%{byte:02X}").ok()?;
            }
        }
        Some(url)
    }
    let mut base = push_segment("https://app.t3.codes/threads/".into(), environment_id)?;
    base.push('/');
    push_segment(base, thread_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    // The projections used here follow T3's migrations 005, 055 (including
    // Foundation), and 076. No T3 application or native conversation is used.
    const SCHEMA: &str = "
        CREATE TABLE effect_sql_migrations (
          migration_id INTEGER PRIMARY KEY, created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
          name VARCHAR(255) NOT NULL
        );
        INSERT INTO effect_sql_migrations(migration_id, name) VALUES
          (5, 'Projections'), (55, 'OrchestrationV2'), (76, 'ProjectionProjectsPinArchive');
        CREATE TABLE projection_projects (
          project_id TEXT PRIMARY KEY, title TEXT NOT NULL, workspace_root TEXT NOT NULL,
          default_model TEXT, scripts_json TEXT NOT NULL, created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL, deleted_at TEXT, pinned_at TEXT, archived_at TEXT
        );
        CREATE TABLE orchestration_v2_projection_threads (
          thread_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, title TEXT NOT NULL,
          default_provider TEXT NOT NULL, runtime_mode TEXT NOT NULL, interaction_mode TEXT NOT NULL,
          active_provider_thread_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
          archived_at TEXT, deleted_at TEXT, payload_json TEXT NOT NULL, provider_instance_id TEXT
        );
        CREATE TABLE orchestration_v2_projection_provider_threads (
          provider_thread_id TEXT PRIMARY KEY, thread_id TEXT, owner_node_id TEXT, provider TEXT NOT NULL,
          provider_session_id TEXT, status TEXT NOT NULL, first_run_ordinal INTEGER, last_run_ordinal INTEGER,
          updated_at TEXT NOT NULL, payload_json TEXT NOT NULL, driver TEXT, provider_instance_id TEXT
        );
        CREATE TABLE orchestration_v2_projection_runs (
          run_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, ordinal INTEGER NOT NULL, provider TEXT NOT NULL,
          provider_thread_id TEXT, status TEXT NOT NULL, requested_at TEXT NOT NULL, completed_at TEXT,
          payload_json TEXT NOT NULL, provider_instance_id TEXT
        );
        CREATE TABLE orchestration_v2_projection_runtime_requests (
          runtime_request_id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, node_id TEXT NOT NULL,
          provider_turn_id TEXT, kind TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL,
          resolved_at TEXT, payload_json TEXT NOT NULL
        );
    ";

    const FIXTURES: &str = r#"
        INSERT INTO orchestration_v2_projection_threads VALUES
          ('app:claude/t1.', 'a', 'Review test failures', 'claude-work', 'supervised', 'default',
              'cl', '2026-11-01', '2026-11-02', NULL, NULL, '{}', 'claude-work'),
          ('app-codex', 'a', 'Continue implementation', 'codex-work', 'supervised', 'default',
              'cx', '2026-11-01', '2026-11-03', NULL, NULL, '{}', 'codex-work'),
          ('app-old', 'a', 'An older import', 'claude-work', 'supervised', 'default',
              NULL, '2026-11-01', '2026-11-04', NULL, NULL, '{}', 'claude-work'),
          ('app-deleted', 'a', 'Deleted', 'codex-work', 'supervised', 'default',
              'deleted', '2026-11-01', '2026-11-04', NULL, '2026-11-04', '{}', 'codex-work');
        INSERT INTO orchestration_v2_projection_provider_threads VALUES
          ('cl', 'app:claude/t1.', NULL, 'claude-work', NULL, 'active', NULL, NULL,
              '2026-11-02', '{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"same-native-id","strength":"strong"}}', 'claudeAgent', 'claude-work'),
          ('cx', 'app-codex', NULL, 'codex-work', NULL, 'active', NULL, NULL,
              '2026-11-03', '{"nativeThreadRef":{"driver":"codex","nativeId":"same-native-id","strength":"strong"}}', 'codex', 'codex-work'),
          ('old', 'app-old', NULL, 'claude-work', NULL, 'idle', NULL, NULL,
              '2026-11-04', '{"nativeThreadRef":{"driver":"claudeAgent","nativeId":"same-native-id","strength":"strong"}}', 'claudeAgent', 'claude-work'),
          ('helper', 'app-codex', 'child-node', 'codex-work', NULL, 'active', NULL, NULL,
              '2026-11-04', '{"nativeThreadRef":{"nativeId":"child"}}', 'codex', 'codex-work'),
          ('unsupported', 'app-codex', NULL, 'pi', NULL, 'idle', NULL, NULL,
              '2026-11-04', '{"nativeThreadRef":{"nativeId":"unsupported"}}', 'pi', 'pi'),
          ('deleted', 'app-deleted', NULL, 'codex-work', NULL, 'idle', NULL, NULL,
              '2026-11-04', '{"nativeThreadRef":{"nativeId":"deleted"}}', 'codex', 'codex-work'),
          ('malformed', 'app-codex', NULL, 'codex-work', NULL, 'idle', NULL, NULL,
              '2026-11-04', 'malformed json', 'codex', 'codex-work'),
          ('imported', 'app-codex', NULL, 'codex-work', NULL, 'not_loaded', NULL, NULL,
              '2026-11-01', '{"nativeThreadRef":{"nativeId":"historical"}}', 'codex', 'codex-work');
        INSERT INTO orchestration_v2_projection_runs VALUES
          ('r1', 'app:claude/t1.', 1, 'claude-work', 'cl', 'completed', '2026-11-02', '2026-11-02', '{}', 'claude-work'),
          ('r2', 'app:claude/t1.', 2, 'claude-work', 'cl', 'running', '2026-11-02', NULL, '{}', 'claude-work'),
          ('r3', 'app-codex', 1, 'codex-work', 'cx', 'running', '2026-11-03', NULL, '{}', 'codex-work');
        INSERT INTO orchestration_v2_projection_runtime_requests VALUES
          ('approval', 'app:claude/t1.', 'root', NULL, 'file-change', 'pending', '2026-11-02', NULL, '{}'),
          ('resolved', 'app-codex', 'root', NULL, 'command', 'resolved', '2026-11-03', '2026-11-03', '{}'),
          ('internal', 'app-codex', 'root', NULL, 'dynamic_tool_call', 'pending', '2026-11-03', NULL, '{}');
    "#;

    fn fixtures(connection: &Connection, root: &Path) {
        connection.execute_batch(FIXTURES).unwrap();
        for (id, title, path, deleted, archived) in [
            ("a", "Shared project", root.join("shared"), None, None),
            (
                "b",
                "Archived project",
                root.join("archived"),
                None,
                Some("yesterday"),
            ),
            (
                "c",
                "Deleted project",
                root.join("deleted"),
                Some("yesterday"),
                None,
            ),
            (
                "d",
                "Relative project",
                PathBuf::from("relative"),
                None,
                None,
            ),
        ] {
            connection.execute(
                "INSERT INTO projection_projects VALUES (?1, ?2, ?3, NULL, '[]', '2026-11-01', '2026-11-01', ?4, NULL, ?5)",
                params![id, title, path.to_str().unwrap(), deleted, archived],
            ).unwrap();
        }
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn reads_native_ids_titles_status_links_and_projects() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join(DATABASE);
        let connection = Connection::open(&database).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        fixtures(&connection, dir.path());
        drop(connection);
        fs::write(dir.path().join(ENVIRONMENT_ID), " env.1\n").unwrap();

        let snapshot = read_at(dir.path()).unwrap();
        let claude = snapshot
            .lookup(HarnessKind::ClaudeCode, "same-native-id")
            .unwrap();
        assert_eq!(claude.source, OutsideSource::T3Code);
        assert_eq!(claude.title.as_deref(), Some("Review test failures"));
        assert_eq!(claude.status, Some(OutsideStatus::WaitingForYou));
        assert_eq!(
            claude.open_link.as_deref(),
            Some("https://app.t3.codes/threads/env%2E1/app%3Aclaude%2Ft1%2E")
        );
        let codex = snapshot
            .lookup(HarnessKind::Codex, "same-native-id")
            .unwrap();
        assert_eq!(codex.title.as_deref(), Some("Continue implementation"));
        assert_eq!(codex.status, Some(OutsideStatus::Working));
        assert_eq!(
            codex.open_link.as_deref(),
            Some("https://app.t3.codes/threads/env%2E1/app-codex")
        );
        assert_eq!(
            snapshot
                .lookup(HarnessKind::Codex, "historical")
                .unwrap()
                .status,
            Some(OutsideStatus::Finished)
        );
        assert!(snapshot.lookup(HarnessKind::Codex, "deleted").is_none());
        assert!(snapshot.lookup(HarnessKind::Codex, "child").is_none());
        assert!(snapshot.lookup(HarnessKind::Pi, "unsupported").is_none());
        assert_eq!(
            snapshot.projects,
            vec![OutsideProject {
                host_path: dir.path().join("shared").to_str().unwrap().into(),
                name: "Shared project".into(),
                source: OutsideSource::T3Code,
            }]
        );
        assert_eq!(file_names(dir.path()), [ENVIRONMENT_ID, DATABASE]);
    }

    #[test]
    fn reads_committed_wal_without_reading_uncommitted_rows_or_changing_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join(DATABASE);
        let wal = dir.path().join(WAL);
        let shm = dir.path().join("statev2.sqlite-shm");
        let connection = Connection::open(&main).unwrap();
        connection
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        fixtures(&connection, dir.path());
        connection.execute_batch("BEGIN IMMEDIATE; UPDATE orchestration_v2_projection_threads SET title = 'Uncommitted';").unwrap();
        let before = [&main, &wal, &shm].map(|path| fs::read(path).unwrap());

        let snapshot = read_at(dir.path()).unwrap();
        let claude = snapshot
            .lookup(HarnessKind::ClaudeCode, "same-native-id")
            .unwrap();
        assert_eq!(claude.title.as_deref(), Some("Review test failures"));
        assert_eq!(claude.open_link, None);
        assert_eq!(
            [&main, &wal, &shm].map(|path| fs::read(path).unwrap()),
            before
        );
        connection.execute_batch("ROLLBACK").unwrap();
        drop(connection);

        assert_eq!(file_names(dir.path()), [DATABASE]);
        let before = fs::read(&main).unwrap();
        assert!(
            read_at(dir.path())
                .unwrap()
                .lookup(HarnessKind::ClaudeCode, "same-native-id")
                .is_some()
        );
        assert_eq!(file_names(dir.path()), [DATABASE]);
        assert_eq!(fs::read(main).unwrap(), before);
    }

    #[test]
    fn missing_database_is_optional_and_never_created() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = read_at(dir.path()).unwrap();
        assert!(snapshot.projects.is_empty());
        assert!(snapshot.threads.is_empty());
        assert!(file_names(dir.path()).is_empty());
    }

    #[test]
    fn rejects_unrecognized_schema_before_reading_projections() {
        let dir = tempfile::tempdir().unwrap();
        let connection = Connection::open(dir.path().join(DATABASE)).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch(
                "UPDATE effect_sql_migrations SET name = 'AnotherBuild' WHERE migration_id = 55;",
            )
            .unwrap();
        assert_eq!(read_at(dir.path()).unwrap_err(), SCHEMA_ERROR);
        connection.execute_batch("UPDATE effect_sql_migrations SET name = 'OrchestrationV2' WHERE migration_id = 55;
            ALTER TABLE orchestration_v2_projection_provider_threads RENAME COLUMN driver TO renamed_driver;").unwrap();
        assert_eq!(read_at(dir.path()).unwrap_err(), SCHEMA_ERROR);
    }

    #[test]
    fn declines_a_database_with_a_rollback_journal_and_does_not_recover_it() {
        let dir = tempfile::tempdir().unwrap();
        let connection = Connection::open(dir.path().join(DATABASE)).unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM effect_sql_migrations;")
            .unwrap();
        let before = fs::read(dir.path().join(JOURNAL)).unwrap();
        assert_eq!(read_at(dir.path()).unwrap_err(), BUSY_ERROR);
        assert_eq!(fs::read(dir.path().join(JOURNAL)).unwrap(), before);
    }

    #[test]
    fn status_and_link_do_not_guess_on_unknown_values() {
        assert_eq!(status(Some("new-status"), false, "active", false), None);
        assert_eq!(
            status(Some("waiting"), false, "active", false),
            Some(OutsideStatus::WaitingForYou)
        );
        assert_eq!(
            status(Some("running"), true, "active", true),
            Some(OutsideStatus::Finished)
        );
        assert_eq!(hosted_link("env", ".."), None);
        assert_eq!(hosted_link("env\nother", "thread"), None);
        assert_eq!(
            hosted_link("env", "thread?#").as_deref(),
            Some("https://app.t3.codes/threads/env/thread%3F%23")
        );
    }
}
