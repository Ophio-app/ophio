// SPDX-License-Identifier: Apache-2.0
//! A reminder whose agent closed before it did anything is sent once more.
//! Anything that may have had an effect, or that the person did, ends it.
use super::*;
use crate::followups::{FOLLOWUP, Followup, wake_key};
use ports::{Clock, HarnessEvent, RunExit};

const REASON: &str = "the build has finished";

struct Woken {
    f: Fixture,
    project: ProjectId,
    task: TaskId,
    run: RunId,
    sent: Followup,
}

/// A finished task whose agent asked for a wake, and the turn it started.
async fn woken() -> Woken {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (task, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let first = run_started(&f, task).await;
    exit(&f, task, first, RunExit::Completed).await;
    let sent = ask_to_be_woken(&f, task);
    f.clock.advance(Duration::from_secs(60));
    let run = delivered(&f, task, first).await;
    Woken {
        f,
        project,
        task,
        run,
        sent,
    }
}

fn ask_to_be_woken(f: &Fixture, task_id: TaskId) -> Followup {
    let now = f.clock.now();
    let text = format!("{} {REASON}\nCheck on it now.", crate::watching::WAKE);
    let wake = Followup::wake(task_id, text, Timestamp(now.0 + 60_000), now);
    f.hub
        .write(|tx| {
            wake.put(tx)?;
            let mut task: Task = tx.read().require("task", task_id)?;
            task.wake = Some(TaskWake {
                at: wake.due_at,
                reason: REASON.into(),
                person_reason: Some("Waiting for the build".into()),
                answer: false,
            });
            tx.put("task", task_id, &task)
        })
        .unwrap();
    wake
}

async fn delivered(f: &Fixture, task_id: TaskId, before: RunId) -> RunId {
    f.hub.pass_on_followups().await.unwrap();
    super::watch_tests::until("the wake started a turn", || {
        task_of(f, task_id).current_run != Some(before) && pending(f, task_id).is_none()
    })
    .await;
    run_started(f, task_id).await
}

async fn exit(f: &Fixture, task_id: TaskId, run_id: RunId, exit: RunExit) {
    f.harness
        .emit(
            run_id,
            HarnessEvent::Exited {
                exit,
                outcome: None,
            },
        )
        .await;
    super::watch_tests::until("the turn and its cleanup finished", || {
        let run: Run = f.hub.read(|r| r.require("run", run_id)).unwrap();
        run.state.is_terminal()
            && !crate::runs::still_finishing(&run)
            && !matches!(
                task_of(f, task_id).state,
                TaskState::Working | TaskState::Dispatching
            )
    })
    .await;
}

fn failed() -> RunExit {
    RunExit::Failed {
        reason: "The connection to its tools closed.".into(),
    }
}

fn task_of(f: &Fixture, task_id: TaskId) -> Task {
    f.hub.read(|r| r.require("task", task_id)).unwrap()
}

fn pending(f: &Fixture, task_id: TaskId) -> Option<Followup> {
    f.hub.read(|r| r.get(FOLLOWUP, wake_key(task_id))).unwrap()
}

fn failures(f: &Fixture, task_id: TaskId) -> usize {
    f.hub
        .read(|r| r.list::<AttentionItem>("attention"))
        .unwrap()
        .into_iter()
        .filter(|a| a.task_id == Some(task_id) && a.kind == AttentionKind::Failure)
        .count()
}

fn notes(f: &Fixture, task_id: TaskId) -> usize {
    let (items, _) = f.hub.read(|r| r.timeline(task_id, None, 200)).unwrap();
    items
        .iter()
        .filter(|i| {
            matches!(&i.item, TimelineBody::Note { text, .. } if text == crate::wake_retry::NOTE)
        })
        .count()
}

fn step(status: ActivityStatus, not_executed: bool) -> HarnessEvent {
    HarnessEvent::Activity {
        key: "step-1".into(),
        tool: "Bash".into(),
        summary: "Check the build".into(),
        status,
        detail: None,
        evidence: not_executed.then(|| ports::ActivityEvidence {
            not_executed: true,
            ..Default::default()
        }),
    }
}

impl Woken {
    async fn fail(&self) {
        exit(&self.f, self.task, self.run, failed()).await;
    }

    /// The failure is the person's to know of, and nothing is sent again.
    async fn told(self, why: &str) {
        assert!(pending(&self.f, self.task).is_none(), "{why}: sent again");
        assert_eq!(task_of(&self.f, self.task).wake, None, "{why}");
        assert_eq!(notes(&self.f, self.task), 0, "{why}");
        assert_eq!(failures(&self.f, self.task), 1, "{why}: no alert");
        assert!(
            super::watch_tests::queue(&self.f, self.project).paused,
            "{why}: Next up went on"
        );
        self.f.close().await;
    }
}

#[tokio::test]
async fn a_wake_that_did_nothing_is_sent_once_more_and_then_the_person_hears() {
    let w = woken().await;
    w.fail().await;
    let again = pending(&w.f, w.task).expect("the reminder is kept");
    assert_ne!(again.command_id, w.sent.command_id);
    assert_eq!(again.text, w.sent.text);
    assert!(again.retried);
    assert_eq!(again.due_at, Timestamp(w.f.clock.now().0 + 60_000));
    let task = task_of(&w.f, w.task);
    assert_eq!(task.state, TaskState::Failed);
    let wake = task.wake.expect("the task shows it is waiting");
    assert_eq!(wake.at, again.due_at);
    assert_eq!(wake.person_reason.as_deref(), Some("Waiting for the build"));
    assert_eq!(notes(&w.f, w.task), 1);
    assert_eq!(failures(&w.f, w.task), 0, "nothing for the person yet");
    assert!(!super::watch_tests::queue(&w.f, w.project).paused);

    // Not before its minute is up.
    assert_eq!(w.f.hub.pass_on_followups().await.unwrap(), 0);
    w.f.clock.advance(Duration::from_secs(60));
    let second = delivered(&w.f, w.task, w.run).await;
    assert_eq!(task_of(&w.f, w.task).wake, None);
    let last = w.f.harness.specs.lock().unwrap().last().unwrap().clone();
    assert!(last.prompt.text.starts_with(&w.sent.text));

    exit(&w.f, w.task, second, failed()).await;
    assert!(pending(&w.f, w.task).is_none(), "only one more try");
    assert_eq!(task_of(&w.f, w.task).wake, None);
    assert_eq!(notes(&w.f, w.task), 1);
    assert_eq!(failures(&w.f, w.task), 1);
    assert!(super::watch_tests::queue(&w.f, w.project).paused);
    w.f.close().await;
}

#[tokio::test]
async fn a_second_try_that_works_leaves_nothing_behind() {
    let w = woken().await;
    w.fail().await;
    w.f.clock.advance(Duration::from_secs(60));
    let second = delivered(&w.f, w.task, w.run).await;
    exit(&w.f, w.task, second, RunExit::Completed).await;
    assert!(pending(&w.f, w.task).is_none());
    assert_eq!(failures(&w.f, w.task), 0);
    assert_eq!(task_of(&w.f, w.task).state, TaskState::Completed);
    w.f.close().await;
}

#[tokio::test]
async fn a_step_the_agent_says_never_ran_does_not_count_as_work() {
    let w = woken().await;
    w.f.harness
        .emit(w.run, step(ActivityStatus::Running, false))
        .await;
    w.f.harness
        .emit(w.run, step(ActivityStatus::Failed, true))
        .await;
    w.fail().await;
    assert!(pending(&w.f, w.task).is_some());
    w.f.close().await;

    let w = woken().await;
    w.f.harness
        .emit(w.run, step(ActivityStatus::Failed, false))
        .await;
    w.f.harness
        .emit(
            w.run,
            HarnessEvent::ActivitiesNotExecuted {
                keys: vec!["step-1".into()],
            },
        )
        .await;
    w.fail().await;
    assert!(pending(&w.f, w.task).is_some());
    w.f.close().await;
}

#[tokio::test]
async fn a_step_that_may_have_run_ends_it() {
    for status in [
        ActivityStatus::Running,
        ActivityStatus::Succeeded,
        ActivityStatus::Failed,
        ActivityStatus::Unknown,
    ] {
        let w = woken().await;
        w.f.harness.emit(w.run, step(status, false)).await;
        w.fail().await;
        w.told(&format!("a step that is {status:?}")).await;
    }
}

#[tokio::test]
async fn a_newer_wake_takes_its_place() {
    let w = woken().await;
    let newer = ask_to_be_woken(&w.f, w.task);
    w.fail().await;
    let kept = pending(&w.f, w.task).unwrap();
    assert_eq!(kept.command_id, newer.command_id);
    assert!(!kept.retried);
    assert_eq!(notes(&w.f, w.task), 0);
    assert_eq!(failures(&w.f, w.task), 1);
    w.f.close().await;
}

#[tokio::test]
async fn an_agent_out_of_usage_is_not_woken_again() {
    let w = woken().await;
    let harness = task_of(&w.f, w.task).harness;
    w.f.hub
        .write(|tx| {
            let mut infos: Vec<protocol::capability::HarnessInfo> =
                tx.read().require("meta", crate::CATALOG)?;
            let info = infos.iter_mut().find(|i| i.kind == harness).unwrap();
            info.usage_limit = Some(protocol::capability::UsageLimit {
                resets_at: None,
                reached_at: Timestamp(0),
            });
            tx.put("meta", crate::CATALOG, &infos)
        })
        .unwrap();
    w.fail().await;
    w.told("out of usage").await;
}

#[tokio::test]
async fn a_turn_the_person_started_is_theirs_to_hear_about() {
    let w = woken().await;
    exit(&w.f, w.task, w.run, RunExit::Completed).await;
    let task = task_of(&w.f, w.task);
    let receipt =
        w.f.hub
            .submit(
                &Caller::local_owner(),
                edit(
                    Command::ResumeTask {
                        observed_reply: None,
                        harness: None,
                        task_id: w.task,
                        text: Some("Carry on".into()),
                        bundle: None,
                        mode: None,
                        carried_plan: None,
                        read_only: false,
                        model: None,
                        effort: None,
                    },
                    task.revision,
                ),
            )
            .await;
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    let run = run_started(&w.f, w.task).await;
    assert_ne!(run, w.run);
    exit(&w.f, w.task, run, failed()).await;
    w.told("the person's own turn").await;
}

#[tokio::test]
async fn stop_ends_the_wait_for_the_second_try() {
    let w = woken().await;
    w.fail().await;
    assert!(pending(&w.f, w.task).is_some());
    let task = task_of(&w.f, w.task);
    let receipt =
        w.f.hub
            .submit(
                &Caller::local_owner(),
                edit(
                    Command::StopTask {
                        task_id: w.task,
                        force: false,
                    },
                    task.revision,
                ),
            )
            .await;
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    assert!(pending(&w.f, w.task).is_none());
    assert_eq!(task_of(&w.f, w.task).wake, None);
    w.f.close().await;
}

#[test]
fn a_followup_written_before_this_reads_as_not_yet_retried() {
    let now = Timestamp(1);
    let wake = Followup::wake(TaskId::new(), "x".into(), now, now);
    let json = serde_json::to_value(&wake).unwrap();
    assert!(json.get("retried").is_none());
    assert!(!serde_json::from_value::<Followup>(json).unwrap().retried);
}
