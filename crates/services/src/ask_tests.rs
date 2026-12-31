// SPDX-License-Identifier: Apache-2.0
//! One agent asks another, read-only, and the answer comes back to it as
//! its next message without the person passing it on.
use super::watch_tests::{ended, notes, queue, running_project, task, texts, until, working};
use super::*;
use crate::followups::{FOLLOWUP, Followup};
use ports::bridge::{AgentChoice, WorkCall};
use protocol::capability::HarnessInfo;

/// The fixture's agent answers in Ask mode, read-only, as well as Work.
fn asks(f: &Fixture) {
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            infos[0].modes = [TaskMode::Ask, TaskMode::Plan, TaskMode::Work]
                .into_iter()
                .map(|mode| protocol::capability::ModeSupport {
                    mode,
                    availability: protocol::capability::Availability::Available,
                    enforcement: "Synthetic fixture restriction".into(),
                    update: None,
                })
                .collect();
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
}

fn agent(agent: HarnessKind) -> AgentChoice {
    AgentChoice {
        agent,
        model: None,
        effort: None,
    }
}

fn ask(title: &str) -> WorkCall {
    WorkCall::Ask {
        agent: agent(HarnessKind::ClaudeCode),
        prompt: "Review the change on this branch.".into(),
        title: Some(title.into()),
        files: vec![],
    }
}

/// A Work task in the middle of its turn.
async fn asking(f: &Fixture) -> (ProjectId, TaskId, RunId) {
    asks(f);
    let project = running_project(f).await;
    let (task_id, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run_id = run_started(f, task_id).await;
    working(f, run_id).await;
    (project, task_id, run_id)
}

/// The tasks `caller` asked.
fn helpers(f: &Fixture, caller: TaskId) -> Vec<Task> {
    (f.hub.read(|r| r.list::<Task>("task")).unwrap().into_iter())
        .filter(|t| t.asked_by == Some(caller))
        .collect()
}

/// `caller` asks, and the task asked has started.
async fn asked(f: &Fixture, caller: TaskId, run_id: RunId, title: &str) -> (TaskId, RunId) {
    let said = f
        .hub
        .work_request(run_id, &task(f, caller), ask(title))
        .await
        .unwrap();
    assert!(
        said.starts_with(&format!("Asked Claude Code in “{title}”."))
            && said.contains("Don't wait, sleep or poll for it."),
        "{said}"
    );
    let helper = (helpers(f, caller).into_iter())
        .find(|t| t.title == title)
        .expect("the task asked");
    let helper_run = run_started(f, helper.task_id).await;
    working(f, helper_run).await;
    (helper.task_id, helper_run)
}

fn run_env(f: &Fixture, run_id: RunId) -> ports::harness::RunEnv {
    f.harness
        .specs
        .lock()
        .unwrap()
        .iter()
        .find(|spec| spec.run_id == run_id)
        .expect("a dispatched helper")
        .env
        .clone()
}

fn env_value<'a>(env: &'a ports::harness::RunEnv, name: &str) -> Option<&'a str> {
    env.0
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn scheduled_ask_helpers_inherit_the_github_hold_through_nested_asks() {
    use super::schedules_tests::{draft, run_now, save};
    let f = Fixture::with(|b| b.accounts(Arc::new(super::accounts_tests::FakeAccounts::default())))
        .await;
    asks(&f);
    let project = running_project(&f).await;
    let schedule = save(&f, &Caller::local_owner(), draft(project, "0 6 * * 1"))
        .await
        .unwrap();
    let (caller, run_id) = run_now(&f, schedule).await;
    working(&f, run_id).await;
    let (helper, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    let (nested, nested_run) = asked(&f, helper, helper_run, "Take another look").await;

    let scheduled_env = run_env(&f, run_id);
    let withheld = env_value(&scheduled_env, "GH_CONFIG_DIR").expect("the withheld folder");
    assert!(std::fs::read_dir(withheld).unwrap().next().is_none());
    for (task_id, run_id) in [(helper, helper_run), (nested, nested_run)] {
        f.hub
            .read(|r| {
                assert!(crate::schedules::started_by(r, task_id)?.is_none());
                assert!(crate::asking::held_as_scheduled(r, task_id)?);
                Ok(())
            })
            .unwrap();
        let env = run_env(&f, run_id);
        assert_eq!(env_value(&env, "GH_CONFIG_DIR"), Some(withheld));
        assert_eq!(env_value(&env, "GH_TOKEN"), Some(""));
        let renew = env_value(&env, ports::accounts::RENEW_ENV).unwrap();
        let refused = f.hub.renew_for_run(renew, "github").await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::NotFound);
    }
    f.close().await;
}

