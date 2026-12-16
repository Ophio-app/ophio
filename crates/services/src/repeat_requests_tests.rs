// SPDX-License-Identifier: Apache-2.0
//! Ophio noticing that the person keeps asking for the same kind of thing
//! (docs/suggested-work.md, "Things you ask for regularly"): three of the
//! same weekday make a rhythm and two don't; only the person's own words
//! count; a schedule that does it already, an earlier offer and the off
//! switch each keep it quiet.
use super::conversation_access::{Backend, allow_ask, create, dispatched};
use super::proposals_tests::{reported, suggest};
use super::schedules_tests::{detail, draft, save};
use super::*;
use crate::repeat_requests::{Rhythm, rhythm, same_kind, terms};
use crate::schedule_timing::Zone;
use chrono::NaiveDate;
use ports::Clock;
use ports::bridge::WorkCall;
use protocol::access::ConversationAccess;
use protocol::schedules::*;
use std::collections::BTreeSet;

const HOUR: i64 = 60 * 60 * 1000;
const DAY: i64 = 24 * HOUR;

const ASK: &str =
    "Can you check whether any of our dependencies have updates, and tell me which ones matter?";
const ASKED_BEFORE: &[&str] = &[
    "Check our dependencies for updates and tell me which matter",
    "Any dependency updates this week? Which ones matter?",
];

/// A fixture whose clock reads Monday 20 November 2023, 09:00 in London,
/// with chats that may run, and a finished first task to copy.
async fn monday() -> (Fixture, ProjectId, Task) {
    let f = Fixture::with(|b| b.sandboxes(Arc::new(Backend::default()))).await;
    let project = f.project().await;
    allow_ask(&f);
    f.hub
        .set_schedule_zone(Zone::Named(chrono_tz::Europe::London));
    // The fake clock starts on Tuesday 14 November 2023, 22:13:20 UTC.
    let start = f.clock.now().0;
    let target = 1_700_470_800_000; // 2023-11-20T09:00:00Z
    f.clock
        .advance(Duration::from_millis((target - start) as u64));
    let (id, run, _) = chat_with(&f, project, "hello").await;
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let task: Task = f.hub.read(|r| r.require("task", id)).unwrap();
    (f, project, task)
}

/// An earlier request `days` days and `hours` hours ago, in the person's
/// words when `person`, else in an agent's.
fn earlier(f: &Fixture, like: &Task, days: i64, words: &str, chat: bool, person: bool) -> TaskId {
    let at = Timestamp(f.clock.now().0 - days * DAY);
    let task = Task {
        task_id: TaskId::new(),
        title: words.chars().take(40).collect(),
        created_at: at,
        updated_at: at,
        current_run: None,
        state: TaskState::Completed,
        conversation: chat,
        instructions_from_person: person,
        ..like.clone()
    };
    f.hub
        .write(|tx| {
            tx.put("task", task.task_id, &task)?;
            tx.put(
                "prompt",
                task.task_id,
                &(words.to_owned(), Option::<serde_json::Value>::None),
            )
        })
        .unwrap();
    task.task_id
}

/// The person starts a chat with `words`; what its agent was told.
async fn chat_with(f: &Fixture, project: ProjectId, words: &str) -> (TaskId, RunId, String) {
    let mut command = create(
        project,
        ConversationAccess {
            read: vec![project],
            internet: false,
            ..Default::default()
        },
    );
    if let Command::CreateTask { prompt, .. } = &mut command.body {
        *prompt = words.into();
    }
    let receipt = f.hub.submit(&Caller::local_owner(), command).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    let spec = dispatched(f, task_id).await;
    (task_id, spec.run_id, spec.prompt.text)
}

fn noticed(told: &str) -> bool {
    told.contains("Øphio noticed")
}

/// The person asks for a task with `words` (not a chat).
async fn task_with(f: &Fixture, project: ProjectId, words: &str) -> Task {
    let command = CommandEnvelope::new(Command::CreateTask {
        goal: false,
        origin: None,
        from_chat: None,
        github: None,
        agent_chosen: None,
        mode: Some(TaskMode::Ask),
        project_id: project,
        kind: TaskKind::Coding,
        title: None,
        prompt: words.into(),
        bundle: None,
        harness: HarnessKind::ClaudeCode,
        model: None,
        effort: None,
        launch_policy: None,
        branch: None,
        mission: None,
        target_id: None,
        // Waiting in Next up, so it needs no free writer.
        placement: TaskPlacement::Queue {
            position: None,
            authorization: QueueAuthorization::AskBeforeStart,
        },
        start: None,
        place: None,
        browser: None,
        conversation: None,
        continue_outside: None,
        access: None,
        review: None,
    });
    let receipt = f.hub.submit(&Caller::local_owner(), command).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = receipt.result else {
        panic!("{receipt:?}")
    };
    f.hub.read(|r| r.require("task", task_id)).unwrap()
}

