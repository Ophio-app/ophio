// SPDX-License-Identifier: Apache-2.0
//! What a phone coming back is sent: only what changed, and always enough to
//! end where a phone that never left is.
use super::*;
use crate::api::Backlog;
use ports::HarnessEvent;
use protocol::fast_load::Resumed;
use std::collections::{BTreeMap, HashSet};

/// The tasks and runs a phone holds.
#[derive(Debug, Clone, Default, PartialEq)]
struct Held {
    tasks: BTreeMap<TaskId, Task>,
    runs: BTreeMap<RunId, Run>,
}
impl Held {
    fn of(snapshot: &Snapshot) -> Self {
        Self {
            tasks: (snapshot.tasks.iter())
                .map(|t| (t.task_id, t.clone()))
                .collect(),
            runs: snapshot
                .runs
                .iter()
                .map(|r| (r.run_id, r.clone()))
                .collect(),
        }
    }
    fn apply(&mut self, event: &Event) {
        match event {
            Event::TaskUpserted { task } => {
                self.tasks.insert(task.task_id, task.clone());
            }
            Event::RunUpserted { run } => {
                self.runs.insert(run.run_id, (**run).clone());
            }
            _ => {}
        }
    }
    /// As the phone rebuilds its lists: what it is sent, and what it is told
    /// it holds already.
    fn resumed(&self, answer: &Resumed) -> Self {
        let mut now = Self::of(&answer.snapshot);
        for id in &answer.same_tasks {
            let held = self.tasks.get(id).expect("told it holds this task");
            assert!(now.tasks.insert(*id, held.clone()).is_none());
        }
        for id in &answer.same_runs {
            let held = self.runs.get(id).expect("told it holds this run");
            assert!(now.runs.insert(*id, held.clone()).is_none());
        }
        now
    }
}

async fn snapshot(f: &Fixture, caller: &Caller) -> Snapshot {
    let query = Query::Snapshot {
        reads_withheld: Some(true),
        account_items: true,
        schedule_digest: true,
    };
    match f.hub.query(caller, query).await.unwrap() {
        QueryData::Snapshot(snapshot) => *snapshot,
        other => panic!("{other:?}"),
    }
}
async fn resume_from(f: &Fixture, caller: &Caller, epoch: BootEpoch, seq: u64) -> Resumed {
    let query = Query::Resume {
        boot_epoch: epoch,
        seq,
        account_items: true,
        schedule_digest: true,
    };
    match f.hub.query(caller, query).await.unwrap() {
        QueryData::Resume(resumed) => *resumed,
        other => panic!("{other:?}"),
    }
}
async fn resume(f: &Fixture, caller: &Caller, seq: u64) -> Resumed {
    resume_from(f, caller, f.hub.boot_epoch(), seq).await
}
fn is_whole(resumed: &Resumed, now: &Snapshot) -> bool {
    resumed.same_tasks.is_empty()
        && resumed.same_runs.is_empty()
        && Held::of(&resumed.snapshot) == Held::of(now)
}

fn events(f: &Fixture, after: u64) -> Vec<EventEnvelope> {
    f.hub.read(|r| Ok(r.journal(after)?.events)).unwrap()
}
fn updates(events: &[EventEnvelope]) -> (usize, usize) {
    let count = |of: fn(&Event) -> bool| events.iter().filter(|e| of(&e.event)).count();
    (
        count(|e| matches!(e, Event::TaskUpserted { .. })),
        count(|e| matches!(e, Event::RunUpserted { .. })),
    )
}

fn step(key: &str, status: ActivityStatus) -> HarnessEvent {
    HarnessEvent::Activity {
        key: key.into(),
        tool: "Bash".into(),
        summary: "Runs a check".into(),
        status,
        detail: Some("output ".repeat(200)),
        evidence: None,
    }
}