#[tokio::test]
async fn a_person_started_tasks_ask_helper_keeps_normal_github_access() {
    let f = Fixture::with(|b| b.accounts(Arc::new(super::accounts_tests::FakeAccounts::default())))
        .await;
    let (_, caller, run_id) = asking(&f).await;
    let (helper, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    assert!(
        !f.hub
            .read(|r| crate::asking::held_as_scheduled(r, helper))
            .unwrap()
    );
    let env = run_env(&f, helper_run);
    assert_eq!(env_value(&env, "GH_CONFIG_DIR"), None);
    assert!(env_value(&env, "GH_TOKEN").is_some_and(|token| !token.is_empty()));
    let renew = env_value(&env, ports::accounts::RENEW_ENV).unwrap();
    assert!(f.hub.renew_for_run(renew, "github").await.is_ok());
    f.close().await;
}

/// The agent asked says `answer` and ends its turn.
async fn answers(f: &Fixture, run_id: RunId, answer: &str) {
    f.harness
        .emit(
            run_id,
            ports::HarnessEvent::AgentMessage {
                message_key: "answer".into(),
                text: answer.into(),
            },
        )
        .await;
    ended(f, run_id, ports::RunExit::Completed).await;
}

fn raised(f: &Fixture, run_id: RunId) -> bool {
    (f.hub
        .read(|r| r.list::<AttentionItem>("attention"))
        .unwrap()
        .iter())
    .any(|a| a.run_id == Some(run_id))
}

fn last_prompt(f: &Fixture) -> String {
    let specs = f.harness.specs.lock().unwrap();
    specs.last().unwrap().prompt.text.clone()
}

#[tokio::test]
async fn an_agent_asks_another_and_the_answer_starts_its_next_turn() {
    let f = Fixture::new().await;
    let (project, caller, run_id) = asking(&f).await;
    let (helper, helper_run) = asked(&f, caller, run_id, "Review my change").await;

    // The agent asked works read-only beside the one holding the project,
    // told who asks and that its last message is the answer.
    let spec = f.harness.specs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(spec.started_by, ports::RunStarter::Agent);
    assert_eq!(spec.mode, TaskMode::Ask);
    assert_eq!(spec.launch_policy, None);
    assert!(
        spec.prompt
            .text
            .contains("Review the change on this branch.")
            && spec.prompt.text.contains("passes your last message back")
            && spec.prompt.text.contains("You're read-only here"),
        "{}",
        spec.prompt.text
    );
    assert_eq!(task(&f, helper).mode, TaskMode::Ask);
    assert!(queue(&f, project).writer.is_some());

    // The one asking waits for the answer, and the person reads that.
    let wake = task(&f, caller).wake.expect("waiting for the answer");
    assert!(wake.answer);
    assert_eq!(wake.reason, "Claude Code’s answer to “Review my change”");
    assert!(
        notes(&f, caller)
            .await
            .contains(&"Asked Claude Code: “Review my change”. Its answer comes back here.".into())
    );
    ended(&f, run_id, ports::RunExit::Completed).await;
    assert!(!raised(&f, run_id));
    assert!(queue(&f, project).writer.is_none());

    // The answer is the asking agent's to read, not the person's.
    answers(
        &f,
        helper_run,
        "Looks right. One nit: the retry loop never backs off.",
    )
    .await;
    assert!(!raised(&f, helper_run));
    f.hub.pass_on_followups().await.unwrap();
    until("the asking agent was started again", || {
        task(&f, caller).current_run != Some(run_id)
    })
    .await;
    run_started(&f, caller).await;
    assert_eq!(
        last_prompt(&f),
        "Claude Code answered what you asked in “Review my change”:\n\nLooks right. One nit: the retry loop never backs off."
    );
    assert!(task(&f, caller).wake.is_none());
    assert!(
        f.hub
            .read(|r| r.entries::<Followup>(FOLLOWUP))
            .unwrap()
            .is_empty()
    );
    f.close().await;
}

#[tokio::test]
async fn an_answer_reaches_an_agent_still_in_its_turn() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, helper_run) = asked(&f, caller, run_id, "Check the schema").await;
    answers(&f, helper_run, "The schema is fine.").await;
    f.hub.pass_on_followups().await.unwrap();
    assert!(
        texts(&f).contains(
            &"Claude Code answered what you asked in “Check the schema”:\n\nThe schema is fine."
                .to_string()
        ),
        "{:?}",
        texts(&f)
    );
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    assert!(task(&f, caller).wake.is_none());
    f.close().await;
}

