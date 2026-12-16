// SPDX-License-Identifier: Apache-2.0
//! Bounded native process and session metadata for the observed sessions view.
use crate::{
    claude_sessions::list_recent_claude_sessions,
    outside_native::{
        self, Selection, canonical_id, file_timestamp, open_regular, plain_directory, plain_file,
    },
};
use async_trait::async_trait;
use ports::{
    HarnessError,
    harness::{
        AgentProcess, AgentProcessTable, AgentSessionRecord, AgentSessionScan, AgentSessionSource,
        ChildStopResult, OutsideNative, OutsideNativeScan,
    },
};
#[cfg(target_os = "linux")]
use protocol::model::ChildState;
use protocol::{capability::HarnessKind, outside::OutsideMessage, time::Timestamp};
use serde::Deserialize;
use std::{
    collections::BinaryHeap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const MAX_RECORDS: usize = 128;
pub(crate) const MAX_ENTRIES: usize = 2048;
pub(crate) const MAX_METADATA: u64 = 256 * 1024;

#[derive(Debug)]
pub(crate) struct NativeSessions {
    codex_home: Option<PathBuf>,
    claude_home: Option<PathBuf>,
    processes: Arc<dyn AgentProcessTable>,
    scanning: Arc<tokio::sync::Mutex<()>>,
}
impl NativeSessions {
    pub(crate) fn new(codex_home: Option<PathBuf>, claude_home: Option<PathBuf>) -> Self {
        Self {
            codex_home,
            claude_home,
            processes: Arc::new(NativeProcesses),
            scanning: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_process_table(mut self, table: Arc<dyn AgentProcessTable>) -> Self {
        self.processes = table;
        self
    }

    async fn outside_read<T: Send + 'static>(
        &self,
        work: impl FnOnce(
            Option<&Path>,
            Option<&Path>,
            &dyn AgentProcessTable,
        ) -> Result<T, HarnessError>
        + Send
        + 'static,
    ) -> Result<T, HarnessError> {
        // Serialize reads while allowing overlapping list and preview requests
        // to wait for the earlier one instead of failing spuriously.
        let guard = self.scanning.clone().lock_owned().await;
        let codex_home = self.codex_home.clone();
        let claude_home = self.claude_home.clone();
        let processes = self.processes.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            work(
                codex_home.as_deref(),
                claude_home.as_deref(),
                processes.as_ref(),
            )
        })
        .await
        .map_err(|_| HarnessError::Protocol("Outside conversation reader failed".into()))?
    }
}
#[async_trait]
impl AgentSessionSource for NativeSessions {
    async fn scan(&self) -> Result<AgentSessionScan, HarnessError> {
        let guard =
            self.scanning.clone().try_lock_owned().map_err(|_| {
                HarnessError::Protocol("An observation is still in progress".into())
            })?;
        let codex_home = self.codex_home.clone();
        let claude_home = self.claude_home.clone();
        let processes = self.processes.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let mut scan = AgentSessionScan { processes: processes.processes()?, ..AgentSessionScan::default() };
            scan.coverage.push("Only session metadata is collected: bounded Claude Code samples, older indexes, and Codex rollout headers. Unmatched records do not prove a session is running.".into());
            if let Some(claude_home) = claude_home {
                let kind = HarnessKind::ClaudeCode;
                match list_recent_claude_sessions(&claude_home) {
                    Ok(listing) => {
                        metadata_coverage(&mut scan, kind, Some(listing.limited));
                        scan.records.extend(listing.sessions.into_iter().map(|session| AgentSessionRecord {
                            harness: kind,
                            session_id: session.session_id,
                            cwd: session.cwd,
                            started_at: session.started_at,
                            last_activity: session.last_activity,
                        }));
                    }
                    Err(_) => metadata_coverage(&mut scan, kind, None),
                }
            }
            if let Some(codex_home) = codex_home {
                let kind = HarnessKind::Codex;
                match codex_records(&codex_home) {
                    Ok((records, limited)) => {
                        metadata_coverage(&mut scan, kind, Some(limited));
                        scan.records.extend(records);
                    }
                    Err(_) => metadata_coverage(&mut scan, kind, None),
                }
            }
            #[cfg(windows)]
            scan.coverage.push("Windows process working folders and outside process groups cannot be verified; session-record folders remain available.".into());
            Ok(scan)
        }).await.map_err(|_| HarnessError::Protocol("Session observer worker failed".into()))?
    }
    async fn outside_scan(&self, now: Timestamp) -> Result<OutsideNativeScan, HarnessError> {
        self.outside_read(move |codex_home, claude, processes| {
            Ok(outside_native::scan(codex_home, claude, processes, now))
        })
        .await
    }

    async fn outside_find(
        &self,
        harness: HarnessKind,
        native_session: &str,
    ) -> Result<Option<OutsideNative>, HarnessError> {
        if !outside_native::supported(harness, native_session) {
            return Ok(None);
        }
        let id = native_session.to_owned();
        self.outside_read(move |codex_home, claude, processes| {
            Ok(
                outside_native::find(codex_home, claude, processes, harness, &id)?
                    .map(|(record, _)| record),
            )
        })
        .await
    }

    async fn outside_preview(
        &self,
        harness: HarnessKind,
        native_session: &str,
        before: Option<Timestamp>,
    ) -> Result<Option<(OutsideNative, Vec<OutsideMessage>, bool)>, HarnessError> {
        if !outside_native::supported(harness, native_session) {
            return Ok(None);
        }
        let id = native_session.to_owned();
        self.outside_read(move |codex_home, claude, processes| {
            let Some((record, mut file)) =
                outside_native::find(codex_home, claude, processes, harness, &id)?
            else {
                return Ok(None);
            };
            let (messages, truncated) =
                crate::outside_preview::messages(harness, &mut file, before)?;
            Ok(Some((record, messages, truncated)))
        })
        .await
    }

    async fn stop(&self, process: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        let processes = self.processes.clone();
        let process = process.clone();
        tokio::task::spawn_blocking(move || processes.stop_group(&process))
            .await
            .map_err(|_| HarnessError::Protocol("Outside process Stop worker failed".into()))?
    }
}

