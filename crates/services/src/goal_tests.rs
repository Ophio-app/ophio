// SPDX-License-Identifier: Apache-2.0
//! A chat started as a goal (`chat_goal_v1`): its agent works on its own,
//! asks nothing and suggests nothing, and whenever a turn has truly ended
//! without its word Ophio asks it whether the goal is done. Done, on hold
//! and stopped each end that, and runaway checks put the goal on hold.
use super::conversation_access::{Backend, allow_ask, create, dispatched};
use super::more_access_tests::bound;
use super::watch_tests::{notes, run, task, until};
use super::*;
use crate::followups::{FOLLOWUP, Followup};
use crate::goal::{CHECK_NOTE, MAX_CHECKS, NO_CHECKLIST, NO_PROPOSALS, NO_QUESTIONS, TURN, Turn};
use ports::Clock;
use ports::bridge::{
    BridgeBinding, BridgeHandler, BridgeRequest, BridgeResponse, PersonCall, WorkCall,
};
use protocol::access::ConversationAccess;
use protocol::model::{
    ChatGoal, ChildLifetime, ChildState, GoalState, JudgeScore, JudgeVerdict, MAX_GOAL_JUDGES,
};

const GOAL: &str = "Make every test in the project pass";

async fn fixture() -> (Fixture, ProjectId) {
    let f = goal_hub(None).await;
    let project = f.project().await;
    takes_ask(&f);
    (f, project)
}

/// The fixture's agent takes Ask, as Claude Code and Codex say each time
/// Ophio starts: in this hub, and in any it is reopened as.
fn takes_ask(f: &Fixture) {
    allow_ask(f);
    *f.harness.modes.lock().unwrap() = vec![protocol::capability::ModeSupport {
        mode: TaskMode::Ask,
        availability: protocol::capability::Availability::Available,
        enforcement: "fixture".into(),
        update: None,
    }];
}

async fn goal_hub(path: Option<Fixture>) -> Fixture {
    let configure = |b: HubBuilder| b.sandboxes(Arc::new(Backend::default()));
    match path {
        None => Fixture::with(configure).await,
        Some(f) => f.reopened(configure).await,
    }
}

fn goal_command(project: ProjectId, words: &str) -> CommandEnvelope {
    let mut command = create(
        project,
        ConversationAccess {
            read: vec![project],
            internet: false,
            ..Default::default()
        },
    );
    if let Command::CreateTask { prompt, goal, .. } = &mut command.body {
        *prompt = words.into();
        *goal = true;
    }
    command
}

/// The person starts a goal: the chat, and its first turn as dispatched.
async fn start(f: &Fixture, project: ProjectId) -> (TaskId, ports::RunSpec) {
    let receipt = f
        .hub
        .submit(&Caller::local_owner(), goal_command(project, GOAL))
        .await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let spec = dispatched(f, task_id).await;
    (task_id, spec)
}

fn goal(f: &Fixture, id: TaskId) -> ChatGoal {
    *task(f, id).goal.expect("a goal")
}

fn check(f: &Fixture, id: TaskId) -> Option<Followup> {
    f.hub
        .read(|r| r.get::<Followup>(FOLLOWUP, crate::goal::key(id)))
        .unwrap()
}

fn turn(f: &Fixture, run: RunId) -> Turn {
    f.hub.read(|r| r.require(TURN, run)).unwrap()
}

async fn emit(f: &Fixture, run: RunId, event: ports::HarnessEvent) {
    f.harness.emit(run, event).await;
}

/// The agent's session starts and it does something.
async fn works(f: &Fixture, run_id: RunId) {
    emit(
        f,
        run_id,
        ports::HarnessEvent::SessionStarted {
            native_session: "goal-session".into(),
            actual_model: None,
            actual_effort: None,
            account_label: None,
        },
    )
    .await;
    until("the turn is under way", || {
        run(f, run_id).state == RunState::Working
    })
    .await;
    emit(
        f,
        run_id,
        ports::HarnessEvent::Activity {
            key: format!("edit-{run_id}"),
            evidence: None,
            tool: "Edit".into(),
            summary: "Fixed a test".into(),
            status: ActivityStatus::Succeeded,
            detail: None,
        },
    )
    .await;
    until("the work was seen", || turn(f, run_id).worked).await;
}

/// The agent's process exits as `exit` says, with `outcome`, and its end
/// has been acted on.
async fn exits(f: &Fixture, run_id: RunId, exit: ports::RunExit, outcome: Option<RunOutcome>) {
    emit(f, run_id, ports::HarnessEvent::Exited { exit, outcome }).await;
    until("the turn ended and was settled", || {
        let ended = run(f, run_id);
        ended.state.is_terminal()
            && !crate::runs::still_finishing(&ended)
            && f.hub
                .read(|r| r.get::<Turn>(TURN, run_id))
                .unwrap()
                .is_none_or(|t| t.settled)
    })
    .await;
}

/// The chat's turn after `before`, as dispatched.
async fn next_turn(f: &Fixture, id: TaskId, before: RunId) -> ports::RunSpec {
    until("the chat started another turn", || {
        task(f, id).current_run.is_some_and(|r| r != before)
    })
    .await;
    let run_id = task(f, id).current_run.unwrap();
    until("the turn was dispatched", || {
        f.harness
            .specs
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.run_id == run_id)
    })
    .await;
    (f.harness.specs.lock().unwrap().iter())
        .find(|s| s.run_id == run_id)
        .unwrap()
        .clone()
}

/// Gives the guard a moment, then says no new turn started after `run`.
async fn stays_on(f: &Fixture, id: TaskId, run_id: RunId) {
    for _ in 0..3 {
        f.hub.pass_on_followups().await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(task(f, id).current_run, Some(run_id), "no new turn");
}

async fn report(f: &Fixture, spec: &ports::RunSpec, done: bool, note: &str) -> BridgeResponse {
    let binding = bound(f, spec).await;
    f.hub
        .handle(
            &binding,
            BridgeRequest::Person {
                action: PersonCall::Goal {
                    done,
                    note: note.into(),
                },
            },
        )
        .await
}

/// The person writes `words` to the chat.
async fn says(f: &Fixture, id: TaskId, words: &str) -> ports::RunSpec {
    let before = task(f, id).current_run.unwrap();
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::ResumeTask {
                    observed_reply: None,
                    harness: None,
                    mode: None,
                    task_id: id,
                    text: Some(words.into()),
                    bundle: None,
                    carried_plan: None,
                    read_only: false,
                    model: None,
                    effort: None,
                },
                task(f, id).revision,
            ),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    next_turn(f, id, before).await
}

async fn stop(f: &Fixture, id: TaskId) {
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::StopTask {
                task_id: id,
                force: false,
            }),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
}

fn alerts(f: &Fixture, id: TaskId) -> Vec<AttentionItem> {
    let mut items: Vec<AttentionItem> = f
        .hub
        .read(|r| r.list::<AttentionItem>("attention"))
        .unwrap()
        .into_iter()
        .filter(|a| a.task_id == Some(id))
        .collect();
    items.sort_by_key(|a| a.created_at);
    items
}