async fn offers(f: &Fixture, on: bool) {
    let revision = f.hub.agent_preferences_view().unwrap().revision;
    let mut command = CommandEnvelope::new(Command::SetRepeatOffers { on });
    command.expected_revision = Some(revision);
    let receipt = f.hub.submit(&Caller::local_owner(), command).await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    assert_eq!(f.hub.agent_preferences_view().unwrap().repeat_offers, on);
}

#[test]
fn the_same_kind_of_request_shares_most_of_its_key_words() {
    let now = terms(ASK);
    assert_eq!(
        now,
        ["check", "dependency", "matter", "updat"]
            .into_iter()
            .map(String::from)
            .collect::<BTreeSet<_>>(),
        "small words, politeness and time words are left out"
    );
    for before in ASKED_BEFORE {
        assert!(same_kind(&terms(before), &now), "{before}");
    }
    // Touching the same subject isn't asking for the same thing.
    for other in [
        "Update the README",
        "Fix the failing dependency check in CI",
        "Write tests for the updater",
        "Can you check this?",
    ] {
        assert!(!same_kind(&terms(other), &now), "{other}");
    }
}

#[test]
fn a_rhythm_is_three_of_the_last_five_like_days() {
    let day = |d| NaiveDate::from_ymd_opt(2023, 11, d).unwrap();
    let set = |days: &[u32]| days.iter().map(|d| day(*d)).collect::<BTreeSet<_>>();
    // Mondays 6, 13 and 20 November.
    assert_eq!(
        rhythm(day(20), &set(&[6, 13, 20])),
        Some(Rhythm::Weekly(chrono::Weekday::Mon))
    );
    // Two Mondays are not a rhythm.
    assert_eq!(rhythm(day(20), &set(&[6, 20])), None);
    // Thursday, Friday and Monday: most weekdays.
    assert_eq!(rhythm(day(20), &set(&[16, 17, 20])), Some(Rhythm::Weekdays));
    // Saturday, Sunday and Monday: every day.
    assert_eq!(rhythm(day(20), &set(&[18, 19, 20])), Some(Rhythm::Daily));
    // Three days scattered over a fortnight are none.
    assert_eq!(rhythm(day(20), &set(&[8, 14, 20])), None);
}

#[tokio::test]
async fn three_mondays_running_tell_the_chat_and_its_card_uses_the_persons_words() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 14, ASKED_BEFORE[0], true, true);
    earlier(&f, &like, 7, ASKED_BEFORE[1], false, true);

    let (chat, run, told) = chat_with(&f, project, ASK).await;
    assert!(noticed(&told), "{told}");
    assert!(
        told.contains("on Monday 6 November and Monday 13 November")
            && told.contains("every Monday")
            && told.contains("\"0 8 * * 1\""),
        "{told}"
    );
    assert!(told.contains(ASK), "{told}");

    // The agent offers it with their words, not its own.
    let refused = suggest(
        &f,
        chat,
        run,
        WorkCall::Propose {
            tasks: vec![],
            in_order: false,
            all_issues: false,
            schedule: Some(serde_json::json!({
                "action":"new","name":"Monday dependency check","their_words":true,
                "instructions":"Something else"
            })),
        },
    )
    .await
    .unwrap_err();
    assert!(refused.message.contains("Leave out"), "{}", refused.message);
    let said = suggest(
        &f,
        chat,
        run,
        WorkCall::Propose {
            tasks: vec![],
            in_order: false,
            all_issues: false,
            schedule: Some(serde_json::json!({
                "action":"new","name":"Monday dependency check","their_words":true
            })),
        },
    )
    .await
    .unwrap();
    assert!(said.contains("their own message"), "{said}");
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let cards = reported(&f, run);
    let Some(ScheduleSuggestion::New {
        prompt,
        instructions_from_person,
        cron,
        ..
    }) = &cards[0].schedule
    else {
        panic!("{cards:?}")
    };
    assert_eq!(prompt.as_deref(), Some(ASK));
    assert!(*instructions_from_person);
    assert_eq!(cron, "0 8 * * 1");

    // Saved from that card, the schedule's instructions are the person's.
    let mut d = draft(project, "0 8 * * 1");
    d.work.prompt = ASK.into();
    d.suggested = Some(SuggestedIn {
        chat,
        run,
        index: 0,
    });
    let id = save(&f, &Caller::local_owner(), d).await.unwrap();
    assert!(detail(&f, id).schedule.instructions_from_person);
}

#[tokio::test]
async fn their_words_need_ophio_to_have_noticed() {
    let (f, project, _) = monday().await;
    let (chat, run, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
    let refused = suggest(
        &f,
        chat,
        run,
        WorkCall::Propose {
            tasks: vec![],
            in_order: false,
            all_issues: false,
            schedule: Some(serde_json::json!({
                "action":"new","name":"Check","their_words":true,"timing":"monday"
            })),
        },
    )
    .await
    .unwrap_err();
    assert!(
        refused.message.contains("Write the instructions instead"),
        "{}",
        refused.message
    );
}

#[tokio::test]
async fn two_mondays_are_not_a_rhythm() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 7, ASKED_BEFORE[0], true, true);
    // Another Monday, but a different kind of request.
    earlier(
        &f,
        &like,
        14,
        "Write the release notes for this week",
        true,
        true,
    );
    let (_, _, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
}

