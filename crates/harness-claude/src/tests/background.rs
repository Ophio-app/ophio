// SPDX-License-Identifier: Apache-2.0
use super::*;

fn background(mode: &str) -> (tempfile::TempDir, ClaudeAdapter, RunSpec) {
    let (dir, _, mut spec) = fixture();
    let binary = dir.path().join("background-claude");
    test_support::executable(
        &binary,
        include_str!("../../../test-support/fixtures/claude_background.py"),
    )
    .unwrap();
    spec.prompt.text = mode.into();
    (dir, ClaudeAdapter::with_binary(binary), spec)
}
async fn parent_ended(run: &mut RunStarted) {
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::ParentEnded { .. }
    ) {}
}
#[tokio::test]
async fn completed_parent_keeps_both_children_visible_and_independently_stoppable() {
    let (_dir, adapter, spec) = background("complete");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    assert!(run.control.child_stop_availability("job-1").is_available());
    assert_eq!(
        run.control.stop_child("job-1").await.unwrap().state,
        ChildState::Stopped
    );
    assert!(run.control.child_stop_availability("job-2").is_available());
    assert_eq!(
        run.control.stop_child("job-2").await.unwrap().state,
        ChildState::Stopped
    );
    while !matches!(event(&mut run.events).await, HarnessEvent::Exited { .. }) {}
    assert!(run.events.recv().await.is_none());
}
#[tokio::test]
async fn stop_interrupts_then_stops_every_live_background_task() {
    let (dir, adapter, spec) = background("wait");
    let mut run = adapter.start_run(spec).await.unwrap();
    while !matches!(event(&mut run.events).await, HarnessEvent::Child { native_ref, .. } if native_ref == "job-2")
    {
    }
    run.control.interrupt().await.unwrap();
    let mut stopped = Vec::new();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::Child {
                native_ref,
                state: ChildState::Stopped,
                ..
            } => stopped.push(native_ref),
            HarnessEvent::Exited {
                exit: RunExit::Interrupted,
                ..
            } => break,
            _ => {}
        }
    }
    stopped.sort();
    assert_eq!(stopped, ["job-1", "job-2"]);
    let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("controls.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(requests[0]["subtype"], "interrupt");
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["subtype"] == "stop_task")
            .count(),
        2
    );
}
#[tokio::test]
async fn an_ignored_stop_remains_active_and_does_not_block_another_child() {
    let (_dir, adapter, spec) = background("ignore");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let (ignored, stopped) = tokio::join!(
        run.control.stop_child("job-2"),
        run.control.stop_child("job-1")
    );
    assert_eq!(ignored.unwrap().state, ChildState::Active);
    assert_eq!(stopped.unwrap().state, ChildState::Stopped);
    assert!(matches!(
        run.control.stop_child("unreported").await,
        Err(HarnessError::Unsupported(_))
    ));
    run.control.shutdown().await.unwrap();
}
#[tokio::test]
async fn natural_completion_is_not_labelled_stopped_and_exit_is_not_cleanup_proof() {
    for mode in ["natural", "exit"] {
        let (_dir, adapter, spec) = background(mode);
        let mut run = adapter.start_run(spec).await.unwrap();
        let mut completed = 0;
        loop {
            match event(&mut run.events).await {
                HarnessEvent::Child {
                    state: ChildState::Completed,
                    ..
                } => completed += 1,
                HarnessEvent::Child {
                    state: ChildState::Stopped,
                    ..
                } => panic!("unsolicited stop"),
                HarnessEvent::Exited { .. } => break,
                _ => {}
            }
        }
        assert_eq!(completed, if mode == "natural" { 2 } else { 0 });
        assert!(!run.control.child_stop_availability("job-1").is_available());
    }
}
#[tokio::test]
async fn a_resumed_session_answers_after_reporting_lost_background_work() {
    let (_dir, adapter, spec) = background("resumed");
    let mut run = adapter.start_run(spec).await.unwrap();
    let (mut replied, mut usage) = (false, None);
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::AgentMessage { text, .. } => replied = text == "Carrying on",
            HarnessEvent::TurnCompleted { usage: u } => usage = u,
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(replied, "the queued message was never answered");
    assert_eq!(usage.unwrap().output_tokens, Some(4));
    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
}
/// The next event, waiting as long as a turn may take to report.
async fn slow_event(run: &mut RunStarted) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(20), run.events.recv())
        .await
        .unwrap()
        .unwrap()
}
#[tokio::test]
async fn a_turn_claude_code_starts_itself_after_the_parent_ends_runs_to_its_result() {
    let (dir, adapter, spec) = background("notified");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let (mut late, mut replies) = (false, Vec::new());
    let mut completed = std::collections::BTreeSet::new();
    let exit = loop {
        match slow_event(&mut run).await {
            HarnessEvent::LateTurnStarted => late = true,
            HarnessEvent::AgentMessage { text, .. } => replies.push(text),
            HarnessEvent::Child {
                native_ref,
                state: ChildState::Completed,
                ..
            } => {
                completed.insert(native_ref);
            }
            HarnessEvent::ParentEnded { .. } => panic!("no background work was left"),
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert_eq!(Vec::from_iter(completed), ["job-1", "job-2"]);
    // Its result came over three seconds after the last task finished; the
    // turn was not cut off when that task ended.
    assert_eq!(replies, ["Looking at the build", "Screenshots are ready"]);
    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
    // The fixture saw its input close and ended by itself: it was not killed.
    assert!(dir.path().join("closed").exists());
    assert!(late, "the agent's own turn was not reported");
    assert!(run.events.recv().await.is_none());
}
#[tokio::test]
async fn stop_interrupts_a_turn_claude_code_started_itself() {
    let (dir, adapter, spec) = background("notified-stop");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    while !matches!(event(&mut run.events).await, HarnessEvent::LateTurnStarted) {}
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::AgentMessage { .. }
    ) {}
    run.control.close_admission();
    run.control.interrupt().await.unwrap();
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::AgentMessage { text, .. } => panic!("ran on after Stop: {text}"),
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(matches!(exit, RunExit::Interrupted), "{exit:?}");
    let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("controls.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(requests[0]["subtype"], "interrupt");
    assert!(run.events.recv().await.is_none());
}
#[tokio::test]
async fn a_turn_claude_code_starts_itself_keeps_its_result_when_it_then_exits() {
    let (_dir, adapter, spec) = background("answered-exit");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let (mut late, mut replies) = (false, Vec::new());
    let exit = loop {
        match slow_event(&mut run).await {
            HarnessEvent::LateTurnStarted => late = true,
            HarnessEvent::AgentMessage { text, .. } => replies.push(text),
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(late, "the agent's own turn was not reported");
    // The turn outlasted the three seconds a closed input allows, and its
    // process exited before its last lines were read: they still were.
    assert_eq!(replies, ["Looking at the build", "Screenshots are ready"]);
    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
    assert!(run.events.recv().await.is_none());
}
#[tokio::test]
async fn stop_after_the_process_exited_keeps_the_result_it_wrote() {
    let (_dir, adapter, spec) = background("exited");
    let mut run = adapter.start_run(spec).await.unwrap();
    // The process has exited; its last lines are not read yet.
    tokio::time::sleep(Duration::from_millis(500)).await;
    run.control.close_admission();
    run.control.interrupt().await.unwrap();
    let mut replies = Vec::new();
    let exit = loop {
        match slow_event(&mut run).await {
            HarnessEvent::AgentMessage { text, .. } => replies.push(text),
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert_eq!(replies, ["All done"]);
    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
    assert!(run.events.recv().await.is_none());
}
/// What a run says after its parent turn ended, until its process does.
struct Rest {
    late: usize,
    /// How often a turn ended with the run still kept open.
    kept: usize,
    replies: Vec<String>,
    completed: std::collections::BTreeSet<String>,
    exit: RunExit,
}
async fn rest(run: &mut RunStarted) -> Rest {
    let mut rest = Rest {
        late: 0,
        kept: 0,
        replies: Vec::new(),
        completed: std::collections::BTreeSet::new(),
        exit: RunExit::Interrupted,
    };
    loop {
        match slow_event(run).await {
            HarnessEvent::LateTurnStarted => rest.late += 1,
            HarnessEvent::ParentEnded { .. } => rest.kept += 1,
            HarnessEvent::AgentMessage { text, .. } => rest.replies.push(text),
            HarnessEvent::Child {
                native_ref,
                state: ChildState::Completed,
                ..
            } => {
                rest.completed.insert(native_ref);
            }
            HarnessEvent::Exited { exit, .. } => {
                rest.exit = exit;
                assert!(run.events.recv().await.is_none());
                return rest;
            }
            _ => {}
        }
    }
}
async fn job_1_finished(run: &mut RunStarted) {
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::Child {
            state: ChildState::Completed,
            ..
        }
    ) {}
}
/// Lets the actor read its latest frames, then moves its clock on by `time`.
async fn pass(time: Duration) {
    tokio::time::sleep(Duration::from_millis(200)).await;
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}
fn controls(dir: &tempfile::TempDir) -> Vec<Value> {
    std::fs::read_to_string(dir.path().join("controls.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
/// The last background work finishes, Claude Code answers it in a turn it
/// starts by itself, and that turn leaves new work it expects to be woken
/// by. That work is kept like the parent turn's, round after round.
#[tokio::test]
async fn work_left_by_a_turn_claude_code_started_itself_is_kept_for_every_round() {
    let (dir, adapter, spec) = background("rounds");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let rest = rest(&mut run).await;
    assert_eq!(rest.replies, ["Round 1", "Round 2", "Round 3"]);
    assert_eq!(Vec::from_iter(rest.completed), ["job-1", "job-2", "job-3"]);
    assert_eq!((rest.late, rest.kept), (3, 2));
    assert!(matches!(rest.exit, RunExit::Completed), "{:?}", rest.exit);
    // Each turn ran with its input open, and the process ended by itself.
    assert!(!dir.path().join("closed-early").exists());
    assert!(dir.path().join("closed").exists());
}
/// Two tasks that finish together bring an empty turn, then the one that
/// answers both. The empty turn ends nothing, and is not reported as an end.
#[tokio::test]
async fn an_empty_turn_before_the_answer_does_not_let_the_run_go() {
    let (dir, adapter, spec) = background("together");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let rest = rest(&mut run).await;
    assert_eq!(rest.replies, ["Both are in", "All done"]);
    assert_eq!(Vec::from_iter(rest.completed), ["job-1", "job-2", "job-3"]);
    assert_eq!((rest.late, rest.kept), (3, 1));
    assert!(matches!(rest.exit, RunExit::Completed), "{:?}", rest.exit);
    assert!(!dir.path().join("closed-early").exists());
    assert!(dir.path().join("closed").exists());
}
/// A task that finishes during the parent turn's last step is answered in a
/// turn of its own too.
#[tokio::test]
async fn work_that_finishes_in_the_parents_last_step_is_still_answered() {
    let (dir, adapter, spec) = background("last-step");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let rest = rest(&mut run).await;
    assert_eq!(rest.replies, ["Looking at the build"]);
    assert_eq!((rest.late, rest.kept), (1, 0));
    assert!(matches!(rest.exit, RunExit::Completed), "{:?}", rest.exit);
    assert!(!dir.path().join("closed-early").exists());
    assert!(dir.path().join("closed").exists());
}
/// A task the parent turn already read about owes no turn: the run ends at
/// once, with nothing waited for.
#[tokio::test]
async fn work_the_parent_turn_read_about_is_not_waited_for() {
    let (dir, adapter, spec) = background("mid-turn");
    let mut run = adapter.start_run(spec).await.unwrap();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::ParentEnded { .. } => panic!("no background work was left"),
            HarnessEvent::Exited { exit, .. } => {
                assert!(matches!(exit, RunExit::Completed), "{exit:?}");
                break;
            }
            _ => {}
        }
    }
    assert!(dir.path().join("closed").exists());
}
/// When no turn follows the last background work, the input stays open for
/// a bounded time, then the run ends as the parent turn did.
#[tokio::test]
async fn a_run_whose_finished_work_is_never_answered_ends_after_a_bounded_wait() {
    let (dir, adapter, spec) = background("unanswered");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    job_1_finished(&mut run).await;
    pass(SHUTDOWN_GRACE + Duration::from_millis(1)).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!dir.path().join("closed").exists(), "closed too soon");
    pass(OWN_TURN_WAIT).await;
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::Exited { exit, .. } => break exit,
            HarnessEvent::ParentEnded { .. } | HarnessEvent::LateTurnStarted => {
                panic!("no turn began")
            }
            _ => {}
        }
    };
    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
    assert!(dir.path().join("closed").exists());
}
/// A turn that begins only after that wait closed the input still runs to
/// its result.
#[tokio::test]
async fn a_turn_claude_code_starts_after_its_input_closed_keeps_its_result() {
    let (dir, adapter, spec) = background("answered-late");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    job_1_finished(&mut run).await;
    pass(OWN_TURN_WAIT).await;
    let rest = rest(&mut run).await;
    assert_eq!(rest.replies, ["Looking at the build"]);
    assert_eq!((rest.late, rest.kept), (1, 0));
    assert!(matches!(rest.exit, RunExit::Completed), "{:?}", rest.exit);
    assert!(dir.path().join("closed-early").exists());
}
/// Stop in a turn Claude Code began after the last work finished: its input
/// is open, so the turn is interrupted and the work it started is stopped.
#[tokio::test]
async fn stop_in_a_later_round_interrupts_it_and_stops_the_work_it_started() {
    let (dir, adapter, spec) = background("stop-round");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    while !matches!(event(&mut run.events).await, HarnessEvent::Child { native_ref, state: ChildState::Active, .. } if native_ref == "job-2")
    {
    }
    run.control.close_admission();
    run.control.interrupt().await.unwrap();
    let mut stopped = false;
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::AgentMessage { text, .. } => panic!("ran on after Stop: {text}"),
            HarnessEvent::LateTurnStarted => panic!("another turn began after Stop"),
            HarnessEvent::Child {
                native_ref,
                state: ChildState::Stopped,
                ..
            } => stopped |= native_ref == "job-2",
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(matches!(exit, RunExit::Interrupted), "{exit:?}");
    assert!(stopped, "the work that turn started was not stopped");
    let requests = controls(&dir);
    assert_eq!(requests[0]["subtype"], "interrupt");
    assert_eq!(requests[1]["task_id"], "job-2");
    assert!(!dir.path().join("closed-early").exists());
}
/// Stop, or Ophio shutting down, while the run waits for a turn that has not
/// begun: the wait ends at once, and a turn that begins then is cut short.
#[tokio::test]
async fn stop_and_shutdown_end_the_wait_for_a_turn_at_once() {
    for mode in ["unanswered", "answered-late"] {
        for stop in [true, false] {
            let (dir, adapter, spec) = background(mode);
            let mut run = adapter.start_run(spec).await.unwrap();
            parent_ended(&mut run).await;
            job_1_finished(&mut run).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let control = run.control.clone();
            let asked = tokio::spawn(async move {
                control.close_admission();
                if stop {
                    control.interrupt().await
                } else {
                    control.shutdown().await
                }
            });
            // Within the three seconds `event` allows: far less than the wait,
            // and less than the turn takes.
            let exit = loop {
                match event(&mut run.events).await {
                    HarnessEvent::LateTurnStarted => panic!("a turn ran on"),
                    HarnessEvent::Exited { exit, .. } => break exit,
                    _ => {}
                }
            };
            asked.await.unwrap().unwrap();
            // The finished turn's own end stands.
            assert!(matches!(exit, RunExit::Completed), "{exit:?}");
            assert!(dir.path().join("closed").exists());
        }
    }
}
fn text(text: &str) -> PromptInput {
    PromptInput {
        text: text.into(),
        ..Default::default()
    }
}
/// What happened from the moment a message reopened the run.
async fn resume(run: &mut RunStarted, mode: &str) -> MessageRef {
    let message = MessageRef(protocol::CommandId::new());
    assert!(run.control.can_resume_turn());
    assert_eq!(
        run.control.resume_turn(message, text(mode)).await.unwrap(),
        DeliveryState::HostAccepted
    );
    // Nothing of the message's turn comes before the word that it began.
    loop {
        match event(&mut run.events).await {
            HarnessEvent::TurnResumed { message_ref } => {
                assert_eq!(message_ref, message);
                break;
            }
            HarnessEvent::MessageDelivery { .. } => panic!("written before the turn resumed"),
            _ => {}
        }
    }
    message
}
async fn read(run: &mut RunStarted, message: MessageRef) {
    while !matches!(
        event(&mut run.events).await,
        HarnessEvent::MessageDelivery { message_ref, state: DeliveryState::NativeDelivered }
            if message_ref == message
    ) {}
}
/// The person writes while both tasks still run: the message is read and
/// answered at once, the tasks go on, and their results are still told.
#[tokio::test]
async fn a_message_after_the_parent_ended_is_answered_while_the_work_goes_on() {
    let (dir, adapter, spec) = background("complete");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let message = resume(&mut run, "talk").await;
    read(&mut run, message).await;
    let rest = rest(&mut run).await;
    assert_eq!(rest.replies, ["Here now", "The rest is in"]);
    assert_eq!(Vec::from_iter(rest.completed), ["job-1", "job-2"]);
    // The turn ended with the tasks still going, and they had one of their own.
    assert_eq!((rest.late, rest.kept), (2, 1));
    assert!(matches!(rest.exit, RunExit::Completed), "{:?}", rest.exit);
    assert!(controls(&dir).is_empty(), "a task was stopped");
    assert!(!dir.path().join("closed-early").exists());
}
/// Message after message, each in a turn of its own. An ordinary follow-up
/// between turns is refused rather than lost, as before.
#[tokio::test]
async fn every_message_while_work_goes_on_gets_its_turn() {
    let (dir, adapter, spec) = background("complete");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    for _ in 0..3 {
        assert!(matches!(
            run.control
                .send_message(
                    MessageRef(protocol::CommandId::new()),
                    text("talk-stay"),
                    MessageDelivery::Steer
                )
                .await,
            Err(HarnessError::NotActive)
        ));
        let message = resume(&mut run, "talk-stay").await;
        read(&mut run, message).await;
        parent_ended(&mut run).await;
    }
    let talked = std::fs::read_to_string(dir.path().join("talked.jsonl")).unwrap();
    assert_eq!(talked.lines().count(), 3);
    assert!(run.control.child_stop_availability("job-1").is_available());
    run.control.shutdown().await.unwrap();
}
/// A second message while the reopened turn runs is an ordinary one for it.
#[tokio::test]
async fn a_reopened_turn_takes_messages_like_any_other_and_stops_with_everything() {
    let (dir, adapter, spec) = background("complete");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    let message = resume(&mut run, "talk-long").await;
    read(&mut run, message).await;
    assert!(matches!(
        run.control
            .resume_turn(MessageRef(protocol::CommandId::new()), text("talk-stay"))
            .await,
        Err(HarnessError::NotActive)
    ));
    let held = MessageRef(protocol::CommandId::new());
    assert_eq!(
        run.control
            .send_message(held, text("talk-stay"), MessageDelivery::NextTurn)
            .await
            .unwrap(),
        DeliveryState::QueuedForBoundary
    );
    run.control.close_admission();
    run.control.interrupt().await.unwrap();
    let (mut stopped, mut withdrawn) = (std::collections::BTreeSet::new(), false);
    let exit = loop {
        match event(&mut run.events).await {
            HarnessEvent::MessageDelivery { message_ref, state } => {
                withdrawn |= message_ref == held && state == DeliveryState::Cancelled;
            }
            HarnessEvent::Child {
                native_ref,
                state: ChildState::Stopped,
                ..
            } => {
                stopped.insert(native_ref);
            }
            HarnessEvent::Exited { exit, .. } => break exit,
            _ => {}
        }
    };
    assert!(matches!(exit, RunExit::Interrupted), "{exit:?}");
    assert_eq!(Vec::from_iter(stopped), ["job-1", "job-2"]);
    assert!(withdrawn);
    assert_eq!(controls(&dir)[0]["subtype"], "interrupt");
    assert!(matches!(
        run.control
            .resume_turn(MessageRef(protocol::CommandId::new()), text("talk-stay"))
            .await,
        Err(HarnessError::NotActive | HarnessError::Unsupported(_))
    ));
}
/// The message reaches Claude Code during a turn it began by itself. Whether
/// that turn reads it or the next one does, it is answered and nothing hangs.
#[tokio::test]
async fn a_message_during_a_turn_claude_code_started_itself_is_answered() {
    for (mode, expected) in [
        ("talk-merged", vec!["Here in the same turn"]),
        ("talk-after", vec!["Here now"]),
    ] {
        let (_dir, adapter, spec) = background("notified-stop");
        let mut run = adapter.start_run(spec).await.unwrap();
        parent_ended(&mut run).await;
        while !matches!(
            event(&mut run.events).await,
            HarnessEvent::AgentMessage { .. }
        ) {}
        resume(&mut run, mode).await;
        let mut replies = Vec::new();
        // job-2 still runs, so the turn that answers ends with the run kept.
        loop {
            match event(&mut run.events).await {
                HarnessEvent::AgentMessage { text, .. } => replies.push(text),
                HarnessEvent::LateTurnStarted => panic!("counted as a turn of its own"),
                HarnessEvent::ParentEnded { exit } => {
                    assert!(matches!(exit, RunExit::Completed), "{exit:?}");
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(replies, expected);
        run.control.shutdown().await.unwrap();
    }
}
/// A task finishes just as the message is written, and Claude Code answers
/// that first: its result does not end the turn the message still waits for.
#[tokio::test]
async fn work_that_finishes_as_the_message_is_written_does_not_end_its_turn() {
    let (_dir, adapter, spec) = background("complete");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    resume(&mut run, "talk-crossed").await;
    let mut replies = Vec::new();
    loop {
        match event(&mut run.events).await {
            HarnessEvent::AgentMessage { text, .. } => replies.push(text),
            HarnessEvent::ParentEnded { .. } => break,
            _ => {}
        }
    }
    assert_eq!(replies, ["Job 1 is in", "Here now"]);
    run.control.shutdown().await.unwrap();
}
/// While Ophio waits for a turn that answers finished work, a message is
/// still taken; once the input has closed it is refused, never lost.
#[tokio::test]
async fn a_message_is_taken_until_the_input_closes_and_refused_after() {
    let (_dir, adapter, spec) = background("unanswered");
    let mut run = adapter.start_run(spec).await.unwrap();
    parent_ended(&mut run).await;
    job_1_finished(&mut run).await;
    let message = resume(&mut run, "talk-stay").await;
    read(&mut run, message).await;
    pass(OWN_TURN_WAIT).await;
    while !matches!(event(&mut run.events).await, HarnessEvent::Exited { .. }) {}
    assert!(matches!(
        run.control
            .resume_turn(MessageRef(protocol::CommandId::new()), text("talk-stay"))
            .await,
        Err(HarnessError::NotActive)
    ));
}