async fn person_messages(f: &Fixture, id: TaskId) -> Vec<String> {
    let QueryData::TaskTimeline { items, .. } = f
        .hub
        .query(
            &Caller::local_owner(),
            Query::TaskTimeline {
                task_id: id,
                before_seq: None,
                limit: 200,
            },
        )
        .await
        .unwrap()
    else {
        panic!("timeline")
    };
    items
        .into_iter()
        .filter_map(|i| match i.item {
            TimelineBody::UserMessage { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn refusal(response: &BridgeResponse) -> String {
    match response {
        BridgeResponse::Refused { reason } => reason.clone(),
        BridgeResponse::Error { message } => message.clone(),
        other => panic!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_goal_starts_a_chat_whose_first_turn_hears_how_goals_work() {
    let (f, project) = fixture().await;
    let (id, spec) = start(&f, project).await;
    let started = goal(&f, id);
    assert_eq!(started.text, GOAL);
    assert_eq!(started.state, GoalState::Working);
    assert_eq!(started.checks, 0);
    assert!(task(&f, id).conversation);
    // Told how a goal works, ahead of the goal itself; and never to ask.
    let told = &spec.prompt.text;
    assert!(told.contains("started this chat as a goal"), "{told}");
    assert!(told.contains("ophio_goal"), "{told}");
    assert!(told.ends_with(GOAL), "{told}");
    assert!(!spec.questions);
    assert_eq!(
        turn(&f, spec.run_id),
        Turn {
            first: true,
            ..Turn::default()
        }
    );
    assert_eq!(person_messages(&f, id).await, vec![GOAL.to_owned()]);

    // Only a new conversation started now, with words, is a goal.
    for change in [
        |c: &mut Command| {
            if let Command::CreateTask {
                conversation,
                access,
                ..
            } = c
            {
                *conversation = None;
                *access = None;
            }
        },
        |c: &mut Command| {
            if let Command::CreateTask { prompt, .. } = c {
                *prompt = "   ".into();
            }
        },
        |c: &mut Command| {
            if let Command::CreateTask { placement, .. } = c {
                *placement = TaskPlacement::Queue {
                    position: None,
                    authorization: QueueAuthorization::AskBeforeStart,
                };
            }
        },
    ] as [fn(&mut Command); 3]
    {
        let mut command = goal_command(project, GOAL);
        change(&mut command.body);
        let receipt = f.hub.submit(&Caller::local_owner(), command).await;
        assert_eq!(
            receipt.error.as_ref().map(|e| e.code),
            Some(ErrorCode::InvalidRequest),
            "{receipt:?}"
        );
    }
    f.close().await;
}

#[tokio::test]
async fn a_goal_check_says_a_long_goal_whole_and_owns_up_to_cutting_a_huge_one() {
    for (parts, whole) in [(300, true), (900, false)] {
        let (f, project) = fixture().await;
        let words = format!(
            "{}Last, publish the notes.",
            "Port one page and check it. ".repeat(parts)
        );
        let owner = Caller::local_owner();
        let receipt = f.hub.submit(&owner, goal_command(project, &words)).await;
        let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
            panic!("{receipt:?}")
        };
        let first = dispatched(&f, task_id).await;
        works(&f, first.run_id).await;
        exits(&f, first.run_id, ports::RunExit::Completed, None).await;
        let check = next_turn(&f, task_id, first.run_id).await.prompt.text;
        assert_eq!(check.contains(&words), whole);
        assert_eq!(check.contains("Last, publish the notes."), whole);
        assert_eq!(
            check.contains("Ophio left out the rest of the goal"),
            !whole
        );
        f.close().await;
    }
}

#[tokio::test]
async fn a_turn_ended_without_word_is_followed_by_a_goal_check_shown_as_ophios() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, first.run_id).await;
    assert!(
        checked.prompt.text.starts_with("Ophio goal check:"),
        "{}",
        checked.prompt.text
    );
    assert!(checked.prompt.text.ends_with(GOAL));
    assert!(!checked.questions);
    let now = goal(&f, id);
    assert_eq!(now.state, GoalState::Checking);
    assert_eq!(now.checks, 1);
    assert!(turn(&f, checked.run_id).check);
    // Shown as a small note of Ophio's, never as the person's message.
    assert!(notes(&f, id).await.iter().any(|n| n == CHECK_NOTE));
    assert_eq!(person_messages(&f, id).await, vec![GOAL.to_owned()]);
    // A turn of a goal raises no alert of its own as it ends.
    assert!(alerts(&f, id).is_empty(), "{:?}", alerts(&f, id));

    // Working on it again, the goal is being worked on.
    works(&f, checked.run_id).await;
    assert_eq!(goal(&f, id).state, GoalState::Working);
    f.close().await;
}

#[tokio::test]
async fn a_goal_check_waits_for_the_process_and_a_late_turn_to_end() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    let run_id = first.run_id;
    works(&f, run_id).await;
    for event in [
        ports::HarnessEvent::TurnStarted,
        ports::HarnessEvent::Child {
            lifetime: Some(ChildLifetime::InProcess),
            native_ref: "tests".into(),
            label: "Run the tests".into(),
            state: ChildState::Active,
        },
        ports::HarnessEvent::ParentEnded {
            exit: ports::RunExit::Completed,
        },
    ] {
        emit(&f, run_id, event).await;
    }
    until("the parent's turn ended", || {
        run(&f, run_id).state.is_terminal()
    })
    .await;
    // Its background work still runs: no check yet.
    stays_on(&f, id, run_id).await;
    assert!(check(&f, id).is_none());
    assert!(!turn(&f, run_id).settled);
    // Claude Code begins a turn of its own to answer that work.
    emit(&f, run_id, ports::HarnessEvent::LateTurnStarted).await;
    until("the late turn was seen", || {
        f.hub
            .read(|r| crate::runs::late_turn_pending(r, run_id))
            .unwrap()
    })
    .await;
    stays_on(&f, id, run_id).await;
    assert!(!turn(&f, run_id).settled);
    // Only once the process has exited is the goal checked on.
    exits(&f, run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

#[tokio::test]
async fn done_ends_the_goal_with_one_finished_alert_and_an_ordinary_chat() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let said = report(&f, &first, true, "All 212 tests pass now.").await;
    let BridgeResponse::PersonResult { text } = &said else {
        panic!("{said:?}")
    };
    assert!(text.starts_with("Noted: the goal is done"), "{text}");
    // The turn suggests nothing, even if its report does.
    let mut outcome = super::proposals_tests::outcome(vec![]);
    outcome.report.as_mut().unwrap().new_work = vec![NewWork {
        title: "Tidy the docs".into(),
        brief: "Tidy them".into(),
        mode: TaskMode::Work,
        issue: None,
        needs: None,
        refused: None,
        after: None,
        all_issues: false,
        schedule: None,
    }];
    exits(&f, first.run_id, ports::RunExit::Completed, Some(outcome)).await;
    assert!(super::proposals_tests::reported(&f, first.run_id).is_empty());
    let done = goal(&f, id);
    assert_eq!(done.state, GoalState::Done);
    assert_eq!(done.note.as_deref(), Some("All 212 tests pass now."));
    let raised = alerts(&f, id);
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0].kind, AttentionKind::Completed);
    assert!(raised[0].resolved_at.is_none());
    assert!(
        raised[0]
            .body
            .as_deref()
            .is_some_and(|d| d.contains("All 212 tests pass now.")),
        "{raised:?}"
    );
    assert!(
        notes(&f, id)
            .await
            .iter()
            .any(|n| n == "Goal done: All 212 tests pass now.")
    );
    stays_on(&f, id, first.run_id).await;
    assert!(check(&f, id).is_none());

    // An ordinary chat now: the person's message goes as it is.
    let next = says(&f, id, "Thanks. What did you change?").await;
    assert!(!next.prompt.text.contains("goal"), "{}", next.prompt.text);
    assert_eq!(goal(&f, id).state, GoalState::Done);
    assert!(
        f.hub
            .read(|r| r.get::<Turn>(TURN, next.run_id))
            .unwrap()
            .is_none()
    );
    let late = report(&f, &next, true, "Done again").await;
    assert!(!refusal(&late).is_empty());
    f.close().await;
}

#[tokio::test]
async fn unable_puts_the_goal_on_hold_until_the_person_replies() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let said = report(&f, &first, false, "I need the staging password.").await;
    assert!(
        matches!(said, BridgeResponse::PersonResult { .. }),
        "{said:?}"
    );
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable);
    assert_eq!(held.note.as_deref(), Some("I need the staging password."));
    let raised = alerts(&f, id);
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0].kind, AttentionKind::WaitingForYou);
    assert!(!raised[0].quiet && !raised[0].schedule_digest_deferred);
    assert!(
        notes(&f, id)
            .await
            .iter()
            .any(|n| n == "Goal on hold: I need the staging password. Reply to carry it on.")
    );
    stays_on(&f, id, first.run_id).await;

    // Their reply carries the goal on, and the agent hears it is still one.
    let next = says(&f, id, "It's in the team vault.").await;
    assert!(
        next.prompt.text.contains("still works toward its goal"),
        "{}",
        next.prompt.text
    );
    assert!(next.prompt.text.contains(GOAL));
    let again = goal(&f, id);
    assert_eq!(again.state, GoalState::Working);
    assert_eq!(again.note, None);
    assert!(alerts(&f, id)[0].resolved_at.is_some());
    assert!(
        notes(&f, id)
            .await
            .iter()
            .any(|n| n == "Carrying the goal on.")
    );
    f.close().await;
}

