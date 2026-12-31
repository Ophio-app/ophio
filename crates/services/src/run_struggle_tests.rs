// SPDX-License-Identifier: Apache-2.0
use super::*;

async fn start(f: &Fixture) -> (TaskId, RunId) {
    let (task, _) = f
        .task(
            f.project().await,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run = run_started(f, task).await;
    (task, run)
}

fn activity(
    tx: &mut store::Write<'_>,
    (task_id, run_id): (TaskId, RunId),
    row: ActivityRow<'_>,
) -> store::Result<()> {
    activity_with(tx, (task_id, run_id), row, None)
}

type ActivityRow<'a> = (
    Option<&'a str>,
    &'a str,
    ActivityStatus,
    Option<&'a str>,
    Option<NotRun>,
);

fn activity_with(
    tx: &mut store::Write<'_>,
    (task_id, run_id): (TaskId, RunId),
    (key, tool, status, detail, not_run): ActivityRow<'_>,
    call: Option<ActivityCall>,
) -> store::Result<()> {
    tx.emit(Event::TimelineAppended {
        task_id,
        item: TimelineItem {
            seq: 0,
            at: Timestamp(0),
            run_id: Some(run_id),
            item: TimelineBody::Activity {
                tool: tool.into(),
                call,
                summary: "Activity".into(),
                status,
                detail: detail.map(str::to_owned),
                detail_bytes: None,
                key: key.map(str::to_owned),
                not_run,
            },
        },
    })?;
    Ok(())
}

async fn recorded(f: &Fixture, run_id: RunId) -> Run {
    let QueryData::Run { run, .. } = f
        .hub
        .query(&Caller::local_owner(), Query::Run { run_id })
        .await
        .unwrap()
    else {
        panic!("expected a run");
    };
    *run
}

#[tokio::test]
async fn receipt_struggle_counts_actual_calls_not_updates_denials_checks_or_stop_echoes() {
    use ActivityStatus::{Failed, Running, Succeeded, Unknown};
    let f = Fixture::new().await;
    let ids @ (task, run) = start(&f).await;
    assert!(
        f.hub
            .capabilities()
            .await
            .features
            .iter()
            .any(|feature| feature == RUN_STRUGGLE_FEATURE)
    );
    f.hub
        .write(|tx| {
            for row in [
                (Some("1"), "Read", Running, None, None),
                (Some("1"), "Read", Failed, None, None),
                (Some("2"), "Read", Failed, None, None),
                (Some("3"), "Read", Failed, None, None),
                (None, "Search", Failed, None, None),
                (Some("running"), "Read", Running, None, None),
                (Some("unknown"), "Read", Unknown, None, None),
                (Some("success"), "Read", Failed, None, None),
                (Some("success"), "Read", Succeeded, None, None),
                (Some("denied"), "Read", Failed, None, Some(NotRun::Denied)),
                (Some("late-denial"), "Read", Failed, None, None),
                (
                    Some("cancelled"),
                    "Read",
                    Failed,
                    None,
                    Some(NotRun::Stopped),
                ),
            ] {
                activity(tx, ids, row)?;
            }
            activity_with(
                tx,
                ids,
                (Some("1"), "Read", Failed, None, None),
                crate::run_struggle::capture(ports::ActivityEvidence {
                    output: Some("File was not found".into()),
                    ..Default::default()
                }),
            )?;
            crate::run_struggle::mark_not_executed(tx, run, vec!["late-denial".into()])?;
            activity_with(
                tx,
                ids,
                (Some("check"), "Bash", Running, None, None),
                crate::run_struggle::capture(ports::ActivityEvidence {
                    command: Some("cd client\nnpm test".into()),
                    ..Default::default()
                }),
            )?;
            activity(tx, ids, (Some("check"), "Bash", Failed, None, None))?;
            // A check can have only a terminal update; a native decline may not have an Ophio approval.
            for (key, evidence) in [
                (
                    "check2",
                    ports::ActivityEvidence {
                        command: Some("cargo clippy".into()),
                        ..Default::default()
                    },
                ),
                (
                    "native-refusal",
                    ports::ActivityEvidence {
                        not_executed: true,
                        ..Default::default()
                    },
                ),
            ] {
                activity_with(
                    tx,
                    ids,
                    (Some(key), "Bash", Failed, None, None),
                    crate::run_struggle::capture(evidence),
                )?;
            }
            activity(
                tx,
                (task, RunId::new()),
                (Some("outsider"), "Read", Failed, None, None),
            )?;
            crate::run_struggle::mark_stopped(tx, run)?;
            activity(tx, ids, (Some("echo"), "Bash", Failed, None, None))?;
            // A second Stop cannot move the first boundary.
            crate::run_struggle::mark_stopped(tx, run)
        })
        .unwrap();
    assert!(
        recorded(&f, run)
            .await
            .outcome
            .is_none_or(|o| o.struggle.is_none())
    );
    f.hub.finish_run(run, RunState::Interrupted, None).unwrap();
    let ended = recorded(&f, run).await;
    assert_eq!(ended.state, RunState::Interrupted);
    assert_eq!(
        ended.outcome.unwrap().struggle,
        Some(RunStruggle {
            failed_calls: 4,
            failures: vec![
                RunFailure {
                    label: "Read".into(),
                    count: 3,
                    excerpt: Some("File was not found".into())
                },
                RunFailure {
                    label: "Search".into(),
                    count: 1,
                    excerpt: None
                },
            ],
        })
    );
    f.close().await;
}

