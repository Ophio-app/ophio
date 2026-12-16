// SPDX-License-Identifier: Apache-2.0
use super::*;

async fn working_task(f: &Fixture, computer: bool) -> (TaskId, RunId) {
    let (task_id, _) = f
        .task(
            f.project().await,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            computer,
        )
        .await;
    let run_id = run_started(f, task_id).await;
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::SessionStarted {
                native_session: "session".into(),
                actual_model: None,
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    tokio::time::timeout(WAIT, async {
        while f
            .hub
            .read(|r| r.require::<Task>("task", task_id))
            .unwrap()
            .state
            != TaskState::Working
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    (task_id, run_id)
}

#[tokio::test]
async fn a_computer_correction_does_not_reopen_declined_requests() {
    use crate::more_access::{DECLINED, Declined, declined_before};
    for computer in [true, false] {
        let f = Fixture::new().await;
        let owner = Caller::local_owner();
        let (task_id, run_id) = working_task(&f, computer).await;
        let declined = Declined {
            kind: ApprovalKind::Tool,
            access: false,
            request: "tool".into(),
            needs: Vec::new(),
        };
        f.hub
            .write(|tx| tx.put(DECLINED, run_id, &[&declined]))
            .unwrap();
        let receipt = f
            .hub
            .submit(
                &owner,
                CommandEnvelope::new(Command::SendMessage {
                    harness: None,
                    model: None,
                    effort: None,
                    task_id,
                    text: "Use the other tab".into(),
                    bundle: None,
                    delivery: MessageDelivery::Steer,
                }),
            )
            .await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        assert_eq!(
            f.hub
                .read(|r| declined_before(r, run_id, &declined))
                .unwrap(),
            computer
        );
        f.close().await;
    }
}

/// Hold dispatch of an explicit follow-up, then admit a correction behind
/// it. Neither advancing the native turn nor losing only desktop access may
/// let the pending correction through. An unchanged target still works.
#[tokio::test]
async fn a_pending_correction_requires_the_same_native_turn_and_current_computer_grant() {
    for refusal in [
        Some(ErrorCode::Conflict),
        Some(ErrorCode::PermissionDenied),
        None,
    ] {
        let f = Fixture::new().await;
        let phone = f.device().await;
        assert!(phone.grants.tasks && phone.grants.computer_use);
        let (task_id, run_id) = working_task(&f, true).await;
        let message = |text: &str, delivery| {
            CommandEnvelope::new(Command::SendMessage {
                harness: None,
                model: None,
                effort: None,
                task_id,
                text: text.into(),
                bundle: None,
                delivery,
            })
        };
        let control = &f.harness.controls;
        control.hold_message.store(true, Ordering::SeqCst);
        let held = f
            .hub
            .submit(
                &phone,
                message("explicit follow-up", MessageDelivery::NextTurn),
            )
            .await;
        assert_eq!(held.status, ReceiptStatus::Accepted, "{held:?}");
        tokio::time::timeout(WAIT, control.message_entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        let correction = f
            .hub
            .submit(&phone, message("correct this turn", MessageDelivery::Steer))
            .await;
        assert_eq!(correction.status, ReceiptStatus::Accepted, "{correction:?}");
        if refusal == Some(ErrorCode::Conflict) {
            *control.computer_turn.lock().unwrap() = Some(ports::harness::ComputerTurn::fresh());
        } else if refusal == Some(ErrorCode::PermissionDenied) {
            let Principal::Device { device_id } = phone.principal else {
                panic!("device")
            };
            let changed = f
                .hub
                .submit(
                    &Caller::local_owner(),
                    CommandEnvelope::new(Command::SetDeviceGrants {
                        device_id,
                        expected: Some(phone.grants.clone()),
                        grants: Grants {
                            computer_use: false,
                            ..phone.grants.clone()
                        },
                    }),
                )
                .await;
            assert_eq!(changed.status, ReceiptStatus::Accepted, "{changed:?}");
        }
        control.hold_message.store(false, Ordering::SeqCst);
        control.message_gate.add_permits(1);
        settle(&f.hub, held.command_id).await;
        settle(&f.hub, correction.command_id).await;
        let command = f
            .hub
            .read(|r| r.command(correction.command_id))
            .unwrap()
            .unwrap();
        assert_eq!(command.error.map(|e| e.code), refusal);
        assert_eq!(
            f.hub
                .read(|r| crate::runs::steered_followup(r, correction.command_id))
                .unwrap(),
            Some(refusal.is_none())
        );
        assert_eq!(
            f.hub
                .read(|r| r.require::<Task>("task", task_id))
                .unwrap()
                .current_run,
            Some(run_id)
        );
        let mut expected = vec!["explicit follow-up"];
        if refusal.is_none() {
            expected.push("correct this turn");
        }
        assert_eq!(*control.texts.lock().unwrap(), expected);
        assert_eq!(control.person_messages.load(Ordering::SeqCst), 1);
        f.close().await;
    }
}

/// A computer-use run acts on the desktop. Directing it needs the same
/// `computer_use` grant as starting or resuming it; stopping and denying do not.
#[tokio::test]
async fn only_computer_use_holders_steer_or_answer_a_computer_use_run() {
    let f = Fixture::new().await;
    let owner = Caller::local_owner();
    let project_id = f.project().await;
    let (task_id, _) = f
        .task(project_id, TaskPlacement::StartNow, &owner, true)
        .await;
    let run_id = run_started(&f, task_id).await;
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::SessionStarted {
                native_session: "session".into(),
                actual_model: None,
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    assert!(
        tokio::time::timeout(WAIT, async {
            loop {
                let task: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
                if task.state == TaskState::Working {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .is_ok()
    );
    let approval_id = ApprovalId::new();
    f.hub
        .write(|tx| {
            tx.put("bridge_approval", approval_id, &true)?;
            f.hub.put_approval(
                tx,
                &Approval {
                    headline: None,
                    why_asked: None,
                    facts: Vec::new(),
                    approval_id,
                    task_id,
                    run_id,
                    project_id,
                    native_request_id: format!("bridge:{approval_id}"),
                    kind: ApprovalKind::Question,
                    title: "Which account should I use?".into(),
                    detail: None,
                    detail_lines: Vec::new(),
                    questions: Vec::new(),
                    raw_request: None,
                    scope: "This request once".into(),
                    shortened: false,
                    revision: 1,
                    state: ApprovalState::Pending,
                    access_request: None,
                    actions: None,
                    delivery: None,
                    outcome: None,
                    requested_at: Timestamp(1_700_000_000_000),
                    expires_at: None,
                    resolved_by: None,
                    resolved_at: None,
                },
            )
        })
        .unwrap();
    let chat = Caller {
        principal: pair(&f.hub, 9).await.principal,
        grants: Grants {
            tasks: true,
            approvals: true,
            ..Grants::default()
        },
    };
    let Principal::Device { device_id } = chat.principal else {
        panic!("device")
    };
    let current: Grants = f
        .hub
        .read(|r| {
            Ok(r.require::<identity::Device>("device", device_id)?
                .record
                .grants)
        })
        .unwrap();
    let receipt = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetDeviceGrants {
                device_id,
                expected: Some(current),
                grants: chat.grants.clone(),
            }),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    for envelope in [
        CommandEnvelope::new(Command::SendMessage {
            harness: None,
            model: None,
            effort: None,
            task_id,
            text: "Open the banking site".into(),
            bundle: None,
            delivery: MessageDelivery::Steer,
        }),
        edit(
            Command::ResolveApproval {
                approval_id,
                decision: ApprovalDecision::Answer {
                    text: "Use the business account".into(),
                    answers: Vec::new(),
                },
            },
            1,
        ),
    ] {
        let receipt = f.hub.submit(&chat, envelope).await;
        assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
        assert_eq!(receipt.error.unwrap().code, ErrorCode::PermissionDenied);
    }
    let deny = f
        .hub
        .submit(
            &chat,
            edit(
                Command::ResolveApproval {
                    approval_id,
                    decision: ApprovalDecision::Deny { reason: None },
                },
                1,
            ),
        )
        .await;
    assert_eq!(deny.status, ReceiptStatus::Accepted, "{deny:?}");
    f.close().await;
}