/// Another project, for a task to change while others do. Its folder is one
/// of the test's own, removed with `remove_beside`.
async fn beside(f: &Fixture, name: &str) -> ProjectId {
    let folder = f.path.with_extension(name);
    std::fs::create_dir(&folder).unwrap();
    let add = CommandEnvelope::new(Command::AddProject {
        host_path: folder.to_string_lossy().into_owned(),
        name: Some(name.into()),
    });
    let receipt = f.hub.submit(&Caller::local_owner(), add).await;
    match receipt.result {
        Some(CommandResult::ProjectAdded { project_id }) => project_id,
        other => panic!("{other:?}"),
    }
}
fn remove_beside(path: &Path, names: &[&str]) {
    for name in names {
        std::fs::remove_dir_all(path.with_extension(name)).unwrap();
    }
}

/// A task whose agent has started working, and its run.
async fn working(f: &Fixture, project: ProjectId) -> (TaskId, RunId) {
    let (task, _) = f
        .task(
            project,
            TaskPlacement::StartNow,
            &Caller::local_owner(),
            false,
        )
        .await;
    let run = (f.hub.read(|r| r.require::<Task>("task", task)).unwrap())
        .current_run
        .unwrap();
    tokio::time::timeout(WAIT, async {
        while !f.harness.runs().contains(&run) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.harness
        .emit(
            run,
            HarnessEvent::SessionStarted {
                native_session: format!("session-{run}"),
                actual_model: None,
                actual_effort: None,
                account_label: None,
            },
        )
        .await;
    f.harness.emit(run, HarnessEvent::TurnStarted).await;
    stepped(f, task, run, "first").await;
    (task, run)
}
/// Has the agent take a step, and waits until it is in the journal.
async fn stepped(f: &Fixture, task: TaskId, run: RunId, key: &str) {
    let before = f.hub.journal_head();
    f.harness
        .emit(run, step(key, ActivityStatus::Succeeded))
        .await;
    tokio::time::timeout(WAIT, async {
        while !events(f, before).iter().any(
            |e| matches!(&e.event, Event::TimelineAppended { task_id, .. } if *task_id == task),
        ) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn rename(f: &Fixture, task_id: TaskId, title: &str) {
    let command = CommandEnvelope::new(Command::RenameTask {
        task_id,
        title: title.into(),
        expected_title: None,
    });
    let revision = (f.hub.read(|r| r.require::<Task>("task", task_id)).unwrap()).revision;
    let command = CommandEnvelope {
        expected_revision: Some(revision),
        ..command
    };
    let receipt = f.hub.submit(&Caller::local_owner(), command).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
}

#[tokio::test]
async fn a_step_that_changes_nothing_else_neither_stores_nor_sends_the_task_and_run() {
    let f = Fixture::new().await;
    let project = f.project().await;
    let (task, run) = working(&f, project).await;
    let started = f.hub.journal_head();
    for n in 0..10 {
        f.clock.advance(Duration::from_secs(1));
        stepped(&f, task, run, &format!("step-{n}")).await;
    }
    let quiet = events(&f, started);
    assert_eq!(updates(&quiet), (0, 0), "{quiet:?}");
    // The task's time still follows its work, a little behind it.
    let stored = |id| f.hub.read(|r| r.require::<Task>("task", id)).unwrap();
    let before = stored(task);
    f.clock.advance(Duration::from_secs(31));
    let at = f.hub.journal_head();
    stepped(&f, task, run, "later").await;
    assert_eq!(updates(&events(&f, at)), (1, 0));
    let after = stored(task);
    assert!(after.updated_at.0 - before.updated_at.0 >= 30_000);
    assert_eq!(after.revision, before.revision);
    // A change to the run is stored and sent with the step that made it.
    let at = f.hub.journal_head();
    f.harness
        .emit(
            run,
            HarnessEvent::Child {
                lifetime: None,
                native_ref: "helper".into(),
                label: "Looks something up".into(),
                state: ChildState::Active,
            },
        )
        .await;
    stepped(&f, task, run, "after-child").await;
    let changed = events(&f, at);
    assert_eq!(updates(&changed).1, 1, "{changed:?}");
    assert_eq!(
        f.hub
            .read(|r| r.require::<Run>("run", run))
            .unwrap()
            .children
            .len(),
        1
    );
    f.close().await;
}

#[tokio::test]
async fn phones_are_told_they_can_load_fast() {
    let f = Fixture::new().await;
    let features = f.hub.capabilities().await.features;
    assert!((features.iter()).any(|name| name == protocol::fast_load::FEATURE));
    f.close().await;
}

#[tokio::test]
async fn a_returning_phone_is_sent_what_changed_and_told_of_the_rest() {
    let f = Fixture::new().await;
    let phone = f.device().await;
    let project = f.project().await;
    let (quiet, quiet_run) = working(&f, project).await;
    let (busy, _) = working(&f, beside(&f, "busy").await).await;
    let (gone, gone_run) = working(&f, beside(&f, "gone").await).await;
    f.hub
        .finish_run(gone_run, RunState::Completed, None)
        .unwrap();
    let kept = snapshot(&f, &phone).await;
    let held = Held::of(&kept);

    // Nothing happened: everything is named, nothing is sent.
    let same = resume(&f, &phone, kept.journal_head).await;
    assert!(same.snapshot.tasks.is_empty() && same.snapshot.runs.is_empty());
    assert_eq!(held.resumed(&same), held);

    rename(&f, busy, "Renamed while away").await;
    let archive = f
        .hub
        .submit(
            &Caller::local_owner(),
            CommandEnvelope {
                expected_revision: Some(
                    (f.hub.read(|r| r.require::<Task>("task", gone)).unwrap()).revision,
                ),
                ..CommandEnvelope::new(Command::ArchiveTask { task_id: gone })
            },
        )
        .await;
    assert_eq!(archive.status, ReceiptStatus::Accepted, "{archive:?}");
    let (new, _) = working(&f, beside(&f, "new").await).await;

    let now = snapshot(&f, &phone).await;
    let back = resume(&f, &phone, kept.journal_head).await;
    assert_eq!(held.resumed(&back), Held::of(&now));
    assert!(back.same_tasks.contains(&quiet) && back.same_runs.contains(&quiet_run));
    let sent: HashSet<TaskId> = back.snapshot.tasks.iter().map(|t| t.task_id).collect();
    assert!(sent.contains(&busy) && sent.contains(&new) && !sent.contains(&quiet));
    assert!(!back.same_tasks.contains(&gone), "it changed while away");
    // Everything besides the lists is there as ever.
    assert_eq!(back.snapshot.projects, now.projects);
    assert_eq!(back.snapshot.attention, now.attention);
    assert_eq!(back.snapshot.journal_head, now.journal_head);
    let path = f.path.clone();
    f.close().await;
    remove_beside(&path, &["busy", "gone", "new"]);
}

#[tokio::test]
async fn a_position_this_start_cannot_vouch_for_is_answered_whole() {
    let f = Fixture::new().await;
    let phone = f.device().await;
    let project = f.project().await;
    working(&f, project).await;
    let now = snapshot(&f, &phone).await;
    let seq = now.journal_head;
    assert!(!is_whole(&resume(&f, &phone, seq).await, &now));
    // Another start's position, one from the future, and callers whose view
    // isn't kept track of.
    assert!(is_whole(
        &resume_from(&f, &phone, BootEpoch::new(), seq).await,
        &now
    ));
    assert!(is_whole(&resume(&f, &phone, seq + 1).await, &now));
    assert!(is_whole(
        &resume(&f, &Caller::local_owner(), seq).await,
        &now
    ));
    let query = Query::Resume {
        boot_epoch: f.hub.boot_epoch(),
        seq,
        account_items: true,
        schedule_digest: true,
    };
    let QueryData::Resume(agent) = f.hub.agent_query(&phone, query).await.unwrap() else {
        panic!("resume expected");
    };
    assert!(agent.same_tasks.is_empty() && agent.same_runs.is_empty());

    // The journal goes on after a restart, but what it did before is unknown.
    let epoch = f.hub.boot_epoch();
    let f = f.reopened(|builder| builder).await;
    let now = snapshot(&f, &phone).await;
    assert_ne!(epoch, f.hub.boot_epoch());
    assert!(is_whole(&resume_from(&f, &phone, epoch, seq).await, &now));
    assert!(is_whole(&resume(&f, &phone, seq).await, &now));
    f.close().await;
}

#[tokio::test]
async fn a_phone_whose_access_changed_is_sent_everything() {
    let f = Fixture::new().await;
    let manager = f.device().await;
    let phone = pair(&f.hub, 2).await;
    let Principal::Device { device_id } = phone.principal else {
        unreachable!()
    };
    let project = f.project().await;
    working(&f, project).await;
    let kept = snapshot(&f, &phone).await;
    let set = CommandEnvelope::new(Command::SetDeviceGrants {
        device_id,
        expected: Some(domain::grants::device_defaults()),
        grants: domain::grants::manager_defaults(),
    });
    let receipt = f.hub.submit(&manager, set).await;
    assert_eq!(receipt.status, ReceiptStatus::Accepted, "{receipt:?}");
    let phone = Caller {
        principal: phone.principal,
        grants: domain::grants::manager_defaults(),
    };
    let now = snapshot(&f, &phone).await;
    assert!(is_whole(&resume(&f, &phone, kept.journal_head).await, &now));
    // Even from a position after the change, which the phone may have reached
    // over the connection it already had, without the records reread.
    assert!(is_whole(&resume(&f, &phone, now.journal_head).await, &now));
    // The other phone's access is as it was.
    assert!(!is_whole(
        &resume(&f, &manager, now.journal_head).await,
        &snapshot(&f, &manager).await
    ));
    f.close().await;
}

#[tokio::test]
async fn a_record_changed_without_an_event_is_sent_until_one_tells_of_it() {
    let f = Fixture::new().await;
    let phone = f.device().await;
    let project = f.project().await;
    let (task_id, _) = working(&f, project).await;
    f.hub
        .write(|tx| {
            let mut task: Task = tx.read().require("task", task_id)?;
            task.title = "Changed quietly".into();
            tx.put("task", task_id, &task)
        })
        .unwrap();
    let head = f.hub.journal_head();
    let back = resume(&f, &phone, head).await;
    assert!((back.snapshot.tasks.iter()).any(|t| t.title == "Changed quietly"));
    rename(&f, task_id, "Changed aloud").await;
    let back = resume(&f, &phone, f.hub.journal_head()).await;
    assert_eq!(back.same_tasks, [task_id]);
    f.close().await;
}

/// Pages through a replay as a connection does.
async fn replay(f: &Fixture, caller: &Caller, after: u64, brief: bool) -> Vec<EventEnvelope> {
    const PAGE: usize = 3;
    let head = f.hub.journal_head();
    let skip = f.hub.superseded(after, head).await.unwrap();
    let mut events = Vec::new();
    let mut cursor = after;
    while cursor < head {
        let (page, through) = if brief {
            f.hub
                .backlog_without(caller, cursor, head, PAGE, &skip, false)
                .await
        } else {
            f.hub.backlog(caller, cursor, head, PAGE).await
        }
        .unwrap();
        let Backlog::Events(page) = page else {
            panic!("gap")
        };
        assert!(page.len() <= PAGE && through > cursor);
        events.extend(page.iter().map(|e| (**e).clone()));
        cursor = through;
    }
    events
}
/// Checks that a brief replay from `after` leads where the full one does.
async fn leads_to_the_same(f: &Fixture, caller: &Caller, after: u64) -> (usize, usize) {
    let full = replay(f, caller, after, false).await;
    let brief = replay(f, caller, after, true).await;
    let end = |events: &[EventEnvelope]| {
        let mut held = Held::default();
        for event in events {
            held.apply(&event.event);
        }
        held
    };
    assert_eq!(end(&full), end(&brief));
    let others = |events: &[EventEnvelope]| -> Vec<EventEnvelope> {
        (events.iter())
            .filter(|e| store::RecordId::told_by(&e.event).is_none())
            .cloned()
            .collect()
    };
    assert_eq!(others(&full), others(&brief));
    assert!(brief.is_sorted_by_key(|e| e.seq));
    // Exactly the first and the last of each record.
    let mut told: std::collections::HashMap<store::RecordId, Vec<u64>> = Default::default();
    for event in &full {
        if let Some(record) = store::RecordId::told_by(&event.event) {
            told.entry(record).or_default().push(event.seq);
        }
    }
    let expected: HashSet<u64> = (told.values())
        .flat_map(|seqs| [seqs[0], seqs[seqs.len() - 1]])
        .collect();
    let sent: HashSet<u64> = (brief.iter())
        .filter(|e| store::RecordId::told_by(&e.event).is_some())
        .map(|e| e.seq)
        .collect();
    assert_eq!(sent, expected);
    (full.len(), brief.len())
}

#[tokio::test]
async fn a_brief_replay_ends_where_the_full_one_does_across_a_restart() {
    let f = Fixture::new().await;
    let phone = f.device().await;
    let before = f.hub.journal_head();
    let project = f.project().await;
    let (first, first_run) = working(&f, project).await;
    let (second, _) = working(&f, beside(&f, "second").await).await;
    let middle = f.hub.journal_head();
    for n in 0..6 {
        rename(&f, first, &format!("First {n}")).await;
        rename(&f, second, &format!("Second {n}")).await;
        stepped(&f, first, first_run, &format!("step-{n}")).await;
    }
    let (full, brief) = leads_to_the_same(&f, &phone, before).await;
    assert!(brief < full, "{brief} of {full}");
    leads_to_the_same(&f, &phone, middle).await;
    leads_to_the_same(&f, &phone, f.hub.journal_head()).await;

    // Part of the range is only in the journal, part noted by this start.
    let f = f.reopened(|builder| builder).await;
    for n in 0..3 {
        rename(&f, second, &format!("Second again {n}")).await;
    }
    for after in [0, before, middle, f.hub.journal_head() - 2] {
        leads_to_the_same(&f, &phone, after).await;
    }
    let path = f.path.clone();
    f.close().await;
    remove_beside(&path, &["second"]);
}

#[tokio::test]
async fn a_returning_phone_is_told_a_folder_shows_only_some_files_but_not_which() {
    let library = Arc::new(FakeLibrary::default());
    let f = Fixture::with(|builder| builder.library(library)).await;
    let phone = f.device().await;
    let root = |only: Option<Vec<String>>| ports::RootSpec {
        root_id: LibraryRootId::new(),
        label: "Agent files".into(),
        path: f.path.clone(),
        kind: protocol::library::RootKind::Notes,
        writable: false,
        project_id: None,
        harness: None,
        only,
    };
    f.hub
        .set_library_roots(vec![
            root(Some((0..500).map(|n| format!("notes/{n}.md")).collect())),
            root(None),
        ])
        .await
        .unwrap();
    let now = snapshot(&f, &phone).await;
    let back = resume(&f, &phone, now.journal_head).await;
    assert_eq!(back.snapshot.library_roots.len(), now.library_roots.len());
    for (sent, whole) in std::iter::zip(&back.snapshot.library_roots, &now.library_roots) {
        assert_eq!(sent.root_id, whole.root_id);
        assert_eq!(sent.only.is_some(), whole.only.is_some());
        assert!(sent.only.as_ref().is_none_or(Vec::is_empty));
    }
    f.close().await;
}