fn metadata_coverage(scan: &mut AgentSessionScan, kind: HarnessKind, limited: Option<bool>) {
    let message = match limited {
        Some(true) => format!(
            "{kind:?} metadata scan reached its bounded limit; older sessions may be absent"
        ),
        Some(false) => return,
        None => format!(
            "{kind:?} session metadata could not be read; process observations remain available"
        ),
    };
    scan.coverage.push(message);
}

#[derive(Deserialize)]
struct CodexHeader {
    #[serde(rename = "type")]
    kind: String,
    timestamp: Option<String>,
    payload: CodexMetadata,
}
#[derive(Deserialize)]
struct CodexMetadata {
    id: String,
    cwd: PathBuf,
    timestamp: Option<String>,
    originator: Option<String>,
    source: Option<serde_json::Value>,
    title: Option<String>,
    thread_name: Option<String>,
    git: Option<CodexGit>,
}
#[derive(Deserialize)]
struct CodexGit {
    branch: Option<String>,
}

pub(crate) struct CodexSession {
    pub(crate) record: AgentSessionRecord,
    pub(crate) originator: Option<String>,
    pub(crate) source: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) branch: Option<String>,
}

pub(crate) fn timestamp(value: Option<&str>) -> Option<Timestamp> {
    let parsed =
        time::OffsetDateTime::parse(value?, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(parsed.unix_timestamp_nanos() / 1_000_000)
        .ok()
        .map(Timestamp)
}
struct CodexCandidate {
    folders: Vec<OsString>,
    name: OsString,
    modified: Option<std::time::SystemTime>,
}

fn codex_filename_id(name: &str) -> Option<&str> {
    let stem = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let start = stem.len().checked_sub(36)?;
    let id = stem.get(start..)?;
    (canonical_id(id) && (start == 0 || stem.as_bytes()[start - 1] == b'-')).then_some(id)
}

fn codex_candidates(
    codex_home: &Path,
    selection: Selection<'_>,
) -> io::Result<(Vec<CodexCandidate>, bool)> {
    if !codex_home.is_absolute() || !plain_directory(codex_home)? {
        return Ok((Vec::new(), false));
    }
    let root = codex_home.join("sessions");
    let mut candidates = Vec::new();
    // Real Codex directories are year/month/day. Visit newer dates first if
    // the entry budget runs out, but rank matching files by actual activity.
    let mut pending = BinaryHeap::from([Vec::<OsString>::new()]);
    let mut remaining = MAX_ENTRIES;
    let mut limited = false;
    'directories: while let Some(folders) = pending.pop() {
        let directory = folders
            .iter()
            .fold(root.clone(), |path, part| path.join(part));
        if !plain_directory(&directory)? {
            continue;
        }
        for entry in fs::read_dir(&directory)? {
            if remaining == 0 {
                limited = true;
                break 'directories;
            }
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            let Ok(metadata) = entry.path().symlink_metadata() else {
                continue;
            };
            let name = entry.file_name();
            if metadata.is_dir() && folders.len() < 4 {
                if plain_directory(&entry.path()).unwrap_or(false) {
                    let mut child = folders.clone();
                    child.push(name);
                    pending.push(child);
                }
                continue;
            }
            let modified = metadata.modified().ok();
            if !plain_file(&metadata) || !selection.accepts_modified(modified) {
                continue;
            }
            let Some(filename) = name.to_str() else {
                continue;
            };
            let matches = if selection.is_observed() {
                filename.starts_with("rollout") && filename.ends_with(".jsonl")
            } else {
                codex_filename_id(filename).is_some_and(|id| selection.accepts_id(id))
            };
            if matches {
                candidates.push(CodexCandidate {
                    folders: folders.clone(),
                    name,
                    modified,
                });
            }
        }
    }
    candidates.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.folders.cmp(&b.folders))
            .then_with(|| a.name.cmp(&b.name))
    });
    limited |= candidates.len() > MAX_RECORDS;
    candidates.truncate(MAX_RECORDS);
    Ok((candidates, limited))
}