#[tokio::test]
async fn stop_ends_a_goal_during_a_turn_and_while_on_hold() {
    let (f, project) = fixture().await;
    // During a turn: it ends, and nothing carries it on.
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    stop(&f, id).await;
    until("the goal stopped", || {
        goal(&f, id).state == GoalState::Stopped
    })
    .await;
    assert!(goal(&f, id).ended_at.is_some());
    exits(&f, first.run_id, ports::RunExit::Interrupted, None).await;
    stays_on(&f, id, first.run_id).await;
    assert!(check(&f, id).is_none());
    assert_eq!(goal(&f, id).note.as_deref(), Some("You stopped the goal."));
    assert!(
        notes(&f, id)
            .await
            .iter()
            .any(|n| n == "Stopped the goal. Ophio won't carry it on.")
    );
    // A stopped goal's chat is an ordinary chat.
    let next = says(&f, id, "Leave it there.").await;
    assert!(!next.prompt.text.contains("goal"));
    assert_eq!(goal(&f, id).state, GoalState::Stopped);

    // On hold: Stop ends it there and clears its alert.
    let (held, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    report(&f, &first, false, "Which account?").await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    assert_eq!(goal(&f, held).state, GoalState::Unable);
    stop(&f, held).await;
    until("the held goal stopped", || {
        goal(&f, held).state == GoalState::Stopped
    })
    .await;
    assert!(alerts(&f, held).iter().all(|a| a.resolved_at.is_some()));
    // Their next message no longer carries it on.
    says(&f, held, "Never mind").await;
    assert_eq!(goal(&f, held).state, GoalState::Stopped);
    f.close().await;
}

#[tokio::test]
async fn two_idle_goal_checks_in_a_row_put_the_goal_on_hold() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    // A check it works in starts the count again.
    let one = next_turn(&f, id, first.run_id).await;
    works(&f, one.run_id).await;
    exits(&f, one.run_id, ports::RunExit::Completed, None).await;
    // Then two in which it does nothing.
    let two = next_turn(&f, id, one.run_id).await;
    exits(&f, two.run_id, ports::RunExit::Completed, None).await;
    let three = next_turn(&f, id, two.run_id).await;
    assert_eq!(goal(&f, id).state, GoalState::Checking);
    exits(&f, three.run_id, ports::RunExit::Completed, None).await;
    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable, "{held:?}");
    assert_eq!(held.checks, 3);
    assert!(held.note.unwrap().starts_with("Twice in a row"));
    stays_on(&f, id, three.run_id).await;
    assert_eq!(alerts(&f, id).len(), 1);
    assert_eq!(alerts(&f, id)[0].kind, AttentionKind::WaitingForYou);
    // The person's reply starts the counts again.
    says(&f, id, "Try the other approach").await;
    assert_eq!(goal(&f, id).checks, 0);
    assert_eq!(goal(&f, id).state, GoalState::Working);
    f.close().await;
}

#[tokio::test]
async fn fifty_goal_checks_in_all_put_the_goal_on_hold() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    // As if Ophio had asked all but once already.
    f.hub
        .write(|tx| {
            let mut t: Task = tx.read().require("task", id)?;
            t.goal.as_mut().unwrap().checks = MAX_CHECKS - 1;
            tx.put("task", id, &t)
        })
        .unwrap();
    works(&f, first.run_id).await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let last = next_turn(&f, id, first.run_id).await;
    assert_eq!(goal(&f, id).checks, MAX_CHECKS);
    // It works, but never says the goal is done.
    works(&f, last.run_id).await;
    exits(&f, last.run_id, ports::RunExit::Completed, None).await;
    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable);
    assert!(held.note.unwrap().contains("50 times"));
    stays_on(&f, id, last.run_id).await;
    f.close().await;
}

#[tokio::test]
async fn a_usage_limit_puts_the_goal_on_hold() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    emit(
        &f,
        first.run_id,
        ports::HarnessEvent::UsageLimited { resets_at: None },
    )
    .await;
    until("the limit was seen", || turn(&f, first.run_id).limited).await;
    exits(
        &f,
        first.run_id,
        ports::RunExit::Failed {
            reason: "usage limit".into(),
        },
        None,
    )
    .await;
    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable);
    assert!(held.note.unwrap().contains("ran out of usage"));
    // One alert for it: the failed turn's, not a second one for the goal.
    let open: Vec<AttentionKind> = alerts(&f, id)
        .into_iter()
        .filter(|a| a.resolved_at.is_none() && !a.quiet)
        .map(|a| a.kind)
        .collect();
    assert_eq!(open, [AttentionKind::Failure], "{:?}", alerts(&f, id));
    stays_on(&f, id, first.run_id).await;
    f.close().await;
}

#[tokio::test]
async fn a_goal_check_waits_while_the_person_is_asked_and_outlasts_a_day() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // The agent asked for access, still open as its turn ends.
    let asked = f
        .hub
        .write(|tx| {
            let t: Task = tx.read().require("task", id)?;
            let item = crate::runs::end_attention(
                &t,
                first.run_id,
                AttentionKind::Approval,
                Some("Allow internet access?".into()),
                f.clock.now(),
            );
            tx.put("attention", item.attention_id, &item)?;
            Ok(item)
        })
        .unwrap();
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    assert!(check(&f, id).is_some(), "the check is kept for later");
    f.clock.advance(Duration::from_secs(2 * 24 * 60 * 60));
    stays_on(&f, id, first.run_id).await;
    assert!(check(&f, id).is_some(), "a goal check doesn't expire");
    // They answer: the check goes.
    f.hub
        .write(|tx| {
            let mut item: AttentionItem = tx.read().require("attention", asked.attention_id)?;
            item.resolved_at = Some(f.clock.now());
            tx.put("attention", item.attention_id, &item)
        })
        .unwrap();
    f.hub.wake_guard();
    let checked = next_turn(&f, id, first.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

#[tokio::test]
async fn a_goal_whose_turn_ended_while_ophio_was_away_carries_on_after_a_restart() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // The person is asked for access, so the check waits for them.
    let asked = f
        .hub
        .write(|tx| {
            let t: Task = tx.read().require("task", id)?;
            let item = crate::runs::end_attention(
                &t,
                first.run_id,
                AttentionKind::Approval,
                None,
                f.clock.now(),
            );
            tx.put("attention", item.attention_id, &item)?;
            Ok(item)
        })
        .unwrap();
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    // As if Ophio stopped between the turn's end and acting on it.
    f.hub
        .write(|tx| {
            tx.delete(FOLLOWUP, crate::goal::key(id))?;
            let mut t: Turn = tx.read().require(TURN, first.run_id)?;
            t.settled = false;
            tx.put(TURN, first.run_id, &t)
        })
        .unwrap();
    let f = goal_hub(Some(f)).await;
    assert!(turn(&f, first.run_id).settled);
    assert!(
        check(&f, id).is_some(),
        "the check is back after the restart"
    );
    // They answer.
    f.hub
        .write(|tx| {
            let mut item: AttentionItem = tx.read().require("attention", asked.attention_id)?;
            item.resolved_at = Some(f.clock.now());
            tx.put("attention", item.attention_id, &item)
        })
        .unwrap();
    f.hub.wake_guard();
    let checked = next_turn(&f, id, first.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    assert_eq!(goal(&f, id).checks, 1);
    f.close().await;
}

#[tokio::test]
async fn a_goals_agent_is_told_not_to_ask_or_suggest() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let binding = bound(&f, &first).await;
    assert_eq!(
        binding.proposal_exposure,
        ports::bridge::ProposalExposure::Goal
    );
    let can_ask = f
        .hub
        .handle(
            &binding,
            BridgeRequest::Person {
                action: PersonCall::CanAsk,
            },
        )
        .await;
    let BridgeResponse::PersonResult { text } = &can_ask else {
        panic!("{can_ask:?}")
    };
    assert_eq!(text, NO_QUESTIONS);
    let asked = f
        .hub
        .handle(
            &binding,
            BridgeRequest::PermissionPrompt {
                tool_name: "AskUserQuestion".into(),
                input: serde_json::json!({"questions":[{
                    "question":"Which branch?",
                    "header":"Branch",
                    "options":[{"label":"main","description":"The default"},{"label":"dev","description":"Next"}],
                    "multiSelect":false
                }]}),
                tool_use_id: Some("toolu_goal_ask".into()),
                native_request_id: Some("goal-ask".into()),
            },
        )
        .await;
    let BridgeResponse::Permission { decision } = asked else {
        panic!("{asked:?}")
    };
    assert_eq!(
        decision,
        serde_json::json!({"behavior":"deny","message":NO_QUESTIONS})
    );
    let proposed = f
        .hub
        .handle(
            &binding,
            BridgeRequest::Work {
                action: WorkCall::Propose {
                    tasks: vec![
                        serde_json::json!({"title":"Tidy","brief":"Tidy up","mode":"work"}),
                    ],
                    in_order: false,
                    all_issues: false,
                    schedule: None,
                },
            },
        )
        .await;
    assert_eq!(refusal(&proposed), NO_PROPOSALS);
    let added = f
        .hub
        .handle(
            &binding,
            BridgeRequest::Person {
                action: PersonCall::ChecklistAdd {
                    title: None,
                    summary: None,
                    theme: None,
                    section: None,
                    items: vec![],
                },
            },
        )
        .await;
    assert_eq!(refusal(&added), NO_CHECKLIST);
    assert!(tasks_besides(&f, id).is_empty());
    f.close().await;
}

