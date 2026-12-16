// SPDX-License-Identifier: Apache-2.0
use super::*;
use serde_json::{Value, json};
use std::{io::Write, time::Duration};

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let config = tempfile::tempdir().unwrap();
    let project = config.path().join("projects/a-slug-is-not-a-path");
    fs::create_dir_all(&project).unwrap();
    let cwd = config
        .path()
        .join("mixed.folder-name")
        .join("nested project");
    (config, project, cwd)
}

fn row(id: &str, cwd: &Path, sidechain: bool) -> Value {
    json!({
        "type": "user", "sessionId": id, "cwd": cwd,
        "timestamp": "2026-01-02T03:04:05Z", "gitBranch": "feature/base",
        "entrypoint": "sdk-ts", "isSidechain": sidechain,
        "message": {"content": "Never show this prompt"}
    })
}

fn transcript(project: &Path, id: &str, rows: &[Value]) -> PathBuf {
    let path = project.join(format!("{id}.jsonl"));
    let mut file = File::create(&path).unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
    path
}

#[test]
fn reads_native_titles_but_not_message_text_and_keeps_the_original_folder() {
    let (config, project, cwd) = setup();
    for (id, titles, expected) in [
        (
            "renamed",
            vec![
                json!({"type":"custom-title","sessionId":"renamed","customTitle":"An old name"}),
                json!({"type":"custom-title","sessionId":"renamed","customTitle":"A new name"}),
                json!({"type":"ai-title","sessionId":"renamed","aiTitle":"Automatic name"}),
                json!({"type":"custom-title","sessionId":"other","customTitle":"Wrong session"}),
            ],
            Some("A new name"),
        ),
        (
            "automatic",
            vec![
                json!({"type":"ai-title","sessionId":"automatic","aiTitle":"Automatic name"}),
                json!({"type":"summary","leafUuid":"fixture-leaf","summary":"Older summary"}),
            ],
            Some("Automatic name"),
        ),
        (
            "older",
            vec![json!({"type":"summary","leafUuid":"fixture-leaf","summary":"Older summary"})],
            Some("Older summary"),
        ),
        ("untitled", vec![], None),
    ] {
        let mut rows = vec![
            json!({"type":"session-owner","sessionId":id,"accountUuid":"fixture-account","organizationUuid":"fixture-org"}),
            row(id, &cwd, false),
        ];
        rows.extend(titles);
        transcript(&project, id, &rows);
        let listing = list_recent_claude_sessions(config.path()).unwrap();
        let session = listing
            .sessions
            .iter()
            .find(|s| s.session_id == id)
            .unwrap();
        assert_eq!(session.title.as_deref(), expected);
        assert_eq!(session.cwd, cwd);
        assert_eq!(session.git_branch.as_deref(), Some("feature/base"));
        assert_eq!(session.entrypoint.as_deref(), Some("sdk-ts"));
        assert_eq!(session.started_at, timestamp(Some("2026-01-02T03:04:05Z")));
        assert!(session.last_activity.is_some());
    }
}

#[test]
fn skips_nested_helpers_sidechain_only_transcripts_and_owner_only_files() {
    let (config, project, cwd) = setup();
    let helpers = project.join("main/subagents");
    fs::create_dir_all(&helpers).unwrap();
    transcript(&helpers, "nested", &[row("nested", &cwd, false)]);
    transcript(&project, "sidechain", &[row("sidechain", &cwd, true)]);
    transcript(
        &project,
        "owner-only",
        &[json!({"type":"session-owner","sessionId":"owner-only"})],
    );
    transcript(&project, "different-id", &[row("wrong", &cwd, false)]);
    transcript(
        &project,
        "relative",
        &[row("relative", Path::new("not-absolute"), false)],
    );
    transcript(
        &project,
        "main",
        &[
            row("main", Path::new("invalid-sidechain-folder"), true),
            row("main", &cwd, false),
            json!({"type":"custom-title","sessionId":"main","isSidechain":true,"customTitle":"Helper"}),
        ],
    );
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].session_id, "main");
    assert_eq!(listing.sessions[0].cwd, cwd);
    assert_eq!(listing.sessions[0].title, None);
}

#[test]
fn skips_empty_and_corrupt_first_lines() {
    let (config, project, cwd) = setup();
    for (id, prefix) in [("empty", "\n"), ("corrupt", "invalid JSON\n")] {
        fs::write(
            project.join(format!("{id}.jsonl")),
            format!("{prefix}{}", row(id, &cwd, false)),
        )
        .unwrap();
    }
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert_eq!(listing.sessions.len(), 2);
    assert!(listing.sessions.iter().all(|s| s.cwd == cwd));
}

