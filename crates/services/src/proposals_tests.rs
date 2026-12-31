// SPDX-License-Identifier: Apache-2.0
use super::*;
use ports::bridge::{BridgeHandler, BridgeRequest, BridgeResponse, ProposalExposure, WorkCall};
use protocol::capability::Availability;
use protocol::work_cards::{AutoStart, TaskOrigin};

fn work(title: &str) -> NewWork {
    NewWork {
        title: title.into(),
        brief: format!("Do {title}"),
        mode: TaskMode::Work,
        issue: None,
        needs: None,
        refused: None,
        after: None,
        all_issues: false,
        schedule: None,
    }
}

pub(super) fn outcome(work: Vec<NewWork>) -> RunOutcome {
    RunOutcome {
        summary: Some("Finished".into()),
        changed_files: vec![],
        checks: vec![],
        still_active: vec![],
        unknowns: vec![],
        usage: None,
        report: Some(RunReport {
            question_options: Vec::new(),
            scheduled: None,
            status: ReportStatus::Done,
            questions: vec![],
            remaining: vec![],
            new_work: work,
        }),
        verification: None,
        struggle: None,
    }
}

pub(super) async fn chat(f: &Fixture, project: ProjectId) -> (TaskId, RunId) {
    let (id, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let task: Task = f.hub.read(|r| r.require("task", id)).unwrap();
    let run = task.current_run.unwrap();
    f.hub
        .write(|tx| {
            let mut task: Task = tx.read().require("task", id)?;
            task.conversation = true;
            tx.put("task", id, &task)
        })
        .unwrap();
    (id, run)
}

fn propose(tasks: Vec<serde_json::Value>, in_order: bool) -> WorkCall {
    WorkCall::Propose {
        tasks,
        in_order,
        all_issues: false,
        schedule: None,
    }
}

pub(super) async fn suggest(
    f: &Fixture,
    chat: TaskId,
    run: RunId,
    call: WorkCall,
) -> Result<String, ProtocolError> {
    let task: Task = f.hub.read(|r| r.require("task", chat)).unwrap();
    f.hub.work_request(run, &task, call).await
}

pub(super) fn reported(f: &Fixture, run: RunId) -> Vec<NewWork> {
    let run: Run = f.hub.read(|r| r.require("run", run)).unwrap();
    run.outcome.unwrap().report.unwrap().new_work
}

pub(super) fn card(
    project: ProjectId,
    origin: TaskOrigin,
    w: &NewWork,
    placement: TaskPlacement,
) -> Command {
    Command::CreateTask {
        goal: false,
        origin: Some(origin),
        from_chat: None,
        project_id: project,
        kind: TaskKind::Coding,
        mode: Some(TaskMode::Work),
        title: Some(w.title.clone()),
        prompt: w.brief.clone(),
        bundle: None,
        harness: HarnessKind::ClaudeCode,
        model: None,
        effort: None,
        launch_policy: None,
        branch: None,
        start: None,
        place: None,
        browser: None,
        github: None,
        mission: None,
        target_id: None,
        placement,
        agent_chosen: Some(true),
        conversation: None,
        continue_outside: None,
        access: None,
        review: None,
    }
}

#[tokio::test]
async fn proposed_work_leads_the_report_and_survives_an_empty_outcome() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![
                serde_json::json!({"title":"First", "brief":"One"}),
                serde_json::json!({"title":"Second", "brief":"Two"}),
            ],
            true,
        ),
    )
    .await
    .unwrap();
    f.hub
        .finish_run(
            run,
            RunState::Completed,
            Some(outcome(vec![work(" second "), work("Third")])),
        )
        .unwrap();
    let cards = reported(&f, run);
    assert_eq!(
        cards.iter().map(|w| w.title.as_str()).collect::<Vec<_>>(),
        ["First", "Second", "Third"]
    );
    assert_eq!(
        cards.iter().map(|w| w.after).collect::<Vec<_>>(),
        [None, Some(0), None]
    );
    assert!(
        f.hub
            .read(|r| r.get::<Vec<NewWork>>("proposed", run))
            .unwrap()
            .is_none()
    );
    let (other, next) = self::chat(&f, project).await;
    suggest(
        &f,
        other,
        next,
        propose(vec![serde_json::json!("Still here")], false),
    )
    .await
    .unwrap();
    f.hub.finish_run(next, RunState::Completed, None).unwrap();
    assert_eq!(reported(&f, next)[0].title, "Still here");
    f.close().await;
}

#[tokio::test]
async fn long_instructions_are_proposed_whole_and_too_long_ones_go_back_to_the_agent() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    let brief = format!("{}Then remove the old one.", "Copy one table. ".repeat(900));
    let one = |brief: &str| {
        propose(
            vec![serde_json::json!({"title":"Move", "brief":brief})],
            false,
        )
    };
    suggest(&f, chat, run, one(&brief)).await.unwrap();
    // Nothing is kept of a call that is refused: the agent writes it again.
    let over = "x".repeat(crate::reported::MAX_BRIEF + 5);
    let said = suggest(&f, chat, run, one(&over)).await.unwrap_err();
    assert_eq!(said.code, ErrorCode::LimitExceeded);
    assert!(
        said.message.contains("20,005") && said.message.contains("20,000"),
        "{}",
        said.message
    );
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let kept = reported(&f, run);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].brief, brief);
    // The task it becomes is given every word.
    let origin = TaskOrigin {
        chat,
        run,
        index: 0,
        after: None,
        auto: false,
        reviewed: false,
    };
    let queue = TaskPlacement::Queue {
        position: None,
        authorization: QueueAuthorization::AskBeforeStart,
    };
    let made = CommandEnvelope::new(card(project, origin, &kept[0], queue));
    let made = f.hub.submit(&Caller::local_owner(), made).await;
    let Some(CommandResult::TaskCreated { task_id, .. }) = made.result else {
        panic!("{made:?}")
    };
    type Prompt = (String, Option<Box<protocol::annotation::AnnotationBundle>>);
    let prompt: Prompt = f.hub.read(|r| r.require("prompt", task_id)).unwrap();
    assert_eq!(prompt.0, brief);
    f.close().await;
}

#[tokio::test]
async fn proposals_refuse_non_chats_invalid_tasks_and_excess_work() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    let mut ordinary: Task = f.hub.read(|r| r.require("task", chat)).unwrap();
    ordinary.conversation = false;
    let error = f
        .hub
        .work_request(
            run,
            &ordinary,
            propose(vec![serde_json::json!("Task")], false),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::PermissionDenied);
    for count in [0, 9] {
        let error = suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("Task"); count], false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }
    let error = suggest(
        &f,
        chat,
        run,
        propose(vec![serde_json::json!({"brief":" "})], false),
    )
    .await
    .unwrap_err();
    assert_eq!(error.message, "Task 1 needs a title and a brief.");
    suggest(
        &f,
        chat,
        run,
        propose(vec![serde_json::json!("Task"); 5], false),
    )
    .await
    .unwrap();
    let error = suggest(
        &f,
        chat,
        run,
        propose(vec![serde_json::json!("More"); 4], false),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = suggest(
        &f,
        chat,
        run,
        WorkCall::Propose {
            tasks: vec![serde_json::json!("Task")],
            in_order: false,
            all_issues: true,
            schedule: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = suggest(
        &f,
        chat,
        run,
        WorkCall::Propose {
            tasks: vec![],
            in_order: false,
            all_issues: true,
            schedule: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    f.close().await;
}

#[tokio::test]
async fn ordered_cards_wait_for_the_previous_task_and_phone_cannot_claim_auto_start() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![serde_json::json!("First"), serde_json::json!("Second")],
            true,
        ),
    )
    .await
    .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let cards = reported(&f, run);
    let origin = |index| TaskOrigin {
        chat,
        run,
        index,
        after: None,
        auto: false,
        reviewed: false,
    };
    let queue = || TaskPlacement::Queue {
        position: None,
        authorization: QueueAuthorization::AskBeforeStart,
    };
    let owner = Caller::local_owner();
    let later = card(project, origin(1), &cards[1], queue());
    let refused = f
        .hub
        .submit(&owner, CommandEnvelope::new(later.clone()))
        .await
        .error
        .unwrap();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("Start that first"), "{refused:?}");
    let phone = f.device().await;
    let auto = TaskOrigin {
        auto: true,
        reviewed: false,
        ..origin(0)
    };
    let refused = f
        .hub
        .submit(
            &phone,
            CommandEnvelope::new(card(project, auto, &cards[0], queue())),
        )
        .await
        .error
        .unwrap();
    assert_eq!(refused.code, ErrorCode::PermissionDenied, "{refused:?}");
    let first = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, origin(0), &cards[0], queue())),
        )
        .await;
    assert_eq!(first.error, None, "{first:?}");
    let refused = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, origin(1), &cards[1], TaskPlacement::StartNow)),
        )
        .await
        .error
        .unwrap();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(refused.message.contains("Put it in Next up"), "{refused:?}");
    let second = f.hub.submit(&owner, CommandEnvelope::new(later)).await;
    assert_eq!(second.error, None, "{second:?}");
    let items: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    let first_id = match first.result.unwrap() {
        CommandResult::TaskCreated { task_id, .. } => task_id,
        other => panic!("{other:?}"),
    };
    let second_id = match second.result.unwrap() {
        CommandResult::TaskCreated { task_id, .. } => task_id,
        other => panic!("{other:?}"),
    };
    let previous = items.items.iter().find(|i| i.task_id == first_id).unwrap();
    let follower = items.items.iter().find(|i| i.task_id == second_id).unwrap();
    assert_eq!(follower.depends_on, vec![previous.item_id]);
    f.close().await;
}

