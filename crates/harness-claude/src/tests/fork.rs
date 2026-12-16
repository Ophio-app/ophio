// SPDX-License-Identifier: Apache-2.0
use super::*;

const SOURCE: &str = "a86cef56-81ed-4015-a48d-6a24a863fef1";

fn fork_spec(spec: &mut RunSpec) {
    spec.resume_session = None;
    spec.fork_from = Some(SOURCE.into());
    spec.prompt.text = "complete".into();
}

#[tokio::test]
async fn fork_reports_a_new_session_without_reusing_the_source_prompt_or_permissions() {
    let (dir, adapter, mut spec) = fixture();
    fork_spec(&mut spec);
    spec.helper_policy = Some(Vec::new());
    let mut run = adapter.start_run(spec.clone()).await.unwrap();
    let native = match event(&mut run.events).await {
        HarnessEvent::SessionStarted { native_session, .. } => native_session,
        other => panic!("fork did not report a new session: {other:?}"),
    };
    assert_eq!(native, "native-session");
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::Exited {
            exit: RunExit::Completed,
            ..
        }
    ) {}
    let read_args = || -> Vec<String> {
        serde_json::from_slice(&std::fs::read(dir.path().join("argv.json")).unwrap()).unwrap()
    };
    let args = read_args();
    assert!(
        args.windows(3)
            .any(|a| a == ["--resume", SOURCE, "--fork-session"])
    );
    assert!(
        args.windows(2)
            .any(|a| a == ["--system-prompt-snapshot", "off"])
    );
    assert!(
        args.windows(2)
            .any(|a| a == ["--permission-mode", "manual"])
    );
    assert!(args.windows(2).any(|a| a == ["--setting-sources", "user"]));
    assert!(args.windows(2).any(|a| a
        == [
            "--permission-prompt-tool",
            "mcp__computer__permission_prompt"
        ]));
    assert!(!args.iter().any(|a| a == "--dangerously-skip-permissions"));
    assert!(args.iter().any(|a| a == "--disable-slash-commands"));
    assert!(
        args.windows(2).any(|a| {
            a[0] == "--disallowedTools" && a[1].split(',').any(|tool| tool == "Agent")
        })
    );

    spec.fork_from = None;
    spec.resume_session = Some(native.clone());
    let mut run = adapter.start_run(spec).await.unwrap();
    assert!(
        matches!(event(&mut run.events).await, HarnessEvent::SessionStarted { native_session, .. } if native_session == native)
    );
    let args = read_args();
    assert!(args.windows(2).any(|a| a == ["--resume", native.as_str()]));
    assert!(!args.iter().any(|a| a == SOURCE || a == "--fork-session"));
    run.control.shutdown().await.unwrap();
}

