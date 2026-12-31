// SPDX-License-Identifier: Apache-2.0
//! A message to an agent whose turn is over while its helper still works,
//! against the installed Claude Code and through Ophio's own adapter. Ignored:
//! it uses the person's account. The reply must come well before the helper
//! ends, the helper must finish by itself, and its result must still be told.
//!
//! `OPHIO_LIVE_BINARY` is the Claude Code to run, `OPHIO_LIVE_PROJECT` a
//! throwaway folder to run it in, and `OPHIO_LIVE_MODEL` the model (cheapest
//! by default). `OPHIO_LIVE_HELPER=agent` starts a helper agent rather than a
//! command in the background.
use harness_claude::ClaudeAdapter;
use ports::{HarnessAdapter, HarnessEvent, MessageRef, PromptInput, RunEnv, RunExit, RunSpec};
use protocol::model::{ChildState, DeliveryState, LaunchPolicy, TaskMode};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const COMMAND: &str = "This is a test. Use the Bash tool once with run_in_background set to true \
to run `sleep 60; echo HELPER-RESULT-42`. Do not wait for it and do not read its output now. End \
your turn at once saying STARTED. When you are notified that it finished, read its output and \
say what it printed.";
const AGENT: &str = "This is a test. Use the Agent tool once, in the background, with this task: \
`Run the shell command \"sleep 60; echo HELPER-RESULT-42\" in the foreground with a timeout of \
120 seconds, then report exactly what it printed.` Do not wait for it. End your turn at once \
saying STARTED. When you are notified that it finished, say what it reported.";

fn var(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set")))
}

fn prompt(text: &str) -> PromptInput {
    PromptInput {
        feedback: None,
        text: text.into(),
        images: vec![],
        media: vec![],
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the installed Claude Code with the person's account"]
async fn a_message_is_answered_while_the_helper_works() {
    let agent = std::env::var("OPHIO_LIVE_HELPER").is_ok_and(|kind| kind == "agent");
    let spec = RunSpec {
        started_by: ports::RunStarter::Person,
        run_id: protocol::RunId::new(),
        task_id: protocol::TaskId::new(),
        mode: TaskMode::Work,
        cwd: var("OPHIO_LIVE_PROJECT"),
        prompt: prompt(if agent { AGENT } else { COMMAND }),
        model: Some(std::env::var("OPHIO_LIVE_MODEL").unwrap_or_else(|_| "haiku".into())),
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
    let (mut sent, mut resumed) = (None, 0);
    let (mut replied, mut helper_done, mut told) = (None, None, None);
    let all = async {
        while let Some(event) = started.events.recv().await {
            let now = start.elapsed();
            let line = match event {
                HarnessEvent::AgentMessage { text, .. } => {
                    if text.contains("PINEAPPLE") {
                        replied.get_or_insert(now);
                    }
                    if text.contains("HELPER-RESULT-42") {
                        told = Some(now);
                    }
                    format!("message {text:?}")
                }
                HarnessEvent::Child {
                    native_ref, state, ..
                } => {
                    // The last one: starting a helper agent is itself a
                    // step that completes at once.
                    if state == ChildState::Completed {
                        helper_done = Some(now);
                    }
                    format!("helper {native_ref} {state:?}")
                }
                HarnessEvent::ParentEnded { exit } => {
                    if sent.is_none() {
                        assert!(started.control.can_resume_turn());
                        // What a person writes a few seconds later.
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        let state = started
                            .control
                            .resume_turn(
                                MessageRef(protocol::CommandId::new()),
                                prompt("Unrelated: reply with just the word PINEAPPLE."),
                            )
                            .await
                            .expect("the agent took the message");
                        assert_eq!(state, DeliveryState::HostAccepted);
                        sent = Some(start.elapsed());
                    }
                    format!("turn ended, kept open {exit:?}")
                }
                HarnessEvent::TurnResumed { .. } => {
                    resumed += 1;
                    "went on with the message".into()
                }
                HarnessEvent::LateTurnStarted => "own turn started".into(),
                HarnessEvent::Exited { exit, .. } => {
                    log.push_str(&format!("{:7.2}s exited {exit:?}\n", now.as_secs_f64()));
                    return Some(exit);
                }
                _ => continue,
            };
            log.push_str(&format!("{:7.2}s {line}\n", now.as_secs_f64()));
        }
        None
    };
    let exit = tokio::time::timeout(Duration::from_secs(240), all)
        .await
        .expect("the run ended in time");
    println!("{log}sent {sent:?}, replied {replied:?}, helper done {helper_done:?}, told {told:?}");
    assert_eq!(exit, Some(RunExit::Completed), "{log}");
    assert_eq!(resumed, 1, "{log}");
    let (replied, helper_done) = (replied.expect(&log), helper_done.expect(&log));
    assert!(replied + Duration::from_secs(20) < helper_done, "{log}");
    assert!(told.expect(&log) >= helper_done, "{log}");
}