#[tokio::test]
async fn a_person_can_chain_independent_suggestions_but_cannot_replace_a_prerequisite() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    let cards = vec![
        work("First"),
        work("Second"),
        NewWork {
            after: Some(1),
            ..work("Third")
        },
    ];
    f.hub
        .finish_run(run, RunState::Completed, Some(outcome(cards.clone())))
        .unwrap();
    let owner = Caller::local_owner();
    let queue = TaskPlacement::Queue {
        position: None,
        authorization: QueueAuthorization::AskBeforeStart,
    };
    let send = |index: u32, after, placement| {
        let origin = TaskOrigin {
            chat,
            run,
            index,
            after,
            auto: false,
            reviewed: false,
        };
        f.hub.submit(
            &owner,
            CommandEnvelope::new(card(project, origin, &cards[index as usize], placement)),
        )
    };
    assert_eq!(
        send(1, Some(0), queue).await.error.unwrap().code,
        ErrorCode::Conflict
    );
    for (index, after, placement) in [
        (0, 1, queue),
        (1, 1, queue),
        (1, 0, TaskPlacement::StartNow),
        (
            1,
            0,
            TaskPlacement::Queue {
                position: Some(0),
                authorization: QueueAuthorization::AskBeforeStart,
            },
        ),
        (2, 0, queue),
    ] {
        assert_eq!(
            send(index, Some(after), placement)
                .await
                .error
                .unwrap()
                .code,
            ErrorCode::InvalidRequest
        );
    }
    let mut previous = None;
    for (index, after) in [(0, None), (1, Some(0)), (2, None)] {
        let receipt = send(index, after, queue).await;
        let Some(CommandResult::TaskCreated {
            task_id,
            queue_item_id: Some(item),
        }) = receipt.result
        else {
            panic!("{receipt:?}");
        };
        let task: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
        assert_eq!(task.origin.unwrap().after, after);
        let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
        let queued = q.items.iter().find(|i| i.item_id == item).unwrap();
        assert_eq!(queued.depends_on, previous.as_slice());
        previous = Some(item);
    }
    f.close().await;
}

#[tokio::test]
async fn owner_can_set_and_clear_auto_start_only_with_valid_limits() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let owner = Caller::local_owner();
    for invalid in [
        AutoStart {
            per_reply: 0,
            at_once: 4,
        },
        AutoStart {
            per_reply: 4,
            at_once: 9,
        },
    ] {
        let receipt = f
            .hub
            .submit(
                &owner,
                CommandEnvelope::new(Command::SetAutoStart {
                    project_id: project,
                    auto_start: Some(invalid),
                }),
            )
            .await;
        assert_eq!(receipt.error.unwrap().code, ErrorCode::InvalidRequest);
    }
    let limits = AutoStart {
        per_reply: 4,
        at_once: 4,
    };
    let set = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetAutoStart {
                project_id: project,
                auto_start: Some(limits),
            }),
        )
        .await;
    assert_eq!(set.error, None, "{set:?}");
    let saved: Project = f.hub.read(|r| r.require("project", project)).unwrap();
    assert_eq!(saved.auto_start, Some(limits));
    let off = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetAutoStart {
                project_id: project,
                auto_start: None,
            }),
        )
        .await;
    assert_eq!(off.error, None, "{off:?}");
    let saved: Project = f.hub.read(|r| r.require("project", project)).unwrap();
    assert_eq!(saved.auto_start, None);
    f.close().await;
}

#[tokio::test]
async fn trusted_project_queues_an_ordered_proposal_without_asking() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let owner = Caller::local_owner();
    let receipt = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetAutoStart {
                project_id: project,
                auto_start: Some(AutoStart {
                    per_reply: 4,
                    at_once: 4,
                }),
            }),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    let (chat, run) = chat(&f, project).await;
    // The chat keeps the project busy while its turn finishes; nothing can
    // dispatch before both proposed tasks have reached Next up.
    let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    let resume = f
        .hub
        .submit(
            &owner,
            edit(
                Command::QueueResume {
                    project_id: project,
                },
                q.revision,
            ),
        )
        .await;
    assert_eq!(resume.error, None, "{resume:?}");
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![serde_json::json!("First"), serde_json::json!("Second")],
            true,
        ),
    )
    .await
    .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let tasks = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let tasks: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
            let made: Vec<Task> = tasks
                .into_iter()
                .filter(|t| t.origin.as_ref().is_some_and(|o| o.auto && o.run == run))
                .collect();
            if made.len() == 2 {
                break made;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both suggestions should start from the trusted chat");
    assert!(tasks.iter().all(|t| t.origin.as_ref().unwrap().auto));
    let queue: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    let first = tasks
        .iter()
        .find(|t| t.origin.as_ref().unwrap().index == 0)
        .unwrap();
    let second = tasks
        .iter()
        .find(|t| t.origin.as_ref().unwrap().index == 1)
        .unwrap();
    let before = queue
        .items
        .iter()
        .find(|i| i.task_id == first.task_id)
        .unwrap();
    let after = queue
        .items
        .iter()
        .find(|i| i.task_id == second.task_id)
        .unwrap();
    assert_eq!(after.depends_on, vec![before.item_id]);
    f.close().await;
}

#[tokio::test]
async fn automatic_work_waits_when_the_person_has_not_allowed_it() {
    for reason in [
        "off",
        "paused",
        "held",
        "too_large",
        "at_once",
        "other_project",
        "whole_computer",
        "failed",
    ] {
        let f = Fixture::new().await;
        let project = f.project().await;
        let owner = Caller::local_owner();
        if reason != "off" {
            let limits = AutoStart {
                per_reply: if reason == "too_large" { 1 } else { 4 },
                at_once: if reason == "at_once" { 1 } else { 4 },
            };
            let receipt = f
                .hub
                .submit(
                    &owner,
                    CommandEnvelope::new(Command::SetAutoStart {
                        project_id: project,
                        auto_start: Some(limits),
                    }),
                )
                .await;
            assert_eq!(receipt.error, None, "{reason}: {receipt:?}");
        }
        let (chat, run) = chat(&f, project).await;
        if reason == "paused" {
            let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
            let receipt = f
                .hub
                .submit(
                    &owner,
                    edit(
                        Command::QueuePause {
                            project_id: project,
                        },
                        q.revision,
                    ),
                )
                .await;
            assert_eq!(receipt.error, None, "{reason}: {receipt:?}");
        }
        if reason == "held" {
            f.hub
                .write(|tx| {
                    let mut task: Task = tx.read().require("task", chat)?;
                    task.access = Some(protocol::access::ConversationAccess {
                        read: vec![project],
                        ..Default::default()
                    });
                    tx.put("task", chat, &task)
                })
                .unwrap();
        }
        let needs = match reason {
            "other_project" => {
                serde_json::json!({"title":"First", "brief":"First", "needs":{"read":["Other project"]}})
            }
            "whole_computer" => {
                serde_json::json!({"title":"First", "brief":"First", "needs":{"whole_computer":true}})
            }
            _ => serde_json::json!("First"),
        };
        let tasks = if matches!(reason, "too_large" | "at_once") {
            vec![needs, serde_json::json!("Second")]
        } else {
            vec![needs]
        };
        let count = tasks.len();
        suggest(&f, chat, run, propose(tasks, true)).await.unwrap();
        f.hub
            .finish_run(
                run,
                if reason == "failed" {
                    RunState::Failed
                } else {
                    RunState::Completed
                },
                None,
            )
            .unwrap();
        if reason != "failed" {
            // The spawned attempt and this explicit attempt share the planning lock.
            f.hub.start_proposed(run, vec![true; count]).await.unwrap();
        } else {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        let made: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
        assert!(
            !made
                .iter()
                .any(|t| t.origin.as_ref().is_some_and(|o| o.auto && o.run == run)),
            "{reason}"
        );
        assert_eq!(
            reported(&f, run).len(),
            count,
            "{reason}: the cards still appear"
        );
        f.close().await;
    }
}

/// Lets `project`'s chats start what they propose, within `per_reply` and
/// `at_once`, and resumes its Next up.
async fn trust(f: &Fixture, project: ProjectId, per_reply: u32, at_once: u32) {
    let owner = Caller::local_owner();
    let receipt = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::SetAutoStart {
                project_id: project,
                auto_start: Some(AutoStart { per_reply, at_once }),
            }),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    let resume = f
        .hub
        .submit(
            &owner,
            edit(
                Command::QueueResume {
                    project_id: project,
                },
                q.revision,
            ),
        )
        .await;
    assert_eq!(resume.error, None, "{resume:?}");
}