fn tasks_besides(f: &Fixture, id: TaskId) -> Vec<Task> {
    let all: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
    all.into_iter().filter(|t| t.task_id != id).collect()
}

#[tokio::test]
async fn an_ordinary_chat_cannot_report_on_a_goal() {
    let (f, project) = fixture().await;
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            create(
                project,
                ConversationAccess {
                    read: vec![project],
                    internet: false,
                    ..Default::default()
                },
            ),
        )
        .await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let spec = dispatched(&f, task_id).await;
    assert!(task(&f, task_id).goal.is_none());
    let binding = BridgeHandler::bind(&f.hub, &token(&spec)).await.unwrap();
    assert_ne!(
        binding.proposal_exposure,
        ports::bridge::ProposalExposure::Goal
    );
    let said = f
        .hub
        .handle(
            &binding,
            BridgeRequest::Person {
                action: PersonCall::Goal {
                    done: true,
                    note: "done".into(),
                },
            },
        )
        .await;
    assert!(!refusal(&said).is_empty());
    assert!(!spec.prompt.text.contains("ophio_goal"));
    f.close().await;
}

fn token(spec: &ports::RunSpec) -> String {
    let bridge = spec.bridge.clone().expect("a bridge");
    bridge
        .env
        .iter()
        .find(|(key, _)| key == ports::bridge::RUN_TOKEN_ENV)
        .map(|(_, token)| token.clone())
        .unwrap()
}

#[tokio::test]
async fn a_goal_check_waits_for_the_process_to_exit_after_a_plain_turn_end() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    let run_id = first.run_id;
    works(&f, run_id).await;
    for event in [
        ports::HarnessEvent::TurnStarted,
        ports::HarnessEvent::ParentEnded {
            exit: ports::RunExit::Completed,
        },
    ] {
        emit(&f, run_id, event).await;
    }
    until("the turn ended", || run(&f, run_id).state.is_terminal()).await;
    // Nothing runs in the background, but the agent's process is still up:
    // it may yet say more, so Ophio doesn't ask about the goal yet. (Until
    // then Ophio can't confirm what it started has ended, which holds the
    // check back as well.)
    assert!(run(&f, run_id).cleanup_pending);
    stays_on(&f, id, run_id).await;
    assert!(check(&f, id).is_none());
    assert!(!turn(&f, run_id).settled);
    exits(&f, run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

/// The unresolved alerts the person sees for the chat, by kind.
fn open_alerts(f: &Fixture, id: TaskId) -> Vec<AttentionKind> {
    alerts(f, id)
        .into_iter()
        .filter(|a| a.resolved_at.is_none() && !a.quiet)
        .map(|a| a.kind)
        .collect()
}

#[tokio::test]
async fn a_goal_turn_cut_off_by_a_restart_goes_on_hold_with_an_alert() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // Ophio stops while the turn is still going, and nothing confirms that
    // what it started has ended.
    let f = goal_hub(Some(f)).await;
    assert_eq!(
        run(&f, first.run_id).state,
        RunState::ReconciliationRequired
    );
    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable, "{held:?}");
    assert!(held.note.unwrap().contains("couldn't confirm"));
    // One alert: the cut-off turn's own, asking them to check it.
    assert_eq!(
        open_alerts(&f, id),
        [AttentionKind::ReconciliationRequired],
        "{:?}",
        alerts(&f, id)
    );
    stays_on(&f, id, first.run_id).await;
    f.close().await;
}

#[tokio::test]
async fn a_goal_turn_cut_off_with_nothing_left_running_carries_on_with_a_check() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    ended_with_the_old_boot(&f, first.run_id);
    let f = goal_hub(Some(f)).await;
    assert!(run(&f, first.run_id).nothing_running);
    f.hub.wake_guard();
    let checked = next_turn(&f, id, first.run_id).await;
    // The agent hears that its reply was cut off, then the check.
    assert!(
        checked.prompt.text.contains("was cut off"),
        "{}",
        checked.prompt.text
    );
    assert!(
        checked.prompt.text.contains("\n\nOphio goal check:"),
        "{}",
        checked.prompt.text
    );
    // What follows is Ophio's, and the agent is told so.
    assert!(
        checked
            .prompt
            .text
            .contains("Ophio's own message follows, not the person's.")
    );
    assert!(
        !checked
            .prompt
            .text
            .contains("The person's next message follows.")
    );
    assert_eq!(checked.resume_session.as_deref(), Some("goal-session"));
    assert!(turn(&f, checked.run_id).check);
    assert!(run(&f, first.run_id).carried_on.is_some());
    assert_eq!(goal(&f, id).state, GoalState::Checking);
    // It carries on by itself: nothing asks the person to write.
    assert_eq!(open_alerts(&f, id), [], "{:?}", alerts(&f, id));
    f.close().await;
}

/// The turn the earlier boot ended put everything it started in a group,
/// so a restart confirms none of it is still running.
fn ended_with_the_old_boot(f: &Fixture, run_id: RunId) {
    f.hub
        .write(|tx| {
            tx.put(
                crate::cut_off::RUN_GROUP,
                run_id,
                &crate::cut_off::RunGroup {
                    contained: true,
                    dir: None,
                    boot: Some("an-earlier-boot".into()),
                },
            )
        })
        .unwrap();
}

