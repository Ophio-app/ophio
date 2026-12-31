// SPDX-License-Identifier: Apache-2.0
//! A task a restart cut off, once nothing it started is left running, lets go
//! of its project and carries on with one tap or a message. Nothing starts by
//! itself, and its result stays unknown.
use super::*;

/// A Work task cut off mid-turn by a restart of the whole computer, as an
/// older Øphio left it: asked about, never settled, holding its project's
/// writer, its helpers all ended and its outcome unsure of one tool.
struct Cut {
    f: Fixture,
    project: ProjectId,
    task: TaskId,
    run: RunId,
    _group: Group,
}

const NATIVE: &str = "native-1";

/// A task in `project` that ran and finished.
async fn finished(f: &Fixture, project: ProjectId) -> TaskId {
    let (task, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run = run_started(f, task).await;
    session(f, run, "native-earlier").await;
    complete(f, run).await;
    task
}

async fn queue_message(
    f: &Fixture,
    task: TaskId,
    text: &str,
    authorization: QueueAuthorization,
) -> CommandReceipt {
    let revision = task_of(f, task).revision;
    f.hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::QueueContinuation {
                    task_id: task,
                    text: text.into(),
                    bundle: None,
                    authorization,
                },
                revision,
            ),
        )
        .await
}

fn queue_of(f: &Fixture, project: ProjectId) -> QueueView {
    f.hub.read(|r| r.require("queue", project)).unwrap()
}

/// The open notice Ophio headed itself, and its heading.
fn offer(f: &Fixture, task: TaskId) -> Option<(AttentionItem, String)> {
    f.hub
        .read(|r| {
            let mut found = None;
            for item in r.list::<AttentionItem>("attention")? {
                if item.task_id == Some(task)
                    && item.resolved_at.is_none()
                    && let Some(headline) =
                        r.get::<String>(crate::alerts::HEADLINE, item.attention_id)?
                {
                    assert!(found.is_none(), "one notice only");
                    found = Some((item, headline));
                }
            }
            Ok(found)
        })
        .unwrap()
}