/// What run `run` started without asking, once its start is over.
async fn auto_started(f: &Fixture, run: RunId) -> Vec<Task> {
    // An attempt holds the planning lock to its end; one after the turn's
    // own has nothing left to start.
    drop(f.hub.inner.planning.lock().await);
    let tasks: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
    tasks
        .into_iter()
        .filter(|t| t.origin.as_ref().is_some_and(|o| o.auto && o.run == run))
        .collect()
}

/// The chat's turn after `before`, once it has begun.
async fn next_turn(f: &Fixture, chat: TaskId, before: RunId) -> RunId {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let task: Task = f.hub.read(|r| r.require("task", chat)).unwrap();
            if let Some(run) = task.current_run.filter(|r| *r != before) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the chat should start another turn")
}

/// The person resumes chat `chat` with a message of their own.
async fn person_says(f: &Fixture, chat: TaskId, read_only: bool) -> RunId {
    let task: Task = f.hub.read(|r| r.require("task", chat)).unwrap();
    let before = task.current_run.unwrap();
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::ResumeTask {
                    observed_reply: None,
                    harness: None,
                    mode: None,
                    task_id: chat,
                    text: Some("Go on".into()),
                    bundle: None,
                    carried_plan: None,
                    read_only,
                    model: None,
                    effort: None,
                },
                task.revision,
            ),
        )
        .await;
    assert_eq!(receipt.error, None, "{receipt:?}");
    next_turn(f, chat, before).await
}

/// Ends run `run` well, and lets the turn's own start attempt run.
async fn finish(f: &Fixture, run: RunId) -> Vec<Task> {
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    // The turn's attempt, if it makes one, is spawned as it ends; wait for
    // it to take the planning lock or to have been skipped.
    tokio::time::sleep(Duration::from_millis(50)).await;
    auto_started(f, run).await
}

#[tokio::test]
async fn only_a_turn_the_person_started_starts_work_by_itself() {
    use crate::followups::Followup;
    for kind in ["wake", "helper_reply", "checklist"] {
        let f = Fixture::new().await;
        let project = f.project().await;
        trust(&f, project, 4, 4).await;
        let (chat, first) = chat(&f, project).await;
        assert!(finish(&f, first).await.is_empty());
        let now = f.hub.inner.clock.now();
        let followup = match kind {
            "wake" => Followup::wake(chat, "Time to check".into(), now, now),
            "helper_reply" => {
                Followup::reply(chat, TaskId::new(), "Here's what I found".into(), now)
            }
            _ => Followup::checklist("checklist:test".into(), chat, "Ticked: tests".into(), now),
        };
        f.hub.write(|tx| followup.put(tx)).unwrap();
        f.hub.pass_on_followups().await.unwrap();
        let run = next_turn(&f, chat, first).await;
        let said = suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("First")], false),
        )
        .await
        .unwrap();
        assert!(said.contains("nothing will by itself"), "{kind}: {said}");
        assert!(!said.contains("may start by itself"), "{kind}: {said}");
        assert!(finish(&f, run).await.is_empty(), "{kind}");
        // Even told otherwise, the end of such a turn starts nothing.
        f.hub.start_proposed(run, vec![true]).await.unwrap();
        assert!(auto_started(&f, run).await.is_empty(), "{kind}");
        assert_eq!(reported(&f, run).len(), 1, "{kind}: its card still appears");

        // The person's own message, in the same chat, still starts work.
        let run = person_says(&f, chat, false).await;
        let said = suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("Second")], false),
        )
        .await
        .unwrap();
        assert!(said.contains("may start by itself"), "{kind}: {said}");
        let started = tokio::time::timeout(Duration::from_secs(10), async {
            f.hub.finish_run(run, RunState::Completed, None).unwrap();
            loop {
                let made = auto_started(&f, run).await;
                if !made.is_empty() {
                    break made;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the person's turn should start what it proposed");
        assert_eq!(started.len(), 1, "{kind}");
        f.close().await;
    }
}

#[tokio::test]
async fn a_read_only_turn_of_an_older_chat_starts_nothing_by_itself() {
    for mode in [None, Some(TaskMode::Plan)] {
        let f = Fixture::new().await;
        let project = f.project().await;
        trust(&f, project, 4, 4).await;
        let (chat, first) = chat(&f, project).await;
        assert!(finish(&f, first).await.is_empty());
        // Older chats kept no access of their own; this one may plan only.
        f.hub
            .write(|tx| {
                let mut infos: Vec<protocol::capability::HarnessInfo> =
                    tx.read().require("meta", crate::CATALOG)?;
                infos[0].modes = [TaskMode::Ask, TaskMode::Plan, TaskMode::Work]
                    .into_iter()
                    .map(|mode| protocol::capability::ModeSupport {
                        mode,
                        availability: protocol::capability::Availability::Available,
                        enforcement: "Synthetic fixture restriction".into(),
                        update: None,
                    })
                    .collect();
                tx.put("meta", crate::CATALOG, &infos)?;
                let mut turn: Run = tx.read().require("run", first)?;
                turn.native_session = Some("older-chat-session".into());
                tx.put("run", first, &turn)?;
                let mut task: Task = tx.read().require("task", chat)?;
                task.access = None;
                if let Some(mode) = mode {
                    task.mode = mode;
                }
                tx.put("task", chat, &task)
            })
            .unwrap();
        // An Ask turn, or a Plan chat's turn: the person's own, but read-only.
        let run = person_says(&f, chat, mode.is_none()).await;
        let turn: Run = f.hub.read(|r| r.require("run", run)).unwrap();
        assert_ne!(turn.mode, Some(TaskMode::Work), "{mode:?}");
        let said = suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("First")], false),
        )
        .await
        .unwrap();
        assert!(said.contains("nothing will by itself"), "{mode:?}: {said}");
        assert!(finish(&f, run).await.is_empty(), "{mode:?}");
        f.hub.start_proposed(run, vec![true]).await.unwrap();
        assert!(auto_started(&f, run).await.is_empty(), "{mode:?}");
        f.close().await;
    }
}