#[tokio::test]
async fn a_cut_off_goal_turn_that_asked_to_be_woken_carries_on_when_woken() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // The agent asked to be woken, then Ophio stopped with the turn going.
    let now = f.clock.now();
    let wake = Followup::wake(id, "See if the build finished.".into(), now, now);
    f.hub
        .write(|tx| {
            wake.put(tx)?;
            let mut task: Task = tx.read().require("task", id)?;
            task.wake = Some(protocol::model::TaskWake {
                at: now,
                reason: "See if the build finished.".into(),
                person_reason: None,
                answer: false,
            });
            tx.put("task", id, &task)
        })
        .unwrap();
    ended_with_the_old_boot(&f, first.run_id);
    let f = goal_hub(Some(f)).await;
    assert!(run(&f, first.run_id).nothing_running);
    f.hub.wake_guard();
    // The wake it asked for carries the goal on: nothing waits on the person.
    let woken = next_turn(&f, id, first.run_id).await;
    assert!(
        woken.prompt.text.contains("was cut off"),
        "{}",
        woken.prompt.text
    );
    assert!(
        woken.prompt.text.contains("See if the build finished."),
        "{}",
        woken.prompt.text
    );
    assert!(run(&f, first.run_id).carried_on.is_some());
    assert!(!turn(&f, woken.run_id).check);
    assert_eq!(goal(&f, id).state, GoalState::Working);
    assert_eq!(open_alerts(&f, id), [], "{:?}", alerts(&f, id));
    // And that turn is the goal's: its end is followed by a check.
    works(&f, woken.run_id).await;
    exits(&f, woken.run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, woken.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

#[tokio::test]
async fn a_late_turn_failing_after_a_quiet_goal_turn_alerts_once() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    let run_id = first.run_id;
    works(&f, run_id).await;
    for event in [
        ports::HarnessEvent::TurnStarted,
        ports::HarnessEvent::ParentEnded {
            exit: ports::RunExit::Completed,
        },
    ] {
        emit(&f, run_id, event).await;
    }
    until("the parent's turn ended", || {
        run(&f, run_id).state.is_terminal()
    })
    .await;
    emit(&f, run_id, ports::HarnessEvent::LateTurnStarted).await;
    until("the late turn was seen", || {
        f.hub
            .read(|r| crate::runs::late_turn_pending(r, run_id))
            .unwrap()
    })
    .await;
    exits(
        &f,
        run_id,
        ports::RunExit::Failed {
            reason: "it crashed".into(),
        },
        None,
    )
    .await;
    assert_eq!(run(&f, run_id).state, RunState::Failed);
    assert_eq!(goal(&f, id).state, GoalState::Unable);
    assert_eq!(
        open_alerts(&f, id),
        [AttentionKind::WaitingForYou],
        "{:?}",
        alerts(&f, id)
    );
    f.close().await;
}

#[tokio::test]
async fn unable_then_a_failed_turn_alerts_once() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    report(&f, &first, false, "I need the staging password.").await;
    exits(
        &f,
        first.run_id,
        ports::RunExit::Failed {
            reason: "it crashed".into(),
        },
        None,
    )
    .await;
    assert_eq!(goal(&f, id).state, GoalState::Unable);
    assert_eq!(
        open_alerts(&f, id),
        [AttentionKind::Failure],
        "{:?}",
        alerts(&f, id)
    );
    f.close().await;
}

#[tokio::test]
async fn a_message_queued_after_this_turn_runs_as_a_goal_turn() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let queued = CommandEnvelope::new(Command::SendMessage {
        task_id: id,
        text: "Also keep the README up to date".into(),
        bundle: None,
        delivery: MessageDelivery::NextTurn,
        harness: None,
        model: None,
        effort: None,
    });
    let receipt = f.hub.submit(&Caller::local_owner(), queued).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let next = next_turn(&f, id, first.run_id).await;
    assert!(
        next.prompt.text.contains("Also keep the README up to date"),
        "{}",
        next.prompt.text
    );
    // A turn of the goal, told so, and followed by a check in its turn.
    assert!(!turn(&f, next.run_id).check);
    assert!(
        next.prompt
            .text
            .contains("this chat still works toward its goal"),
        "{}",
        next.prompt.text
    );
    assert!(check(&f, id).is_none(), "the queued turn goes on instead");
    works(&f, next.run_id).await;
    exits(&f, next.run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, next.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

#[tokio::test]
async fn a_goal_check_the_agent_cannot_take_puts_the_goal_on_hold_saying_why() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // The person is asked for access, so the check waits for them.
    let asked = f
        .hub
        .write(|tx| {
            let t: Task = tx.read().require("task", id)?;
            let item = crate::runs::end_attention(
                &t,
                first.run_id,
                AttentionKind::Approval,
                None,
                f.clock.now(),
            );
            tx.put("attention", item.attention_id, &item)?;
            Ok(item)
        })
        .unwrap();
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    assert!(check(&f, id).is_some());
    // Meanwhile the agent stopped taking this chat's mode: Ask.
    f.harness.modes.lock().unwrap().clear();
    let f = goal_hub(Some(f)).await;
    f.hub
        .write(|tx| {
            let mut item: AttentionItem = tx.read().require("attention", asked.attention_id)?;
            item.resolved_at = Some(f.clock.now());
            tx.put("attention", item.attention_id, &item)
        })
        .unwrap();
    f.hub.wake_guard();
    until("the goal went on hold", || {
        goal(&f, id).state == GoalState::Unable
    })
    .await;
    assert!(check(&f, id).is_none());
    let note = goal(&f, id).note.unwrap();
    assert!(
        note.starts_with("Ophio couldn't ask the agent whether the goal is done:"),
        "{note}"
    );
    let open: Vec<AttentionItem> = alerts(&f, id)
        .into_iter()
        .filter(|a| a.resolved_at.is_none() && !a.quiet)
        .collect();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].kind, AttentionKind::WaitingForYou);
    assert_eq!(open[0].body.as_deref(), Some(note.as_str()));
    stays_on(&f, id, first.run_id).await;
    f.close().await;
}

#[tokio::test]
async fn a_goal_resting_on_a_helper_answer_that_cannot_reach_it_goes_on_hold() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    // The agent asked another agent: Ophio waits for its answer, with a
    // backup reminder a day out, as asking does.
    let now = f.clock.now();
    let later = Timestamp(now.0 + 24 * 60 * 60 * 1000);
    let backup = Followup::wake(id, "No answer yet.".into(), later, now);
    f.hub
        .write(|tx| {
            backup.put(tx)?;
            let mut task: Task = tx.read().require("task", id)?;
            task.wake = Some(protocol::model::TaskWake {
                at: later,
                reason: "The helper's answer".into(),
                person_reason: None,
                answer: true,
            });
            tx.put("task", id, &task)
        })
        .unwrap();
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    // The answer carries the goal on, so no check is asked meanwhile.
    assert!(check(&f, id).is_none());
    assert_eq!(goal(&f, id).state, GoalState::Working);
    // Meanwhile the agent stopped taking this chat's mode, so the answer
    // can't start its turn.
    f.harness.modes.lock().unwrap().clear();
    let f = goal_hub(Some(f)).await;
    let reply = Followup::reply(
        id,
        TaskId::new(),
        "The helper's answer".into(),
        f.clock.now(),
    );
    f.hub.write(|tx| reply.put(tx)).unwrap();
    f.hub.wake_guard();
    // Dropping the answer ended the wait for it: the goal waits on the
    // person, rather than staying working with nothing to carry it on.
    until("the goal went on hold", || {
        goal(&f, id).state == GoalState::Unable
    })
    .await;
    assert!(task(&f, id).wake.is_none());
    assert_eq!(open_alerts(&f, id), [AttentionKind::WaitingForYou]);
    stays_on(&f, id, first.run_id).await;
    f.close().await;
}

/// A goal fixture whose sandboxes the test can make need a restart.
async fn restarting_fixture() -> (Fixture, ProjectId, Arc<Backend>) {
    let backend = Arc::new(Backend::default());
    let f = Fixture::with(|b| b.sandboxes(backend.clone())).await;
    let project = f.project().await;
    takes_ask(&f);
    f.harness
        .controls
        .confirm_terminate
        .store(true, Ordering::SeqCst);
    (f, project, backend)
}

