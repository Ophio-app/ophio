// SPDX-License-Identifier: Apache-2.0

use super::*;
use ports::{HarnessError, MessageRef, NativeApproval, harness::declined_text};
use protocol::{
    CommandId,
    command::{ApprovalDecision, MessageDelivery, QuestionAnswer},
    model::{ActivityStatus, ApprovalKind, DeliveryState, TaskMode},
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

async fn through_approval(run: &mut RunStarted) -> (Vec<HarnessEvent>, NativeApproval) {
    let mut before = Vec::new();
    loop {
        match next(run).await {
            HarnessEvent::ApprovalRequested(request) => return (before, request),
            event @ HarnessEvent::Exited { .. } => {
                panic!("run exited before its approval: {event:?}; earlier events: {before:?}")
            }
            event => before.push(event),
        }
    }
}

fn permission_replies(wire: &[Value]) -> Vec<&Value> {
    wire.iter()
        .filter(|frame| frame.get("result").is_some() && frame.get("method").is_none())
        .collect()
}

async fn check_read_only_mode(mode: TaskMode) {
    let mut fixture = Fixture::new("ask-plan");
    fixture.spec.mode = mode;
    let mut run = fixture.start().await;
    let (before, card) = through_approval(&mut run).await;
    for effect in ["run a command", "change files"] {
        assert!(before.iter().any(|event| matches!(
            event,
            HarnessEvent::Warning { text } if text.contains("read-only") && text.contains(effect)
        )), "missing warning for {effect}: {before:?}");
    }
    assert_eq!(card.kind, ApprovalKind::Question);
    assert_eq!(card.native_request_id, "s:q");
    let [question] = card.questions.as_slice() else {
        panic!("expected one question: {card:?}");
    };
    assert_eq!(question.question, "Which colour?");
    assert_eq!(
        question
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect::<Vec<_>>(),
        ["Red", "Blue"]
    );

    assert!(matches!(
        run.control.resolve_approval(&card.native_request_id, &ApprovalDecision::Allow).await,
        Err(HarnessError::Unsupported(why)) if why.contains("only reads")
    ));
    run.control
        .resolve_approval(
            &card.native_request_id,
            &ApprovalDecision::Answer {
                text: "Blue".into(),
                answers: vec![QuestionAnswer {
                    id: question.id.clone(),
                    question: question.question.clone(),
                    choices: vec!["Blue".into()],
                }],
            },
        )
        .await
        .unwrap();
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    assert!(events.iter().any(|event| matches!(
        event, HarnessEvent::AgentMessage { text, .. } if text == "Blue"
    )));
    let wire = fixture.wire();
    let modes = wire_method(&wire, "session/set_mode");
    assert_eq!(modes.len(), 1);
    assert_eq!(
        modes[0],
        &json!({"jsonrpc":"2.0","id":3,"method":"session/set_mode",
        "params":{"sessionId":SESSION,"modeId":"plan"}})
    );
    assert_eq!(
        permission_replies(&wire),
        [
            &selected(json!(71), "no"),
            &selected(json!(72), "no"),
            &selected(json!("q"), "b")
        ]
    );
}

async fn ask_is_read_only_but_can_answer_questions() {
    check_read_only_mode(TaskMode::Ask).await;
}

async fn plan_is_read_only_but_can_answer_questions() {
    check_read_only_mode(TaskMode::Plan).await;
}

async fn approval_selects_allow_once_even_if_always_is_offered_first() {
    let fixture = Fixture::new("approvals");
    let mut run = fixture.start().await;
    let (_, card) = through_approval(&mut run).await;
    assert_eq!(card.kind, ApprovalKind::Command);
    assert_eq!(card.native_request_id, "n:71");
    assert!(card.detail.as_deref().is_some_and(|text| {
        text.contains("cargo test") && text.contains("This allows every command.")
    }));
    run.control
        .resolve_approval(&card.native_request_id, &ApprovalDecision::Allow)
        .await
        .unwrap();
    assert_eq!(exit(&finish(&mut run).await), &RunExit::Completed);
    assert_eq!(
        permission_replies(&fixture.wire()),
        [&selected(json!(71), "once")]
    );
}

async fn a_failed_update_keeps_the_full_reference_to_its_approval() {
    let fixture = Fixture::new("long-approval-id");
    let mut run = fixture.start().await;
    let (before, card) = through_approval(&mut run).await;
    let key = card.tool_call.as_deref().unwrap();
    let command = "cd app\ncargo test";
    assert_eq!(key, format!("{}-approval", "x".repeat(256)));
    assert!(before.iter().any(|event| matches!(event,
        HarnessEvent::Activity { key: seen, status: ActivityStatus::Running, evidence: Some(evidence), .. }
            if seen == key && evidence.command.as_deref() == Some(command) && evidence.output.is_none()
    )));
    run.control
        .resolve_approval(
            &card.native_request_id,
            &ApprovalDecision::Deny { reason: None },
        )
        .await
        .unwrap();
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    assert!(events.iter().any(|event| matches!(event,
        HarnessEvent::Activity { key: seen, tool, status: ActivityStatus::Failed, evidence: Some(evidence), .. }
            if seen == key && tool == "execute" && evidence.command.as_deref() == Some(command)
                && evidence.output.as_deref() == Some("Permission refused") && !evidence.not_executed
    )));
}

/// An edit the person allowed that turns out to have changed one of agy's
/// settings files stops the run.
async fn an_allowed_edit_that_changed_agy_settings_stops_the_run() {
    let fixture = Fixture::new("approved-then-changed-settings");
    let mut run = fixture.start().await;
    let (_, card) = through_approval(&mut run).await;
    run.control
        .resolve_approval(&card.native_request_id, &ApprovalDecision::Allow)
        .await
        .unwrap();
    let events = finish(&mut run).await;
    assert!(
        matches!(exit(&events), RunExit::Failed { reason } if reason.starts_with("Antigravity changed one of the files"))
    );
    assert_eq!(wire_method(&fixture.wire(), "session/cancel").len(), 1);
}

async fn a_declined_request_is_suppressed_until_the_person_sends_a_follow_up() {
    let fixture = Fixture::new("approvals");
    let mut run = fixture.start().await;
    let (_, first) = through_approval(&mut run).await;
    run.control
        .resolve_approval(
            &first.native_request_id,
            &ApprovalDecision::Deny {
                reason: Some(declined_text(None)),
            },
        )
        .await
        .unwrap();
    loop {
        match next(&mut run).await {
            HarnessEvent::Warning { text } if text.contains("declined again without asking") => {
                break;
            }
            event @ (HarnessEvent::ApprovalRequested(_)
            | HarnessEvent::TurnCompleted { .. }
            | HarnessEvent::Exited { .. }) => {
                panic!("the repeated request should be declined without another card: {event:?}")
            }
            _ => {}
        }
    }
    // The fixture holds the first prompt after its repeated ask was answered,
    // so the person's message can enter the queue before that turn ends.
    run.control.person_spoke();
    let follow_up = MessageRef(CommandId::new());
    assert_eq!(
        run.control
            .send_message(
                follow_up,
                prompt("Please try again"),
                MessageDelivery::NextTurn
            )
            .await
            .unwrap(),
        DeliveryState::QueuedForBoundary
    );
    std::fs::write(&fixture.gate, b"").unwrap();
    let (boundary, new_card) = through_approval(&mut run).await;
    assert_eq!(new_card.kind, ApprovalKind::Command);
    assert_eq!(new_card.native_request_id, first.native_request_id);
    assert!(
        boundary
            .iter()
            .any(|event| matches!(event, HarnessEvent::TurnCompleted { .. }))
    );
    run.control
        .resolve_approval(&new_card.native_request_id, &ApprovalDecision::Allow)
        .await
        .unwrap();
    assert_eq!(exit(&finish(&mut run).await), &RunExit::Completed);
    assert_eq!(
        permission_replies(&fixture.wire()),
        [
            &selected(json!(71), "no"),
            &selected(json!(71), "no"),
            &selected(json!(71), "once")
        ]
    );
}

async fn always_only_cannot_be_allowed_and_remains_pending() {
    let mut fixture = Fixture::new("approvals");
    fixture.spec.prompt = prompt("always-only");
    let mut run = fixture.start().await;
    let (_, card) = through_approval(&mut run).await;
    assert!(matches!(
        run.control.resolve_approval(&card.native_request_id, &ApprovalDecision::Allow).await,
        Err(HarnessError::Unsupported(why)) if why.contains("allow just this once")
    ));
    run.control
        .resolve_approval(
            &card.native_request_id,
            &ApprovalDecision::Deny { reason: None },
        )
        .await
        .expect("refusing Allow must not remove the pending request");
    assert_eq!(exit(&finish(&mut run).await), &RunExit::Completed);
    assert_eq!(permission_replies(&fixture.wire()), [&cancelled(json!(71))]);
}

fn check_cancel_frame(frame: &Value) {
    assert_eq!(
        frame,
        &json!({
            "jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": "session-fixture"}
        })
    );
}