#[tokio::test]
async fn one_reply_starts_no_more_than_its_limit_however_it_proposes() {
    let f = Fixture::new().await;
    let project = f.project().await;
    trust(&f, project, 1, 8).await;
    let (chat, run) = chat(&f, project).await;
    let eight = (1..=8)
        .map(|n| serde_json::json!(format!("Task {n}")))
        .collect();
    suggest(&f, chat, run, propose(eight, false)).await.unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let started = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let made = auto_started(&f, run).await;
            if !made.is_empty() {
                break made;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first should start");
    // The attempt that made it held the planning lock until it was done.
    assert_eq!(started.len(), 1, "exactly one of the eight starts");
    assert_eq!(started[0].origin.as_ref().unwrap().index, 0);
    assert_eq!(reported(&f, run).len(), 8, "the rest wait on their cards");
    f.close().await;
}

#[tokio::test]
async fn what_doesnt_fit_holds_back_everything_proposed_after_it() {
    let f = Fixture::new().await;
    let project = f.project().await;
    trust(&f, project, 2, 8).await;
    let (chat, run) = chat(&f, project).await;
    let calls = [
        // Needs the person's tap: passed over.
        propose(
            vec![
                serde_json::json!({"title":"Local", "brief":"Local", "needs":{"local_network":true}}),
            ],
            false,
        ),
        propose(vec![serde_json::json!("Alone")], false),
        // Two in order, with one left of the reply's two: it doesn't fit.
        propose(
            vec![serde_json::json!("Then one"), serde_json::json!("Then two")],
            true,
        ),
        // Would fit, but doesn't jump ahead of the set before it.
        propose(vec![serde_json::json!("Last")], false),
    ];
    for call in calls {
        suggest(&f, chat, run, call).await.unwrap();
    }
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let started = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let made = auto_started(&f, run).await;
            if !made.is_empty() {
                break made;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("one should start");
    assert_eq!(
        started.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(),
        ["Alone"]
    );
    f.close().await;
}

/// Waits until `check` holds of the store.
async fn until(f: &Fixture, what: &str, check: impl Fn(&store::Read<'_>) -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if f.hub.read(|r| Ok(check(r))).unwrap() {
                return;
            }
            f.hub.progress_queues();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

#[tokio::test]
async fn cross_project_proposals_wait_for_each_prior_step() {
    let f = Fixture::new().await;
    let source = f.project().await;
    let owner = Caller::local_owner();
    let phone = f.device().await;
    let folder = f.path.with_extension("destination");
    std::fs::create_dir_all(&folder).unwrap();
    let added = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::AddProject {
                host_path: folder.to_string_lossy().into_owned(),
                name: Some("Destination".into()),
            }),
        )
        .await;
    let Some(CommandResult::ProjectAdded {
        project_id: destination,
    }) = added.result
    else {
        panic!("{added:?}");
    };
    let path = |id| {
        f.hub
            .read(|r| Ok(r.require::<Project>("project", id)?.host_path))
            .unwrap()
    };
    let source_path = path(source);
    let destination_path = format!("{}/", path(destination));
    let q = f.hub.queue_view(destination).unwrap();
    let resumed = f
        .hub
        .submit(
            &owner,
            edit(
                Command::QueueResume {
                    project_id: destination,
                },
                q.revision,
            ),
        )
        .await;
    assert_eq!(resumed.error, None, "{resumed:?}");
    trust(&f, source, 8, 8).await;
    let (chat, turn) = chat(&f, source).await;
    let titles = [
        "Build handoffs",
        "Verify handoffs",
        "Finish trust screens",
        "Exchange contributions",
        "Review submissions",
        "Record credit",
    ];
    let work = titles
        .into_iter()
        .enumerate()
        .map(|(index, title)| {
            let elsewhere = (1..=4).contains(&index);
            serde_json::json!({ "title": title, "brief": format!("Do {title}"), "mode": "work",
                "needs": { "read": [if elsewhere { &source_path } else { &destination_path }],
                    "changes": elsewhere.then_some(&destination_path), "internet": true }
            })
        })
        .collect();
    let said = suggest(&f, chat, turn, propose(work, true)).await.unwrap();
    assert!(said.contains("nothing will by itself"), "{said}");
    f.hub.finish_run(turn, RunState::Completed, None).unwrap();
    assert!(auto_started(&f, turn).await.is_empty());
    let cards = reported(&f, turn);
    assert_eq!(
        cards.iter().map(|w| w.after).collect::<Vec<_>>(),
        [None, Some(0), Some(1), Some(2), Some(3), Some(4)]
    );
    let mut tasks = Vec::new();
    let mut queue_items = Vec::new();
    let projects = [
        source,
        destination,
        destination,
        destination,
        destination,
        source,
    ];
    for (index, (&project, w)) in projects.iter().zip(&cards).enumerate() {
        let reviewed = index == 0;
        let origin = TaskOrigin {
            chat,
            run: turn,
            index: index as u32,
            after: None,
            auto: false,
            reviewed,
        };
        let placement = if reviewed {
            TaskPlacement::StartNow
        } else {
            TaskPlacement::Queue {
                position: None,
                authorization: QueueAuthorization::AutoStart,
            }
        };
        let receipt = f
            .hub
            .submit(
                &phone,
                CommandEnvelope::new(card(project, origin, w, placement)),
            )
            .await;
        let Some(CommandResult::TaskCreated {
            task_id,
            queue_item_id,
        }) = receipt.result
        else {
            panic!("step {index}: {receipt:?}");
        };
        tasks.push(task_id);
        queue_items.push(queue_item_id);
        if reviewed {
            assert!(queue_item_id.is_none());
            run_started(&f, task_id).await;
            f.hub
                .write(|tx| {
                    let mut task: Task = tx.read().require("task", task_id)?;
                    task.state = TaskState::Working;
                    tx.put("task", task_id, &task)
                })
                .unwrap();
        }
    }
    let source_queue = f.hub.queue_view(source).unwrap();
    let destination_queue = f.hub.queue_view(destination).unwrap();
    let anchor = source_queue
        .items
        .iter()
        .find(|i| i.task_id == tasks[0])
        .unwrap();
    assert!(matches!(anchor.state, QueueItemState::Started { .. }));
    queue_items[0] = Some(anchor.item_id);
    for index in 1..tasks.len() {
        let queue = if projects[index] == source {
            &source_queue
        } else {
            &destination_queue
        };
        let item = queue
            .items
            .iter()
            .find(|i| i.task_id == tasks[index])
            .unwrap();
        assert_eq!(item.depends_on, [queue_items[index - 1].unwrap()]);
        assert!(
            matches!(item.state, QueueItemState::Blocked { ref reason } if reason == "Waiting for a prerequisite")
        );
    }
    for (index, &task_id) in tasks.iter().enumerate() {
        let project = projects[index];
        until(&f, titles[index], |r| {
            r.require::<Task>("task", task_id)
                .unwrap()
                .current_run
                .is_some()
        })
        .await;
        let active = run_started(&f, task_id).await;
        let task: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
        assert_eq!(task.project_id, project);
        for later in &tasks[index + 1..] {
            let task: Task = f.hub.read(|r| r.require("task", later)).unwrap();
            assert!(
                task.current_run.is_none(),
                "{} started before {} finished",
                task.title,
                titles[index]
            );
        }
        f.hub.finish_run(active, RunState::Completed, None).unwrap();
    }
    f.close().await;
}

#[tokio::test]
async fn a_cross_project_step_cannot_start_now_while_its_predecessor_is_running() {
    let f = Fixture::new().await;
    let source = f.project().await;
    let (first, _) = f
        .task(
            source,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let first_run = run_started(&f, first).await;
    let chat = TaskId::new();
    let origin = TaskOrigin {
        chat,
        run: first_run,
        index: 1,
        after: None,
        auto: false,
        reviewed: true,
    };
    f.hub
        .write(|tx| tx.put("task_origin", format!("{}/{}/0", chat, first_run), &first))
        .unwrap();

    let refusal = f
        .hub
        .write(|tx| {
            Ok(crate::proposals::follows(
                tx,
                &origin,
                0,
                "First",
                &TaskPlacement::StartNow,
                f.hub.inner.clock.now(),
            ))
        })
        .unwrap()
        .unwrap_err();
    assert!(
        refusal.to_string().contains("hasn't finished"),
        "{refusal:?}"
    );
    f.close().await;
}

#[tokio::test]
async fn removing_a_project_keeps_approval_after_a_successful_prerequisite() {
    removed_project_prerequisite(true, false).await;
}

#[tokio::test]
async fn removing_a_project_releases_an_unfinished_prerequisite_and_withdraws_approval() {
    removed_project_prerequisite(false, false).await;
}

#[tokio::test]
async fn deleting_a_one_off_releases_an_unfinished_prerequisite_and_withdraws_approval() {
    removed_project_prerequisite(false, true).await;
}

async fn removed_project_prerequisite(completed: bool, one_off: bool) {
    let folders = tempfile::tempdir().unwrap();
    let f = Fixture::with(|b| {
        b.launchers(crate::launchers::LauncherDirs {
            one_offs: Some(folders.path().into()),
            ..Default::default()
        })
    })
    .await;
    let owner = Caller::local_owner();
    let destination = f.project().await;
    let source_path = folders.path().join("source");
    std::fs::create_dir_all(&source_path).unwrap();
    let added = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(Command::AddProject {
                name: Some("Source".into()),
                host_path: source_path.to_string_lossy().into_owned(),
            }),
        )
        .await;
    let Some(CommandResult::ProjectAdded { project_id: source }) = added.result else {
        panic!("{added:?}");
    };
    let queue = |project| f.hub.queue_view(project).unwrap();
    let submit = |project, body| {
        let command = edit(body, queue(project).revision);
        f.hub.submit(&owner, command)
    };
    let (parent, _) = f
        .task(
            source,
            TaskPlacement::Queue {
                position: None,
                authorization: QueueAuthorization::AskBeforeStart,
            },
            &owner,
            false,
        )
        .await;
    let parent_item = queue(source).items[0].item_id;
    let automatic = TaskPlacement::Queue {
        position: None,
        authorization: QueueAuthorization::AutoStart,
    };
    let (follower, _) = f.task(destination, automatic, &owner, false).await;
    let (tail, _) = f.task(destination, automatic, &owner, false).await;
    let (unrelated, _) = f.task(destination, automatic, &owner, false).await;
    let item_for = |task| {
        queue(destination)
            .items
            .into_iter()
            .find(|i| i.task_id == task)
            .unwrap()
    };
    let follower_item = item_for(follower).item_id;
    let tail_item = item_for(tail).item_id;
    for (item_id, before) in [(follower_item, parent_item), (tail_item, follower_item)] {
        let linked = submit(
            destination,
            Command::QueueSetDependencies {
                item_id,
                depends_on: vec![before],
            },
        )
        .await;
        assert_eq!(linked.status, ReceiptStatus::Accepted, "{linked:?}");
        let approved = submit(
            destination,
            Command::QueueSetAuthorization {
                item_id,
                authorization: QueueAuthorization::AutoStart,
            },
        )
        .await;
        assert_eq!(approved.status, ReceiptStatus::Accepted, "{approved:?}");
        settle(&f.hub, approved.command_id).await;
    }
    let permit = |id| {
        f.hub
            .read(|r| r.get::<crate::runs::QueuePermit>("queue_permit", id))
            .unwrap()
    };
    for task in [follower, tail, unrelated] {
        assert!(permit(item_for(task).item_id).is_some());
    }

    let paused = submit(
        destination,
        Command::QueuePause {
            project_id: destination,
        },
    )
    .await;
    assert_eq!(paused.status, ReceiptStatus::Accepted, "{paused:?}");
    if completed {
        let resumed = submit(source, Command::QueueResume { project_id: source }).await;
        assert_eq!(resumed.status, ReceiptStatus::Accepted, "{resumed:?}");
        settle(&f.hub, resumed.command_id).await;
        let task: Task = f.hub.read(|r| r.require("task", parent)).unwrap();
        let started = submit(
            source,
            Command::QueueStart {
                item_id: parent_item,
                task_revision: task.revision,
            },
        )
        .await;
        assert_eq!(started.status, ReceiptStatus::Accepted, "{started:?}");
        let run = run_started(&f, parent).await;
        f.harness
            .emit(
                run,
                ports::HarnessEvent::Exited {
                    exit: ports::RunExit::Completed,
                    outcome: None,
                },
            )
            .await;
        until(&f, "the predecessor should complete", |r| {
            r.require::<Run>("run", run).unwrap().state.is_terminal()
        })
        .await;
        let head = item_for(follower);
        assert_eq!(head.state, QueueItemState::Waiting, "{head:?}");
    } else {
        assert!(matches!(
            item_for(follower).state,
            QueueItemState::Blocked { .. }
        ));
    }
    assert_eq!(item_for(follower).depends_on, vec![parent_item]);
    assert!(
        queue(source)
            .items
            .iter()
            .any(|item| item.item_id == parent_item)
    );

    let remove = if one_off {
        // This is the queue of a one-off project left in the store after review.
        f.hub
            .write(|tx| {
                let mut project: Project = tx.read().require("project", source)?;
                project.one_off = true;
                tx.put("project", source, &project)
            })
            .unwrap();
        Command::DeleteOneOff { project_id: source }
    } else {
        Command::RemoveProject { project_id: source }
    };
    let removed = f.hub.submit(&owner, CommandEnvelope::new(remove)).await;
    assert_eq!(removed.status, ReceiptStatus::Accepted, "{removed:?}");
    settle(&f.hub, removed.command_id).await;
    assert_eq!(source_path.exists(), !one_off);
    assert!(
        f.hub
            .read(|r| r.get::<QueueView>("queue", source))
            .unwrap()
            .is_none()
    );
    let head = item_for(follower);
    assert!(head.depends_on.is_empty(), "orphaned dependency: {head:?}");
    assert_eq!(item_for(tail).depends_on, vec![follower_item]);
    let expected = if completed {
        QueueAuthorization::AutoStart
    } else {
        QueueAuthorization::AskBeforeStart
    };
    for task in [follower, tail] {
        let item = item_for(task);
        assert_eq!(item.authorization, expected);
        assert_eq!(item.authorization_expires_at.is_some(), completed);
        assert_eq!(permit(item.item_id).is_some(), completed);
    }
    assert_eq!(
        item_for(unrelated).authorization,
        QueueAuthorization::AutoStart
    );
    assert!(permit(item_for(unrelated).item_id).is_some());
    assert_eq!(
        head.state,
        if completed {
            QueueItemState::Waiting
        } else {
            QueueItemState::AwaitingStart
        }
    );

    let resumed = submit(
        destination,
        Command::QueueResume {
            project_id: destination,
        },
    )
    .await;
    assert_eq!(resumed.status, ReceiptStatus::Accepted, "{resumed:?}");
    settle(&f.hub, resumed.command_id).await;
    if !completed {
        let task: Task = f.hub.read(|r| r.require("task", follower)).unwrap();
        assert!(task.current_run.is_none());
        let started = submit(
            destination,
            Command::QueueStart {
                item_id: follower_item,
                task_revision: task.revision,
            },
        )
        .await;
        assert_eq!(started.status, ReceiptStatus::Accepted, "{started:?}");
    } else {
        until(&f, "the already approved follower should start", |r| {
            r.require::<Task>("task", follower)
                .unwrap()
                .current_run
                .is_some()
        })
        .await;
    }
    run_started(&f, follower).await;
    f.close().await;
}

#[tokio::test]
async fn a_failed_step_prunes_its_successor_in_another_project() {
    let f = Fixture::new().await;
    let source = f.project().await;
    let (first, _) = f
        .task(
            source,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let first_run = run_started(&f, first).await;
    let (successor, _) = f
        .task(
            source,
            TaskPlacement::Queue {
                position: None,
                authorization: QueueAuthorization::AskBeforeStart,
            },
            &Caller::local_owner(),
            false,
        )
        .await;
    let destination = ProjectId::new();
    let proposal_chat = TaskId::new();
    let first_item = f
        .hub
        .write(|tx| {
            let mut source_project: Project = tx.read().require("project", source)?;
            source_project.host_path = "/home/sam/source".into();
            source_project.auto_start = Some(AutoStart {
                per_reply: 4,
                at_once: 4,
            });
            tx.put("project", source, &source_project)?;
            let mut destination_project = source_project.clone();
            destination_project.project_id = destination;
            destination_project.name = "Destination".into();
            destination_project.host_path = "/home/sam/destination".into();
            destination_project.active_writer = None;
            destination_project.auto_start = None;
            tx.put("project", destination, &destination_project)?;

            let mut source_queue: QueueView = tx.read().require("queue", source)?;
            let mut successor_item = source_queue
                .items
                .iter()
                .find(|item| item.task_id == successor)
                .cloned()
                .expect("successor is queued");
            source_queue.items.retain(|item| item.task_id != successor);
            let first_item = QueueItem {
                item_id: QueueItemId::new(),
                task_id: first,
                position: 0,
                depends_on: Vec::new(),
                authorization: QueueAuthorization::AskBeforeStart,
                state: QueueItemState::Started { run_id: first_run },
                added_by: Caller::local_owner().principal,
                added_at: f.hub.inner.clock.now(),
                request: None,
                authorization_expires_at: None,
            };
            source_queue.items.insert(0, first_item.clone());
            for (position, item) in source_queue.items.iter_mut().enumerate() {
                item.position = position as u32;
            }

            let origin = TaskOrigin {
                chat: proposal_chat,
                run: first_run,
                index: 1,
                after: None,
                auto: false,
                reviewed: true,
            };
            successor_item.depends_on = vec![first_item.item_id];
            successor_item.position = 0;
            let mut successor_task: Task = tx.read().require("task", successor)?;
            successor_task.project_id = destination;
            successor_task.origin = Some(origin.clone());
            tx.put("task", successor, &successor_task)?;
            let mut first_task: Task = tx.read().require("task", first)?;
            first_task.title = "First".into();
            first_task.origin = Some(TaskOrigin {
                index: 0,
                ..origin.clone()
            });
            tx.put("task", first, &first_task)?;
            tx.put(
                "task_origin",
                format!("{}/{}/0", proposal_chat, first_run),
                &first,
            )?;
            tx.put(
                "task_origin",
                format!("{}/{}/1", proposal_chat, first_run),
                &successor,
            )?;
            tx.put("queue", source, &source_queue)?;
            tx.put(
                "queue",
                destination,
                &QueueView {
                    project_id: destination,
                    revision: 0,
                    paused: false,
                    pause_reason: None,
                    writer: None,
                    items: vec![successor_item],
                },
            )?;
            Ok(first_item.item_id)
        })
        .unwrap();

    let mut first_work = work("First");
    first_work.after = None;
    let mut second_work = work("Second");
    second_work.after = Some(0);
    f.hub
        .finish_run(
            first_run,
            RunState::Failed,
            Some(outcome(vec![first_work, second_work])),
        )
        .unwrap();
    until(&f, "the foreign successor should be put away", |r| {
        let q: QueueView = r.require("queue", destination).unwrap();
        q.items.is_empty()
    })
    .await;
    let successor: Task = f.hub.read(|r| r.require("task", successor)).unwrap();
    assert_eq!(successor.state, TaskState::Archived);
    assert_eq!(
        successor.status_line.as_deref(),
        Some("Not started: “First” didn't succeed")
    );
    until(
        &f,
        "finished foreign prerequisite should be forgotten",
        |r| {
            let q: QueueView = r.require("queue", source).unwrap();
            !q.items.iter().any(|item| item.item_id == first_item)
        },
    )
    .await;
    f.close().await;
}

#[tokio::test]
async fn a_failed_step_lets_go_of_the_rest_of_its_set_in_next_up() {
    let f = Fixture::new().await;
    let project = f.project().await;
    trust(&f, project, 4, 4).await;
    let (chat, run) = chat(&f, project).await;
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![
                serde_json::json!("First"),
                serde_json::json!("Second"),
                serde_json::json!("Third"),
            ],
            true,
        ),
    )
    .await
    .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let step = |index: u32| {
        let tasks: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
        tasks.into_iter().find(|t| {
            t.origin
                .as_ref()
                .is_some_and(|o| o.run == run && o.index == index)
        })
    };
    until(&f, "the first step should start", |r| {
        (r.list::<Task>("task").unwrap().into_iter()).any(|t| {
            t.origin
                .as_ref()
                .is_some_and(|o| o.run == run && o.index == 0)
                && t.current_run.is_some()
        })
    })
    .await;
    assert!(step(2).is_some(), "the whole set waits in Next up");
    let first = step(0).unwrap();
    let first_run = first.current_run.unwrap();
    run_started(&f, first.task_id).await;
    f.hub.finish_run(first_run, RunState::Failed, None).unwrap();
    until(&f, "the rest of the set should be put away", |r| {
        let q: QueueView = r.require("queue", project).unwrap();
        !q.items.iter().any(|i| i.is_pending())
    })
    .await;
    for index in [1, 2] {
        let t = step(index).unwrap();
        assert_eq!(t.state, TaskState::Archived, "{index}");
        assert_eq!(t.current_run, None, "{index}");
        assert_eq!(
            t.status_line.as_deref(),
            Some("Not started: “First” didn't succeed"),
            "{index}"
        );
    }
    let cards = reported(&f, run);
    let owner = Caller::local_owner();
    let origin = |index| TaskOrigin {
        chat,
        run,
        index,
        after: None,
        auto: false,
        reviewed: false,
    };
    // A failed Work run pauses Next up, as it always has; the put-away steps
    // no longer wait there in front of anything once the person resumes.
    let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    assert!(q.paused);
    // In order, a later step won't start after the one that failed...
    let refused = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(
                project,
                origin(1),
                &cards[1],
                TaskPlacement::Queue {
                    position: None,
                    authorization: QueueAuthorization::AskBeforeStart,
                },
            )),
        )
        .await
        .error
        .unwrap();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(
        refused.message.contains("“First” didn't succeed"),
        "{refused:?}"
    );
    // ...but the person may start it by hand, on its own.
    let again = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, origin(1), &cards[1], TaskPlacement::StartNow)),
        )
        .await;
    assert_eq!(again.error, None, "{again:?}");
    let restarted = match again.result.unwrap() {
        CommandResult::TaskCreated { task_id, .. } => task_id,
        other => panic!("{other:?}"),
    };
    let restarted: Task = f.hub.read(|r| r.require("task", restarted)).unwrap();
    assert!(restarted.current_run.is_some());
    // A step that did start isn't started twice.
    let twice = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, origin(0), &cards[0], TaskPlacement::StartNow)),
        )
        .await
        .error
        .unwrap();
    assert!(twice.message.contains("already started"), "{twice:?}");
    f.close().await;
}