#[tokio::test]
async fn an_agents_words_never_count() {
    let (f, project, like) = monday().await;
    // Tasks an agent or a schedule wrote, on the same two Mondays.
    earlier(&f, &like, 14, ASKED_BEFORE[0], false, false);
    earlier(&f, &like, 7, ASKED_BEFORE[1], false, false);
    let (_, _, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
}

#[tokio::test]
async fn a_schedule_that_does_it_already_keeps_it_quiet() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 14, ASKED_BEFORE[0], true, true);
    earlier(&f, &like, 7, ASKED_BEFORE[1], true, true);
    let mut d = draft(project, "0 7 * * 1");
    d.name = "Dependency updates".into();
    d.work.prompt = "Check the dependencies for updates and say which matter.".into();
    save(&f, &Caller::local_owner(), d).await.unwrap();
    let (_, _, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
}

#[tokio::test]
async fn a_pattern_is_raised_once_then_not_for_a_month() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 14, ASKED_BEFORE[0], true, true);
    earlier(&f, &like, 7, ASKED_BEFORE[1], true, true);
    let (_, first, told) = chat_with(&f, project, ASK).await;
    assert!(noticed(&told), "{told}");
    f.hub.finish_run(first, RunState::Completed, None).unwrap();

    // Asked again the same day: once is enough.
    let (_, again, told) = chat_with(&f, project, ASKED_BEFORE[0]).await;
    assert!(!noticed(&told), "{told}");
    f.hub.finish_run(again, RunState::Completed, None).unwrap();

    // The next Monday, unanswered or turned down, it stays quiet.
    f.clock.advance(Duration::from_millis(7 * DAY as u64));
    let (_, next, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
    f.hub.finish_run(next, RunState::Completed, None).unwrap();

    // A month after it was raised, still asked every Monday, it may be again.
    f.clock.advance(Duration::from_millis(28 * DAY as u64));
    earlier(&f, &like, 7, ASKED_BEFORE[1], true, true);
    earlier(&f, &like, 14, ASKED_BEFORE[0], true, true);
    let (_, _, told) = chat_with(&f, project, ASK).await;
    assert!(noticed(&told), "{told}");
}

#[tokio::test]
async fn the_off_switch_keeps_it_quiet() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 14, ASKED_BEFORE[0], true, true);
    earlier(&f, &like, 7, ASKED_BEFORE[1], true, true);
    offers(&f, false).await;
    let (_, run, told) = chat_with(&f, project, ASK).await;
    assert!(!noticed(&told), "{told}");
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let t = task_with(&f, project, ASK).await;
    assert_eq!(t.repeat_offer, None);

    // Turned back on, it notices (and the Receipt offers, below).
    offers(&f, true).await;
    let (_, _, told) = chat_with(&f, project, ASKED_BEFORE[0]).await;
    assert!(noticed(&told), "{told}");
}

#[tokio::test]
async fn a_task_the_person_keeps_asking_for_offers_to_repeat_on_its_receipt() {
    let (f, project, like) = monday().await;
    earlier(&f, &like, 14, ASKED_BEFORE[0], false, true);
    earlier(&f, &like, 7, ASKED_BEFORE[1], true, true);
    let t = task_with(&f, project, ASK).await;
    let offer = t.repeat_offer.expect("an offer");
    assert_eq!(offer.cron, "0 8 * * 1");
    assert_eq!(offer.rhythm, "on Mondays");
    assert_eq!(offer.asked.len(), 3);
    assert_eq!(offer.asked.last(), Some(&t.created_at));
    assert!(offer.when.contains("Monday"), "{}", offer.when);

    // Raised once: the next one that day doesn't offer again.
    let t = task_with(&f, project, ASK).await;
    assert_eq!(t.repeat_offer, None);
}

#[tokio::test]
async fn a_chats_later_messages_count_too() {
    let (f, project, like) = monday().await;
    // A long chat where the person asked on the last two Mondays.
    let old = earlier(&f, &like, 21, "Let's talk about the roadmap", true, true);
    let run_at = |days: i64, words: &str| {
        let run = RunId::new();
        let at = Timestamp(f.clock.now().0 - days * DAY);
        f.hub
            .write(|tx| {
                let mut r: Run = tx.read().require("run", like.current_run.unwrap())?;
                r.run_id = run;
                r.task_id = old;
                r.admitted_at = at;
                tx.put("run", run, &r)?;
                tx.put(
                    "run_intent",
                    run,
                    &serde_json::json!({
                        "command_id": CommandId::new(),
                        "resume": null,
                        "text": words,
                    }),
                )?;
                crate::proposals::person_turn(tx, run)
            })
            .unwrap();
    };
    run_at(14, ASKED_BEFORE[0]);
    run_at(7, ASKED_BEFORE[1]);
    let (_, _, told) = chat_with(&f, project, ASK).await;
    assert!(noticed(&told), "{told}");
}
