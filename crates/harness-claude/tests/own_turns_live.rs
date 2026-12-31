// SPDX-License-Identifier: Apache-2.0
//! Work left by a turn Claude Code starts by itself, against the installed
//! Claude Code and through Ophio's own adapter. Ignored: it uses the person's
//! account. One run: the prompt's turn leaves two short commands that finish
//! together, the turn that answers them leaves another, the next one more.
//! Every command must finish by itself, the last must be answered, and the
//! run must end promptly after that.
//!
//! `OPHIO_LIVE_BINARY` is the Claude Code to run, `OPHIO_LIVE_PROJECT` a
//! throwaway folder to run it in, and `OPHIO_LIVE_MODEL` the model (cheapest
//! by default).
use harness_claude::ClaudeAdapter;
use ports::{HarnessAdapter, HarnessEvent, PromptInput, RunEnv, RunExit, RunSpec};
use protocol::model::{ChildState, LaunchPolicy, TaskMode};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    time::{Duration, Instant},
};

const PROMPT: &str = "This is a test of background commands. Always use the Bash tool with \
run_in_background set to true, never wait for a command and never read its output. \
Step 1, now: start `sleep 5; echo A` and `sleep 5; echo B`, both in one message, and end your \
turn saying STEP1. You will be notified as they finish. Step 2, once both have: start \
`sleep 6; echo C` and end your turn saying STEP2. Step 3, when C finishes: start \
`sleep 6; echo D` and end your turn saying STEP3. Step 4, when D finishes: start nothing and \
say ALLDONE.";

fn var(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set")))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the installed Claude Code with the person's account"]
async fn real_work_left_by_claude_codes_own_turns_is_kept_until_it_is_answered() {
    let model = std::env::var("OPHIO_LIVE_MODEL").unwrap_or_else(|_| "haiku".into());
    let spec = RunSpec {
        started_by: ports::RunStarter::Ophio,
        run_id: protocol::RunId::new(),
        task_id: protocol::TaskId::new(),
        mode: TaskMode::Work,
        cwd: var("OPHIO_LIVE_PROJECT"),
        prompt: PromptInput {
            feedback: None,
            text: PROMPT.into(),
            images: vec![],
            media: vec![],
        },
        model: Some(model),
        effort: None,
        launch_policy: Some(LaunchPolicy::BypassPermissions),
        helper_policy: None,
        resume_session: None,
        fork_from: None,
        resume_from_mode: None,
        mission: None,
        branch: None,
        start: None,
        bridge: None,
        project_settings: false,
        env: RunEnv::default(),
        github: None,
        scratch: None,
        attached: None,
        questions: true,
        sandbox: None,
        web: false,
        disabled: Default::default(),
    };
    let adapter = ClaudeAdapter::with_binary(var("OPHIO_LIVE_BINARY"));
    let start = Instant::now();
    let mut started = adapter.start_run(spec).await.expect("Claude Code started");
    let mut log = String::new();
    let mut said = String::new();
    let mut children = BTreeMap::new();
    let mut last_reply = start;
    let all = async {
        while let Some(event) = started.events.recv().await {
            let line = match event {
                HarnessEvent::AgentMessage { text, .. } => {
                    said.push_str(&text);
                    last_reply = Instant::now();
                    format!("message {text:?}")
                }
                HarnessEvent::Child {
                    native_ref, state, ..
                } => {
                    let line = format!("child {native_ref} {state:?}");
                    children.insert(native_ref, state);
                    line
                }
                HarnessEvent::ParentEnded { exit } => format!("turn ended, kept open {exit:?}"),
                HarnessEvent::LateTurnStarted => "own turn started".into(),
                HarnessEvent::Exited { exit, .. } => {
                    log.push_str(&format!("exited {exit:?}\n"));
                    return Some(exit);
                }
                _ => continue,
            };
            log.push_str(&format!("{:7.2}s {line}\n", start.elapsed().as_secs_f64()));
        }
        None
    };
    let exit = tokio::time::timeout(Duration::from_secs(240), all)
        .await
        .expect("the run ended in time");
    let after = last_reply.elapsed();
    println!("{log}ended {after:?} after the last reply");
    assert_eq!(exit, Some(RunExit::Completed), "{log}");
    assert!(said.contains("ALLDONE"), "{log}");
    assert!(children.len() >= 4, "{log}");
    assert!(
        children
            .values()
            .all(|state| *state == ChildState::Completed),
        "{log}"
    );
    assert!(after < Duration::from_secs(5), "{log}");
}