async fn check_interrupt(scenario: &str, ignored: bool) {
    let fixture = Fixture::new(scenario);
    let mut run = fixture.start().await;
    let (_, card) = through_approval(&mut run).await;
    #[cfg(target_os = "linux")]
    let process = {
        let pid = run
            .control
            .process_id()
            .expect("fake agent has a process id");
        let path = std::path::PathBuf::from(format!("/proc/{pid}"));
        assert!(path.exists(), "fake agent was not running before interrupt");
        path
    };
    let started = Instant::now();
    run.control.interrupt().await.unwrap();
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Interrupted);
    assert!(events.iter().any(|event| matches!(
        event,
        HarnessEvent::ApprovalClosed { native_request_id, outcome: None }
            if native_request_id == &card.native_request_id
    )));
    let completed_a_turn = events
        .iter()
        .any(|event| matches!(event, HarnessEvent::TurnCompleted { .. }));
    assert_eq!(
        completed_a_turn, !ignored,
        "only the cooperating peer returns a prompt response"
    );
    if ignored {
        let elapsed = started.elapsed();
        assert!(
            (Duration::from_millis(4500)..Duration::from_secs(10)).contains(&elapsed),
            "an ignored cancel should end after about five seconds, not {elapsed:?}"
        );
    }
    #[cfg(target_os = "linux")]
    assert!(
        !process.exists(),
        "the fake agent must be gone when Exited arrives"
    );
    let wire = fixture.wire();
    let cancels = wire_method(&wire, "session/cancel");
    assert_eq!(cancels.len(), 1);
    check_cancel_frame(cancels[0]);
    assert_eq!(permission_replies(&wire), [&cancelled(json!(71))]);
    let cancel_index = wire.iter().position(|frame| frame == cancels[0]).unwrap();
    let reply_index = wire
        .iter()
        .position(|frame| frame == &cancelled(json!(71)))
        .unwrap();
    assert!(cancel_index < reply_index);
}