#[tokio::test]
async fn the_asking_agent_waits_for_every_answer_and_hears_of_one_that_failed() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, first) = asked(&f, caller, run_id, "Review the API").await;
    let (_, second) = asked(&f, caller, run_id, "Review the tests").await;
    ended(
        &f,
        first,
        ports::RunExit::Failed {
            reason: "crashed".into(),
        },
    )
    .await;
    assert!(!raised(&f, first));
    f.hub.pass_on_followups().await.unwrap();
    assert!(texts(&f).contains(
        &"Claude Code couldn't answer what you asked in “Review the API”: it failed. Carry on without it, or ask again."
            .to_string()
    ));
    // Still waiting on the other.
    assert!(task(&f, caller).wake.is_some_and(|w| w.answer));
    answers(&f, second, "Tests cover it.").await;
    f.hub.pass_on_followups().await.unwrap();
    assert!(task(&f, caller).wake.is_none());
    f.close().await;
}

#[tokio::test]
async fn with_no_answer_in_a_day_the_asking_agent_is_woken_anyway() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    ended(&f, run_id, ports::RunExit::Completed).await;

    f.clock.advance(Duration::from_secs(24 * 3600 - 60));
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 0);
    f.clock.advance(Duration::from_secs(60));
    f.hub.pass_on_followups().await.unwrap();
    until("the asking agent was woken", || {
        task(&f, caller).current_run != Some(run_id)
    })
    .await;
    run_started(&f, caller).await;
    assert!(
        last_prompt(&f).starts_with(
            "At least a day ago you asked Claude Code “Review my change”, and Ophio has had no answer."
        ),
        "{}",
        last_prompt(&f)
    );
    assert!(task(&f, caller).wake.is_none());
    // Still running when that agent answers, it gets the answer in its turn.
    working(&f, task(&f, caller).current_run.unwrap()).await;
    answers(&f, helper_run, "Late, but fine.").await;
    f.hub.pass_on_followups().await.unwrap();
    assert!(
        texts(&f)
            .iter()
            .any(|t| t.ends_with("“Review my change”:\n\nLate, but fine.")),
        "{:?}",
        texts(&f)
    );
    f.close().await;
}

#[tokio::test]
async fn the_person_stopping_the_asking_task_takes_the_answer_themselves() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let (helper, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted, "{stop:?}");
    ended(&f, run_id, ports::RunExit::Interrupted).await;
    answers(&f, helper_run, "Looks right.").await;
    // Nobody is waiting for it: it is the person's, as any finished task.
    assert!(raised(&f, helper_run));
    assert!(
        f.hub
            .read(|r| r.entries::<Followup>(FOLLOWUP))
            .unwrap()
            .is_empty()
    );
    assert_eq!(task(&f, helper).asked_by, Some(caller));
    f.close().await;
}

#[tokio::test]
async fn stop_waiting_leaves_the_answer_in_the_task_asked() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    ended(&f, run_id, ports::RunExit::Completed).await;
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted, "{stop:?}");
    assert!(task(&f, caller).wake.is_none());
    assert!(notes(&f, caller).await.contains(
        &"Stopped waiting. The other agent's answer stays in its own task, and Ophio won't wake the agent.".into()
    ));
    answers(&f, helper_run, "Looks right.").await;
    assert!(raised(&f, helper_run));
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 0);
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    f.close().await;
}

