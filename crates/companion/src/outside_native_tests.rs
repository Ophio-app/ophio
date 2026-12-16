// SPDX-License-Identifier: Apache-2.0
use super::*;
use crate::observed::{MAX_ENTRIES, MAX_RECORDS, NativeSessions};
use ports::{
    HarnessError,
    harness::{AgentSessionSource, ChildStopResult},
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

const NOW: Timestamp = Timestamp(1_800_000_000_000);

fn id(n: usize) -> String {
    format!("01234567-89ab-4cde-8f01-{n:012x}")
}

#[derive(Debug, Default)]
struct ProcessTable(Vec<AgentProcess>);
impl AgentProcessTable for ProcessTable {
    fn processes(&self) -> Result<Vec<AgentProcess>, HarnessError> {
        Ok(self.0.clone())
    }
    fn stop_group(&self, _: &AgentProcess) -> Result<ChildStopResult, HarnessError> {
        panic!("The outside reader must not signal a process");
    }
}

struct Fixture {
    home: tempfile::TempDir,
    claude: PathBuf,
    claude_project: PathBuf,
    codex_home: PathBuf,
    codex: PathBuf,
    cwd: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_codex_home(".codex")
    }

    fn with_codex_home(folder: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let claude = home.path().join("custom-claude");
        let claude_project = claude.join("projects/folder-slug");
        let codex_home = home.path().join(folder);
        let codex = codex_home.join("sessions/2026/11/20");
        let cwd = home.path().join("A Project");
        fs::create_dir_all(&claude_project).unwrap();
        fs::create_dir_all(&codex).unwrap();
        Self {
            home,
            claude,
            claude_project,
            codex_home,
            codex,
            cwd,
        }
    }

    fn source(&self, processes: Vec<AgentProcess>) -> NativeSessions {
        NativeSessions::new(Some(self.codex_home.clone()), Some(self.claude.clone()))
            .with_process_table(Arc::new(ProcessTable(processes)))
    }

    fn claude(&self, basename: &str, header_id: &str, entrypoint: &str, at: Timestamp) -> PathBuf {
        let path = self.claude_project.join(format!("{basename}.jsonl"));
        let prompt = json!({"type":"user", "sessionId":header_id, "cwd":self.cwd,
            "timestamp":"2026-11-20T10:00:00Z", "entrypoint":entrypoint, "gitBranch":"claude-branch",
            "message":{"role":"user", "content":"Claude prompt"}});
        let title =
            json!({"type":"custom-title", "sessionId":header_id, "customTitle":"Claude title"});
        let reply = json!({"type":"assistant", "sessionId":header_id, "cwd":self.cwd,
            "timestamp":"2026-11-20T11:00:00Z", "message":{"role":"assistant", "content":"Claude reply"}});
        put(&path, &[prompt, title, reply], at);
        path
    }

    fn codex(
        &self,
        basename: &str,
        header_id: &str,
        originator: &str,
        source: Value,
        at: Timestamp,
    ) -> PathBuf {
        let path = self
            .codex
            .join(format!("rollout-2026-11-20T10-00-00-{basename}.jsonl"));
        let header = json!({"type":"session_meta", "payload":{
            "id":header_id, "cwd":self.cwd, "originator":originator, "source":source,
            "timestamp":"2026-11-20T10:00:00Z", "git":{"branch":"codex-branch"}, "thread_name":"Codex title"}});
        let prompt = json!({"type":"response_item", "timestamp":"2026-11-20T10:00:00Z",
            "payload":{"type":"message", "role":"user", "content":[{"type":"input_text","text":"Codex prompt"}]}});
        let reply = json!({"type":"response_item", "timestamp":"2026-11-20T11:00:00Z",
            "payload":{"type":"message", "role":"assistant", "content":[{"type":"output_text","text":"Codex reply"}]}});
        put(&path, &[header, prompt, reply], at);
        path
    }
}

fn put(path: &Path, rows: &[Value], at: Timestamp) {
    use std::io::Write;
    let mut file = File::create(path).unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    file.set_modified(UNIX_EPOCH + Duration::from_millis(u64::try_from(at.0).unwrap()))
        .unwrap();
}