#[test]
fn samples_large_transcripts_only_at_the_start_and_tail() {
    let (config, project, cwd) = setup();
    let mut file = File::create(project.join("large.jsonl")).unwrap();
    writeln!(file, "{}", row("large", &cwd, false)).unwrap();
    let padding = "x".repeat(MAX_METADATA as usize);
    writeln!(file, "{padding}").unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"custom-title","sessionId":"large","customTitle":"Outside either sample"})
    )
    .unwrap();
    writeln!(file, "{padding}").unwrap();
    // The last complete JSON record need not have a trailing newline.
    write!(
        file,
        "{}",
        json!({"type":"ai-title","sessionId":"large","aiTitle":"Appended title"})
    )
    .unwrap();
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].title.as_deref(), Some("Appended title"));
}

#[test]
fn caps_attempts_and_reads_newest_files_first_across_projects() {
    let (config, project, cwd) = setup();
    let second_project = config.path().join("projects/another-slug");
    fs::create_dir_all(&second_project).unwrap();
    let set_mtime = |path: &Path, offset: u64| {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_800_000_000 + offset))
            .unwrap();
    };
    let old = transcript(&project, "old", &[row("old", &cwd, false)]);
    set_mtime(&old, 0);
    // The cap is on files, not just usable results.
    for n in 0..MAX_FILES - 1 {
        let path = project.join(format!("corrupt-{n}.jsonl"));
        fs::write(&path, "bad data").unwrap();
        set_mtime(&path, 1);
    }
    let recent = transcript(&second_project, "recent", &[row("recent", &cwd, false)]);
    set_mtime(&recent, 2);
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert!(listing.limited);
    assert_eq!(listing.sessions.len(), 1);
    assert_eq!(listing.sessions[0].session_id, "recent");
    assert_eq!(
        listing.sessions[0].last_activity,
        Some(Timestamp(1_800_000_002_000))
    );
}

#[test]
fn caps_directory_entries_even_when_none_are_sessions() {
    let (config, project, _) = setup();
    for n in 0..MAX_ENTRIES {
        File::create(project.join(format!("not-a-session-{n}"))).unwrap();
    }
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert!(listing.limited);
    assert!(listing.sessions.is_empty());
}

#[test]
fn uses_older_indexes_as_a_fallback_without_duplicate_rows() {
    let (config, project, cwd) = setup();
    let entries = json!({"entries":[
        {"sessionId":"duplicate","projectPath":cwd.join("older-folder"),"summary":"Index title"},
        {"sessionId":"legacy","projectPath":cwd,"modified":"2026-03-02T03:04:05Z","firstPrompt":"Never show this"}
    ]});
    fs::write(project.join(INDEX_NAME), entries.to_string()).unwrap();
    transcript(&project, "duplicate", &[row("duplicate", &cwd, false)]);
    let listing = list_recent_claude_sessions(config.path()).unwrap();
    assert_eq!(listing.sessions.len(), 2);
    let duplicate = listing
        .sessions
        .iter()
        .find(|r| r.session_id == "duplicate")
        .unwrap();
    assert_eq!(duplicate.cwd, cwd);
    assert_eq!(duplicate.title.as_deref(), Some("Index title"));
    let legacy = listing
        .sessions
        .iter()
        .find(|r| r.session_id == "legacy")
        .unwrap();
    assert_eq!(
        legacy.last_activity,
        timestamp(Some("2026-03-02T03:04:05Z"))
    );
    assert_eq!(legacy.title, None);
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_configuration_project_and_session_paths() {
    use std::os::unix::fs::symlink;
    let (config, project, cwd) = setup();
    let (outside, external_project, _) = setup();
    let file = transcript(&external_project, "outside", &[row("outside", &cwd, false)]);
    symlink(file, project.join("outside.jsonl")).unwrap();
    symlink(external_project, config.path().join("projects/linked-slug")).unwrap();
    assert!(
        list_recent_claude_sessions(config.path())
            .unwrap()
            .sessions
            .is_empty()
    );
    let linked_config = config.path().join("linked");
    symlink(outside.path(), &linked_config).unwrap();
    assert!(
        list_recent_claude_sessions(&linked_config)
            .unwrap()
            .sessions
            .is_empty()
    );
    fs::remove_file(linked_config).unwrap();
    let separate = tempfile::tempdir().unwrap();
    symlink(
        outside.path().join("projects"),
        separate.path().join("projects"),
    )
    .unwrap();
    assert!(
        list_recent_claude_sessions(separate.path())
            .unwrap()
            .sessions
            .is_empty()
    );
}