#[tokio::test]
async fn stop_waiting_cancels_an_answer_already_queued() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, run_id) = asking(&f).await;
    let (helper, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    ended(&f, run_id, ports::RunExit::Completed).await;
    answers(&f, helper_run, "Looks right.").await;
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted, "{stop:?}");
    f.hub.pass_on_followups().await.unwrap();
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    assert!(task(&f, caller).wake.is_none());
    let (timeline, _) = f.hub.read(|r| r.timeline(helper, None, 100)).unwrap();
    assert!(timeline.iter().any(|item| matches!(&item.item,
        TimelineBody::AgentMessage { text, .. } if text == "Looks right.")));
    drop(guard);
    f.close().await;
}

// Hold delivery to another live task after the worker has copied its batch.
// Stop must invalidate both the copied timeout wake and the copied reply.
#[tokio::test]
async fn stop_waiting_invalidates_a_delivery_batch_already_read() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, run_id) = asking(&f).await;
    let (blocker, _) = asked(&f, caller, run_id, "A separate question").await;
    let first = Followup::answer(
        blocker,
        ApprovalId::new(),
        "Unrelated answer".into(),
        f.hub.inner.clock.now(),
    );
    f.hub.write(|tx| first.put(tx)).unwrap();
    f.clock.advance(Duration::from_secs(1));
    let (_, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    ended(&f, run_id, ports::RunExit::Completed).await;
    answers(&f, helper_run, "Looks right.").await;
    f.clock.advance(Duration::from_secs(24 * 3600 - 1));
    // The caller's wake becomes due without expiring the first delivery.
    f.hub
        .write(|tx| {
            let mut wake: Followup = tx
                .read()
                .require(FOLLOWUP, crate::followups::wake_key(caller))?;
            wake.due_at = f.hub.inner.clock.now();
            wake.put(tx)
        })
        .unwrap();
    let held = f.hub.inner.runs.lock().await;
    // Awaiting this owned future releases its borrow before fixture cleanup.
    let mut delivery = Box::pin(f.hub.pass_on_followups());
    tokio::select! {
        biased;
        result = &mut delivery => panic!("delivery must be blocked: {result:?}"),
        _ = std::future::ready(()) => {}
    }
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted, "{stop:?}");
    drop(held);
    assert_eq!(delivery.await.unwrap(), 1);
    assert_eq!(texts(&f), vec!["Unrelated answer"]);
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    assert!(
        f.hub
            .read(|r| r.entries::<Followup>(FOLLOWUP))
            .unwrap()
            .is_empty()
    );
    drop(guard);
    f.close().await;
}

#[tokio::test]
async fn cancelled_reply_cannot_be_admitted_after_a_worker_checked_it() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    ended(&f, run_id, ports::RunExit::Completed).await;
    answers(&f, helper_run, "Looks right.").await;
    let reply = f
        .hub
        .read(|r| r.entries::<Followup>(FOLLOWUP))
        .unwrap()
        .into_iter()
        .map(|(_, f)| f)
        .find(|f| f.kind == crate::followups::FollowupKind::Reply)
        .unwrap();
    assert!(f.hub.read(|r| reply.is_current(r)).unwrap());
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted);
    for command in [
        Command::ResumeTask {
            observed_reply: None,
            harness: None,
            task_id: caller,
            text: Some(reply.text.clone()),
            bundle: None,
            mode: None,
            carried_plan: None,
            read_only: false,
            model: None,
            effort: None,
        },
        Command::QueueContinuation {
            task_id: caller,
            text: reply.text.clone(),
            bundle: None,
            authorization: protocol::queue::QueueAuthorization::AutoStart,
        },
    ] {
        let receipt = f
            .hub
            .admit_with_followup(
                &Caller::local_owner(),
                CommandEnvelope::new(command),
                f.hub.inner.clock.now(),
                None,
                Some(&reply),
            )
            .await;
        assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
        assert_eq!(receipt.error.unwrap().code, ErrorCode::Expired);
    }
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    drop(guard);
    f.close().await;
}