#[tokio::test]
async fn new_access_that_restarts_a_goal_turn_carries_the_goal_on() {
    let (f, project, backend) = restarting_fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    backend.needs_restart();
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::SetConversationAccess {
                task_id: id,
                access: ConversationAccess {
                    read: vec![project],
                    internet: true,
                    ..Default::default()
                },
            }),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    tokio::time::timeout(
        Duration::from_secs(5),
        f.harness.controls.terminate_entered.acquire(),
    )
    .await
    .unwrap()
    .unwrap()
    .forget();
    emit(
        &f,
        first.run_id,
        ports::HarnessEvent::Exited {
            exit: ports::RunExit::Interrupted,
            outcome: None,
        },
    )
    .await;
    let next = next_turn(&f, id, first.run_id).await;
    assert_eq!(next.resume_session.as_deref(), Some("goal-session"));
    until("the old turn's end was acted on", || {
        turn(&f, first.run_id).settled
    })
    .await;
    // Nothing tells the person Ophio stopped the goal: it goes on.
    assert_eq!(goal(&f, id).state, GoalState::Working);
    assert_eq!(open_alerts(&f, id), [], "{:?}", alerts(&f, id));
    assert!(!turn(&f, next.run_id).restarting);
    // The fresh turn is the goal's, and is followed by a check.
    works(&f, next.run_id).await;
    exits(&f, next.run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, next.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

#[tokio::test]
async fn turning_a_goal_chat_into_a_task_ends_the_goal_visibly() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::SwitchToWork {
                task_id: id,
                approval_id: None,
                text: None,
            }),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    let ended = goal(&f, id);
    assert_eq!(ended.state, GoalState::Stopped);
    assert_eq!(
        ended.note.as_deref(),
        Some("The chat became a task, so the goal ended.")
    );
    assert!(
        notes(&f, id)
            .await
            .iter()
            .any(|n| n.starts_with("The chat became a task, so its goal ended."))
    );
    assert!(!task(&f, id).conversation);
    assert!(check(&f, id).is_none());
    f.close().await;
}

/// The write that stops a goal turn for new access fails after its own
/// steps, before it commits. Nothing it would have started may write while
/// it still holds the database: that would hang every later write.
#[test]
fn a_restart_whose_write_fails_late_leaves_the_companion_writing() {
    // On its own thread, watched from this one: a hung database hangs every
    // thread of the runtime, its timers included.
    let (sent, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (f, project, backend) = restarting_fixture().await;
            let (id, first) = start(&f, project).await;
            let run_id = first.run_id;
            works(&f, run_id).await;
            backend.needs_restart();
            *f.hub.inner.fail_write_if.lock().unwrap() = Some(Box::new(move |r| {
                r.get::<Turn>(TURN, run_id)
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.restarting)
            }));
            let receipt = f
                .hub
                .submit(
                    &Caller::local_owner(),
                    CommandEnvelope::new(Command::SetConversationAccess {
                        task_id: id,
                        access: ConversationAccess {
                            read: vec![project],
                            internet: true,
                            ..Default::default()
                        },
                    }),
                )
                .await;
            assert_eq!(receipt.error, None, "{receipt:?}");
            until("the stopping write failed", || {
                f.hub.inner.fail_write_if.lock().unwrap().is_none()
            })
            .await;
            // The companion still writes, and the turn was never marked.
            f.hub.write(|_| Ok(())).unwrap();
            assert!(!turn(&f, run_id).restarting);
            // The turn goes on, and its end is a goal turn's as ever.
            exits(&f, run_id, ports::RunExit::Completed, None).await;
            let checked = next_turn(&f, id, run_id).await;
            // It first hears of its new access, then the check.
            assert!(
                checked
                    .prompt
                    .text
                    .contains("changed this conversation's access")
            );
            assert!(checked.prompt.text.contains("\n\nOphio goal check:"));
            f.close().await;
        });
        // A failed assertion above ends the thread without sending.
        let _ = sent.send(());
    });
    match outcome.recv_timeout(Duration::from_secs(60)) {
        Ok(()) => {}
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("the companion hung after a failed write")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("the test body failed"),
    }
}

/// A goal turn whose events were lost waits for the person to check what
/// happened. Their word on how it ended moves the goal on.
async fn lost_then_settled(resolution: Reconciliation) -> (Fixture, TaskId, RunId) {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    f.harness.end_events(first.run_id);
    until("the turn needed a check", || {
        task(&f, id).state == TaskState::ReconciliationRequired
    })
    .await;
    assert_eq!(
        open_alerts(&f, id),
        [AttentionKind::ReconciliationRequired],
        "{:?}",
        alerts(&f, id)
    );
    let mut settle = CommandEnvelope::new(Command::ReconcileTask {
        task_id: id,
        resolution,
    });
    settle.expected_revision = Some(task(&f, id).revision);
    let receipt = f.hub.submit(&Caller::local_owner(), settle).await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    (f, id, first.run_id)
}

#[tokio::test]
async fn a_goal_turn_the_person_says_finished_is_followed_by_a_check() {
    let (f, id, run_id) = lost_then_settled(Reconciliation::MarkCompleted).await;
    let checked = next_turn(&f, id, run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    assert_eq!(goal(&f, id).state, GoalState::Checking);
    assert_eq!(open_alerts(&f, id), [], "{:?}", alerts(&f, id));
    f.close().await;
}

#[tokio::test]
async fn a_goal_turn_the_person_says_failed_puts_the_goal_on_hold() {
    let (f, id, run_id) = lost_then_settled(Reconciliation::MarkFailed).await;
    until("the goal went on hold", || {
        goal(&f, id).state == GoalState::Unable
    })
    .await;
    assert!(goal(&f, id).note.unwrap().contains("didn't finish"));
    assert_eq!(
        open_alerts(&f, id),
        [AttentionKind::WaitingForYou],
        "{:?}",
        alerts(&f, id)
    );
    stays_on(&f, id, run_id).await;
    f.close().await;
}

fn pending_wake(f: &Fixture, id: TaskId) -> Option<Followup> {
    f.hub
        .read(|r| r.get(FOLLOWUP, crate::followups::wake_key(id)))
        .unwrap()
}

async fn ask_to_wake(f: &Fixture, spec: &ports::RunSpec, id: TaskId, reason: &str) -> Followup {
    f.hub
        .person_request(
            spec.run_id,
            &task(f, id),
            PersonCall::Wake {
                minutes: 5,
                reason: reason.into(),
                person_reason: None,
            },
        )
        .await
        .unwrap();
    pending_wake(f, id).expect("stored wake")
}

async fn admit_wake(f: &Fixture, wake: &Followup) -> protocol::command::CommandReceipt {
    let task = task(f, wake.task_id);
    let mut envelope = edit(
        Command::ResumeTask {
            observed_reply: None,
            harness: None,
            task_id: task.task_id,
            text: Some(wake.text.clone()),
            bundle: None,
            mode: None,
            carried_plan: None,
            read_only: false,
            model: None,
            effort: None,
        },
        task.revision,
    );
    envelope.command_id = wake.command_id;
    f.hub
        .admit_with_followup(
            &crate::github_watch::as_creator(&task),
            envelope,
            f.clock.now(),
            None,
            Some(wake),
        )
        .await
}

#[tokio::test]
async fn a_goal_whose_wake_is_refused_after_restart_goes_on_hold_with_an_alert() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    ask_to_wake(&f, &first, id, "See if the build finished").await;
    ended_with_the_old_boot(&f, first.run_id);
    f.harness.modes.lock().unwrap().clear();
    let f = goal_hub(Some(f)).await;
    assert!(run(&f, first.run_id).nothing_running);
    assert!(
        pending_wake(&f, id).is_some(),
        "kept through restart until due"
    );
    f.clock.advance(Duration::from_secs(301));
    f.hub.pass_on_followups().await.unwrap();

    let held = goal(&f, id);
    assert_eq!(held.state, GoalState::Unable);
    let note = held.note.unwrap();
    assert!(note.starts_with("Ophio couldn't wake the agent to carry on with the goal:"));
    assert!(note.contains("this task mode"), "{note}");
    assert_eq!(open_alerts(&f, id), [AttentionKind::WaitingForYou]);
    assert!(notes(&f, id).await.iter().any(|line| line.contains(&note)));
    assert!(pending_wake(&f, id).is_none());
    assert!(task(&f, id).wake.is_none());
    assert!(check(&f, id).is_none());
    stays_on(&f, id, first.run_id).await;
    f.close().await;
}