#[tokio::test]
async fn a_step_the_person_took_out_lets_go_of_what_follows_it() {
    check_removed_step(true).await;
    check_removed_step(false).await;
}

async fn check_removed_step(order_from_agent: bool) {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![
                serde_json::json!("First"),
                serde_json::json!("Second"),
                serde_json::json!("Third"),
            ],
            order_from_agent,
        ),
    )
    .await
    .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let cards = reported(&f, run);
    let owner = Caller::local_owner();
    let mut made = Vec::new();
    // Start all, from the card: each waits in Next up for the one before.
    for (index, w) in cards.iter().enumerate() {
        let origin = TaskOrigin {
            chat,
            run,
            index: index as u32,
            after: if order_from_agent {
                None
            } else {
                (index as u32).checked_sub(1)
            },
            auto: false,
            reviewed: false,
        };
        let receipt = f
            .hub
            .submit(
                &owner,
                CommandEnvelope::new(card(
                    project,
                    origin,
                    w,
                    TaskPlacement::Queue {
                        position: None,
                        authorization: QueueAuthorization::AskBeforeStart,
                    },
                )),
            )
            .await;
        match receipt.result {
            Some(CommandResult::TaskCreated {
                task_id,
                queue_item_id: Some(item),
            }) => made.push((task_id, item)),
            ref other => panic!("{other:?} {:?}", receipt.error),
        }
    }
    let q: QueueView = f.hub.read(|r| r.require("queue", project)).unwrap();
    let removed = f
        .hub
        .submit(
            &owner,
            edit(Command::QueueRemove { item_id: made[0].1 }, q.revision),
        )
        .await;
    assert_eq!(removed.error, None, "{removed:?}");
    until(&f, "what followed it should be put away", |r| {
        let q: QueueView = r.require("queue", project).unwrap();
        q.items.is_empty()
    })
    .await;
    for (task_id, _) in &made[1..] {
        let t: Task = f.hub.read(|r| r.require("task", *task_id)).unwrap();
        assert_eq!(t.state, TaskState::Archived);
        assert_eq!(
            t.status_line.as_deref(),
            Some("Not started: “First” was taken out of Next up")
        );
    }
    f.close().await;
}