#[tokio::test]
async fn stop_cancels_a_reply_waiting_to_reach_the_running_agent() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, run_id) = asking(&f).await;
    let (_, helper_run) = asked(&f, caller, run_id, "Review my change").await;
    answers(&f, helper_run, "Looks right.").await;
    let held = f.hub.inner.runs.lock().await;
    // Awaiting this owned future releases its borrow before fixture cleanup.
    let mut delivery = Box::pin(f.hub.pass_on_followups());
    tokio::select! {
        biased;
        result = &mut delivery => panic!("delivery must be blocked: {result:?}"),
        _ = std::future::ready(()) => {}
    }
    let stop = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: caller,
                force: false,
            }),
        )
        .await;
    assert_eq!(stop.status, ReceiptStatus::Accepted);
    drop(held);
    assert_eq!(delivery.await.unwrap(), 0);
    assert!(texts(&f).is_empty());
    assert_eq!(task(&f, caller).current_run, Some(run_id));
    assert!(
        f.hub
            .read(|r| r.entries::<Followup>(FOLLOWUP))
            .unwrap()
            .is_empty()
    );
    drop(guard);
    f.close().await;
}

#[tokio::test]
async fn an_agent_asks_only_agents_that_are_here_and_ten_at_most_in_a_run() {
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let codex = WorkCall::Ask {
        agent: agent(HarnessKind::Codex),
        prompt: "Review it.".into(),
        title: None,
        files: vec![],
    };
    let e = f
        .hub
        .work_request(run_id, &task(&f, caller), codex)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Unsupported, "{e:?}");
    let empty = WorkCall::Ask {
        agent: agent(HarnessKind::ClaudeCode),
        prompt: "Review it.".into(),
        title: None,
        files: vec![],
    };
    // An agent that can't answer read-only isn't started, and the
    // question doesn't count.
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            infos[0].modes.retain(|m| m.mode != TaskMode::Ask);
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    let refused = f
        .hub
        .work_request(run_id, &task(&f, caller), empty.clone())
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert!(helpers(&f, caller).is_empty());
    asks(&f);
    for _ in 0..10 {
        f.hub
            .work_request(run_id, &task(&f, caller), empty.clone())
            .await
            .unwrap();
    }
    let e = f
        .hub
        .work_request(run_id, &task(&f, caller), empty)
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::Conflict, "{e:?}");
    let asked = helpers(&f, caller);
    assert_eq!(asked.len(), 10);
    assert!(asked.iter().all(|t| t.title == "Question from “Test task”"));
    f.close().await;
}

/// The link to the asking agent is saved with the helper. When it can't be
/// saved, the helper isn't admitted either, so none runs with nobody
/// waiting for its answer.
#[tokio::test]
async fn a_helper_whose_link_to_the_asker_cannot_be_saved_is_not_started() {
    let f = Fixture::new().await;
    let (project, caller, run_id) = asking(&f).await;
    let starts = f.harness.starts.load(Ordering::SeqCst);
    let envelope = CommandEnvelope::new(Command::CreateTask {
        goal: false,
        origin: None,
        from_chat: None,
        github: None,
        agent_chosen: None,
        mode: Some(TaskMode::Ask),
        project_id: project,
        kind: TaskKind::Coding,
        title: Some("Unlinked".into()),
        prompt: "Review the change on this branch.".into(),
        bundle: None,
        harness: HarnessKind::ClaudeCode,
        model: None,
        effort: None,
        launch_policy: None,
        branch: None,
        mission: None,
        target_id: None,
        placement: TaskPlacement::StartNow,
        start: None,
        place: None,
        browser: Some(false),
        conversation: None,
        continue_outside: None,
        access: None,
        review: None,
    });
    let receipt = f
        .hub
        .admit_with_context(
            &Caller::local_owner(),
            envelope,
            f.hub.inner.clock.now(),
            None,
            crate::commands::AdmissionContext {
                started_by: ports::RunStarter::Agent,
                ask_helper_for: Some(crate::asking::AskLink::stale(caller, run_id)),
                ..Default::default()
            },
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
    assert_eq!(receipt.error.unwrap().code, ErrorCode::Expired);
    let tasks = f.hub.read(|r| r.list::<Task>("task")).unwrap();
    assert!(tasks.iter().all(|t| t.title != "Unlinked"));
    assert!(helpers(&f, caller).is_empty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.harness.starts.load(Ordering::SeqCst), starts);
    assert!(task(&f, caller).wake.is_none());
    f.close().await;
}

/// An answer sent into a running turn is not sent again when Ophio stopped
/// before it could forget it.
#[tokio::test]
async fn an_answer_sent_into_a_running_turn_is_not_sent_again_after_a_restart() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, _) = asking(&f).await;
    let answer = Followup::answer(
        caller,
        ApprovalId::new(),
        "Use the second schema.".into(),
        f.hub.inner.clock.now(),
    );
    f.hub.write(|tx| answer.put(tx)).unwrap();
    let sent = |f: &Fixture| {
        (texts(f).iter())
            .filter(|t| t.contains("Use the second schema."))
            .count()
    };
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 1);
    assert_eq!(sent(&f), 1, "{:?}", texts(&f));
    // Ophio stopped after the answer went and before it was forgotten.
    f.hub.write(|tx| answer.put(tx)).unwrap();
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 1);
    assert_eq!(sent(&f), 1, "{:?}", texts(&f));
    assert!(
        f.hub
            .read(|r| r.entries::<Followup>(FOLLOWUP))
            .unwrap()
            .is_empty()
    );
    drop(guard);
    f.close().await;
}