/// `waiting` messages to finished tasks wait behind it in Next up.
async fn left_by_an_older_version(waiting: usize, authorization: QueueAuthorization) -> Cut {
    let group = Group::new();
    let f = Fixture::new().await;
    let project = f.project().await;
    let mut earlier = Vec::new();
    for _ in 0..waiting {
        earlier.push(finished(&f, project).await);
    }
    *f.harness.controls.run_group.lock().unwrap() = Some(group.dir.clone());
    *f.harness.controls.containment.lock().unwrap() = Some(ports::Containment::Complete);
    let (task, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run = run_started(&f, task).await;
    session(&f, run, NATIVE).await;
    for (i, earlier) in earlier.into_iter().enumerate() {
        let receipt = queue_message(&f, earlier, &format!("Next {i}"), authorization).await;
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    }
    add_helper(
        &f,
        run,
        Some(ChildLifetime::SeparateProcess),
        ChildState::Active,
    );
    // Its group still holds a process, so this start proves nothing.
    let f = stopped(f).await;
    let cut = run_of(&f, run);
    assert_eq!(cut.state, RunState::ReconciliationRequired);
    assert!(!cut.nothing_running);
    assert!(cut.holds_writer);
    assert!(open_reviews(&f, task) > 0);
    f.hub
        .write(|tx| {
            let mut run: Run = tx.read().require("run", run)?;
            for child in &mut run.children {
                child.state = ChildState::Completed;
                child.ended_at = Some(run.admitted_at);
            }
            run.outcome = Some(RunOutcome {
                unknowns: vec!["Some native tools have no recorded result.".into()],
                ..chat_news_tests::outcome(Some("Three files changed so far."), vec![])
            });
            tx.put("run", run.run_id, &run)?;
            // The computer has been restarted since.
            let mut group: crate::cut_off::RunGroup =
                tx.read().require(crate::cut_off::RUN_GROUP, run.run_id)?;
            group.boot = Some("an-earlier-boot".into());
            tx.put(crate::cut_off::RUN_GROUP, run.run_id, &group)
        })
        .unwrap();
    Cut {
        f,
        project,
        task,
        run,
        _group: group,
    }
}

/// [`left_by_an_older_version`], started once more.
async fn settled(waiting: usize, authorization: QueueAuthorization) -> Cut {
    let mut cut = left_by_an_older_version(waiting, authorization).await;
    cut.f = stopped(cut.f).await;
    cut
}

#[tokio::test]
async fn a_task_stuck_since_an_earlier_restart_lets_go_and_offers_one_continue() {
    let Cut {
        f,
        project,
        task,
        run,
        _group,
    } = settled(3, QueueAuthorization::AskBeforeStart).await;
    let cut = run_of(&f, run);
    // Its result stays unknown: never completed, failed or carried on.
    assert_eq!(cut.state, RunState::ReconciliationRequired);
    assert_eq!(task_of(&f, task).state, TaskState::ReconciliationRequired);
    assert!(cut.nothing_running);
    assert!(cut.carried_on.is_none());
    // Its project is free again.
    assert!(!cut.holds_writer);
    let held: Project = f.hub.read(|r| r.require("project", project)).unwrap();
    assert_eq!(held.active_writer, None);
    let queue = queue_of(&f, project);
    assert_eq!(queue.writer, None);
    // One notice, in Ophio's words, in place of the review.
    assert_eq!(open_reviews(&f, task), 1);
    let (notice, headline) = offer(&f, task).expect("offered to continue");
    assert_eq!(headline, "The computer restarted and cut this off");
    assert_eq!(notice.run_id, Some(run));
    assert!(notice.body.unwrap().contains("Continue"));
    assert_eq!(task_of(&f, task).attention_count, 1);
    // What waited still waits for the person, each as it was.
    let pending: Vec<_> = queue.items.iter().filter(|i| i.is_pending()).collect();
    assert_eq!(pending.len(), 3);
    assert!(
        pending
            .iter()
            .all(|i| i.state == QueueItemState::AwaitingStart)
    );

    // Nothing is said twice, and nothing starts by itself.
    let starts = f.harness.specs.lock().unwrap().len();
    let f = stopped(f).await;
    f.hub.advance_queues().await.unwrap();
    assert_eq!(offer(&f, task).unwrap().0.attention_id, notice.attention_id);
    assert_eq!(open_reviews(&f, task), 1);
    assert_eq!(f.harness.specs.lock().unwrap().len(), starts);
    assert_eq!(run_of(&f, run).state, RunState::ReconciliationRequired);

    // One message, or the button that sends one, carries it on.
    let receipt = reply(&f, task, "Carry on with what’s left.").await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let spec = next_spec(&f, starts).await;
    assert_eq!(spec.resume_session.as_deref(), Some(NATIVE));
    assert!(spec.prompt.text.contains("check what is already done"));
    assert!(spec.prompt.text.ends_with("Carry on with what’s left."));
    let old = run_of(&f, run);
    assert_eq!(old.state, RunState::Interrupted);
    assert!(old.carried_on.is_some());
    assert_eq!(open_reviews(&f, task), 0);
    let next = task_of(&f, task).current_run.unwrap();
    assert_eq!(queue_of(&f, project).writer, Some(next));
    f.close().await;
}

#[tokio::test]
async fn a_task_that_may_still_be_running_keeps_its_review() {
    let Cut {
        f,
        project,
        task,
        run,
        _group,
    } = left_by_an_older_version(0, QueueAuthorization::AskBeforeStart).await;
    f.hub
        .write(|tx| {
            let mut group: crate::cut_off::RunGroup =
                tx.read().require(crate::cut_off::RUN_GROUP, run)?;
            group.boot = crate::cut_off::boot_id();
            tx.put(crate::cut_off::RUN_GROUP, run, &group)
        })
        .unwrap();
    let f = stopped(f).await;
    assert!(!run_of(&f, run).nothing_running);
    assert_eq!(queue_of(&f, project).writer, Some(run));
    assert!(offer(&f, task).is_none());
    assert!(open_reviews(&f, task) > 0);
    let receipt = reply(&f, task, "Keep going").await;
    assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
    f.close().await;
}

#[tokio::test]
async fn nothing_approved_earlier_starts_on_top_of_a_cut_off_task() {
    let Cut {
        f,
        project,
        task,
        run,
        _group,
    } = settled(1, QueueAuthorization::AutoStart).await;
    let starts = f.harness.specs.lock().unwrap().len();
    f.hub.advance_queues().await.unwrap();
    let queue = queue_of(&f, project);
    let waiting = queue.items.iter().find(|i| i.is_pending()).unwrap();
    assert_eq!(waiting.authorization, QueueAuthorization::AutoStart);
    assert_eq!(f.harness.specs.lock().unwrap().len(), starts);

    // Continue goes first; the approved work follows by itself.
    let receipt = reply(&f, task, "Carry on").await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let spec = next_spec(&f, starts).await;
    assert_eq!(spec.resume_session.as_deref(), Some(NATIVE));
    let next = task_of(&f, task).current_run.unwrap();
    assert_ne!(next, run);
    session(&f, next, NATIVE).await;
    complete(&f, next).await;
    f.hub.advance_queues().await.unwrap();
    let spec = next_spec(&f, starts + 1).await;
    assert!(spec.prompt.text.contains("Next 0"));
    f.close().await;
}

#[tokio::test]
async fn settling_a_cut_off_task_by_hand_lets_approved_work_go_on() {
    let Cut {
        f, task, _group, ..
    } = settled(1, QueueAuthorization::AutoStart).await;
    let starts = f.harness.specs.lock().unwrap().len();
    let receipt = mark(&f, task, Reconciliation::MarkCompleted).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    assert_eq!(open_reviews(&f, task), 0);
    f.hub.advance_queues().await.unwrap();
    assert!(next_spec(&f, starts).await.prompt.text.contains("Next 0"));
    f.close().await;
}

/// The person started something else first: Continue goes to the front of
/// Next up and starts by itself, still told that it was cut off.
#[tokio::test]
async fn continue_goes_first_in_next_up_while_something_else_runs() {
    let Cut {
        f,
        project,
        task,
        run,
        _group,
    } = settled(2, QueueAuthorization::AskBeforeStart).await;
    let queue = queue_of(&f, project);
    let first = queue.items.iter().find(|i| i.is_pending()).unwrap().clone();
    let starts = f.harness.specs.lock().unwrap().len();
    let receipt = f
        .hub
        .submit(
            &Caller::local_owner(),
            edit(
                Command::QueueStart {
                    item_id: first.item_id,
                    task_revision: task_of(&f, first.task_id).revision,
                },
                queue.revision,
            ),
        )
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    next_spec(&f, starts).await;
    let other = run_started(&f, first.task_id).await;

    // Sent straight, it is refused and nothing is settled.
    let refused = reply(&f, task, "Carry on").await;
    assert_eq!(refused.status, ReceiptStatus::Rejected, "{refused:?}");
    assert_eq!(run_of(&f, run).state, RunState::ReconciliationRequired);

    let receipt = queue_message(&f, task, "Carry on", QueueAuthorization::AutoStart).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    assert_eq!(open_reviews(&f, task), 0);
    assert!(run_of(&f, run).carried_on.is_some());
    let front = queue_of(&f, project)
        .items
        .into_iter()
        .find(|i| i.is_pending())
        .unwrap();
    assert_eq!(front.task_id, task, "ahead of what already waited");

    session(&f, other, "native-earlier").await;
    complete(&f, other).await;
    f.hub.advance_queues().await.unwrap();
    let spec = next_spec(&f, starts + 1).await;
    assert_eq!(spec.resume_session.as_deref(), Some(NATIVE));
    assert!(spec.prompt.text.contains("check what is already done"));
    f.close().await;
}

/// A step that waited for the cut-off task waits for the turn that carries
/// it on, not for the turn that never finished.
#[tokio::test]
async fn work_waiting_for_a_cut_off_task_follows_the_turn_that_carries_it_on() {
    for queued in [false, true] {
        let Cut {
            f,
            project,
            task,
            run,
            _group,
        } = left_by_an_older_version(1, QueueAuthorization::AutoStart).await;
        // The waiting step follows the cut-off task, itself started from Next up.
        f.hub
            .write(|tx| {
                let mut queue: QueueView = tx.read().require("queue", project)?;
                let mut before = queue.items[0].clone();
                before.item_id = QueueItemId::new();
                before.task_id = task;
                before.state = QueueItemState::Started { run_id: run };
                before.request = None;
                queue.items.iter_mut().for_each(|i| {
                    i.depends_on = vec![before.item_id];
                });
                queue.items.insert(0, before);
                tx.put("queue", project, &queue)
            })
            .unwrap();
        let f = stopped(f).await;
        let receipt = if queued {
            queue_message(&f, task, "Carry on", QueueAuthorization::AutoStart).await
        } else {
            reply(&f, task, "Carry on").await
        };
        assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
        f.hub.advance_queues().await.unwrap();
        let next = run_started(&f, task).await;
        assert_ne!(next, run);
        let step = queue_of(&f, project)
            .items
            .into_iter()
            .find(|i| i.task_id != task)
            .unwrap();
        assert_eq!(
            step.state,
            QueueItemState::Blocked {
                reason: "Waiting for a prerequisite".into()
            },
            "queued={queued}"
        );
        let starts = f.harness.specs.lock().unwrap().len();
        session(&f, next, NATIVE).await;
        complete(&f, next).await;
        f.hub.advance_queues().await.unwrap();
        assert!(next_spec(&f, starts).await.prompt.text.contains("Next 0"));
        f.close().await;
    }
}

/// Its folder can hold the only copy of what it changed.
#[tokio::test]
async fn a_cut_off_task_keeps_its_scratch_folder_until_it_is_settled() {
    use crate::scratch::KEPT_FOR;
    for settle in ["complete", "archive", "queued"] {
        let Cut {
            f,
            project,
            task,
            _group,
            ..
        } = settled(0, QueueAuthorization::AskBeforeStart).await;
        let folder = f.hub.scratch_dir(task);
        std::fs::create_dir_all(&folder).unwrap();
        let edits = folder.join("edits.patch");
        // Past the limit for all finished tasks' folders together.
        std::fs::File::create(&edits)
            .unwrap()
            .set_len(11 * 1024 * 1024 * 1024)
            .unwrap();
        f.clock.advance(KEPT_FOR * 30);
        f.hub.collect_scratch().await.unwrap();
        assert!(edits.exists(), "kept however long it waits");
        match settle {
            "complete" => {
                let receipt = mark(&f, task, Reconciliation::MarkCompleted).await;
                assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
                f.clock.advance(KEPT_FOR);
            }
            "archive" => {
                let archive = |f: &Fixture| {
                    edit(
                        Command::ArchiveTask { task_id: task },
                        task_of(f, task).revision,
                    )
                };
                let receipt = f.hub.submit(&Caller::local_owner(), archive(&f)).await;
                assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
                assert_eq!(open_reviews(&f, task), 0);
                // Small enough that only its age can end it.
                std::fs::write(&edits, "edits").unwrap();
                f.clock.advance(KEPT_FOR / 2);
                f.hub.collect_scratch().await.unwrap();
                assert!(edits.exists(), "time to bring it back");
                f.clock.advance(KEPT_FOR);
            }
            _ => {
                // Continued from Next up, then taken out again before it
                // started: still not continued.
                let receipt =
                    queue_message(&f, task, "Later", QueueAuthorization::AskBeforeStart).await;
                assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
                let queue = queue_of(&f, project);
                let item_id = queue.items.iter().find(|i| i.is_pending()).unwrap().item_id;
                let receipt = f
                    .hub
                    .submit(
                        &Caller::local_owner(),
                        edit(Command::QueueRemove { item_id }, queue.revision),
                    )
                    .await;
                assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
                f.clock.advance(KEPT_FOR * 2);
                f.hub.collect_scratch().await.unwrap();
                assert!(edits.exists(), "never continued");
                // Its next message still carries it on, told of the cut.
                let starts = f.harness.specs.lock().unwrap().len();
                let receipt = reply(&f, task, "Carry on").await;
                assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
                let spec = next_spec(&f, starts).await;
                assert!(spec.prompt.text.contains("check what is already done"));
                let next = task_of(&f, task).current_run.unwrap();
                session(&f, next, NATIVE).await;
                complete(&f, next).await;
                f.clock.advance(KEPT_FOR);
            }
        }
        f.hub.collect_scratch().await.unwrap();
        assert!(!edits.exists(), "{settle}: done with");
        f.close().await;
    }
}

/// Ophio's own messages, as a pull request's news, never carry it on.
#[tokio::test]
async fn only_the_person_carries_a_cut_off_task_on() {
    let Cut {
        f,
        task,
        run,
        _group,
        ..
    } = settled(0, QueueAuthorization::AskBeforeStart).await;
    let revision = task_of(&f, task).revision;
    let resume = |text: &str| {
        edit(
            Command::ResumeTask {
                observed_reply: None,
                harness: None,
                task_id: task,
                text: Some(text.into()),
                bundle: None,
                mode: None,
                model: None,
                effort: None,
                carried_plan: None,
                read_only: false,
            },
            revision,
        )
    };
    let receipt = f
        .hub
        .admit(&Caller::local_owner(), resume("Checks failed"))
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
    let queued = edit(
        Command::QueueContinuation {
            task_id: task,
            text: "Checks failed".into(),
            bundle: None,
            authorization: QueueAuthorization::AutoStart,
        },
        revision,
    );
    let receipt = f.hub.admit(&Caller::local_owner(), queued).await;
    assert_eq!(receipt.status, ReceiptStatus::Rejected, "{receipt:?}");
    assert_eq!(run_of(&f, run).state, RunState::ReconciliationRequired);
    f.close().await;
}

/// Cut off before its agent had a session, there is nothing to go back to:
/// the new one is given the request again, not just "carry on".
#[tokio::test]
async fn a_task_cut_off_before_its_session_began_is_given_its_request_again() {
    let Cut {
        f,
        task,
        run,
        _group,
        ..
    } = settled(0, QueueAuthorization::AskBeforeStart).await;
    f.hub
        .write(|tx| {
            let mut run: Run = tx.read().require("run", run)?;
            run.native_session = None;
            tx.put("run", run.run_id, &run)
        })
        .unwrap();
    let asked: (String, Option<Box<protocol::annotation::AnnotationBundle>>) =
        f.hub.read(|r| r.require("prompt", task)).unwrap();
    assert!(!asked.0.is_empty());
    let starts = f.harness.specs.lock().unwrap().len();
    let receipt = reply(&f, task, "Carry on").await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let spec = next_spec(&f, starts).await;
    assert_eq!(spec.resume_session, None);
    assert!(spec.prompt.text.contains(&asked.0), "{}", spec.prompt.text);
    assert!(spec.prompt.text.ends_with("Carry on"));
    f.close().await;
}

/// A question asked beside a finished task is asked again as one, and never
/// turned into work.
#[tokio::test]
async fn a_side_question_a_restart_cut_off_is_asked_again_read_only() {
    let group = Group::new();
    let backend = Arc::new(Backend::default());
    let f = Fixture::with(|b| b.sandboxes(backend.clone())).await;
    let project = f.project().await;
    let task = finished(&f, project).await;
    allow_ask(&f);
    *f.harness.controls.run_group.lock().unwrap() = Some(group.dir.clone());
    let ask = |f: &Fixture, text: &str| {
        edit(
            Command::ResumeTask {
                observed_reply: None,
                harness: None,
                task_id: task,
                text: Some(text.into()),
                bundle: None,
                mode: None,
                model: None,
                effort: None,
                carried_plan: None,
                read_only: true,
            },
            task_of(f, task).revision,
        )
    };
    let receipt = f
        .hub
        .submit(&Caller::local_owner(), ask(&f, "What changed?"))
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let side = run_started(&f, task).await;
    session(&f, side, "native-earlier").await;
    group.populated(false);
    let f = crashed(f).await;
    assert!(run_of(&f, side).nothing_running);
    assert!(offer(&f, task).is_some());

    let starts = f.harness.specs.lock().unwrap().len();
    let receipt = f
        .hub
        .submit(&Caller::local_owner(), ask(&f, "Carry on"))
        .await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    next_spec(&f, starts).await;
    let next = run_started(&f, task).await;
    assert!(!run_of(&f, next).holds_writer);
    session(&f, next, "native-earlier").await;
    complete(&f, next).await;
    assert_eq!(task_of(&f, task).state, TaskState::Completed);
    assert_eq!(run_of(&f, side).state, RunState::Interrupted);
    f.close().await;
}