fn spec_for(f: &Fixture, run: RunId) -> ports::RunSpec {
    f.harness
        .specs
        .lock()
        .unwrap()
        .iter()
        .find(|spec| spec.run_id == run)
        .expect("a dispatched run")
        .clone()
}

async fn scheduled(f: &Fixture, project: ProjectId, mode: TaskMode) -> (TaskId, RunId) {
    use super::schedules_tests::{draft, run_now, save};
    let mut draft = draft(project, "0 8 * * *");
    draft.work.mode = mode;
    draft.work.prompt = "Check the project and suggest a follow-up if needed".into();
    let id = save(f, &Caller::local_owner(), draft).await.unwrap();
    run_now(f, id).await
}

#[tokio::test]
async fn scheduled_proposal_bridge_handles_work_and_ask_and_refuses_ordinary_tasks() {
    use super::more_access_tests::bound;
    let f = Fixture::new().await;
    // Scheduled runs below need Next up resumed: a schedule never resumes it.
    let project = super::schedules_tests::ready(&f).await;
    let owner = Caller::local_owner();
    let proposals = || {
        vec![
            serde_json::json!({"title":"First", "brief":"One"}),
            serde_json::json!({"title":"Second", "brief":"Two"}),
        ]
    };
    let (ordinary, _) = f
        .task(project, TaskPlacement::StartNow, &owner, false)
        .await;
    let run = run_started(&f, ordinary).await;
    let spec = spec_for(&f, run);
    assert_eq!(
        spec.bridge.as_ref().unwrap().proposal_exposure,
        ProposalExposure::Off
    );
    let binding = bound(&f, &spec).await;
    assert_eq!(binding.proposal_exposure, ProposalExposure::Off);
    assert!(matches!(
        f.hub
            .handle(
                &binding,
                BridgeRequest::Work {
                    action: propose(proposals(), false)
                }
            )
            .await,
        BridgeResponse::Refused { .. }
    ));
    // A client cannot turn its own binding into a scheduled credential.
    let mut forged = binding;
    forged.proposal_exposure = ProposalExposure::Scheduled;
    assert!(matches!(
        f.hub.handle(&forged, BridgeRequest::Work { action: propose(proposals(), false) }).await,
        BridgeResponse::Refused { reason } if reason.contains("binding mismatch")
    ));
    f.hub.finish_run(run, RunState::Completed, None).unwrap();

    // Work is implicit only while the fixture has an empty mode list. This
    // test needs both modes: even the Ask run proposes a follow-up in Work.
    f.hub
        .write(|tx| {
            let mut infos: Vec<protocol::capability::HarnessInfo> =
                tx.read().require("meta", crate::CATALOG)?;
            infos[0].modes = [TaskMode::Work, TaskMode::Ask]
                .into_iter()
                .map(|mode| protocol::capability::ModeSupport {
                    mode,
                    availability: Availability::Available,
                    enforcement: "fixture".into(),
                    update: None,
                })
                .collect();
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    for mode in [TaskMode::Work, TaskMode::Ask] {
        let (task, run) = scheduled(&f, project, mode).await;
        let spec = spec_for(&f, run);
        let config = spec.bridge.as_ref().expect("the schedule has a bridge");
        assert!(!config.chat);
        assert_eq!(config.read_only, mode == TaskMode::Ask);
        assert_eq!(config.proposal_exposure, ProposalExposure::Scheduled);
        let binding = bound(&f, &spec).await;
        assert_eq!(binding.proposal_exposure, ProposalExposure::Scheduled);
        for action in [
            propose(proposals(), true),
            WorkCall::Propose {
                tasks: vec![],
                in_order: false,
                all_issues: true,
                schedule: None,
            },
        ] {
            assert!(matches!(
                f.hub.handle(&binding, BridgeRequest::Work { action }).await,
                BridgeResponse::Refused { reason } if reason.contains("independent tasks")
            ));
        }
        let response = f
            .hub
            .handle(
                &binding,
                BridgeRequest::Work {
                    action: propose(proposals(), false),
                },
            )
            .await;
        assert!(
            matches!(response, BridgeResponse::WorkResult { text } if text.contains("nothing will by itself"))
        );
        f.hub.finish_run(run, RunState::Completed, None).unwrap();
        let cards = reported(&f, run);
        assert_eq!(
            cards.iter().map(|w| w.title.as_str()).collect::<Vec<_>>(),
            ["First", "Second"]
        );
        assert!(cards.iter().all(|w| w.after.is_none() && !w.all_issues));
        assert!(auto_started(&f, run).await.is_empty());

        let origin = TaskOrigin {
            chat: task,
            run,
            index: 0,
            after: None,
            auto: false,
            reviewed: false,
        };
        let placement = TaskPlacement::Queue {
            position: None,
            authorization: QueueAuthorization::AskBeforeStart,
        };
        let start = card(project, origin.clone(), &cards[0], placement);
        let mut wider = start.clone();
        if let Command::CreateTask { prompt, .. } = &mut wider {
            prompt.push_str(" and also change something else");
        }
        let refused = f.hub.submit(&owner, CommandEnvelope::new(wider)).await;
        assert_eq!(
            refused.error.unwrap().message,
            crate::work_card_binding::DIFFERS
        );
        let made = f.hub.submit(&owner, CommandEnvelope::new(start)).await;
        let Some(CommandResult::TaskCreated { task_id, .. }) = made.result else {
            panic!("{made:?}");
        };
        let derived: Task = f.hub.read(|r| r.require("task", task_id)).unwrap();
        assert_eq!(derived.origin, Some(origin));
        let derived: Vec<Task> = f.hub.read(|r| r.list("task")).unwrap();
        assert_eq!(
            derived
                .iter()
                .filter(|task| task.origin.as_ref().is_some_and(|o| o.run == run))
                .count(),
            1
        );
    }
    f.close().await;
}

#[tokio::test]
async fn converting_a_scheduled_source_cannot_make_its_proposals_automatic_or_batched() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let owner = Caller::local_owner();
    trust(&f, project, 4, 4).await;
    let (task_id, run_id) = scheduled(&f, project, TaskMode::Work).await;
    let independent = work("Follow-up");
    // Deliberately seed impossible batch report entries to test admission as
    // well as tool validation. Neither reviewed starts nor Run all can use them.
    let ordered = NewWork {
        after: Some(0),
        ..work("Ordered")
    };
    let all_issues = NewWork {
        all_issues: true,
        ..work("Every issue")
    };
    f.hub
        .finish_run(
            run_id,
            RunState::Completed,
            Some(outcome(vec![
                independent.clone(),
                ordered.clone(),
                all_issues,
            ])),
        )
        .unwrap();
    f.hub
        .write(|tx| {
            let mut task: Task = tx.read().require("task", task_id)?;
            task.conversation = true;
            tx.put("task", task_id, &task)?;
            crate::proposals::person_turn(tx, run_id)
        })
        .unwrap();
    let separately_admitted = RunId::new();
    f.hub
        .read(|r| {
            let task: Task = r.require("task", task_id)?;
            let mut run: Run = r.require("run", run_id)?;
            assert!(crate::proposals::may_start_alone(r, &run, &task)?.is_none());
            run.run_id = separately_admitted;
            assert_eq!(
                crate::proposals::exposure(r, &run, &task, false)?,
                ProposalExposure::Chat
            );
            Ok(())
        })
        .unwrap();
    f.hub.start_proposed(run_id, vec![true; 3]).await.unwrap();
    assert!(auto_started(&f, run_id).await.is_empty());

    let origin = TaskOrigin {
        chat: task_id,
        run: run_id,
        index: 0,
        after: None,
        auto: true,
        reviewed: false,
    };
    let queue = || TaskPlacement::Queue {
        position: None,
        authorization: QueueAuthorization::AskBeforeStart,
    };
    let automatic = CommandEnvelope::new(card(project, origin.clone(), &independent, queue()));
    f.hub
        .write(|tx| tx.put(crate::proposals::AUTO_COMMAND, automatic.command_id, &true))
        .unwrap();
    let refused = f.hub.submit(&owner, automatic).await;
    assert_eq!(
        refused.error.unwrap().message,
        crate::work_card_binding::SCHEDULED_TAP
    );
    let origin = TaskOrigin {
        auto: false,
        ..origin
    };
    let refused = f
        .hub
        .admit(
            &owner,
            CommandEnvelope::new(card(project, origin.clone(), &independent, queue())),
        )
        .await;
    assert_eq!(
        refused.error.unwrap().message,
        crate::work_card_binding::SCHEDULED_TAP
    );
    let manual_order = TaskOrigin {
        after: Some(0),
        ..origin.clone()
    };
    let refused = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, manual_order, &independent, queue())),
        )
        .await;
    assert_eq!(
        refused.error.unwrap().message,
        crate::work_card_binding::SCHEDULED_BATCH
    );
    let ordered_origin = TaskOrigin {
        index: 1,
        reviewed: true,
        ..origin.clone()
    };
    let refused = f
        .hub
        .submit(
            &owner,
            CommandEnvelope::new(card(project, ordered_origin, &ordered, queue())),
        )
        .await;
    assert_eq!(
        refused.error.unwrap().message,
        crate::work_card_binding::SCHEDULED_BATCH
    );
    let batch_origin = TaskOrigin { index: 2, ..origin };
    let refused = f
        .hub
        .run_issues(
            &owner,
            project,
            protocol::github::RunStep::Start,
            Some(&batch_origin),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.message, crate::work_card_binding::SCHEDULED_BATCH);
    f.close().await;
}