/// An answer the running agent refused is sent again, even when Ophio
/// stopped before giving it a new id.
#[tokio::test]
async fn an_answer_the_running_agent_refused_is_sent_again() {
    let f = Fixture::new().await;
    let guard = f.hub.inner.guarding.lock().await;
    let (_, caller, _) = asking(&f).await;
    let answer = Followup::answer(
        caller,
        ApprovalId::new(),
        "Use the second schema.".into(),
        f.hub.inner.clock.now(),
    );
    f.hub.write(|tx| answer.put(tx)).unwrap();
    f.harness
        .controls
        .refuse_message
        .store(true, Ordering::SeqCst);
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 0);
    let kept = f.hub.read(|r| r.entries::<Followup>(FOLLOWUP)).unwrap();
    assert_eq!(kept.len(), 1);
    assert_ne!(kept[0].1.command_id, answer.command_id);
    // Ophio stopped before the new id was saved.
    f.hub.write(|tx| answer.put(tx)).unwrap();
    f.harness
        .controls
        .refuse_message
        .store(false, Ordering::SeqCst);
    assert_eq!(f.hub.pass_on_followups().await.unwrap(), 1);
    let sent = (texts(&f).iter())
        .filter(|t| t.contains("Use the second schema."))
        .count();
    assert_eq!(sent, 2, "{:?}", texts(&f));
    drop(guard);
    f.close().await;
}

/// The fixture's agent takes `kinds` itself.
fn takes(f: &Fixture, kinds: &[&str]) {
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            let mut model = infos[0].models.first().cloned().unwrap_or_else(|| {
                serde_json::from_value(serde_json::json!({
                    "id": "listener", "label": "Listener", "is_default": true,
                    "suggested_for_computer_use": false
                }))
                .unwrap()
            });
            model.is_default = true;
            model.input_modalities = kinds.iter().map(|k| (*k).to_owned()).collect();
            infos[0].models = vec![model];
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
}

fn ask_with(title: &str, files: &[&str]) -> WorkCall {
    WorkCall::Ask {
        agent: agent(HarnessKind::ClaudeCode),
        prompt: "How does it sound?".into(),
        title: Some(title.into()),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
    }
}

/// How many files are kept, sent or not.
fn kept(f: &Fixture) -> usize {
    f.hub
        .read(|r| r.list::<protocol::model::ArtifactMeta>("artifact"))
        .unwrap()
        .len()
}