async fn goal_cancels_wake_when_settled(done: bool) {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let mut wake = ask_to_wake(&f, &first, id, "See if the file arrived").await;
    let reason = if done {
        "The file already arrived."
    } else {
        "I need the person to select the right file."
    };
    let said = report(&f, &first, done, reason).await;
    assert!(matches!(said, BridgeResponse::PersonResult { .. }));
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let state = if done {
        GoalState::Done
    } else {
        GoalState::Unable
    };
    assert_eq!(goal(&f, id).state, state);
    assert!(task(&f, id).wake.is_none());
    assert!(pending_wake(&f, id).is_none());
    assert!(check(&f, id).is_none());

    let receipt = admit_wake(&f, &wake).await;
    assert_eq!(receipt.error.unwrap().code, ErrorCode::Expired);

    // Simulate a stale reminder left on disk by an older version. It is
    // still rejected at admission even though the delivery itself exists.
    wake.wake_from_goal = None;
    wake.command_id = CommandId::new();
    f.hub.write(|tx| wake.put(tx)).unwrap();
    let receipt = admit_wake(&f, &wake).await;
    let error = receipt.error.unwrap();
    assert_eq!(error.code, ErrorCode::Expired);
    assert!(
        error.message.contains("The goal is no longer working"),
        "{error:?}"
    );
    f.clock.advance(Duration::from_secs(301));
    stays_on(&f, id, first.run_id).await;
    assert!(pending_wake(&f, id).is_none());

    // Automatic work stopped, but the person's next message is welcome.
    let later = says(&f, id, "I selected the other file. Please look now.").await;
    assert!(later.prompt.text.contains("Please look now."));
    assert_eq!(
        goal(&f, id).state,
        if done {
            GoalState::Done
        } else {
            GoalState::Working
        }
    );
    f.close().await;
}

#[tokio::test]
async fn completing_a_goal_cancels_its_wake_and_refuses_a_stale_delivery() {
    goal_cancels_wake_when_settled(true).await;
}

#[tokio::test]
async fn putting_a_goal_on_hold_cancels_its_wake_and_refuses_a_stale_delivery() {
    goal_cancels_wake_when_settled(false).await;
}

#[tokio::test]
async fn an_ordinary_wake_requested_after_the_goal_ended_survives_restart() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    report(&f, &first, true, "All tests passed.").await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    let later = says(&f, id, "Please check if the build finishes.").await;
    super::watch_tests::working(&f, later.run_id).await;
    let mut wake = ask_to_wake(&f, &later, id, "See if the build finished").await;
    assert_eq!(wake.wake_from_goal, Some(false));
    // A reminder saved before the update is also distinct from the goal's.
    wake.wake_from_goal = None;
    f.hub.write(|tx| wake.put(tx)).unwrap();
    exits(&f, later.run_id, ports::RunExit::Completed, None).await;
    let f = goal_hub(Some(f)).await;
    assert!(pending_wake(&f, id).is_some());
    f.clock.advance(Duration::from_secs(301));
    f.hub.pass_on_followups().await.unwrap();
    let woken = next_turn(&f, id, later.run_id).await;
    assert!(woken.prompt.text.contains("See if the build finished"));
    assert_eq!(goal(&f, id).state, GoalState::Done);
    f.close().await;
}

#[tokio::test]
async fn a_wake_waits_for_the_ending_goal_turn_to_apply_its_report() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let wake = ask_to_wake(&f, &first, id, "See if the file arrived").await;
    report(&f, &first, true, "The file arrived.").await;
    // Reproduce the interval after the run is recorded as terminal but
    // before its goal report is applied by the run's teardown.
    f.hub
        .write(|tx| {
            let mut run: Run = tx.read().require("run", first.run_id)?;
            run.state = RunState::Completed;
            run.ended_at = Some(f.clock.now());
            tx.put("run", first.run_id, &run)?;
            tx.put("run_process_ended", first.run_id, &true)?;
            let mut task: Task = tx.read().require("task", id)?;
            task.state = TaskState::Completed;
            tx.put("task", id, &task)
        })
        .unwrap();
    assert!(!turn(&f, first.run_id).settled);
    let receipt = admit_wake(&f, &wake).await;
    let error = receipt.error.unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "The wake is waiting for its next safe turn");
    assert_eq!(task(&f, id).current_run, Some(first.run_id));
    assert!(pending_wake(&f, id).is_some());

    f.hub.goal_turn_ended(first.run_id).unwrap();
    assert_eq!(goal(&f, id).state, GoalState::Done);
    assert!(pending_wake(&f, id).is_none());
    f.close().await;
}

#[tokio::test]
async fn a_goal_turn_started_by_a_wake_does_not_wait_for_that_same_wake() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let wake = ask_to_wake(&f, &first, id, "See if the file arrived").await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    assert!(check(&f, id).is_none());

    // Leave the wake in storage after admission, as if its delivery worker
    // was interrupted or the new turn finished before the worker cleaned up.
    let receipt = admit_wake(&f, &wake).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let woken = next_turn(&f, id, first.run_id).await;
    works(&f, woken.run_id).await;
    exits(&f, woken.run_id, ports::RunExit::Completed, None).await;
    assert!(pending_wake(&f, id).is_some());
    assert!(check(&f, id).is_some());
    f.clock.advance(Duration::from_secs(301));
    // The earlier-due check waits on the first pass while the admitted wake
    // is still in the list. Once that copy is gone, the check can go.
    f.hub.pass_on_followups().await.unwrap();
    f.hub.pass_on_followups().await.unwrap();
    let checked = next_turn(&f, id, woken.run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}

fn judge(name: &str, score: Option<&str>, satisfied: bool, feedback: &str) -> JudgeVerdict {
    JudgeVerdict {
        name: name.into(),
        score: score.map(Into::into),
        satisfied,
        feedback: feedback.into(),
        scores: vec![],
    }
}

/// The agent passes on what its judges said.
async fn judged(
    f: &Fixture,
    turn: &BridgeBinding,
    round: Option<u32>,
    judges: Vec<JudgeVerdict>,
) -> BridgeResponse {
    let action = PersonCall::GoalJudged { round, judges };
    f.hub.handle(turn, BridgeRequest::Person { action }).await
}

async fn says_done(f: &Fixture, turn: &BridgeBinding) {
    let action = PersonCall::Goal {
        done: true,
        note: "The judges are satisfied.".into(),
    };
    let answer = f.hub.handle(turn, BridgeRequest::Person { action }).await;
    assert!(
        matches!(answer, BridgeResponse::PersonResult { .. }),
        "{answer:?}"
    );
}

fn noted(answer: &BridgeResponse) {
    let BridgeResponse::PersonResult { text } = answer else {
        panic!("{answer:?}")
    };
    assert!(text.contains("doesn't end the goal"), "{text}");
}

fn refused(answer: &BridgeResponse, why: &str) {
    let (BridgeResponse::Error { message: said } | BridgeResponse::Refused { reason: said }) =
        answer
    else {
        panic!("{answer:?}")
    };
    assert!(said.contains(why), "{said}");
}

#[tokio::test]
async fn a_goal_keeps_its_latest_round_of_judging_and_carries_on() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let turn = bound(&f, &first).await;
    assert_eq!(goal(&f, id).judged, None);

    // Judges answer minutes apart: the same round gathers them, and one
    // that answers again has only its latest word.
    let mut look = judge("Look", Some("7 of 10"), false, "The menu hides the score.");
    look.scores = vec![JudgeScore {
        name: "Colour".into(),
        score: "6".into(),
    }];
    noted(&judged(&f, &turn, Some(1), vec![look.clone()]).await);
    let sound = judge("Sound", None, false, "The whistle clips.");
    noted(&judged(&f, &turn, Some(1), vec![sound]).await);
    let sound = judge("Sound", Some("8.5"), true, "The whistle is clean now.");
    noted(&judged(&f, &turn, Some(1), vec![sound.clone()]).await);
    let now = goal(&f, id);
    let round = now.judged.clone().unwrap();
    assert_eq!(round.round, Some(1));
    assert_eq!(round.judges, [look.clone(), sound.clone()]);
    assert_eq!(now.state, GoalState::Working);
    assert_eq!(now.ended_at, None);

    // A report isn't the agent's word that the goal is done: the turn after
    // it is asked, and still has the round.
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    f.hub.pass_on_followups().await.unwrap();
    let second = next_turn(&f, id, first.run_id).await;
    assert_eq!(goal(&f, id).state, GoalState::Checking);
    assert_eq!(goal(&f, id).judged, Some(round));

    // The next round replaces it, the same judge's old word with it.
    works(&f, second.run_id).await;
    let turn = bound(&f, &second).await;
    let happy = judge("Look", Some("9 of 10"), true, "Clear at a glance.");
    noted(&judged(&f, &turn, Some(2), vec![happy.clone()]).await);
    let round = goal(&f, id).judged.unwrap();
    assert_eq!(
        (round.round, &round.judges[..]),
        (Some(2), &[happy.clone()][..])
    );

    // Rounds nobody numbered can't be told apart, so each stands alone.
    noted(&judged(&f, &turn, None, vec![happy.clone()]).await);
    noted(&judged(&f, &turn, None, vec![sound.clone()]).await);
    let round = goal(&f, id).judged.unwrap();
    assert_eq!(
        (round.round, &round.judges[..]),
        (None, &[sound.clone()][..])
    );

    // Done keeps the last round, and says when it was done.
    says_done(&f, &turn).await;
    exits(&f, second.run_id, ports::RunExit::Completed, None).await;
    let done = goal(&f, id);
    assert_eq!(done.state, GoalState::Done);
    assert_eq!(done.judged.unwrap().judges, [sound]);
    assert!(done.ended_at.is_some_and(|at| at >= done.started_at));
    f.close().await;
}