async fn interrupt_cancels_the_turn_and_closes_its_pending_approval() {
    check_interrupt("interrupt", false).await;
}

async fn ignored_interrupt_times_out_and_ends_the_process() {
    check_interrupt("ignore-cancel", true).await;
}

async fn wait_for_first_follow_up_turn(run: &mut RunStarted) {
    loop {
        match next(run).await {
            HarnessEvent::AgentTextDelta { text, .. } if text == "first turn started" => return,
            event @ (HarnessEvent::TurnCompleted { .. } | HarnessEvent::Exited { .. }) => {
                panic!("the fixture's first turn should be held: {event:?}")
            }
            _ => {}
        }
    }
}

async fn queue(run: &RunStarted, text: &str, delivery: MessageDelivery) -> MessageRef {
    let reference = MessageRef(CommandId::new());
    run.control.person_spoke();
    assert_eq!(
        run.control
            .send_message(reference, prompt(text), delivery)
            .await
            .unwrap(),
        DeliveryState::QueuedForBoundary
    );
    reference
}

fn assert_delivered_after_boundary(events: &[HarnessEvent], reference: MessageRef, text: &str) {
    let boundary = events
        .iter()
        .position(|e| matches!(e, HarnessEvent::TurnCompleted { .. }))
        .unwrap();
    let deliveries: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(i, event)| match event {
            HarnessEvent::MessageDelivery { message_ref, state } if *message_ref == reference => {
                Some((i, *state))
            }
            _ => None,
        })
        .collect();
    let [
        (accepted, DeliveryState::HostAccepted),
        (delivered, DeliveryState::NativeDelivered),
    ] = deliveries.as_slice()
    else {
        panic!("expected the host and native delivery updates in order: {deliveries:?}");
    };
    assert!(boundary < *accepted && accepted < delivered);
    assert!(events.iter().any(
        |event| matches!(event, HarnessEvent::AgentMessage { text: message, .. } if message == text)
    ));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, HarnessEvent::TurnCompleted { .. }))
            .count(),
        2
    );
}

