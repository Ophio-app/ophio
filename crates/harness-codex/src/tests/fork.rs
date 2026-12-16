// SPDX-License-Identifier: Apache-2.0
use super::*;
use protocol::model::LaunchPolicy;

const SOURCE: &str = "outside-thread";
const FORK: &str = "thread-fixture";

fn fork_spec(spec: &mut RunSpec) {
    spec.resume_session = None;
    spec.fork_from = Some(SOURCE.into());
    spec.prompt.text = "complete".into();
}

fn frames(dir: &tempfile::TempDir) -> Vec<Value> {
    std::fs::read_to_string(dir.path().join("stdin.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn completed(run: &mut RunStarted) {
    loop {
        if let HarnessEvent::Exited { exit, .. } = event(&mut run.events).await {
            assert!(matches!(exit, RunExit::Completed), "{exit:?}");
            break;
        }
    }
}

#[tokio::test]
async fn fork_targets_only_the_new_thread_and_later_runs_resume_it() {
    let (dir, adapter, mut spec) = fixture();
    fork_spec(&mut spec);
    spec.launch_policy = Some(LaunchPolicy::Standard);
    let mut run = adapter.start_run(spec.clone()).await.unwrap();
    let native = match event(&mut run.events).await {
        HarnessEvent::SessionStarted { native_session, .. } => native_session,
        other => panic!("fork did not report a new thread: {other:?}"),
    };
    assert_eq!(native, FORK);
    completed(&mut run).await;
    let input = frames(&dir);
    let mut lifecycle = input.iter().filter(|v| {
        matches!(
            v["method"].as_str(),
            Some("thread/start" | "thread/resume" | "thread/fork" | "turn/start")
        )
    });
    let fork = lifecycle.next().unwrap();
    assert_eq!(fork["method"], "thread/fork");
    let params = &fork["params"];
    assert_eq!(params["threadId"], SOURCE);
    assert_eq!(params["cwd"], json!(spec.cwd));
    assert_eq!(params["model"], "requested-model");
    assert_eq!(params["modelProvider"], "openai");
    assert_eq!(params["config"]["model_reasoning_effort"], "high");
    assert_eq!(params["excludeTurns"], true);
    assert_eq!(params["sandbox"], "workspace-write");
    assert_eq!(params["approvalPolicy"], "on-request");
    assert_eq!(params["approvalsReviewer"], "user");
    assert!(
        params["developerInstructions"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    for key in [
        "input",
        "experimentalPredictionMode",
        "deferGoalContinuation",
        "attachToSource",
        "path",
    ] {
        assert!(params.get(key).is_none(), "unexpected fork option: {key}");
    }
    let turn = lifecycle.next().unwrap();
    assert_eq!(turn["method"], "turn/start");
    assert_eq!(turn["params"]["threadId"], native);
    assert_eq!(turn["params"]["input"][0]["text"], "complete");
    assert_eq!(turn["params"]["sandboxPolicy"]["type"], "workspaceWrite");
    assert_eq!(turn["params"]["approvalPolicy"], "on-request");
    assert_eq!(turn["params"]["approvalsReviewer"], "user");
    assert!(lifecycle.next().is_none());

    spec.fork_from = None;
    spec.resume_session = Some(native);
    let mut run = adapter.start_run(spec).await.unwrap();
    completed(&mut run).await;
    let rest = frames(&dir);
    assert!(
        rest[input.len()..]
            .iter()
            .any(|v| v["method"] == "thread/resume" && v["params"]["threadId"] == FORK)
    );
    assert!(
        !rest[input.len()..]
            .iter()
            .any(|v| v["method"] == "thread/fork" || v["params"]["threadId"] == SOURCE)
    );
}

#[tokio::test]
async fn fork_keeps_read_only_modes_and_named_or_legacy_work_choices() {
    for (mode, saved_config, response, option, value) in [
        (TaskMode::Ask, json!({}), json!({}), "sandbox", "read-only"),
        (TaskMode::Plan, json!({}), json!({}), "sandbox", "read-only"),
        (TaskMode::Work, json!({}), json!({}), "sandbox", "read-only"),
        (
            TaskMode::Work,
            json!({"sandbox_mode":"workspace-write"}),
            json!({}),
            "sandbox",
            "workspace-write",
        ),
        (
            TaskMode::Work,
            json!({"default_permissions":":workspace"}),
            json!({"activePermissionProfile":{"id":":workspace"}}),
            "permissions",
            ":workspace",
        ),
    ] {
        let (dir, adapter, mut spec) = fixture();
        fork_spec(&mut spec);
        spec.mode = mode;
        std::fs::write(
            dir.path().join("fork-config.json"),
            saved_config.to_string(),
        )
        .unwrap();
        std::fs::write(dir.path().join("fork-response.json"), response.to_string()).unwrap();
        let mut run = adapter.start_run(spec).await.unwrap();
        completed(&mut run).await;
        let input = frames(&dir);
        let fork = input
            .iter()
            .position(|v| v["method"] == "thread/fork")
            .unwrap();
        assert_eq!(
            input[..fork]
                .iter()
                .any(|v| v["method"] == "config/read" && v["params"]["cwd"] == json!(dir.path())),
            mode == TaskMode::Work
        );
        assert_eq!(input[fork]["params"][option], value);
        assert_eq!(input[fork]["params"]["approvalPolicy"], "on-request");
        assert_eq!(input[fork]["params"]["approvalsReviewer"], "user");
        let turn = input[fork + 1..]
            .iter()
            .find(|v| v["method"] == "turn/start")
            .unwrap();
        assert_eq!(turn["params"]["approvalPolicy"], "on-request");
        assert_eq!(turn["params"]["approvalsReviewer"], "user");
        if mode != TaskMode::Work {
            assert_eq!(
                turn["params"]["sandboxPolicy"],
                json!({"type":"readOnly","networkAccess":false})
            );
        }
    }
}

#[tokio::test]
async fn fork_refuses_unconfirmed_or_inherited_permissions_and_source_identity() {
    for (name, response, reason) in [
        (
            "fork-response.json",
            json!({"thread":{"id":SOURCE.to_uppercase()}}),
            "new thread",
        ),
        (
            "fork-response.json",
            json!({"thread":{"id":""}}),
            "new thread",
        ),
        (
            "fork-response.json",
            json!({"sandbox":{"type":"dangerFullAccess"}}),
            "permissions",
        ),
        (
            "fork-response.json",
            json!({"approvalPolicy":"never"}),
            "ask you",
        ),
        (
            "fork-response.json",
            json!({"approvalsReviewer":"auto_review"}),
            "permissions",
        ),
        (
            "fork-response.json",
            json!({"approvalsReviewer":null}),
            "permissions",
        ),
        ("fork-missing", Value::Null, "no rollout found"),
    ] {
        let (dir, adapter, mut spec) = fixture();
        fork_spec(&mut spec);
        std::fs::write(dir.path().join(name), response.to_string()).unwrap();
        let mut run = adapter.start_run(spec).await.unwrap();
        loop {
            match event(&mut run.events).await {
                HarnessEvent::SessionStarted { .. } => panic!("accepted an unconfirmed fork"),
                HarnessEvent::Exited { exit, .. } => {
                    assert!(
                        matches!(exit, RunExit::Failed { reason: text } if text.contains(reason))
                    );
                    break;
                }
                _ => {}
            }
        }
        let input = frames(&dir);
        assert!(input.iter().any(|v| v["method"] == "thread/fork"));
        assert!(!input.iter().any(|v| matches!(
            v["method"].as_str(),
            Some("thread/start" | "thread/resume" | "turn/start")
        )));
    }
}

#[tokio::test]
async fn fork_refuses_an_unconfirmed_named_permission_profile() {
    let (dir, adapter, mut spec) = fixture();
    fork_spec(&mut spec);
    std::fs::write(
        dir.path().join("fork-config.json"),
        r#"{"default_permissions":":read-only"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("fork-response.json"),
        r#"{"activePermissionProfile":{"id":":workspace"}}"#,
    )
    .unwrap();
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::SessionStarted { .. } => panic!("accepted the wrong permission profile"),
            HarnessEvent::Exited { exit, .. } => {
                assert!(
                    matches!(exit, RunExit::Failed { reason } if reason.contains("permissions"))
                );
                break;
            }
            _ => {}
        }
    }
    assert!(!frames(&dir).iter().any(|v| v["method"] == "turn/start"));
}

#[tokio::test]
async fn fork_refuses_to_resume_an_existing_thread_at_the_same_time() {
    let (dir, adapter, mut spec) = fixture();
    spec.fork_from = Some(SOURCE.into());
    assert!(matches!(
        adapter.start_run(spec).await,
        Err(HarnessError::Protocol(_))
    ));
    assert!(!dir.path().join("argv.json").exists());
}