#[tokio::test]
async fn a_late_verdict_from_an_earlier_round_leaves_the_newer_one_shown() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let turn = bound(&f, &first).await;
    let look = judge("Look", Some("9 of 10"), true, "Clear at a glance.");
    noted(&judged(&f, &turn, Some(2), vec![look.clone()]).await);
    let shown = goal(&f, id).judged;
    let late = judge("Sound", Some("4 of 10"), false, "The whistle clips.");
    let answer = judged(&f, &turn, Some(1), vec![late.clone()]).await;
    let BridgeResponse::PersonResult { text } = &answer else {
        panic!("{answer:?}")
    };
    assert!(text.starts_with("Not shown"), "{text}");
    assert!(text.contains("numbered above 2"), "{text}");
    assert_eq!(goal(&f, id).judged, shown);
    // Told which rounds count as newer, it can put a miscounted one right.
    noted(&judged(&f, &turn, Some(3), vec![late.clone()]).await);
    assert_eq!(goal(&f, id).judged.unwrap().judges, [late]);
    f.close().await;
}

#[tokio::test]
async fn judges_of_the_same_name_in_one_report_are_all_kept() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let turn = bound(&f, &first).await;
    let judges = |a: &str, b: &str| {
        vec![
            judge("Astra", Some(a), false, "On the look."),
            judge("Astra", Some(b), false, "On the sound."),
        ]
    };
    for round in [None, Some(1)] {
        noted(&judged(&f, &turn, round, judges("5", "6")).await);
        assert_eq!(goal(&f, id).judged.unwrap().judges, judges("5", "6"));
    }
    // Heard again in the same round, each takes its own earlier place.
    noted(&judged(&f, &turn, Some(1), judges("7", "8")).await);
    assert_eq!(goal(&f, id).judged.unwrap().judges, judges("7", "8"));
    f.close().await;
}

#[tokio::test]
async fn only_a_goal_under_way_takes_a_round_of_judging() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let turn = bound(&f, &first).await;
    refused(
        &judged(&f, &turn, Some(1), vec![]).await,
        "Give each judge's verdict",
    );
    let many = |from: usize, count: usize| -> Vec<JudgeVerdict> {
        (from..from + count)
            .map(|n| judge(&format!("Judge {n}"), None, true, "Fine."))
            .collect()
    };
    noted(&judged(&f, &turn, Some(1), many(0, MAX_GOAL_JUDGES)).await);
    // One more in the same round is one too many, and changes nothing.
    refused(
        &judged(&f, &turn, Some(1), many(MAX_GOAL_JUDGES, 1)).await,
        "at most 8 judges",
    );
    let kept = goal(&f, id).judged.unwrap();
    assert_eq!(kept.judges.len(), MAX_GOAL_JUDGES);

    // Once the goal has ended there is nothing left to judge.
    says_done(&f, &turn).await;
    exits(&f, first.run_id, ports::RunExit::Completed, None).await;
    assert_eq!(goal(&f, id).state, GoalState::Done);
    let late = f.hub.goal_judged(first.run_id, Some(2), many(0, 1));
    assert_eq!(late.unwrap_err().code, ErrorCode::Expired);
    assert_eq!(goal(&f, id).judged, Some(kept));
    // Nor is the ordinary chat that follows it a goal.
    let next = says(&f, id, "Thanks. What did you change?").await;
    let turn = bound(&f, &next).await;
    let answer = judged(&f, &turn, Some(2), many(0, 1)).await;
    assert!(
        matches!(
            answer,
            BridgeResponse::Error { .. } | BridgeResponse::Refused { .. }
        ),
        "{answer:?}"
    );
    f.close().await;
}

#[tokio::test]
async fn what_judges_said_hides_the_runs_codes() {
    use ports::accounts::MASK;
    let f = Fixture::with(|b| {
        b.sandboxes(Arc::new(Backend::default()))
            .accounts(Arc::new(super::accounts_tests::FakeAccounts::default()))
    })
    .await;
    let project = f.project().await;
    takes_ask(&f);
    let (id, first) = start(&f, project).await;
    works(&f, first.run_id).await;
    let turn = bound(&f, &first).await;
    assert!(f.hub.add_run_code(first.run_id, "482913"));
    let mut leaky = judge(
        "Judge 482913",
        Some("482913"),
        false,
        "It shows the code 482913.",
    );
    leaky.scores = vec![JudgeScore {
        name: "Code 482913".into(),
        score: "482913".into(),
    }];
    noted(&judged(&f, &turn, Some(1), vec![leaky]).await);
    let round = goal(&f, id).judged.unwrap();
    assert!(!format!("{round:?}").contains("482913"), "{round:?}");
    assert_eq!(
        round.judges[0].feedback,
        format!("It shows the code {MASK}.")
    );
    f.close().await;
}

/// The person writes while helpers of a goal's turn still run: the same
/// agent takes the words into account, and the goal is checked on only after
/// that.
#[tokio::test]
async fn a_message_to_a_running_goal_joins_it_and_the_check_comes_after() {
    let (f, project) = fixture().await;
    let (id, first) = start(&f, project).await;
    let run_id = first.run_id;
    works(&f, run_id).await;
    f.harness
        .controls
        .resumable
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for event in [
        ports::HarnessEvent::TurnStarted,
        ports::HarnessEvent::Child {
            lifetime: Some(ChildLifetime::InProcess),
            native_ref: "tests".into(),
            label: "Run the tests".into(),
            state: ChildState::Active,
        },
        ports::HarnessEvent::ParentEnded {
            exit: ports::RunExit::Completed,
        },
    ] {
        emit(&f, run_id, event).await;
    }
    until("the parent's turn ended", || {
        run(&f, run_id).state.is_terminal()
    })
    .await;
    let message = CommandEnvelope::new(Command::SendMessage {
        task_id: id,
        text: "Leave the tests alone.".into(),
        bundle: None,
        delivery: MessageDelivery::NextTurn,
        harness: None,
        model: None,
        effort: None,
    });
    let message_ref = ports::MessageRef(message.command_id);
    let receipt = f.hub.submit(&Caller::local_owner(), message).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let texts = || f.harness.controls.texts.lock().unwrap().clone();
    until("the agent was given it", || !texts().is_empty()).await;
    let said = texts().remove(0);
    assert!(said.starts_with("Ophio: this chat still works toward its goal"));
    assert!(said.contains(GOAL) && said.ends_with("Leave the tests alone."));
    emit(&f, run_id, ports::HarnessEvent::TurnResumed { message_ref }).await;
    until("it works again", || {
        run(&f, run_id).state == RunState::Working
    })
    .await;
    assert!(goal(&f, id).active());
    stays_on(&f, id, run_id).await;
    exits(&f, run_id, ports::RunExit::Completed, None).await;
    let checked = next_turn(&f, id, run_id).await;
    assert!(checked.prompt.text.starts_with("Ophio goal check:"));
    f.close().await;
}