#[tokio::test]
async fn a_judge_is_given_the_recording_and_the_video_themselves() {
    use crate::media::tests::{mp3, mp4};
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    takes(&f, &["text", "image", "audio", "video"]);
    let folder = f.project_dir();
    std::fs::create_dir_all(folder.join("out")).unwrap();
    std::fs::write(folder.join("out/mix.mp3"), mp3()).unwrap();
    // Named as another program left it: what it holds decides.
    let scratch = f.hub.scratch_dir(caller);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(
        scratch.join("render.tmp"),
        mp4(b"isom", &[b"vide", b"soun"]),
    )
    .unwrap();
    std::fs::write(folder.join("still.png"), b"\x89PNG\r\n\x1a\n....").unwrap();
    let said = f
        .hub
        .work_request(
            run_id,
            &task(&f, caller),
            ask_with(
                "Judge the clip",
                &[
                    "out/mix.mp3",
                    scratch.join("render.tmp").to_str().unwrap(),
                    folder.join("still.png").to_str().unwrap(),
                ],
            ),
        )
        .await
        .unwrap();
    assert!(said.contains("It has your files."), "{said}");
    assert!(!said.contains("doesn't take"), "{said}");
    let helper = helpers(&f, caller).remove(0);
    let helper_run = run_started(&f, helper.task_id).await;
    let prompt = (f.harness.specs.lock().unwrap().iter())
        .find(|s| s.run_id == helper_run)
        .unwrap()
        .prompt
        .clone();
    let media: Vec<_> = (prompt.media.iter())
        .map(|m| (m.kind, m.name.as_str(), m.media_type.as_str()))
        .collect();
    assert_eq!(
        media,
        [
            (ports::MediaKind::Sound, "mix.mp3", "audio/mpeg"),
            (ports::MediaKind::Video, "render.tmp", "video/mp4"),
        ]
    );
    assert_eq!(std::fs::read(&prompt.media[0].path).unwrap(), mp3());
    assert!(prompt.media[1].path.to_string_lossy().ends_with(".mp4"));
    // The picture is named with the rest, and none of it as the person's.
    assert!(
        prompt.text.contains("\"still.png\" (image/png"),
        "{}",
        prompt.text
    );
    assert!(
        !prompt.text.contains("The person attached"),
        "{}",
        prompt.text
    );

    // The agent asked can pass on what it was given.
    working(&f, helper_run).await;
    let given = prompt.media[0].path.to_string_lossy().into_owned();
    f.hub
        .work_request(
            helper_run,
            &task(&f, helper.task_id),
            ask_with("Listen too", &[&given]),
        )
        .await
        .unwrap();
    let nested = helpers(&f, helper.task_id).remove(0);
    let nested_run = run_started(&f, nested.task_id).await;
    {
        let specs = f.harness.specs.lock().unwrap();
        let nested = specs.iter().find(|s| s.run_id == nested_run).unwrap();
        assert_eq!(nested.prompt.media.len(), 1);
        assert_ne!(nested.prompt.media[0].path, prompt.media[0].path);
    }
    f.close().await;
}

#[tokio::test]
async fn an_agent_hears_when_the_model_it_asked_takes_no_video() {
    use crate::media::tests::mp4;
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    takes(&f, &["text", "image"]);
    let agents = f
        .hub
        .work_request(run_id, &task(&f, caller), WorkCall::Agents)
        .await
        .unwrap();
    assert!(agents.contains("; takes pictures"), "{agents}");
    let clip = mp4(b"isom", &[b"vide", b"soun"]);
    std::fs::write(f.project_dir().join("clip.mp4"), clip).unwrap();
    let said = f
        .hub
        .work_request(
            run_id,
            &task(&f, caller),
            ask_with("Watch it", &["clip.mp4"]),
        )
        .await
        .unwrap();
    assert!(said.contains("It has your file."), "{said}");
    assert!(said.contains("doesn't take video itself"), "{said}");
    f.close().await;
}