fn assert_follow_up_prompt(wire: &[Value], text: &str) {
    let prompts = wire_method(wire, "session/prompt");
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompts[1]["params"]["prompt"],
        json!([{"type": "text", "text": text}])
    );
}

async fn queued_follow_up_waits_for_boundary_and_withdrawn_message_never_reaches_wire() {
    let fixture = Fixture::new("follow-ups");
    let mut run = fixture.start().await;
    wait_for_first_follow_up_turn(&mut run).await;
    let withdrawn = queue(&run, "withdraw this", MessageDelivery::NextTurn).await;
    let held = queue(&run, "after the boundary", MessageDelivery::NextTurn).await;
    run.control.cancel_message(withdrawn).await.unwrap();
    assert!(matches!(
        run.control.cancel_message(withdrawn).await,
        Err(HarnessError::MessageNotQueued)
    ));
    assert_eq!(wire_method(&fixture.wire(), "session/prompt").len(), 1);
    std::fs::write(&fixture.gate, b"").unwrap();

    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    assert_delivered_after_boundary(&events, held, "after the boundary");
    let withdrawal: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            HarnessEvent::MessageDelivery { message_ref, state } if *message_ref == withdrawn => {
                Some(*state)
            }
            _ => None,
        })
        .collect();
    assert_eq!(withdrawal, [DeliveryState::Cancelled]);
    let wire = fixture.wire();
    assert_follow_up_prompt(&wire, "after the boundary");
    assert!(wire_method(&wire, "session/cancel").is_empty());
}

async fn interrupt_and_send_starts_the_follow_up_without_releasing_the_gate() {
    let fixture = Fixture::new("follow-ups");
    let mut run = fixture.start().await;
    wait_for_first_follow_up_turn(&mut run).await;
    let reference = queue(
        &run,
        "interrupt and continue",
        MessageDelivery::InterruptAndSend,
    )
    .await;
    let events = finish(&mut run).await;
    assert_eq!(exit(&events), &RunExit::Completed);
    assert_delivered_after_boundary(&events, reference, "interrupt and continue");
    assert!(!fixture.gate.exists());
    let wire = fixture.wire();
    assert_follow_up_prompt(&wire, "interrupt and continue");
    let prompts = wire_method(&wire, "session/prompt");
    let cancels = wire_method(&wire, "session/cancel");
    assert_eq!(cancels.len(), 1);
    check_cancel_frame(cancels[0]);
    let position = |frame: &Value| wire.iter().position(|value| value == frame).unwrap();
    assert!(
        position(prompts[0]) < position(cancels[0]) && position(cancels[0]) < position(prompts[1])
    );
}

acp_tests!(
    ask_is_read_only_but_can_answer_questions,
    plan_is_read_only_but_can_answer_questions,
    approval_selects_allow_once_even_if_always_is_offered_first,
    a_failed_update_keeps_the_full_reference_to_its_approval,
    an_allowed_edit_that_changed_agy_settings_stops_the_run,
    a_declined_request_is_suppressed_until_the_person_sends_a_follow_up,
    always_only_cannot_be_allowed_and_remains_pending,
    interrupt_cancels_the_turn_and_closes_its_pending_approval,
    ignored_interrupt_times_out_and_ends_the_process,
    queued_follow_up_waits_for_boundary_and_withdrawn_message_never_reaches_wire,
    interrupt_and_send_starts_the_follow_up_without_releasing_the_gate,
);
