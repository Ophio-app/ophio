// SPDX-License-Identifier: Apache-2.0
use super::*;

fn supported_fixture() -> (tempfile::TempDir, CodexAdapter, RunSpec) {
    let (dir, adapter, spec) = fixture();
    std::fs::write(dir.path().join("version"), "codex-cli 0.171.0").unwrap();
    (dir, adapter, spec)
}

fn read_args(root: &Path) -> Vec<String> {
    serde_json::from_slice(&std::fs::read(root.join("argv.json")).unwrap()).unwrap()
}

fn read_frames(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join("stdin.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn reports_disable_separately_from_model_and_effort_pinning() {
    let (_dir, adapter, _) = supported_fixture();
    let support = adapter.probe().await.helper_support.unwrap();
    assert!(matches!(support.disable, Availability::Available));
    assert!(matches!(
        support.availability,
        Availability::Unsupported { .. }
    ));
    assert!(!support.per_helper_effort);

    let (_dir, adapter, _) = fixture();
    let support = adapter.probe().await.helper_support.unwrap();
    assert!(matches!(support.disable, Availability::Unsupported { .. }));
}

#[tokio::test]
async fn explicit_empty_turns_off_both_helper_modes_before_new_resumed_and_forked_turns() {
    for method in ["thread/start", "thread/resume", "thread/fork"] {
        let (dir, adapter, mut spec) = supported_fixture();
        spec.helper_policy = Some(vec![]);
        spec.mode = TaskMode::Ask;
        match method {
            "thread/resume" => {}
            "thread/fork" => {
                spec.resume_session = None;
                spec.fork_from = Some("outside-fixture".into());
            }
            _ => {
                spec.resume_session = None;
                spec.effort = None;
            }
        }
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::TurnStarted => break,
                HarnessEvent::Exited { exit, .. } => panic!("no turn: {exit:?}"),
                _ => {}
            }
        }
        run.control.shutdown().await.unwrap();
        let args = read_args(dir.path());
        for flag in [
            "features.multi_agent=false",
            "features.multi_agent_v2=false",
            "forced_login_method=\"chatgpt\"",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} missing");
        }
        let frames = read_frames(dir.path());
        let find = |method| frames.iter().position(|f| f["method"] == method).unwrap();
        let (thread, verify, turn) = (
            find(method),
            find("experimentalFeature/list"),
            find("turn/start"),
        );
        assert!(find("account/read") < thread && thread < verify && verify < turn);
        let params = &frames[thread]["params"];
        assert_eq!(
            params["config"]["features"],
            json!({"multi_agent": false,"multi_agent_v2": false})
        );
        assert_eq!(params["sandbox"], "read-only");
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["approvalsReviewer"], "user");
        if method != "thread/start" {
            assert_eq!(params["config"]["model_reasoning_effort"], "high");
            let source = if method == "thread/fork" {
                "outside-fixture"
            } else {
                "resume-fixture"
            };
            assert_eq!(params["threadId"], source);
            assert_eq!(params["excludeTurns"], true);
        } else {
            assert!(params["config"].get("model_reasoning_effort").is_none());
        }
        assert_eq!(frames[verify]["params"]["threadId"], "thread-fixture");
        assert_eq!(
            frames[turn]["params"]["sandboxPolicy"],
            json!({"type":"readOnly","networkAccess":false})
        );
    }
}

#[tokio::test]
async fn an_unconfirmed_off_switch_never_sends_a_turn() {
    for file in [
        "helpers-still-enabled",
        "helper-check-incomplete",
        "helper-check-unavailable",
    ] {
        let (dir, adapter, mut spec) = supported_fixture();
        std::fs::write(dir.path().join(file), "").unwrap();
        spec.helper_policy = Some(vec![]);
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::Exited { exit, .. } => {
                    assert!(
                        matches!(exit, RunExit::Failed { reason } if reason.contains("didn’t confirm its native helpers were turned off"))
                    );
                    break;
                }
                HarnessEvent::TurnStarted | HarnessEvent::SessionStarted { .. } => {
                    panic!("started before confirming both switches")
                }
                _ => {}
            }
        }
        let frames = read_frames(dir.path());
        assert!(
            frames
                .iter()
                .any(|frame| frame["method"] == "experimentalFeature/list")
        );
        assert!(!frames.iter().any(|frame| frame["method"] == "turn/start"));
    }
}

#[tokio::test]
async fn default_leaves_native_helpers_to_codex_and_nonempty_refuses_before_launch() {
    let (dir, adapter, mut spec) = supported_fixture();
    spec.helper_policy = Some(vec![NativeHelper {
        model: "gpt-6-sol".into(),
        effort: Some("high".into()),
    }]);
    assert!(
        matches!(adapter.start_run(spec).await, Err(HarnessError::Unsupported(reason)) if reason.contains("can’t restrict"))
    );
    assert!(!dir.path().join("argv.json").exists());

    let (dir, adapter, spec) = supported_fixture();
    let mut run = adapter.start_run(spec).await.unwrap();
    assert!(matches!(
        event(&mut run.events).await,
        HarnessEvent::SessionStarted { .. }
    ));
    run.control.shutdown().await.unwrap();
    assert!(
        !read_args(dir.path())
            .iter()
            .any(|a| a.starts_with("features.multi_agent"))
    );
    let frames = read_frames(dir.path());
    let params = &frames
        .iter()
        .find(|f| f["method"] == "thread/resume")
        .unwrap()["params"];
    assert_eq!(params["config"], json!({"model_reasoning_effort":"high"}));
    assert!(
        !frames
            .iter()
            .any(|frame| frame["method"] == "experimentalFeature/list")
    );
}

#[tokio::test]
async fn old_codex_refuses_an_explicit_empty_policy_before_launch() {
    let (dir, adapter, mut spec) = fixture();
    spec.helper_policy = Some(vec![]);
    assert!(
        matches!(adapter.start_run(spec).await, Err(HarnessError::Outdated { update: protocol::UpdateNeeded::Agent { harness: protocol::capability::HarnessKind::Codex }, reason }) if reason.contains("Update Codex"))
    );
    assert!(!dir.path().join("argv.json").exists());
}

#[tokio::test]
async fn explicit_empty_does_not_override_sign_in_or_sandbox_checks() {
    for (file, failure) in [
        ("api-auth", "Sign in to Codex"),
        ("unsafe-response", "confirm it would stay read-only"),
    ] {
        let (dir, adapter, mut spec) = supported_fixture();
        std::fs::write(dir.path().join(file), "").unwrap();
        spec.helper_policy = Some(vec![]);
        spec.mode = TaskMode::Ask;
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::Exited { exit, .. } => {
                    assert!(matches!(exit, RunExit::Failed { reason } if reason.contains(failure)));
                    break;
                }
                HarnessEvent::SessionStarted { .. } => {
                    panic!("started without required sign-in and sandbox")
                }
                _ => {}
            }
        }
        let frames = read_frames(dir.path());
        assert!(!frames.iter().any(|frame| matches!(
            frame["method"].as_str(),
            Some("experimentalFeature/list" | "turn/start")
        )));
    }
}