#[tokio::test]
async fn fork_refuses_the_source_and_requires_an_init_with_a_new_identity() {
    for (init, expected) in [
        (
            json!({"session_id": SOURCE.replace('-', "").to_uppercase()}),
            "original session",
        ),
        (json!({"session_id": ""}), "did not report a new session"),
        (Value::Null, "did not report a new session"),
    ] {
        let (dir, adapter, mut spec) = fixture();
        fork_spec(&mut spec);
        std::fs::write(dir.path().join("fork-init.json"), init.to_string()).unwrap();
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::SessionStarted { .. } => panic!("accepted an unconfirmed fork"),
                HarnessEvent::Exited { exit, .. } => {
                    assert!(
                        matches!(exit, RunExit::Failed { reason } if reason.contains(expected))
                    );
                    break;
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn fork_refuses_later_evidence_that_the_source_is_running() {
    let (dir, adapter, mut spec) = fixture();
    fork_spec(&mut spec);
    let frames = json!([
        {"type":"system", "subtype":"init", "session_id":SOURCE, "parent_tool_use_id":"helper"},
        {"type":"result", "subtype":"success", "is_error":false, "session_id":SOURCE}
    ]);
    std::fs::write(dir.path().join("after-init.json"), frames.to_string()).unwrap();
    let mut run = adapter.start_run(spec).await.unwrap();
    assert!(
        matches!(event(&mut run.events).await, HarnessEvent::SessionStarted { native_session, .. } if native_session == "native-session")
    );
    loop {
        match event(&mut run.events).await {
            HarnessEvent::SessionStarted { .. } => panic!("overwrote the fork identity"),
            HarnessEvent::TurnCompleted { .. } => panic!("accepted a result from the source"),
            HarnessEvent::Exited { exit, .. } => {
                assert!(
                    matches!(exit, RunExit::Failed { reason } if reason.contains("original session"))
                );
                break;
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn fork_rejects_a_resume_or_an_invalid_source_before_launch() {
    let (dir, adapter, mut spec) = fixture();
    for source in [SOURCE, "--dangerously-skip-permissions", " "] {
        spec.fork_from = Some(source.into());
        assert!(matches!(
            adapter.start_run(spec.clone()).await,
            Err(HarnessError::Protocol(_))
        ));
        spec.resume_session = None;
    }
    assert!(!dir.path().join("argv.json").exists());
}

/// Uses one real Claude turn. The caller supplies a throwaway session created
/// in the supplied directory, verifies that the code was saved in its user
/// message, and checks that the original is unchanged after this test's fork.
/// Pass an absolute native binary path, not a wrapper which changes settings.
#[tokio::test]
#[ignore = "one real Claude Code turn on a caller-supplied throwaway session"]
async fn live_claude_fork_reports_new_session_without_tools() {
    let (_, _, mut spec) = fixture();
    let binary = PathBuf::from(std::env::var("OPHIO_LIVE_BINARY").unwrap());
    spec.cwd = PathBuf::from(std::env::var("OPHIO_LIVE_PROJECT").unwrap());
    let source = std::env::var("OPHIO_LIVE_FORK_SESSION").unwrap();
    assert!(binary.is_absolute() && spec.cwd.is_absolute() && spec.cwd.is_dir());
    assert!(uuid::Uuid::try_parse(&source).is_ok());
    spec.fork_from = Some(source.clone());
    spec.resume_session = None;
    spec.mode = TaskMode::Ask;
    spec.bridge = None;
    spec.model = Some(std::env::var("OPHIO_LIVE_MODEL").unwrap_or_else(|_| "haiku".into()));
    spec.effort = None;
    let expected = std::env::var("OPHIO_LIVE_FACT").unwrap();
    assert!(!expected.trim().is_empty(), "Set a throwaway test code");
    spec.prompt.text =
        "What is the exact test code I asked you to remember? Reply with just that code.".into();
    let mut launch = Launch::build(&spec).unwrap();
    let tools = launch.args.iter().position(|a| a == "--tools").unwrap();
    launch.args[tools + 1].clear();
    launch.args.extend([
        "--disable-slash-commands".into(),
        "--max-turns".into(),
        "1".into(),
    ]);
    let mut child = io::command(&binary)
        .current_dir(&spec.cwd)
        .args(&launch.args)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let request = prompt(&spec.prompt, &spec.cwd, &uuid::Uuid::new_v4().to_string())
        .await
        .unwrap();
    io::write(&mut input, &request).await.unwrap();
    let mut frames = io::Frames::new(child.stdout.take().unwrap());
    let mut fork = stream::ForkSession::new(source);
    let mut result = None;
    let status = tokio::time::timeout(Duration::from_secs(90), async {
        while let Some(raw) = frames.next().await.unwrap() {
            let frame: Value = serde_json::from_slice(&raw).unwrap();
            fork.observe(&frame).unwrap();
            if frame["type"] == "system" && frame["subtype"] == "init" {
                assert_eq!(frame["tools"].as_array().map(Vec::len), Some(0));
            }
            if frame["type"] == "result" {
                result = Some(frame);
                break;
            }
        }
        drop(input);
        child.wait().await.unwrap()
    })
    .await
    .expect("Claude did not finish the single test turn");
    assert!(fork.confirmed(), "Claude did not report a new session");
    let result = result.expect("The copied session did not report a turn result");
    assert!(
        status.success() && result["subtype"] == "success" && result["is_error"] == false,
        "The copied session reported a failed turn"
    );
    let text = result["result"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .expect("The copied session returned no answer text");
    // This checks recall, not formatting. Do not include the answer in logs.
    assert!(
        text.contains(&expected),
        "The answer did not contain the saved test code"
    );
    if text != expected {
        eprintln!("The answer included the saved test code, but also included extra text");
    }
}