fn read_codex_candidate(
    codex_home: &Path,
    candidate: &CodexCandidate,
    selection: Selection<'_>,
) -> io::Result<(Option<(CodexSession, File)>, bool)> {
    let mut folders = vec![OsStr::new("sessions")];
    folders.extend(candidate.folders.iter().map(OsString::as_os_str));
    let mut file = open_regular(codex_home, &folders, &candidate.name)?;
    let metadata = file.metadata()?;
    if !selection.accepts_modified(metadata.modified().ok()) {
        return Ok((None, false));
    }
    let mut line = Vec::new();
    // Read at most the header budget. No conversation rows are parsed.
    BufReader::with_capacity(4096, file.by_ref().take(MAX_METADATA + 1))
        .read_until(b'\n', &mut line)?;
    if line.strip_suffix(b"\n").unwrap_or(&line).len() as u64 > MAX_METADATA {
        return Ok((None, true));
    }
    let Ok(header) = serde_json::from_slice::<CodexHeader>(&line) else {
        return Ok((None, false));
    };
    let row = header.payload;
    let mut source = None;
    if !selection.is_observed() {
        if codex_filename_id(candidate.name.to_str().unwrap_or_default()) != Some(row.id.as_str())
            || matches!(
                row.originator.as_deref(),
                Some(ports::PROGRAM_NAME | ports::EARLIER_PROGRAM_NAME)
            )
            || row
                .source
                .as_ref()
                .is_some_and(|value| value.get("subagent").is_some())
        {
            return Ok((None, false));
        }
        source = row
            .source
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
    }
    if header.kind != "session_meta" || !selection.accepts_id(&row.id) || !row.cwd.is_absolute() {
        return Ok((None, false));
    }
    let bounded = |value: Option<String>, limit: usize| {
        value.filter(|text| !text.trim().is_empty() && text.len() <= limit)
    };
    Ok((
        Some((
            CodexSession {
                record: AgentSessionRecord {
                    harness: HarnessKind::Codex,
                    session_id: row.id,
                    cwd: row.cwd,
                    started_at: timestamp(row.timestamp.as_deref().or(header.timestamp.as_deref())),
                    last_activity: metadata.modified().ok().and_then(file_timestamp),
                },
                originator: bounded(row.originator, 128),
                source: bounded(source, 128),
                title: bounded(row.title, 1024).or_else(|| bounded(row.thread_name, 1024)),
                branch: bounded(row.git.and_then(|git| git.branch), 256),
            },
            file,
        )),
        false,
    ))
}