/// What `ophio_propose` is given is checked as a report is: the project a
/// task names is one this computer has, the agent hears at once when it
/// isn't, and naming its own project is naming none.
#[tokio::test]
async fn a_proposal_names_its_project_and_hears_when_this_computer_has_none_by_that_name() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let folder = format!("{}-clankerhub", f.project_dir().to_string_lossy());
    std::fs::create_dir_all(&folder).unwrap();
    let added = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope::new(Command::AddProject {
                host_path: folder,
                name: Some("clankerhub".into()),
            }),
        )
        .await;
    assert!(added.error.is_none(), "{added:?}");
    let (chat, run) = chat(&f, project).await;
    let said = suggest(
        &f,
        chat,
        run,
        propose(
            vec![
                serde_json::json!({"title":"Plan the loader", "brief":"Plan it.", "mode":"plan", "project":"ClankerHub"}),
                serde_json::json!({"title":"Lost", "brief":"Plan it.", "mode":"plan", "project":"clankerhb"}),
                serde_json::json!({"title":"Here", "brief":"Do it.", "project":"Test"}),
            ],
            false,
        ),
    )
    .await
    .unwrap();
    assert!(
        said.contains("Task 2: It names a project this computer doesn’t have: clankerhb."),
        "{said}"
    );
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let cards = reported(&f, run);
    let changes = |i: usize| cards[i].needs.as_ref().and_then(|n| n.changes.clone());
    assert_eq!(
        (changes(0).as_deref(), cards[0].refused.as_deref()),
        (Some("ClankerHub"), None)
    );
    assert!(cards[1].refused.is_some());
    assert_eq!((changes(2), &cards[2].refused), (None, &None));
    f.close().await;
}

