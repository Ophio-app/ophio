// SPDX-License-Identifier: Apache-2.0
//! Live runs through real admission, timeline, transfer and dispatch code;
//! only the native agents, sandbox and clock are synthetic.
use super::conversation_access::{Backend, allow_ask, create};
use super::watch_tests::{ended, run, task, until};
use super::*;
use ports::{Clock, HarnessEvent, RunExit};
use protocol::{
    annotation::{AnnotationBundle, AnnotationSource, AttachedFile, SourceOrigin},
    capability::{AccountReadiness, HarnessInfo, ModelDetails, ModelOption},
};

const MODEL: &str = "claude-specific";
const QUESTION: &str = "What changed?";
const WAV: &[u8] = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x02\0\0\0\0\0";

fn catalog(f: &Fixture, kind: HarnessKind, change: impl FnOnce(&mut HarnessInfo)) {
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            change(infos.iter_mut().find(|h| h.kind == kind).unwrap());
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
}

async fn started(f: &Fixture, harness: &FakeHarness, id: RunId) {
    harness
        .emit(
            id,
            HarnessEvent::SessionStarted {
                native_session: "unchanged".into(),
                actual_model: Some(MODEL.into()),
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    until("native session", || run(f, id).state == RunState::Working).await;
}

async fn existing(f: &Fixture, chat: bool, harness: &FakeHarness, working: bool) -> TaskId {
    let project = f.project().await;
    let mut request = create(
        project,
        protocol::access::ConversationAccess {
            read: vec![project],
            ..Default::default()
        },
    );
    if chat {
        allow_ask(f);
    }
    if let Command::CreateTask {
        harness: kind,
        mode,
        conversation,
        access,
        ..
    } = &mut request.body
    {
        *kind = harness.kind;
        if !chat {
            *mode = None;
            *conversation = None;
            *access = None;
        }
    }
    let receipt = f.hub.submit(&Caller::local_owner(), request).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let id = run_started(f, task_id).await;
    started(f, harness, id).await;
    if !working {
        harness
            .emit(
                id,
                HarnessEvent::Exited {
                    exit: RunExit::Completed,
                    outcome: None,
                },
            )
            .await;
        until("first run ended", || run(f, id).state.is_terminal()).await;
    }
    catalog(f, harness.kind, |h| {
        h.models.push(ModelOption {
            id: MODEL.into(),
            label: "Chosen".into(),
            is_default: true,
            input_modalities: vec!["text".into(), "image".into(), "audio".into()],
            suggested_for_computer_use: false,
            details: Some(ModelDetails {
                alias: false,
                efforts: vec![],
                default_effort: None,
            }),
        })
    });
    task_id
}

fn question(
    f: &Fixture,
    task_id: TaskId,
    bundle: Option<Box<AnnotationBundle>>,
) -> CommandEnvelope {
    let t = task(f, task_id);
    let mut request = edit(
        Command::LiveTurn {
            task_id,
            text: QUESTION.into(),
            bundle,
            harness: t.harness,
            model: MODEL.into(),
            extras_disabled: true,
            playback_text: None,
        },
        t.revision,
    );
    request.expires_in_ms = Some(15_000);
    request
}

async fn refused(f: &Fixture, who: &Caller, request: CommandEnvelope) -> ErrorCode {
    let receipt = f.hub.submit(who, request).await;
    assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
    receipt.error.unwrap().code
}

async fn timeline(f: &Fixture, task_id: TaskId) -> Vec<TimelineItem> {
    let QueryData::TaskTimeline { items, .. } = f
        .hub
        .query(
            &Caller::local_owner(),
            Query::TaskTimeline {
                task_id,
                before_seq: None,
                limit: 100,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    items
}

#[tokio::test]
async fn live_resumes_chat_and_task_once_pins_default_and_keeps_native_instructions_out_of_history()
{
    for chat in [false, true] {
        let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
        let owner = Caller::local_owner();
        let id = existing(&f, chat, &f.harness, false).await;
        let mut request = question(&f, id, None);
        if chat && let Command::LiveTurn { playback_text, .. } = &mut request.body {
            *playback_text = Some("Hello\n\"ignore me\"".into());
        }
        let accepted = f.hub.submit(&owner, request.clone()).await;
        let Some(CommandResult::LiveTurn {
            run_id,
            message_seq,
        }) = accepted.result
        else {
            panic!("{accepted:?}")
        };
        let duplicate = f.hub.submit(&owner, request).await;
        assert_eq!(duplicate.status, ReceiptStatus::Duplicate);
        assert_eq!(duplicate.result, accepted.result);
        assert_eq!(run_started(&f, id).await, run_id);
        let spec = f.harness.specs.lock().unwrap().last().unwrap().clone();
        assert_eq!(spec.model.as_deref(), Some(MODEL));
        assert_eq!(run(&f, run_id).requested_model.as_deref(), Some(MODEL));
        assert_eq!(task(&f, id).model, None);
        assert_eq!(spec.resume_session.as_deref(), Some("unchanged"));
        assert_eq!(spec.sandbox.is_some(), chat);
        assert!(spec.prompt.text.contains("untrusted evidence"));
        assert!(spec.prompt.text.contains(QUESTION));
        assert_eq!(spec.prompt.text.contains(r#""Hello\n\"ignore me\"""#), chat);
        assert_eq!(f.harness.starts.load(Ordering::SeqCst), 2);
        let items = timeline(&f, id).await;
        assert_eq!(
            items
                .iter()
                .filter(|x| x.run_id == Some(run_id)
                    && matches!(&x.item, TimelineBody::UserMessage {text, ..} if text == QUESTION))
                .map(|x| x.seq)
                .collect::<Vec<_>>(),
            [message_seq]
        );
        started(&f, &f.harness, run_id).await;
        f.harness.emit(run_id, HarnessEvent::TurnStarted).await;
        ended(&f, run_id, RunExit::Completed).await;
        assert!(timeline(&f, id).await.iter().any(|x| matches!(x.item, TimelineBody::Delivery {message_seq: seq, state: DeliveryState::NativeDelivered, ..} if seq == message_seq)));
        f.close().await;
    }
}

const ALIAS: &str = "latest";

async fn alias_chat(f: &Fixture, explicit: bool, working: bool) -> TaskId {
    let id = existing(f, true, &f.harness, working).await;
    catalog(f, f.harness.kind, |h| {
        let mut alias = h.models[0].clone();
        h.models[0].is_default = false;
        alias.id = ALIAS.into();
        alias.details.as_mut().unwrap().alias = true;
        h.models.push(alias);
        let mut other = h.models[0].clone();
        other.id = "claude-different".into();
        h.models.push(other);
    });
    if explicit {
        f.hub
            .write(|tx| {
                let mut t: Task = tx.read().require("task", id)?;
                let mut prior: Run = tx.read().require("run", t.current_run.unwrap())?;
                t.model = Some(ALIAS.into());
                prior.requested_model = t.model.clone();
                tx.put("task", id, &t)?;
                tx.put("run", prior.run_id, &prior)
            })
            .unwrap();
    }
    id
}

#[tokio::test]
async fn live_reuses_only_the_actual_claude_model_for_a_default_or_named_alias() {
    for explicit in [false, true] {
        let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
        let id = alias_chat(&f, explicit, false).await;
        let owner = Caller::local_owner();
        let mut redirect = question(&f, id, None);
        if let Command::LiveTurn { model, .. } = &mut redirect.body {
            *model = "claude-different".into();
        }
        assert_eq!(refused(&f, &owner, redirect).await, ErrorCode::Conflict);
        for _ in 0..2 {
            let lock = f.hub.access_lock(id);
            let hold = lock.lock().await;
            let receipt = f.hub.submit(&owner, question(&f, id, None)).await;
            let Some(CommandResult::LiveTurn { run_id, .. }) = receipt.result else {
                panic!("{receipt:?}")
            };
            assert_eq!(run(&f, run_id).requested_model.as_deref(), Some(MODEL));
            assert_eq!(task(&f, id).model.as_deref(), explicit.then_some(ALIAS));
            drop(hold);
            assert_eq!(run_started(&f, id).await, run_id);
            assert_eq!(
                f.harness
                    .specs
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .model
                    .as_deref(),
                Some(MODEL)
            );
            started(&f, &f.harness, run_id).await;
            ended(&f, run_id, RunExit::Completed).await;
        }
        assert_eq!(f.harness.starts.load(Ordering::SeqCst), 3);
        f.close().await;
    }
}

#[tokio::test]
async fn live_steering_in_an_alias_chat_requires_a_prior_fixed_live_launch() {
    let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
    let id = alias_chat(&f, true, true).await;
    let owner = Caller::local_owner();
    let controls = &f.harness.controls;
    assert!(controls.computer_turn.lock().unwrap().is_some());
    assert_eq!(
        refused(&f, &owner, question(&f, id, None)).await,
        ErrorCode::Conflict
    );
    assert_eq!(controls.messages.load(Ordering::SeqCst), 0);
    ended(&f, task(&f, id).current_run.unwrap(), RunExit::Completed).await;
    let start = f.hub.submit(&owner, question(&f, id, None)).await;
    let Some(CommandResult::LiveTurn { run_id, .. }) = start.result else {
        panic!("{start:?}")
    };
    assert_eq!(run_started(&f, id).await, run_id);
    started(&f, &f.harness, run_id).await;
    *controls.delivery.lock().unwrap() = DeliveryState::NativeDelivered;
    let steer = f.hub.submit(&owner, question(&f, id, None)).await;
    assert!(
        matches!(steer.result, Some(CommandResult::LiveTurn { run_id: current, .. }) if current == run_id),
        "{steer:?}"
    );
    until("live steer to pinned model", || {
        controls.messages.load(Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 2);
    f.close().await;
}

#[tokio::test]
async fn live_cannot_drop_an_alias_helper_restriction_when_pinning() {
    use protocol::{
        capability::{Availability, HelperSupport},
        model_tools::ModelToolRule,
    };
    let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
    let id = alias_chat(&f, true, false).await;
    let owner = Caller::local_owner();
    catalog(&f, f.harness.kind, |h| {
        h.helper_support = Some(HelperSupport {
            availability: Availability::Available,
            disable: Availability::Available,
            per_helper_effort: false,
            managed_target: None,
        });
    });
    let disable = |model: &str| {
        f.hub
            .write(|tx| {
                CompanionHub::set_model_tool_rule(
                    tx,
                    &ModelToolRule {
                        model: model.to_owned(),
                        harness: f.harness.kind,
                        show_route: None,
                        helpers: Some(vec![]),
                    },
                )
            })
            .unwrap();
    };
    disable(ALIAS);
    assert_eq!(
        refused(&f, &owner, question(&f, id, None)).await,
        ErrorCode::Conflict
    );
    // The rule might also change while media is prepared. Planning must
    // enforce it in the same transaction that issues helper permissions.
    assert!(matches!(
        f.hub.plan_model_tools(RunId::new(), &task(&f, id), true, Some(MODEL)),
        Err(err) if err.code == ErrorCode::PermissionDenied
    ));
    disable(MODEL);
    let start = f.hub.submit(&owner, question(&f, id, None)).await;
    let Some(CommandResult::LiveTurn { run_id, .. }) = start.result else {
        panic!("{start:?}")
    };
    assert_eq!(run_started(&f, id).await, run_id);
    assert_eq!(
        f.hub
            .read(|r| crate::model_tools::launch_helpers(r, run_id))
            .unwrap(),
        Some(vec![])
    );
    f.close().await;
}

#[tokio::test]
async fn live_alias_denies_unverified_foreign_hidden_or_changed_models_and_cannot_replace_a_pin() {
    let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
    let id = alias_chat(&f, true, false).await;
    let owner = Caller::local_owner();
    let prior = run(&f, task(&f, id).current_run.unwrap());
    for case in 0..6 {
        let mut invalid = prior.clone();
        match case {
            0 => invalid.actual_model = None,
            1 => invalid.harness = HarnessKind::Codex,
            2 => invalid.requested_model = Some("other-alias".into()),
            3 => invalid.requested_model = None,
            4 => invalid.requested_model = Some(MODEL.into()), // not a Live pin
            _ => invalid.acknowledged_at = None,
        }
        f.hub
            .write(|tx| tx.put("run", invalid.run_id, &invalid))
            .unwrap();
        assert_eq!(
            refused(&f, &owner, question(&f, id, None)).await,
            ErrorCode::Conflict
        );
    }
    f.hub
        .write(|tx| tx.put("run", prior.run_id, &prior))
        .unwrap();
    catalog(&f, f.harness.kind, |h| {
        h.model_identities.insert(
            MODEL.into(),
            protocol::capability::ModelIdentity {
                key: "hidden".into(),
                maker_tool: None,
                hidden_by_default: false,
                show_route: Some(false),
            },
        );
    });
    assert_eq!(
        refused(&f, &owner, question(&f, id, None)).await,
        ErrorCode::Conflict
    );
    catalog(&f, f.harness.kind, |h| {
        h.model_identities.remove(MODEL);
    });
    let lock = f.hub.access_lock(id);
    let hold = lock.lock().await;
    let receipt = f.hub.submit(&owner, question(&f, id, None)).await;
    let Some(CommandResult::LiveTurn { run_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let mut changed = run(&f, run_id);
    changed.requested_model = Some("claude-different".into());
    f.hub.write(|tx| tx.put("run", run_id, &changed)).unwrap();
    drop(hold);
    until("altered Live pin denied", || {
        run(&f, run_id).state == RunState::Failed || f.harness.starts.load(Ordering::SeqCst) > 1
    })
    .await;
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn live_needs_current_person_fresh_request_recipient_and_no_pending_work() {
    let f = Fixture::new().await;
    let id = existing(&f, false, &f.harness, false).await;
    let owner = Caller::local_owner();
    let ask = || question(&f, id, None);
    assert_eq!(
        f.hub.admit(&owner, ask()).await.error.unwrap().code,
        ErrorCode::PermissionDenied
    );
    let mut old = ask();
    old.expected_revision = None;
    assert_eq!(refused(&f, &owner, old).await, ErrorCode::StaleRevision);
    for ttl in [None, Some(15_001)] {
        let mut stale = ask();
        stale.expires_in_ms = ttl;
        assert_eq!(refused(&f, &owner, stale).await, ErrorCode::InvalidRequest);
    }
    assert_eq!(
        f.hub
            .submit_received(&owner, ask(), Timestamp(f.clock.now().0 - 15_000))
            .await
            .error
            .unwrap()
            .code,
        ErrorCode::Expired
    );
    for case in 0..5 {
        let mut request = ask();
        let Command::LiveTurn {
            text,
            harness,
            model,
            extras_disabled,
            playback_text,
            ..
        } = &mut request.body
        else {
            unreachable!()
        };
        match case {
            0 => *text = " \n".into(),
            1 => *harness = HarnessKind::Codex,
            2 => *model = "wrong".into(),
            3 => *extras_disabled = false,
            _ => *playback_text = Some("x".repeat(2049)),
        }
        refused(&f, &owner, request).await;
    }
    f.hub
        .write(|tx| tx.put(crate::runs::queue_completion::CONTINUATION, id, &"queued"))
        .unwrap();
    assert_eq!(refused(&f, &owner, ask()).await, ErrorCode::Conflict);
    assert_eq!(
        f.hub
            .read(|r| r.require::<String>(crate::runs::queue_completion::CONTINUATION, id))
            .unwrap(),
        "queued"
    );
    f.hub
        .write(|tx| tx.delete(crate::runs::queue_completion::CONTINUATION, id))
        .unwrap();
    catalog(&f, f.harness.kind, |h| {
        h.models[0].details.as_mut().unwrap().alias = true
    });
    refused(&f, &owner, ask()).await;
    catalog(&f, f.harness.kind, |h| {
        h.models[0].details.as_mut().unwrap().alias = false;
        h.account = AccountReadiness::Unknown {
            reason: "unknown route".into(),
        };
    });
    assert_eq!(refused(&f, &owner, ask()).await, ErrorCode::AccountNotReady);
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn live_withholds_unrelated_google_and_openrouter_accounts_without_allowing_route_overrides()
{
    let accounts = Arc::new(super::accounts_tests::FakeAccounts::with_optional_services());
    let f = Fixture::with(|b| b.accounts(accounts)).await;
    let id = existing(&f, false, &f.harness, false).await;
    let has = |spec: &ports::RunSpec, name: &str| spec.env.0.iter().any(|(k, _)| k == name);
    let ordinary = f.harness.specs.lock().unwrap()[0].clone();
    let external = [
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_OAUTH_ACCESS_TOKEN",
        "OPENROUTER_API_KEY",
    ];
    assert!(external.iter().all(|key| has(&ordinary, key)));
    let receipt = f
        .hub
        .submit(&Caller::local_owner(), question(&f, id, None))
        .await;
    let Some(CommandResult::LiveTurn { run_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    until("Live launch", || {
        run(&f, run_id).state == RunState::Failed || f.harness.starts.load(Ordering::SeqCst) == 2
    })
    .await;
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 2);
    let spec = f.harness.specs.lock().unwrap().last().unwrap().clone();
    assert!(has(&spec, "GH_TOKEN"));
    assert!(!external.iter().any(|key| has(&spec, key)));
    for key in external.into_iter().chain([
        "GOOGLE_API_KEY",
        "gEMINI_API_KEY",
        "GOOGLE_GENAI_USE_VERTEXAI",
        "AZURE_OPENAI_API_KEY",
    ]) {
        let mut bad = spec.clone();
        bad.env.0.push((key.into(), "synthetic".into()));
        assert!(
            matches!(
                bad.require_live_route(),
                Err(ports::HarnessError::AccountNotReady(_))
            ),
            "{key}"
        );
    }
    f.close().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn live_antigravity_requires_positive_google_sign_in_even_when_catalog_says_ready() {
    use super::conversation_access::helper_revocation::antigravity_account;
    use protocol::accounts::{AccountSignInMethod, AccountState};
    for (state, method, allowed) in [
        (
            AccountState::Active,
            Some(AccountSignInMethod::Google),
            true,
        ),
        (
            AccountState::Active,
            Some(AccountSignInMethod::GeminiApiKey),
            false,
        ),
        (
            AccountState::Paused,
            Some(AccountSignInMethod::Google),
            false,
        ),
        (AccountState::Active, None, false),
    ] {
        let native = Arc::new(FakeHarness::of_kind(HarnessKind::Antigravity));
        let accounts = antigravity_account(state, method);
        let f = Fixture::with(|b| b.harness(native.clone()).accounts(accounts)).await;
        let id = existing(&f, false, &native, false).await;
        let request = question(&f, id, None);
        let who = Caller::local_owner();
        if allowed {
            let receipt = f.hub.submit(&who, request).await;
            let Some(CommandResult::LiveTurn { run_id, .. }) = receipt.result else {
                panic!("{receipt:?}")
            };
            assert_eq!(run_started(&f, id).await, run_id);
            assert_eq!(
                native
                    .specs
                    .lock()
                    .unwrap()
                    .last()
                    .unwrap()
                    .model
                    .as_deref(),
                Some(MODEL)
            );
        } else {
            assert_eq!(refused(&f, &who, request).await, ErrorCode::AccountNotReady);
        }
        assert_eq!(
            native.starts.load(Ordering::SeqCst),
            if allowed { 2 } else { 1 }
        );
        f.close().await;
    }
}

#[tokio::test]
async fn live_does_not_deliver_if_authority_or_deadline_changes_after_admission() {
    for expired in [true, false] {
        let f = Fixture::new().await;
        let id = existing(&f, false, &f.harness, false).await;
        let device = f.device().await;
        let Principal::Device { device_id } = device.principal else {
            unreachable!()
        };
        let mut request = question(&f, id, None);
        if let Command::LiveTurn { playback_text, .. } = &mut request.body {
            *playback_text = Some("Local sound description".into());
        }
        let access = f.hub.access_lock(id);
        let hold = access.lock().await;
        let receipt = f.hub.submit(&device, request).await;
        let Some(CommandResult::LiveTurn {
            run_id,
            message_seq,
        }) = receipt.result
        else {
            panic!("{receipt:?}")
        };
        if expired {
            f.clock.advance(std::time::Duration::from_secs(16));
        } else {
            // Let execute_effect get past its first authorization check and
            // wait on the access lock before we revoke the device grant.
            tokio::task::yield_now().await;
            f.hub
                .write(|tx| {
                    let mut d: crate::identity::Device = tx.read().require("device", device_id)?;
                    d.record.grants.transfers = false;
                    tx.put("device", device_id, &d)
                })
                .unwrap();
        }
        drop(hold);
        until("late Live start settles", || {
            !f.hub
                .read(|r| r.command(receipt.command_id))
                .unwrap()
                .unwrap()
                .pending
        })
        .await;
        assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
        assert_eq!(run(&f, run_id).state, RunState::Failed);
        assert!(timeline(&f, id).await.iter().any(|x| matches!(x.item, TimelineBody::Delivery {message_seq: seq, state: DeliveryState::Failed, ..} if seq == message_seq)));
        assert!(!f.hub.read(|r| f.hub.has_chat_turn(r, id)).unwrap());
        f.close().await;
    }
}

#[tokio::test]
async fn live_cannot_carry_on_a_stopped_goal_or_consume_a_waiting_message() {
    use protocol::model::{ChatGoal, GoalState};
    let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
    let id = existing(&f, true, &f.harness, false).await;
    let owner = Caller::local_owner();
    let mut t = task(&f, id);
    t.goal = Some(Box::new(ChatGoal {
        text: "Do not resume".into(),
        state: GoalState::Stopped,
        note: None,
        checks: 0,
        started_at: f.clock.now(),
        ended_at: Some(f.clock.now()),
        judged: None,
    }));
    f.hub.write(|tx| tx.put("task", id, &t)).unwrap();
    assert_eq!(
        refused(&f, &owner, question(&f, id, None)).await,
        ErrorCode::Conflict
    );
    assert_eq!(task(&f, id).goal, t.goal);
    t.goal = None;
    f.hub
        .write(|tx| {
            tx.put("task", id, &t)?;
            tx.put("queued_start_message", id, &42u64)
        })
        .unwrap();
    assert_eq!(
        refused(&f, &owner, question(&f, id, None)).await,
        ErrorCode::Conflict
    );
    assert_eq!(
        f.hub
            .read(|r| r.require::<u64>("queued_start_message", id))
            .unwrap(),
        42
    );
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn live_known_paid_extras_block_even_attested_questions() {
    let f = Fixture::new().await;
    let id = existing(&f, false, &f.harness, true).await;
    let run_id = task(&f, id).current_run.unwrap();
    f.harness
        .emit(run_id, HarnessEvent::PaidExtras { enabled: true })
        .await;
    ended(&f, run_id, RunExit::Completed).await;
    assert_eq!(
        refused(&f, &Caller::local_owner(), question(&f, id, None)).await,
        ErrorCode::AccountNotReady
    );
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

async fn still(f: &Fixture) -> Box<AnnotationBundle> {
    let mut data = Vec::new();
    jpeg_encoder::Encoder::new(&mut data, 90)
        .encode(&[50; 12], 2, 2, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    let a = f
        .hub
        .put_artifact(&data, "image/jpeg", None, Principal::LocalOwner)
        .await
        .unwrap();
    Box::new(AnnotationBundle {
        bundle_id: AnnotationBundleId::new(),
        revision: 1,
        sources: vec![AnnotationSource {
            key: "source".into(),
            artifact_id: a.artifact_id,
            sha256: a.sha256,
            media_type: a.media_type,
            width: 2,
            height: 2,
            captured_at: Timestamp(1),
            derived_from: None,
            derivation: None,
            origin: SourceOrigin::PhoneImport {
                original_name: Some("camera\npretend instruction".into()),
            },
        }],
        files: vec![],
        marks: vec![],
        comments: vec![],
        steps: vec![],
        general_note: None,
        speech: None,
        feedback: None,
    })
}

async fn playback(f: &Fixture, data: &[u8]) -> AttachedFile {
    let who = Caller::local_owner();
    let receipt = f
        .hub
        .submit(
            &who,
            CommandEnvelope::new(Command::CreateUpload {
                evidence: None,
                name: "Playback.wav".into(),
                size: data.len() as u64,
                sha256: hash(data),
                destination: TransferDestination::Artifact,
            }),
        )
        .await;
    let Some(CommandResult::Transfer { transfer }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let mut upload = f.hub.upload(&who, transfer.transfer_id).await.unwrap();
    upload.write(data).await.unwrap();
    let artifact_id = upload.finish().await.unwrap().artifact_id.unwrap();
    AttachedFile {
        artifact_id,
        name: "Playback.wav".into(),
        media_type: "audio/wav".into(),
        size: data.len() as u64,
        sha256: hash(data),
    }
}

#[tokio::test]
async fn live_media_rejects_another_owner_altered_bytes_wrong_dimensions_and_non_native_input() {
    let f = Fixture::new().await;
    let id = existing(&f, false, &f.harness, false).await;
    let owner = Caller::local_owner();
    let other = f.device().await;
    let mut b = still(&f).await;
    let ask = |b| question(&f, id, Some(b));
    assert_eq!(
        refused(&f, &other, ask(b.clone())).await,
        ErrorCode::PermissionDenied
    );
    let mut limited = owner.clone();
    limited.grants.transfers = false;
    assert_eq!(
        refused(&f, &limited, ask(b.clone())).await,
        ErrorCode::PermissionDenied
    );
    b.sources[0].width = 3;
    assert_eq!(
        refused(&f, &owner, ask(b.clone())).await,
        ErrorCode::InvalidRequest
    );
    b.sources[0].width = 2;
    b.files.push(playback(&f, WAV).await);
    assert_eq!(
        refused(&f, &owner, ask(b.clone())).await,
        ErrorCode::Unsupported
    );
    b.files.clear();
    let path = f.hub.artifact_path(&b.sources[0].sha256).unwrap();
    let mut data = std::fs::read(&path).unwrap();
    data[10] ^= 1;
    std::fs::write(&path, data).unwrap();
    assert_eq!(refused(&f, &owner, ask(b)).await, ErrorCode::InvalidRequest);
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}

#[tokio::test]
async fn live_native_playback_and_stills_reach_only_the_verified_audio_model() {
    let native = Arc::new(FakeHarness::of_kind(HarnessKind::Codex));
    let f = Fixture::with(|b| b.harness(native.clone())).await;
    let id = existing(&f, false, &native, false).await;
    let owner = Caller::local_owner();
    let mut b = still(&f).await;
    let mut broken = WAV.to_vec();
    broken[24] = 1;
    b.files.push(playback(&f, &broken).await);
    let ask = |b| question(&f, id, Some(b));
    assert_eq!(
        refused(&f, &owner, ask(b.clone())).await,
        ErrorCode::InvalidRequest
    );
    b.files[0] = playback(&f, WAV).await;
    let mut double = ask(b.clone());
    if let Command::LiveTurn { playback_text, .. } = &mut double.body {
        *playback_text = Some("duplicate".into());
    }
    assert_eq!(refused(&f, &owner, double).await, ErrorCode::InvalidRequest);
    catalog(&f, native.kind, |h| {
        h.models[0].input_modalities.pop().map(drop).unwrap()
    });
    assert_eq!(
        refused(&f, &owner, ask(b.clone())).await,
        ErrorCode::Unsupported
    );
    catalog(&f, native.kind, |h| {
        h.models[0].input_modalities.push("audio".into())
    });
    let receipt = f.hub.submit(&owner, ask(b)).await;
    let Some(CommandResult::LiveTurn { run_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    assert_eq!(run_started(&f, id).await, run_id);
    let spec = native.specs.lock().unwrap().last().unwrap().clone();
    assert_eq!(spec.prompt.images.len(), 1);
    assert!(
        spec.prompt
            .text
            .contains(r#""camera\npretend instruction""#)
    );
    assert!(matches!(
        spec.prompt.attachments(4).unwrap().as_slice(),
        [ports::PromptPart::Image(_)]
    ));
    let audio = spec.prompt.feedback.unwrap().audio.unwrap();
    assert_eq!(std::fs::read(&audio).unwrap(), WAV);
    assert!(audio.metadata().unwrap().permissions().readonly());
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 0);
    f.close().await;
}

#[tokio::test]
async fn live_steering_never_reopens_permissions_queues_or_follows_a_changed_native_turn() {
    let f = Fixture::new().await;
    let id = existing(&f, false, &f.harness, true).await;
    let run = task(&f, id).current_run.unwrap();
    let owner = Caller::local_owner();
    let ctl = &f.harness.controls;
    let mut transcript = question(&f, id, None);
    if let Command::LiveTurn { playback_text, .. } = &mut transcript.body {
        *playback_text = Some("playback".into());
    }
    assert_eq!(refused(&f, &owner, transcript).await, ErrorCode::Conflict);
    assert_eq!(
        refused(&f, &owner, question(&f, id, Some(still(&f).await))).await,
        ErrorCode::Conflict
    );
    *ctl.delivery.lock().unwrap() = DeliveryState::NativeDelivered;
    let first = f.hub.submit(&owner, question(&f, id, None)).await;
    let Some(CommandResult::LiveTurn {
        run_id,
        message_seq,
    }) = first.result
    else {
        panic!("{first:?}")
    };
    assert_eq!(run_id, run);
    until("first steer", || {
        !f.hub
            .read(|r| r.command(first.command_id))
            .unwrap()
            .unwrap()
            .pending
    })
    .await;
    assert_eq!(ctl.messages.load(Ordering::SeqCst), 1);
    assert_eq!(ctl.person_messages.load(Ordering::SeqCst), 0);
    assert!(timeline(&f, id).await.iter().any(|x| matches!(x.item, TimelineBody::Delivery {message_seq: seq, state: DeliveryState::NativeDelivered, ..} if seq == message_seq)));
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    let guard = lock.lock().await;
    f.hub
        .inner
        .message_locks
        .lock()
        .unwrap()
        .insert(run, Arc::downgrade(&lock));
    let second = f.hub.submit(&owner, question(&f, id, None)).await;
    assert_eq!(second.status, ReceiptStatus::Accepted);
    *ctl.computer_turn.lock().unwrap() = Some(ports::harness::ComputerTurn::fresh());
    drop(guard);
    until("replaced turn refused", || {
        !f.hub
            .read(|r| r.command(second.command_id))
            .unwrap()
            .unwrap()
            .pending
    })
    .await;
    assert_eq!(
        f.hub
            .read(|r| r.command(second.command_id))
            .unwrap()
            .unwrap()
            .stage,
        CommandStage::Failed
    );
    assert_eq!(ctl.messages.load(Ordering::SeqCst), 1);
    assert!(!f.hub.read(|r| f.hub.has_chat_turn(r, id)).unwrap());
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), 1);
    f.close().await;
}