fn read_codex_sessions(
    codex_home: &Path,
    selection: Selection<'_>,
) -> io::Result<(Vec<CodexSession>, bool)> {
    let codex_home: PathBuf = codex_home.components().collect();
    let (candidates, mut limited) = codex_candidates(&codex_home, selection)?;
    let mut sessions = Vec::new();
    for candidate in candidates {
        if let Ok((result, too_long)) = read_codex_candidate(&codex_home, &candidate, selection) {
            limited |= too_long;
            if let Some((session, _)) = result {
                sessions.push(session);
            }
        }
    }
    Ok((sessions, limited))
}

fn codex_records(codex_home: &Path) -> io::Result<(Vec<AgentSessionRecord>, bool)> {
    let (sessions, limited) = read_codex_sessions(codex_home, Selection::Observed)?;
    Ok((
        sessions.into_iter().map(|session| session.record).collect(),
        limited,
    ))
}

pub(crate) fn outside_codex_sessions(
    codex_home: &Path,
    cutoff: Timestamp,
) -> io::Result<(Vec<CodexSession>, bool)> {
    read_codex_sessions(codex_home, Selection::Recent(cutoff))
}

pub(crate) fn find_codex_session(
    codex_home: &Path,
    id: &str,
) -> io::Result<Option<(CodexSession, File)>> {
    if !canonical_id(id) {
        return Ok(None);
    }
    let codex_home: PathBuf = codex_home.components().collect();
    let selection = Selection::Exact(id);
    let (candidates, limited) = codex_candidates(&codex_home, selection)?;
    for candidate in candidates {
        if let Ok((Some(found), _)) = read_codex_candidate(&codex_home, &candidate, selection) {
            return Ok(Some(found));
        }
    }
    if limited {
        return Err(outside_native::lookup_limit());
    }
    Ok(None)
}