#[tokio::test]
async fn receipt_struggle_paginates_exact_counts_but_bounds_visible_groups_and_excerpts() {
    let f = Fixture::new().await;
    let ids @ (_, run) = start(&f).await;
    f.hub
        .write(|tx| {
            // Each newest page by itself would miss older calls and double count a replay.
            let long = crate::run_struggle::capture(ports::ActivityEvidence {
                output: Some("é".repeat(600)),
                ..Default::default()
            });
            for i in 0..180 {
                let key = format!("call-{i}");
                let tool = format!("Tool{}", i % 9);
                activity_with(
                    tx,
                    ids,
                    (Some(&key), &tool, ActivityStatus::Failed, None, None),
                    long.clone(),
                )?;
            }
            activity(
                tx,
                ids,
                (Some("call-0"), "Tool0", ActivityStatus::Failed, None, None),
            )
        })
        .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let summary = recorded(&f, run).await.outcome.unwrap().struggle.unwrap();
    assert_eq!(summary.failed_calls, 180);
    assert_eq!(summary.failures.len(), 4);
    for group in summary.failures {
        assert_eq!(group.count, 20);
        assert!(group.excerpt.unwrap().len() <= 112);
    }
    f.close().await;
}

#[tokio::test]
async fn receipt_struggle_keeps_quiet_and_legacy_runs_without_a_summary() {
    for old in [false, true] {
        let f = Fixture::new().await;
        let ids @ (_, run) = start(&f).await;
        f.hub
            .write(|tx| {
                if old {
                    tx.delete(crate::run_struggle::WINDOW, run)?;
                }
                // Old history stays quiet even if it would meet the new rule.
                for i in 0..if old { 5 } else { 1 } {
                    activity(
                        tx,
                        ids,
                        (
                            Some(&i.to_string()),
                            "Read",
                            ActivityStatus::Failed,
                            None,
                            None,
                        ),
                    )?;
                }
                Ok(())
            })
            .unwrap();
        f.hub.finish_run(run, RunState::Completed, None).unwrap();
        assert!(
            recorded(&f, run)
                .await
                .outcome
                .is_none_or(|o| o.struggle.is_none())
        );
        f.close().await;
    }
}

#[tokio::test]
async fn finished_chat_turn_stores_its_receipt_summary_in_the_timeline() {
    let f = Fixture::new().await;
    let ids @ (chat, run) = start(&f).await;
    f.hub
        .write(|tx| {
            let mut task: Task = tx.read().require("task", chat)?;
            task.conversation = true;
            tx.put("task", chat, &task)?;
            for id in ["edit-1", "edit-2", "edit-3"] {
                activity(
                    tx,
                    ids,
                    (Some(id), "Edit", ActivityStatus::Failed, None, None),
                )?;
            }
            Ok(())
        })
        .unwrap();
    f.hub.finish_run(run, RunState::Completed, None).unwrap();
    let receipt = recorded(&f, run).await.outcome.unwrap().struggle.unwrap();
    let (rows, _) = f.hub.read(|r| r.timeline(chat, None, 10)).unwrap();
    assert!(rows.iter().any(|row| matches!(
        &row.item,
        TimelineBody::RunEnded { run_id, struggle: Some(summary), .. }
            if *run_id == run && *summary == receipt
    )));
    f.close().await;
}

#[tokio::test]
async fn receipt_struggle_distinguishes_retries_from_different_commands() {
    for scripts in [
        [
            "npm run dev",
            "npm run dev -- --host",
            "npm run dev -- --port 1234",
        ],
        ["npm run dev", "npm run dev", "npm run dev"],
    ] {
        let f = Fixture::new().await;
        let ids @ (_, run) = start(&f).await;
        f.hub
            .write(|tx| {
                for (i, script) in scripts.iter().enumerate() {
                    let key = i.to_string();
                    activity_with(
                        tx,
                        ids,
                        (Some(&key), "Bash", ActivityStatus::Running, None, None),
                        crate::run_struggle::capture(ports::ActivityEvidence {
                            command: Some((*script).into()),
                            ..Default::default()
                        }),
                    )?;
                    activity_with(
                        tx,
                        ids,
                        (Some(&key), "Bash", ActivityStatus::Failed, None, None),
                        crate::run_struggle::capture(ports::ActivityEvidence {
                            output: Some("Port is already in use".into()),
                            ..Default::default()
                        }),
                    )?;
                }
                Ok(())
            })
            .unwrap();
        f.hub.finish_run(run, RunState::Completed, None).unwrap();
        let struggle = recorded(&f, run).await.outcome.and_then(|o| o.struggle);
        if scripts[0] == scripts[1] {
            assert_eq!(
                struggle.unwrap(),
                RunStruggle {
                    failed_calls: 3,
                    failures: vec![RunFailure {
                        label: "npm run dev".into(),
                        count: 3,
                        excerpt: Some("Port is already in use".into())
                    }],
                }
            );
        } else {
            assert!(struggle.is_none());
        }
        f.close().await;
    }
}