#[tokio::test]
async fn outside_lists_recent_native_sessions_newest_first_and_excludes_managed_and_helpers() {
    let fixture = Fixture::new();
    fixture.claude(&id(1), &id(1), "cli", Timestamp(NOW.0 - 60_000));
    fixture.codex(&id(2), &id(2), "t3code", json!("app-server"), NOW);
    fixture.codex(
        &id(3),
        &id(3),
        "codex_vscode",
        json!("vscode"),
        Timestamp(NOW.0 - RECENT + 1000),
    );
    fixture.claude(&id(4), &id(4), "cli", Timestamp(NOW.0 - RECENT - 1000));
    fixture.codex(
        &id(5),
        &id(5),
        "codex_cli_rs",
        json!("cli"),
        Timestamp(NOW.0 - RECENT - 1000),
    );
    fixture.codex(
        &id(6),
        &id(6),
        ports::PROGRAM_NAME,
        json!("app-server"),
        NOW,
    );
    fixture.codex(
        &id(7),
        &id(7),
        ports::EARLIER_PROGRAM_NAME,
        json!("app-server"),
        NOW,
    );
    fixture.codex(
        &id(8),
        &id(8),
        "codex_cli_rs",
        json!({"subagent":"review"}),
        NOW,
    );
    fixture.claude("short-id", "short-id", "cli", NOW);
    fixture.codex("short-id", "short-id", "codex_cli_rs", json!("cli"), NOW);
    put(
        &fixture.claude_project.join("sessions-index.json"),
        &[json!({"entries":[{
            "sessionId":id(9),"projectPath":fixture.cwd,"modified":"2026-11-20T11:00:00Z"
        }]})],
        NOW,
    );
    let codex = AgentProcess {
        pid: 4000,
        ancestors: vec![],
        process_group: None,
        start_key: "fixture".into(),
        harness: HarnessKind::Codex,
        executable: PathBuf::from("codex"),
        cwd: Some(fixture.cwd.clone()),
        started_at: None,
    };
    let source = fixture.source(vec![codex]);
    let listing = source.outside_scan(NOW).await.unwrap();
    assert!(listing.error.is_none());
    let actual: Vec<_> = listing
        .records
        .iter()
        .map(|r| (r.native_session.clone(), r.source, r.busy))
        .collect();
    assert_eq!(
        actual,
        vec![
            (id(2), OutsideSource::T3Code, true),
            (id(1), OutsideSource::Terminal, false),
            (id(3), OutsideSource::Editor, false),
        ]
    );
    assert_eq!(listing.records[0].title.as_deref(), Some("Codex title"));
    assert_eq!(listing.records[0].branch.as_deref(), Some("codex-branch"));
    assert_eq!(listing.records[1].title.as_deref(), Some("Claude title"));
    assert_eq!(listing.records[1].branch.as_deref(), Some("claude-branch"));
    assert!(listing.records.iter().all(|r| r.cwd == fixture.cwd));
    for n in [6, 7, 8] {
        assert!(
            source
                .outside_preview(HarnessKind::Codex, &id(n), None)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn outside_preview_finds_exact_id_not_in_discovery_and_honors_cutoff() {
    let fixture = Fixture::new();
    // More recently modified candidates than the scanner will actually open.
    // Exact lookup should not open any of those files to find this conversation.
    for n in 1..=MAX_RECORDS {
        fixture.claude(&id(n), &id(n), "cli", NOW);
        fixture.codex(&id(n), &id(n), "codex_cli_rs", json!("cli"), NOW);
    }
    let target = id(MAX_RECORDS + 1);
    fixture.claude(&target, &target, "sdk-ts", Timestamp(NOW.0 - 1000));
    fixture.codex(
        &target,
        &target,
        "codex_cli_rs",
        json!("cli"),
        Timestamp(NOW.0 - 1000),
    );
    let source = fixture.source(vec![]);
    let scan = source.outside_scan(NOW).await.unwrap();
    assert!(scan.error.is_some());
    assert_eq!(scan.records.len(), MAX_RECORDS * 2);
    assert!(!scan.records.iter().any(|r| r.native_session == target));
    let before = crate::observed::timestamp(Some("2026-11-20T11:00:00Z"));
    for (harness, classification, prompt) in [
        (
            HarnessKind::ClaudeCode,
            OutsideSource::OtherApp,
            "Claude prompt",
        ),
        (HarnessKind::Codex, OutsideSource::Terminal, "Codex prompt"),
    ] {
        let found = source
            .outside_find(harness, &target)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.native_session, target);
        assert_eq!(found.source, classification);
        let (record, messages, truncated) = source
            .outside_preview(harness, &target, before)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(record.native_session, target);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, prompt);
        assert!(!truncated);
    }
    // Exact lookup is deliberately not cut off at 30 days: an already copied
    // chat can still show its original conversation after it ages off the list.
    let older = id(MAX_RECORDS + 2);
    fixture.claude(&older, &older, "cli", Timestamp(NOW.0 - RECENT - 1000));
    assert!(
        source
            .outside_find(HarnessKind::ClaudeCode, &older)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn outside_requires_canonical_names_and_matching_content_ids() {
    let fixture = Fixture::new();
    fixture.claude(&id(1), &id(2), "cli", NOW);
    fixture.codex(&id(1), &id(2), "codex_cli_rs", json!("cli"), NOW);
    let upper = id(3).to_ascii_uppercase();
    fixture.claude(&upper, &upper, "cli", NOW);
    fixture.codex(&upper, &upper, "codex_cli_rs", json!("cli"), NOW);
    let source = fixture.source(vec![]);
    assert!(source.outside_scan(NOW).await.unwrap().records.is_empty());
    for invalid in [
        &id(1),
        &id(2),
        &upper,
        &"../../projects".to_owned(),
        &id(3).replace('-', ""),
    ] {
        for harness in [HarnessKind::ClaudeCode, HarnessKind::Codex] {
            assert!(
                source
                    .outside_preview(harness, invalid, None)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}

#[tokio::test]
async fn outside_codex_stops_searching_after_its_directory_entry_budget() {
    let fixture = Fixture::new();
    for n in 0..=MAX_ENTRIES {
        File::create(fixture.codex.join(format!("not-a-session-{n}"))).unwrap();
    }
    let source = fixture.source(vec![]);
    let scan = source.outside_scan(NOW).await.unwrap();
    assert!(scan.records.is_empty());
    assert!(
        scan.error
            .as_deref()
            .unwrap()
            .contains("Codex search reached its limit")
    );
    assert!(
        source
            .outside_find(HarnessKind::Codex, &id(1))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn outside_marks_a_plain_claude_process_busy_only_for_recent_sessions_in_its_folder() {
    let mut fixture = Fixture::new();
    fixture.claude(&id(1), &id(1), "cli", Timestamp(NOW.0 - FOLDER_BUSY));
    fixture.claude(&id(2), &id(2), "cli", Timestamp(NOW.0 - FOLDER_BUSY - 1));
    let running_folder = fixture.cwd.clone();
    fixture.cwd = fixture.home.path().join("Another Project");
    fixture.claude(&id(3), &id(3), "cli", NOW);
    // There is no process identity or explicit --resume/--session-id to read.
    let source = fixture.source(vec![AgentProcess {
        pid: 0,
        ancestors: vec![],
        process_group: None,
        start_key: "fixture".into(),
        harness: HarnessKind::ClaudeCode,
        executable: PathBuf::from("claude"),
        cwd: Some(running_folder),
        started_at: None,
    }]);
    let mut records = source.outside_scan(NOW).await.unwrap().records;
    records.sort_by(|a, b| a.native_session.cmp(&b.native_session));
    let busy = records.iter().map(|r| r.busy).collect::<Vec<_>>();
    assert_eq!(busy, [true, false, false]);
}

#[tokio::test]
async fn outside_uses_the_configured_codex_home_for_list_lookup_and_preview() {
    let fixture = Fixture::with_codex_home("custom-codex");
    let configured = id(1);
    let default = id(2);
    fixture.codex(&configured, &configured, "codex_cli_rs", json!("cli"), NOW);
    let moved = fixture.codex(&default, &default, "codex_cli_rs", json!("cli"), NOW);
    let default_dir = fixture.home.path().join(".codex/sessions");
    fs::create_dir_all(&default_dir).unwrap();
    fs::rename(&moved, default_dir.join(moved.file_name().unwrap())).unwrap();

    let source = fixture.source(vec![]);
    let listing = source.outside_scan(NOW).await.unwrap();
    assert!(listing.error.is_none());
    assert_eq!(listing.records.len(), 1);
    assert_eq!(listing.records[0].native_session, configured);
    assert!(
        source
            .outside_find(HarnessKind::Codex, &configured)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        source
            .outside_find(HarnessKind::Codex, &default)
            .await
            .unwrap()
            .is_none()
    );
    let (record, messages, _) = source
        .outside_preview(HarnessKind::Codex, &configured, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(record.native_session, configured);
    assert_eq!(messages.len(), 2);
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn outside_refuses_hard_linked_transcripts_for_both_agents() {
    let fixture = Fixture::new();
    let claude_id = id(1);
    let codex_id = id(2);
    let claude = fixture.claude(&claude_id, &claude_id, "cli", NOW);
    let codex = fixture.codex(&codex_id, &codex_id, "codex_cli_rs", json!("cli"), NOW);
    fs::hard_link(claude, fixture.home.path().join("other-claude-name")).unwrap();
    fs::hard_link(codex, fixture.home.path().join("other-codex-name")).unwrap();

    let source = fixture.source(vec![]);
    assert!(source.outside_scan(NOW).await.unwrap().records.is_empty());
    for (harness, id) in [
        (HarnessKind::ClaudeCode, claude_id),
        (HarnessKind::Codex, codex_id),
    ] {
        assert!(source.outside_find(harness, &id).await.unwrap().is_none());
        assert!(
            source
                .outside_preview(harness, &id, None)
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn outside_never_opens_symlinked_native_files_or_parent_directories() {
    use std::os::unix::fs::symlink;
    let target = Fixture::new();
    let fixture = Fixture::new();
    let claude_id = id(1);
    let codex_id = id(2);
    let claude_file = target.claude(&claude_id, &claude_id, "cli", NOW);
    let codex_file = target.codex(&codex_id, &codex_id, "codex_cli_rs", json!("cli"), NOW);
    symlink(
        &claude_file,
        fixture
            .claude_project
            .join(claude_file.file_name().unwrap()),
    )
    .unwrap();
    symlink(
        &codex_file,
        fixture.codex.join(codex_file.file_name().unwrap()),
    )
    .unwrap();
    let source = fixture.source(vec![]);
    assert!(source.outside_scan(NOW).await.unwrap().records.is_empty());
    assert!(
        source
            .outside_preview(HarnessKind::ClaudeCode, &claude_id, None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        source
            .outside_preview(HarnessKind::Codex, &codex_id, None)
            .await
            .unwrap()
            .is_none()
    );

    fs::remove_dir_all(&fixture.claude_project).unwrap();
    symlink(&target.claude_project, &fixture.claude_project).unwrap();
    let codex_config = fixture.home.path().join(".codex");
    fs::remove_dir_all(&codex_config).unwrap();
    symlink(target.home.path().join(".codex"), &codex_config).unwrap();
    assert!(source.outside_scan(NOW).await.unwrap().records.is_empty());
    assert!(
        source
            .outside_find(HarnessKind::ClaudeCode, &claude_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        source
            .outside_find(HarnessKind::Codex, &codex_id)
            .await
            .unwrap()
            .is_none()
    );

    // Also check the actual opener independently of the discovery checks.
    let config = fixture.claude.as_path();
    let folders = [OsStr::new("projects"), OsStr::new("folder-slug")];
    assert!(open_regular(config, &folders, claude_file.file_name().unwrap()).is_err());
}

#[cfg(unix)]
#[test]
fn outside_claude_process_flags_do_not_treat_fork_origins_as_explicit_ids() {
    let resumed = id(1);
    let destination = id(2);
    let check = |args: &[&str]| claude_id_from_args(args.iter().map(|arg| arg.as_bytes()));
    assert_eq!(check(&["claude", "-r", &resumed]), Some(resumed.clone()));
    assert_eq!(
        check(&["claude", &format!("--resume={resumed}")]),
        Some(resumed.clone())
    );
    assert_eq!(check(&["claude", "--", "--resume", &resumed]), None);
    assert_eq!(check(&["claude", &resumed]), None);
    assert_eq!(
        check(&["claude", "--resume", &resumed, "--fork-session"]),
        None
    );
    assert_eq!(
        check(&[
            "claude",
            "--resume",
            &resumed,
            "--fork-session",
            "--session-id",
            &destination
        ]),
        Some(destination)
    );
}