#[tokio::test]
async fn a_question_carries_only_media_from_where_its_agent_works() {
    use crate::media::tests::mp3;
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let folder = f.project_dir();
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("song.mp3");
    std::fs::write(&outside, mp3()).unwrap();
    std::fs::write(folder.join("ok.mp3"), mp3()).unwrap();
    std::fs::write(folder.join(".env"), "TOKEN=abc").unwrap();
    // Named as sound, and not.
    std::fs::write(folder.join("notes.mp3"), "TOKEN=abc").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, folder.join("link.mp3")).unwrap();
    let before = kept(&f);
    for (bad, code) in [
        (".env", ErrorCode::InvalidRequest),
        ("notes.mp3", ErrorCode::InvalidRequest),
        ("missing.mp3", ErrorCode::PathNotAllowed),
        ("../song.mp3", ErrorCode::PathNotAllowed),
        (outside.to_str().unwrap(), ErrorCode::PathNotAllowed),
        #[cfg(unix)]
        ("link.mp3", ErrorCode::PathNotAllowed),
    ] {
        let e = f
            .hub
            .work_request(
                run_id,
                &task(&f, caller),
                ask_with("Listen", &["ok.mp3", bad]),
            )
            .await
            .unwrap_err();
        assert_eq!(e.code, code, "{bad}: {e:?}");
        assert!(e.message.starts_with(bad), "{e:?}");
    }
    assert!(helpers(&f, caller).is_empty());
    assert_eq!(kept(&f), before, "nothing is kept of a question not asked");

    // A chat kept from its project's files can't send them either.
    let mut limited = task(&f, caller);
    limited.access = Some(protocol::access::ConversationAccess::default());
    let e = f
        .hub
        .work_request(run_id, &limited, ask_with("Listen", &["ok.mp3"]))
        .await
        .unwrap_err();
    assert_eq!(e.code, ErrorCode::PathNotAllowed, "{e:?}");
    f.close().await;
}

/// An agent that can write to its scratch folder may be able to replace it,
/// and Ophio reads more of this computer than that agent may.
#[cfg(unix)]
#[tokio::test]
async fn a_scratch_folder_swapped_for_a_link_sends_nothing() {
    use crate::media::tests::mp3;
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    let private = tempfile::tempdir().unwrap();
    std::fs::write(private.path().join("song.mp3"), mp3()).unwrap();
    let scratch = f.hub.scratch_dir(caller);
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join("song.mp3"), mp3()).unwrap();
    let ask = async || {
        let path = scratch.join("song.mp3");
        let question = ask_with("Listen", &[path.to_str().unwrap()]);
        (f.hub.work_request(run_id, &task(&f, caller), question)).await
    };
    let before = kept(&f);
    std::fs::rename(&scratch, scratch.with_extension("aside")).unwrap();
    std::os::unix::fs::symlink(private.path(), &scratch).unwrap();
    let e = ask().await.unwrap_err();
    assert_eq!(e.code, ErrorCode::PathNotAllowed, "{e:?}");
    assert_eq!(kept(&f), before);
    // Its own folder back in place, the same question goes.
    std::fs::remove_file(&scratch).unwrap();
    std::fs::rename(scratch.with_extension("aside"), &scratch).unwrap();
    ask().await.unwrap();
    assert_eq!(kept(&f), before + 1);
    f.close().await;
}

/// Cut off part way, a question would leave files nobody was sent.
#[tokio::test]
async fn a_question_is_asked_even_if_its_agent_stops_waiting_for_it() {
    use crate::media::tests::mp3;
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    std::fs::write(f.project_dir().join("ok.mp3"), mp3()).unwrap();
    let asking = task(&f, caller);
    let question = f
        .hub
        .work_request(run_id, &asking, ask_with("Listen", &["ok.mp3"]));
    let given_up = tokio::time::timeout(std::time::Duration::ZERO, question).await;
    assert!(given_up.is_err(), "{given_up:?}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while helpers(&f, caller).is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    f.close().await;
}

#[tokio::test]
async fn files_of_a_question_that_was_refused_are_not_kept() {
    use crate::media::tests::mp3;
    let f = Fixture::new().await;
    let (_, caller, run_id) = asking(&f).await;
    std::fs::write(f.project_dir().join("ok.mp3"), mp3()).unwrap();
    f.hub
        .write(|tx| {
            let mut infos: Vec<HarnessInfo> = tx.read().require("meta", crate::CATALOG)?;
            infos[0].modes.retain(|m| m.mode != TaskMode::Ask);
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    let before = kept(&f);
    let refused = f
        .hub
        .work_request(run_id, &task(&f, caller), ask_with("Listen", &["ok.mp3"]))
        .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(kept(&f), before);
    f.close().await;
}