#[derive(Debug)]
struct NativeProcesses;
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct ProcessStat {
    parent: u32,
    group: u32,
    pub(crate) start: u64,
    pub(crate) zombie: bool,
}
#[cfg(target_os = "linux")]
pub(crate) fn process_stat(text: &str) -> Option<ProcessStat> {
    let (_, tail) = text.rsplit_once(") ")?;
    let fields: Vec<_> = tail.split_whitespace().take(20).collect();
    Some(ProcessStat {
        parent: fields.get(1)?.parse().ok()?,
        group: fields.get(2)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
        zombie: fields.first()? == &"Z",
    })
}
#[cfg(target_os = "linux")]
fn linux_table(
    all_users: bool,
) -> Result<std::collections::HashMap<u32, ProcessStat>, HarnessError> {
    use std::os::unix::fs::MetadataExt;
    let uid = rustix::process::getuid().as_raw();
    let mut table = std::collections::HashMap::new();
    for (index, entry) in std::fs::read_dir("/proc")?.enumerate() {
        if index >= 16384 {
            return Err(HarnessError::Protocol(
                "Process table exceeds the observation limit".into(),
            ));
        }
        let entry = entry?;
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if !all_users && !entry.metadata().is_ok_and(|m| m.uid() == uid) {
            continue;
        }
        match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(text) => {
                if let Some(stat) = process_stat(&text) {
                    table.insert(pid, stat);
                } else if all_users {
                    return Err(HarnessError::Protocol(
                        "A process-group member could not be checked".into(),
                    ));
                }
            }
            Err(error) if all_users && error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.into());
            }
            Err(_) => {}
        }
    }
    Ok(table)
}
#[cfg(target_os = "linux")]
impl AgentProcessTable for NativeProcesses {
    fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError> {
        let table = linux_table(false)?;
        let boot = std::fs::read_to_string("/proc/stat").ok().and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("btime ")?.parse::<u64>().ok())
        });
        let ticks = rustix::param::clock_ticks_per_second().max(1);
        let mut result = Vec::new();
        for (&pid, stat) in &table {
            if stat.zombie {
                continue;
            }
            let directory = PathBuf::from(format!("/proc/{pid}"));
            let Ok(executable) = std::fs::read_link(directory.join("exe")) else {
                continue;
            };
            let comm = std::fs::read_to_string(directory.join("comm")).unwrap_or_default();
            let name = executable
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let harness = match name {
                "codex" => HarnessKind::Codex,
                "claude" => HarnessKind::ClaudeCode,
                _ if comm.trim() == "claude"
                    && executable
                        .components()
                        .any(|part| part.as_os_str() == "claude") =>
                {
                    HarnessKind::ClaudeCode
                }
                _ => continue,
            };
            let mut ancestors = Vec::new();
            let mut parent = stat.parent;
            for _ in 0..64 {
                if parent == 0 || ancestors.contains(&parent) {
                    break;
                }
                ancestors.push(parent);
                let Some(stat) = table.get(&parent) else {
                    break;
                };
                parent = stat.parent;
            }
            result.push(AgentProcess {
                pid,
                ancestors,
                process_group: Some(stat.group),
                start_key: stat.start.to_string(),
                harness,
                executable,
                cwd: std::fs::read_link(directory.join("cwd")).ok(),
                started_at: boot
                    .and_then(|boot| {
                        boot.checked_mul(1000)?
                            .checked_add(stat.start.saturating_mul(1000) / ticks)
                    })
                    .and_then(|ms| i64::try_from(ms).ok())
                    .map(Timestamp),
            });
        }
        Ok(result)
    }
    fn stop_group(&self, process: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        let current = self.processes()?.into_iter().find(|p| p.pid == process.pid);
        let Some(current) = current else {
            return Ok(ChildStopResult { state: ChildState::Unknown, detail: "The observed group leader is no longer present; its process group and detached children are not verified".into() });
        };
        if current.start_key != process.start_key
            || current.executable != process.executable
            || current.process_group != Some(process.pid)
            || process.pid <= 1
        {
            return Err(HarnessError::Protocol(
                "Process identity or group changed; refresh and review the outside session again"
                    .into(),
            ));
        }
        let pid = i32::try_from(process.pid)
            .ok()
            .and_then(rustix::process::Pid::from_raw)
            .ok_or_else(|| HarnessError::Protocol("Invalid process identity".into()))?;
        // A signal goes only to a freshly verified group led by the reviewed
        // native agent. Never signal a shell/shared group or claim detached jobs.
        rustix::process::kill_process_group(pid, rustix::process::Signal::TERM)
            .map_err(std::io::Error::from)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if !linux_table(true)?
                .values()
                .any(|p| p.group == process.pid && !p.zombie)
            {
                return Ok(ChildStopResult { state: ChildState::Stopped, detail: "No live processes remain in the observed process group. Detached work and earlier file changes are not undone.".into() });
            }
            if std::time::Instant::now() >= deadline {
                return Ok(ChildStopResult { state: ChildState::Active, detail: "The process group is still present after the termination signal; check it in its terminal on the computer".into() });
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
}

#[cfg(target_os = "macos")]
#[path = "observed_macos.rs"]
mod macos;
#[cfg(target_os = "macos")]
impl AgentProcessTable for NativeProcesses {
    fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError> {
        macos::processes()
    }
    fn stop_group(&self, process: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        macos::stop_group(process)
    }
}

#[cfg(any(windows, test))]
#[path = "observed_windows.rs"]
mod windows;
#[cfg(windows)]
impl AgentProcessTable for NativeProcesses {
    fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError> {
        windows::processes()
    }
    fn stop_group(&self, _: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        Err(HarnessError::Unsupported("Windows cannot verify the outside agent’s process group. Stop it in its terminal on the computer.".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug)]
    struct FakeTable;
    impl AgentProcessTable for FakeTable {
        fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError> {
            Ok(vec![])
        }
        fn stop_group(&self, _: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
            Err(HarnessError::NotActive)
        }
    }
    #[tokio::test]
    async fn lists_current_and_legacy_claude_and_codex_metadata() {
        let home = tempfile::tempdir().unwrap();
        let claude_home = home.path().join("custom-claude");
        let claude = claude_home.join("projects/fixture");
        let codex_home = home.path().join("custom-codex");
        let codex = codex_home.join("sessions/2026/09/27");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let cwd = home.path().to_string_lossy();
        std::fs::write(claude.join("sessions-index.json"), serde_json::json!({"entries":[{"sessionId":"claude-session","projectPath":cwd,"created":"2026-09-27T12:00:00Z","modified":"2026-09-27T12:01:00Z","firstPrompt":"discarded field","summary":"discarded field"}]}).to_string()).unwrap();
        std::fs::write(codex.join("rollout.jsonl"), format!("{}\nnot valid JSON: this conversation must not be parsed\n", serde_json::json!({"type":"session_meta","payload":{"id":"codex-session","cwd":cwd,"timestamp":"2026-09-27T12:00:00Z"}}))).unwrap();
        std::fs::write(claude.join("current.jsonl"), serde_json::json!({"type":"user","sessionId":"current","cwd":cwd,"timestamp":"2026-09-27T12:00:00Z","isSidechain":false,"message":"not metadata"}).to_string()).unwrap();
        let source = NativeSessions {
            codex_home: Some(codex_home),
            claude_home: Some(claude_home),
            processes: Arc::new(FakeTable),
            scanning: Arc::new(tokio::sync::Mutex::new(())),
        };
        let scan = source.scan().await.unwrap();
        assert_eq!(scan.records.len(), 3);
        assert!(
            scan.records
                .iter()
                .any(|r| r.harness == HarnessKind::ClaudeCode
                    && r.session_id == "current"
                    && r.cwd == home.path())
        );
        assert!(
            scan.records
                .iter()
                .all(|r| r.started_at.is_some() && r.last_activity.is_some())
        );
        assert!(scan.processes.is_empty());
        #[cfg(unix)]
        {
            let linked = codex.join("rollout-linked.jsonl");
            std::os::unix::fs::symlink(codex.join("rollout.jsonl"), &linked).unwrap();
            assert_eq!(source.scan().await.unwrap().records.len(), 3);
        }
    }
    #[test]
    fn metadata_work_is_bounded() {
        let home = tempfile::tempdir().unwrap();
        let codex = home.path().join(".codex/sessions");
        std::fs::create_dir_all(&codex).unwrap();
        for index in 0..(MAX_RECORDS + 2) {
            std::fs::write(codex.join(format!("rollout-{index}.jsonl")), serde_json::json!({"type":"session_meta","payload":{"id":index.to_string(),"cwd":home.path(),"timestamp":null}}).to_string()).unwrap();
        }
        let (records, limited) = codex_records(&home.path().join(".codex")).unwrap();
        assert_eq!(records.len(), MAX_RECORDS);
        assert!(limited);
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn process_identity_parser_handles_spaces_and_parentheses() {
        let stat =
            process_stat("42 (agent (native)) S 7 42 42 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 12345 0")
                .unwrap();
        assert_eq!((stat.parent, stat.group, stat.start), (7, 42, 12345));
        assert!(!stat.zombie);
    }
}