/// Run `run` says `said`, the last thing its turn wrote, and ends.
async fn turn_says(f: &Fixture, run: RunId, said: &str) {
    let mut result = outcome(vec![]);
    result.summary = Some(said.into());
    result.report = None;
    for event in [
        ports::HarnessEvent::Results { outcome: result },
        ports::HarnessEvent::ParentEnded {
            exit: ports::RunExit::Completed,
        },
    ] {
        f.hub.harness_event(run, event).await.unwrap();
    }
}

fn block(report: serde_json::Value) -> String {
    format!("Looked at it.\n\n```ophio-outcome\n{report}\n```")
}

/// An agent carries on by itself after its turn. What it asked and suggested
/// stays on its card while helpers work and until it says something newer,
/// and a suggestion never changes its place: a tap starts it by that.
#[tokio::test]
async fn what_an_agent_asked_and_suggested_stays_while_it_carries_on() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (chat, run) = chat(&f, project).await;
    suggest(
        &f,
        chat,
        run,
        propose(
            vec![
                serde_json::json!({"title":"First", "brief":"One"}),
                serde_json::json!({"title":"Second", "brief":"Two"}),
            ],
            true,
        ),
    )
    .await
    .unwrap();
    let helper = |state| ports::HarnessEvent::Child {
        lifetime: Some(protocol::model::ChildLifetime::InProcess),
        native_ref: "helper".into(),
        label: "Helper".into(),
        state,
    };
    for event in [ports::HarnessEvent::TurnStarted, helper(ChildState::Active)] {
        f.hub.harness_event(run, event).await.unwrap();
    }
    let asks = block(serde_json::json!({
        "status": "needs_you", "questions": ["Keep the old page?"], "new_work": ["Third"],
    }));
    turn_says(&f, run, &asks).await;
    let report = |f: &Fixture| -> RunReport {
        let run: Run = f.hub.read(|r| r.require("run", run)).unwrap();
        run.outcome.unwrap().report.unwrap()
    };
    let titles =
        |r: &RunReport| -> Vec<String> { (r.new_work.iter()).map(|w| w.title.clone()).collect() };
    let first = report(&f);
    assert_eq!(titles(&first), ["First", "Second", "Third"]);
    assert_eq!(first.questions, ["Keep the old page?"]);

    // Its helper works on, and it answers with nothing new to report.
    let mut working = outcome(vec![]);
    working.report = None;
    for event in [
        ports::HarnessEvent::Results { outcome: working },
        helper(ChildState::Completed),
        ports::HarnessEvent::LateTurnStarted,
    ] {
        f.hub.harness_event(run, event).await.unwrap();
        assert_eq!(report(&f), first);
    }
    turn_says(&f, run, "The helper found nothing.").await;
    assert_eq!(report(&f), first);

    // What it reports next stands, and its suggestions follow.
    f.hub
        .harness_event(run, ports::HarnessEvent::LateTurnStarted)
        .await
        .unwrap();
    let done = block(serde_json::json!({
        "status": "done", "new_work": ["Fourth", " second "],
    }));
    turn_says(&f, run, &done).await;
    let last = report(&f);
    assert_eq!(last.status, ReportStatus::Done);
    assert!(last.questions.is_empty());
    assert_eq!(titles(&last), ["First", "Second", "Third", "Fourth"]);
    assert_eq!(last.new_work[..3], first.new_work);

    // Its process ends, and nothing of this is kept beside the run.
    f.hub
        .harness_event(
            run,
            ports::HarnessEvent::Exited {
                exit: ports::RunExit::Completed,
                outcome: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(report(&f), last);
    assert_eq!(
        f.hub
            .read(|r| crate::reported::earlier_work(r, run))
            .unwrap(),
        0
    );
    f.close().await;
}

/// The person writes while helpers of the reply still run, and the same agent
/// takes it. What it suggested before keeps its place and isn't started; what
/// it suggests in answer follows, and starts by itself only where the agent
/// was told so.
#[tokio::test]
async fn suggestions_of_a_turn_the_person_joined_follow_the_earlier_ones() {
    for allowed in [false, true] {
        let f = Fixture::new().await;
        let project = f.project().await;
        let (chat, run) = chat(&f, project).await;
        while !f.hub.inner.runs.lock().await.contains_key(&run) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        f.harness
            .controls
            .resumable
            .store(true, std::sync::atomic::Ordering::SeqCst);
        suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("First")], false),
        )
        .await
        .unwrap();
        for event in [
            ports::HarnessEvent::TurnStarted,
            ports::HarnessEvent::Child {
                lifetime: Some(protocol::model::ChildLifetime::InProcess),
                native_ref: "helper".into(),
                label: "Helper".into(),
                state: ChildState::Active,
            },
        ] {
            f.hub.harness_event(run, event).await.unwrap();
        }
        let second = serde_json::json!({"status": "done", "new_work": ["Second"]});
        turn_says(&f, run, &block(second)).await;
        if allowed {
            let limits = AutoStart {
                per_reply: 4,
                at_once: 4,
            };
            let command = Command::SetAutoStart {
                project_id: project,
                auto_start: Some(limits),
            };
            let receipt = (f.hub)
                .submit(&Caller::local_owner(), CommandEnvelope::new(command))
                .await;
            assert_eq!(receipt.error, None, "{receipt:?}");
        }

        let message = CommandEnvelope::new(Command::SendMessage {
            task_id: chat,
            text: "Go on".into(),
            bundle: None,
            delivery: protocol::command::MessageDelivery::NextTurn,
            harness: None,
            model: None,
            effort: None,
        });
        let message_ref = ports::MessageRef(message.command_id);
        let receipt = f.hub.submit(&Caller::local_owner(), message).await;
        assert_eq!(receipt.error, None, "{receipt:?}");
        tokio::time::timeout(Duration::from_secs(10), async {
            while f
                .harness
                .controls
                .resumed
                .load(std::sync::atomic::Ordering::SeqCst)
                == 0
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the message goes to the agent");
        f.hub
            .harness_event(run, ports::HarnessEvent::TurnResumed { message_ref })
            .await
            .unwrap();
        let said = suggest(
            &f,
            chat,
            run,
            propose(vec![serde_json::json!("Third")], false),
        )
        .await
        .unwrap();
        assert_eq!(said.contains("may start by itself"), allowed, "{said}");
        turn_says(&f, run, "Suggested one more.").await;
        let titles: Vec<String> = (reported(&f, run).into_iter()).map(|w| w.title).collect();
        assert_eq!(titles, ["First", "Second", "Third"]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let started = auto_started(&f, run).await;
        let started: Vec<_> = (started.iter())
            .map(|t| (t.title.as_str(), t.origin.as_ref().unwrap().index))
            .collect();
        assert_eq!(started, if allowed { vec![("Third", 2)] } else { vec![] });
        f.close().await;
    }
}

/// Suggestions of a later turn follow those of the one before it, in their
/// own order, and only they may start by themselves.
#[tokio::test]
async fn later_suggestions_follow_earlier_ones_in_their_own_order() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (_, run) = chat(&f, project).await;
    let after = |title: &str, after: u32| NewWork {
        after: Some(after),
        ..work(title)
    };
    let mut result = Some(outcome(vec![
        work("One"),
        after("Two", 0),
        work("Said"),
        work("four"),
    ]));
    let told = f
        .hub
        .write(|tx| {
            let before = outcome(vec![work("One"), after("Two", 0)]).report;
            crate::reported::remember(tx, run, before.as_ref())?;
            tx.put(
                crate::proposals::PROPOSED,
                run,
                &vec![work("TWO"), after("Three", 0), after("Four", 1)],
            )?;
            tx.put(
                crate::proposals::PROPOSED_ALONE,
                run,
                &vec![true, true, false],
            )?;
            crate::proposals::merge(tx, run, &mut result)
        })
        .unwrap();
    let cards = result.unwrap().report.unwrap().new_work;
    assert_eq!(
        (cards.iter())
            .map(|w| (w.title.as_str(), w.after))
            .collect::<Vec<_>>(),
        [
            ("One", None),
            ("Two", Some(0)),
            ("Three", Some(1)),
            ("Four", Some(2)),
            ("Said", None),
        ]
    );
    // "Two" was suggested before: that card is what starts it.
    assert_eq!(told, [false, false, true, false]);
    f.close().await;
}
