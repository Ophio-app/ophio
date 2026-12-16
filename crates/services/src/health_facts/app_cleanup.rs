// SPDX-License-Identifier: Apache-2.0
//! Propose only paths that Ophio itself creates and recognizes. This module
//! observes app leftovers; the staging check can forget records for confirmed
//! missing folders but does not remove files, stop processes or cancel work.

use crate::CompanionHub;
use protocol::{
    ApprovalId, PreviewId, ProtocolError, RunId, TaskId,
    health_facts::{CleanupCandidate, CleanupClass, CleanupEvidence, CleanupKind},
    model::{ApprovalState, AttentionKind, PreviewEndpoint, TaskState},
    notifications::AlertTopic,
    time::Timestamp,
};
use serde::Deserialize;
use std::collections::HashSet;

const WEEK_SECONDS: u64 = 7 * 24 * 60 * 60;
const STOPPED_PREVIEW_SECONDS: u64 = 10 * 60;

pub(super) async fn app_candidates(
    hub: &CompanionHub,
    now: Timestamp,
) -> Result<Vec<CleanupCandidate>, ProtocolError> {
    #[cfg(target_os = "linux")]
    let files = linux::collect(hub, now).await?;
    #[cfg(not(target_os = "linux"))]
    let files = std::iter::empty();
    // Opening a preview can hold the server map's lock for a moment. Do not
    // delay a report for that, and omit preview records if either map is busy.
    let active_previews = hub
        .inner
        .preview_servers
        .try_lock()
        .ok()
        .and_then(|servers| {
            let runs = hub.inner.preview_runs.try_lock().ok()?;
            Some(servers.keys().chain(runs.keys()).copied().collect())
        });
    let mut candidates = hub.read(|r| {
        let mut candidates = waiting_tasks(r, now)?;
        if let Some(active) = &active_previews {
            candidates.extend(stopped_previews(r, active, now)?);
        }
        Ok(candidates)
    })?;
    candidates.extend(files);
    #[cfg(target_os = "linux")]
    candidates.extend(super::actions::staging_candidates(hub).await?);
    Ok(candidates)
}

fn stopped_previews(
    r: &store::Read<'_>,
    active: &HashSet<PreviewId>,
    now: Timestamp,
) -> store::Result<Vec<CleanupCandidate>> {
    let mut candidates = Vec::new();
    for (id, preview) in r.entries::<PreviewEndpoint>("preview")? {
        if !preview.automatic
            || preview.reachable != Some(false)
            || preview.start.is_some()
            || id != preview.preview_id.to_string()
            || active.contains(&preview.preview_id)
        {
            continue;
        }
        let Some(idle_seconds) = preview.checked_at.and_then(|at| age(now, at)) else {
            continue;
        };
        if idle_seconds < STOPPED_PREVIEW_SECONDS {
            continue;
        }
        let Ok(url) = url::Url::parse(&preview.url) else {
            continue;
        };
        // Limit this to the loopback HTTP root addresses the finder creates.
        if url.scheme() != "http"
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            continue;
        }
        let Some(port) = crate::preview::loopback_port(&preview.url) else {
            continue;
        };
        let server_key = format!("{}:{port}", preview.project_id);
        if r.text(crate::found_previews::SERVING, server_key)?
            .is_some()
        {
            continue;
        }
        candidates.push(CleanupCandidate {
            kind: CleanupKind::FinishedPreview,
            class: CleanupClass::OphioLeftover,
            location: preview.url,
            bytes: None,
            idle_seconds,
            reason: "Ophio marked this automatic preview stopped at least ten minutes ago. This is only a saved preview entry, not a process.".into(),
            evidence: CleanupEvidence {
                preview: Some(preview.preview_id),
                ..CleanupEvidence::default()
            },
        });
    }
    Ok(candidates)
}

fn age(now: Timestamp, since: Timestamp) -> Option<u64> {
    Some(u64::try_from(now.0.checked_sub(since.0)?).ok()? / 1_000)
}

#[derive(Deserialize)]
struct WaitingTask {
    task_id: TaskId,
    title: String,
    state: TaskState,
    current_run: Option<RunId>,
    updated_at: Timestamp,
}

#[derive(Deserialize)]
struct Attention {
    kind: AttentionKind,
    approval_id: Option<ApprovalId>,
    run_id: Option<RunId>,
    created_at: Timestamp,
    resolved_at: Option<Timestamp>,
    topic: Option<AlertTopic>,
}

#[derive(Deserialize)]
struct Decision {
    task_id: TaskId,
    run_id: RunId,
    state: ApprovalState,
    requested_at: Timestamp,
    expires_at: Option<Timestamp>,
}

fn waiting_tasks(r: &store::Read<'_>, now: Timestamp) -> store::Result<Vec<CleanupCandidate>> {
    let mut candidates = Vec::new();
    for task in r.list::<WaitingTask>("task")? {
        if task.state != TaskState::AwaitingDecision
            || !age(now, task.updated_at).is_some_and(|idle| idle >= WEEK_SECONDS)
        {
            continue;
        }
        let Some(run) = task.current_run else {
            continue;
        };
        let mut waiting_age = None;
        for item in r.task_attention::<Attention>(task.task_id)? {
            if item.resolved_at.is_some() {
                continue;
            }
            let since = match item.kind {
                AttentionKind::WaitingForYou
                    if item.run_id == Some(run) && item.topic == Some(AlertTopic::NeedsYou) =>
                {
                    // General reminders can also mean slow work, a paused
                    // queue or a pull request. Only a Needs You notice tied
                    // to this waiting run corroborates the task state.
                    Some(item.created_at)
                }
                AttentionKind::Approval | AttentionKind::Question => match item.approval_id {
                    Some(id) => r.get::<Decision>("approval", id)?.and_then(|decision| {
                        (decision.task_id == task.task_id
                            && decision.run_id == run
                            && decision.state == ApprovalState::Pending
                            && decision.expires_at.is_none())
                        .then_some(decision.requested_at)
                    }),
                    None => None,
                },
                _ => None,
            };
            if let Some(idle) = since.and_then(|since| age(now, task.updated_at.max(since)))
                && idle >= WEEK_SECONDS
            {
                waiting_age = Some(waiting_age.map_or(idle, |old: u64| old.max(idle)));
            }
        }
        if let Some(idle_seconds) = waiting_age {
            candidates.push(CleanupCandidate {
                kind: CleanupKind::OldWaitingTask,
                class: CleanupClass::ProjectApproval,
                location: task.title,
                bytes: None,
                idle_seconds,
                reason: "This task has been waiting for your decision for at least a week. Review it before closing anything.".into(),
                evidence: CleanupEvidence {
                    task: Some(task.task_id),
                    ..CleanupEvidence::default()
                },
            });
        }
    }
    Ok(candidates)
}

#[cfg(target_os = "linux")]
pub(super) use linux::scratch_still_idle;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::{health_facts::fs_safety::inspect_tree, internal, scratch};
    use protocol::{
        TransferId,
        capability::HarnessKind,
        model::{Run, Task},
        queue::QueueView,
        transfer::{TransferDirection, TransferState},
    };
    use std::{
        collections::{BTreeMap, HashMap, HashSet},
        fs,
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        time::SystemTime,
    };

    const DAY_SECONDS: u64 = 24 * 60 * 60;
    const CREDENTIAL_FILE: &str = "native/antigravity-cli/antigravity-oauth-token";

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct Finished {
        task: TaskId,
        at: Timestamp,
    }

    #[derive(Default)]
    struct AppState {
        /// An absent name is an orphan. A name present without a finished
        /// owner is protected, including a collision between two task IDs.
        scratch: HashMap<String, Option<Finished>>,
        credentials: BTreeMap<TaskId, Timestamp>,
        staging: BTreeMap<TransferId, Timestamp>,
    }

    #[derive(Deserialize)]
    struct PendingTurn {
        task_id: TaskId,
    }

    #[derive(Deserialize)]
    struct TransferStatus {
        transfer_id: TransferId,
        direction: TransferDirection,
        state: TransferState,
        updated_at: Timestamp,
    }

    impl AppState {
        async fn read(hub: &CompanionHub) -> Result<Self, ProtocolError> {
            let mut live_runs: HashSet<_> = hub.inner.runs.lock().await.keys().copied().collect();
            live_runs.extend(
                hub.inner
                    .sandbox_runs
                    .lock()
                    .map_err(internal)?
                    .keys()
                    .copied(),
            );
            live_runs.extend(
                hub.inner
                    .checking_continuations
                    .lock()
                    .map_err(internal)?
                    .values()
                    .map(|claim| claim.run_id),
            );
            let locked_transfers: HashSet<_> = hub
                .inner
                .transfer_locks
                .lock()
                .map_err(internal)?
                .iter()
                .filter(|(_, claim)| claim.strong_count() > 0)
                .map(|(&id, _)| id)
                .collect();
            hub.read(|r| Self::from_store(r, &live_runs, &locked_transfers))
        }

        fn from_store(
            r: &store::Read<'_>,
            live_runs: &HashSet<RunId>,
            locked_transfers: &HashSet<TransferId>,
        ) -> store::Result<Self> {
            let mut pending: HashSet<_> = r
                .list::<QueueView>("queue")?
                .into_iter()
                .flat_map(|queue| queue.items)
                .filter(|item| item.is_pending())
                .map(|item| item.task_id)
                .collect();
            // A chat's next message and scheduled follow-ups are retained in
            // their own queues and may still need a terminal task's files.
            for kind in ["chat_turn_queue", crate::followups::FOLLOWUP] {
                pending.extend(
                    r.list::<PendingTurn>(kind)?
                        .into_iter()
                        .map(|turn| turn.task_id),
                );
            }
            let mut ended = HashMap::new();
            for run in r.list::<Run>("run")? {
                if live_runs.contains(&run.run_id)
                    || !run.state.is_terminal()
                    || run.cleanup_pending
                    || run.holds_writer
                    || crate::runs::prerequisite_still_finishing(&run)
                    || run.ended_at.is_none()
                {
                    pending.insert(run.task_id);
                } else if let Some(at) = run.ended_at {
                    ended.insert(run.run_id, (run.task_id, at));
                }
            }
            let mut state = Self::default();
            for task in r.list::<Task>("task")? {
                let last_run = task.current_run.and_then(|id| {
                    let (owner, at) = ended.get(&id)?;
                    (*owner == task.task_id).then_some(*at)
                });
                let finished = (!pending.contains(&task.task_id)
                    && task.checking.is_none()
                    && task.wake.is_none()
                    && (task.current_run.is_none() || last_run.is_some())
                    && matches!(
                        task.state,
                        TaskState::Completed
                            | TaskState::Failed
                            | TaskState::Interrupted
                            | TaskState::Archived
                    ))
                .then_some(Finished {
                    task: task.task_id,
                    at: last_run.map_or(task.updated_at, |end| end.max(task.updated_at)),
                });
                state
                    .scratch
                    .entry(scratch::name(task.task_id))
                    .and_modify(|owner| *owner = None)
                    .or_insert(finished);
                if let Some(finished) = finished
                    && last_run.is_some()
                    && task.harness == HarnessKind::Antigravity
                {
                    state.credentials.insert(task.task_id, finished.at);
                }
            }
            for task in pending {
                // Even an inconsistent or incomplete task record must not
                // make its still-active scratch folder appear unclaimed.
                state.scratch.insert(scratch::name(task), None);
            }
            state.staging = r
                .list::<TransferStatus>("transfer")?
                .into_iter()
                .filter(|transfer| {
                    transfer.direction == TransferDirection::PhoneToHost
                        && matches!(
                            transfer.state,
                            TransferState::Completed | TransferState::Cancelled
                        )
                        && !locked_transfers.contains(&transfer.transfer_id)
                })
                .map(|transfer| (transfer.transfer_id, transfer.updated_at))
                .collect();
            Ok(state)
        }

        /// Some(None) means a valid orphan scratch entry, not an unknown
        /// transfer: unpublished download and blob writers have no record.
        fn activity(&self, key: &FileKey) -> Option<Option<Timestamp>> {
            match key {
                FileKey::Scratch { name, task } => match self.scratch.get(name) {
                    None if task.is_none() => Some(None),
                    Some(Some(owner)) if Some(owner.task) == *task => Some(Some(owner.at)),
                    _ => None,
                },
                FileKey::Credential(task) => Some(Some(*self.credentials.get(task)?)),
                FileKey::Staging(id) => Some(Some(*self.staging.get(id)?)),
            }
        }
    }

    #[derive(Debug)]
    enum FileKey {
        Scratch { name: String, task: Option<TaskId> },
        Credential(TaskId),
        Staging(TransferId),
    }

    struct Observation {
        key: FileKey,
        activity: Option<Timestamp>,
        candidate: CleanupCandidate,
    }

    pub(super) async fn collect(
        hub: &CompanionHub,
        now: Timestamp,
    ) -> Result<Vec<CleanupCandidate>, ProtocolError> {
        let Some(data) = hub.inner.private.first().cloned() else {
            return Ok(Vec::new());
        };
        let state = AppState::read(hub).await?;
        let observations =
            tokio::task::spawn_blocking(move || scan(&data, &state, now, SystemTime::now()))
                .await
                .map_err(|_| internal("Ophio cleanup scan stopped"))?;
        if observations.is_empty() {
            return Ok(Vec::new());
        }
        // A new turn or transfer writer can arrive while the filesystem is
        // being read. Drop findings whose store or runtime evidence changed.
        let latest = AppState::read(hub).await?;
        Ok(observations
            .into_iter()
            .filter(|seen| latest.activity(&seen.key) == Some(seen.activity))
            .map(|seen| seen.candidate)
            .collect())
    }

    fn entries(root: PathBuf) -> impl Iterator<Item = (String, PathBuf)> {
        let read = (root.canonicalize().ok().as_ref() == Some(&root))
            .then(|| fs::read_dir(&root).ok())
            .flatten();
        read.into_iter().flatten().filter_map(|entry| {
            let entry = entry.ok()?;
            Some((entry.file_name().into_string().ok()?, entry.path()))
        })
    }

    fn valid_scratch_name(name: &str) -> bool {
        name.len() == 12
            && name
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }

    // The caller holds the scratch lifecycle gate and the store write lock;
    // this check corroborates the candidate against the current persisted state.
    pub(in crate::health_facts) fn scratch_still_idle(
        read: &store::Read<'_>,
        candidate: &CleanupCandidate,
        now: Timestamp,
    ) -> store::Result<bool> {
        if candidate.kind != CleanupKind::TaskScratch
            || candidate.class != CleanupClass::OphioLeftover
        {
            return Ok(false);
        }
        let path = Path::new(&candidate.location);
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return Ok(false);
        };
        let task = candidate.evidence.task;
        if !path.is_absolute()
            || !path.components().all(|part| {
                matches!(
                    part,
                    std::path::Component::RootDir | std::path::Component::Normal(_)
                )
            })
            || path
                .parent()
                .and_then(Path::file_name)
                .is_none_or(|p| p != "scratch")
            || !valid_scratch_name(name)
            || task.is_some_and(|id| scratch::name(id) != name)
        {
            return Ok(false);
        }
        let state = AppState::from_store(read, &HashSet::new(), &HashSet::new())?;
        let key = FileKey::Scratch {
            name: name.to_owned(),
            task,
        };
        Ok(state.activity(&key).is_some_and(|activity| {
            activity.is_none_or(|at| {
                age(now, at).is_some_and(|idle| idle >= scratch::KEPT_FOR.as_secs())
            })
        }))
    }

    fn scan(data: &Path, state: &AppState, now: Timestamp, wall: SystemTime) -> Vec<Observation> {
        let Ok(data_meta) = fs::symlink_metadata(data) else {
            return Vec::new();
        };
        if !data_meta.is_dir() || data.canonicalize().ok().as_deref() != Some(data) {
            return Vec::new();
        }
        let scratch = entries(data.join("scratch")).filter_map(|(name, path)| {
            if !valid_scratch_name(&name) {
                return None;
            }
            let task = state
                .scratch
                .get(&name)
                .and_then(|owner| owner.map(|owner| owner.task));
            Some((FileKey::Scratch { name, task }, path))
        });
        let credential = state.credentials.keys().map(|&task| {
            (
                FileKey::Credential(task),
                data.join("sandboxes")
                    .join(task.to_string())
                    .join(CREDENTIAL_FILE),
            )
        });
        let staging = entries(data.join("staging")).filter_map(|(name, path)| {
            let id: TransferId = name.parse().ok()?;
            (name == id.to_string()).then_some((FileKey::Staging(id), path))
        });
        scratch
            .chain(credential)
            .chain(staging)
            .filter_map(|(key, path)| {
                let activity = state.activity(&key)?;
                let candidate = inspect(&key, &path, data_meta.dev(), activity, now, wall)?;
                Some(Observation {
                    key,
                    activity,
                    candidate,
                })
            })
            .collect()
    }

    fn inspect(
        key: &FileKey,
        path: &Path,
        device: u64,
        activity: Option<Timestamp>,
        now: Timestamp,
        wall: SystemTime,
    ) -> Option<CleanupCandidate> {
        let (kind, min_idle, task, reason) = match *key {
            FileKey::Scratch { task, .. } => (
                CleanupKind::TaskScratch,
                scratch::KEPT_FOR.as_secs(),
                task,
                if task.is_some() {
                    "The task finished at least two days ago, has no pending turn, and its scratch folder has not been used in two days."
                } else {
                    "No task claims this scratch folder, and it has not been used in at least two days."
                },
            ),
            FileKey::Credential(task) => (
                CleanupKind::CredentialCopy,
                scratch::KEPT_FOR.as_secs(),
                Some(task),
                "This is a temporary Antigravity sign-in copy from a finished task, untouched for at least two days. It is not the saved sign-in.",
            ),
            FileKey::Staging(_) => (
                CleanupKind::TransferStaging,
                DAY_SECONDS,
                None,
                "This staging file belongs to a transfer that finished or was cancelled at least a day ago. No writer was found.",
            ),
        };
        let store_idle = match activity {
            Some(at) => age(now, at)?,
            None => u64::MAX,
        };
        if store_idle < min_idle {
            return None;
        }
        let location = path.to_str()?;
        if location.chars().any(char::is_control) {
            return None;
        }
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.dev() != device
            || wall.duration_since(meta.modified().ok()?).ok()?.as_secs() < min_idle
        {
            return None;
        }
        match key {
            FileKey::Scratch { .. } if meta.is_dir() => (),
            FileKey::Staging(_) if meta.is_file() && meta.nlink() == 1 => (),
            FileKey::Credential(_)
                if meta.is_file() && meta.nlink() == 1 && meta.mode() & 0o777 == 0o600 => {}
            _ => return None,
        }
        let evidence = inspect_tree(path)?;
        let after = fs::symlink_metadata(path).ok()?;
        if (
            meta.dev(),
            meta.ino(),
            meta.mode(),
            meta.nlink(),
            meta.ctime(),
            meta.ctime_nsec(),
        ) != (
            after.dev(),
            after.ino(),
            after.mode(),
            after.nlink(),
            after.ctime(),
            after.ctime_nsec(),
        ) {
            return None;
        }
        let idle_seconds = store_idle.min(
            wall.duration_since(evidence.newest_modified_at)
                .ok()?
                .as_secs(),
        );
        (idle_seconds >= min_idle).then_some(CleanupCandidate {
            kind,
            class: CleanupClass::OphioLeftover,
            location: location.to_owned(),
            bytes: Some(evidence.bytes),
            idle_seconds: idle_seconds.min(protocol::MAX_SAFE_INTEGER),
            reason: reason.into(),
            evidence: CleanupEvidence {
                cargo_locks_clear: matches!(key, FileKey::Scratch { .. }).then_some(true),
                processes_clear: Some(true),
                task,
                ..CleanupEvidence::default()
            },
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use protocol::{AttentionId, ProjectId, QueueItemId, auth::Principal, model::RunState};
        use serde_json::json;
        use std::{os::unix::fs::PermissionsExt, time::Duration};

        #[test]
        fn filesystem_candidates_require_exact_shape_age_and_ownership() {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let task = TaskId::new();
            let transfer = TransferId::new();
            let now = Timestamp::now();
            let old = Timestamp(now.0 - (3 * DAY_SECONDS * 1_000) as i64);
            let old_wall = SystemTime::now() - Duration::from_secs(3 * DAY_SECONDS);
            let mut state = AppState::default();
            let scratch = root.join("scratch");
            let known = scratch.join(scratch::name(task));
            let orphan = scratch.join("999999999999");
            let recent = scratch.join("888888888888");
            let active = scratch.join("aaaaaaaaaaaa");
            for path in [&known, &orphan, &recent, &active, &scratch.join("notes")] {
                fs::create_dir_all(path).unwrap();
                fs::File::open(path)
                    .unwrap()
                    .set_modified(old_wall)
                    .unwrap();
            }
            fs::write(recent.join("created-today"), "recent").unwrap();
            fs::File::open(&recent)
                .unwrap()
                .set_modified(old_wall)
                .unwrap();
            std::os::unix::fs::symlink(&known, scratch.join("bbbbbbbbbbbb")).unwrap();
            state
                .scratch
                .insert(scratch::name(task), Some(Finished { task, at: old }));
            state.scratch.insert("aaaaaaaaaaaa".into(), None);

            let staged = root.join("staging").join(transfer.to_string());
            let unclaimed = root.join("staging").join(TransferId::new().to_string());
            let sandbox = root.join("sandboxes").join(task.to_string());
            let credential = sandbox.join(CREDENTIAL_FILE);
            let other_credential = sandbox.join("native/account-recovery.json");
            for path in [&staged, &unclaimed, &credential, &other_credential] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "fixture content not for the report").unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
                let file = fs::File::open(path).unwrap();
                file.set_modified(old_wall).unwrap();
            }
            state.staging.insert(transfer, old);
            state.credentials.insert(task, old);

            let found = crate::health_facts::fs_safety::with_test_process_scope(None, || {
                scan(&root, &state, now, SystemTime::now())
            });
            let observed: HashSet<_> = found
                .iter()
                .map(|seen| Path::new(&seen.candidate.location))
                .collect();
            assert_eq!(
                observed,
                HashSet::from([
                    known.as_path(),
                    orphan.as_path(),
                    staged.as_path(),
                    credential.as_path()
                ])
            );
            assert!(
                found
                    .iter()
                    .all(|seen| seen.candidate.evidence.processes_clear == Some(true))
            );
            assert!(
                !serde_json::to_string(
                    &found.iter().map(|seen| &seen.candidate).collect::<Vec<_>>()
                )
                .unwrap()
                .contains("fixture content")
            );
            assert!(
                staged.is_file() && credential.is_file() && recent.join("created-today").is_file()
            );
        }

        fn records(
            tx: &mut store::Write<'_>,
            task: TaskId,
            run: RunId,
            project: ProjectId,
        ) -> store::Result<()> {
            tx.put("task", task, &json!({
                "task_id": task, "project_id": project, "current_run": run,
                "state": TaskState::Completed, "kind": "coding", "revision": 1,
                "title": "Fixture", "harness": HarnessKind::Antigravity, "created_by": Principal::LocalOwner,
                "created_at": 0, "updated_at": 0, "attention_count": 0
            }))?;
            tx.put(
                "run",
                run,
                &json!({
                    "run_id": run, "task_id": task, "harness": HarnessKind::Antigravity,
                    "state": RunState::Completed, "admitted_at": 0, "ended_at": 0,
                    "children": [], "holds_writer": false
                }),
            )
        }

        #[test]
        fn a_pending_continuation_or_live_run_protects_terminal_task_files() {
            let dir = tempfile::tempdir().unwrap();
            let mut store =
                store::Store::open(dir.path().join("store.sqlite"), Default::default()).unwrap();
            let (task, run, project) = (TaskId::new(), RunId::new(), ProjectId::new());
            let name = scratch::name(task);
            let key = FileKey::Scratch {
                name,
                task: Some(task),
            };
            let compile =
                |r: &store::Read<'_>| AppState::from_store(r, &HashSet::new(), &HashSet::new());
            store
                .write(Timestamp(0), |tx| records(tx, task, run, project))
                .unwrap();
            assert_eq!(
                store.read(compile).unwrap().activity(&key),
                Some(Some(Timestamp(0)))
            );
            assert!(store.read(compile).unwrap().credentials.contains_key(&task));
            assert!(
                store
                    .read(|r| AppState::from_store(r, &HashSet::from([run]), &HashSet::new()))
                    .unwrap()
                    .activity(&key)
                    .is_none()
            );
            store
                .write(Timestamp(1), |tx| {
                    tx.put("queue", project, &json!({
                "project_id": project, "revision": 0, "paused": false, "items": [{
                    "item_id": QueueItemId::new(), "task_id": task, "position": 0, "depends_on": [],
                    "added_by": Principal::LocalOwner, "added_at": 1,
                    "authorization": "ask_before_start", "state": {"state": "awaiting_start"}
                }]
            }))
                })
                .unwrap();
            let state = store.read(compile).unwrap();
            assert!(state.activity(&key).is_none() && !state.credentials.contains_key(&task));
            store
                .write(Timestamp(2), |tx| {
                    tx.delete("queue", project)?;
                    tx.put(
                        "chat_turn_queue",
                        AttentionId::new(),
                        &json!({"task_id": task}),
                    )
                })
                .unwrap();
            let state = store.read(compile).unwrap();
            assert!(state.activity(&key).is_none() && !state.credentials.contains_key(&task));
        }

        #[test]
        fn staging_needs_a_terminal_upload_record_and_no_writer_claim() {
            let dir = tempfile::tempdir().unwrap();
            let mut store =
                store::Store::open(dir.path().join("store.sqlite"), Default::default()).unwrap();
            let mut transfers = Vec::new();
            store
                .write(Timestamp(0), |tx| {
                    for (direction, state) in [
                        (TransferDirection::PhoneToHost, TransferState::Completed),
                        (TransferDirection::PhoneToHost, TransferState::Cancelled),
                        (TransferDirection::PhoneToHost, TransferState::Paused),
                        (TransferDirection::HostToPhone, TransferState::Completed),
                    ] {
                        let id = TransferId::new();
                        transfers.push(id);
                        tx.put("transfer", id, &json!({
                        "transfer_id": id, "direction": direction, "state": state, "updated_at": 0
                    }))?;
                    }
                    Ok(())
                })
                .unwrap();
            let state = store
                .read(|r| AppState::from_store(r, &HashSet::new(), &HashSet::from([transfers[0]])))
                .unwrap();
            assert_eq!(
                state.staging.into_keys().collect::<Vec<_>>(),
                vec![transfers[1]]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{AttentionId, ProjectId};
    use serde_json::json;

    #[test]
    fn only_isolated_old_stopped_automatic_preview_records_are_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(dir.path().join("store.sqlite"), Default::default()).unwrap();
        let now = Timestamp((STOPPED_PREVIEW_SECONDS * 1_000) as i64 + 7);
        let project = ProjectId::new();
        let mut active = HashSet::new();
        let mut expected = Vec::new();
        store
            .write(now, |tx| {
                for case in 0..9 {
                    let preview_id = PreviewId::new();
                    let address = if case == 3 { "192.0.2.1" } else { "127.0.0.1" };
                    let port = 7900 + case;
                    let preview = PreviewEndpoint {
                        preview_id,
                        project_id: project,
                        label: "A test preview".into(),
                        url: format!("http://{address}:{port}/"),
                        reachable: Some(case == 1),
                        checked_at: match case {
                            5 => Some(Timestamp(8)),
                            6 => None,
                            _ => Some(Timestamp(0)),
                        },
                        automatic: case != 2,
                        start: (case == 7).then(|| "A manual start command".into()),
                        start_sandboxed: None,
                    };
                    if case == 0 {
                        expected.push(preview_id);
                    } else if case == 4 {
                        active.insert(preview_id);
                    } else if case == 8 {
                        tx.put(
                            crate::found_previews::SERVING,
                            format!("{project}:{port}"),
                            &true,
                        )?;
                    }
                    tx.put("preview", preview_id, &preview)?;
                }
                Ok(())
            })
            .unwrap();
        let candidates = store.read(|r| stopped_previews(r, &active, now)).unwrap();
        assert_eq!(
            candidates
                .iter()
                .filter_map(|c| c.evidence.preview)
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(candidates[0].kind, CleanupKind::FinishedPreview);
        assert!(candidates[0].bytes.is_none() && candidates[0].evidence.pid.is_none());
        assert_eq!(
            store
                .read(|r| r.list::<PreviewEndpoint>("preview"))
                .unwrap()
                .len(),
            9
        );
    }

    #[test]
    fn only_old_current_indefinite_waits_are_for_project_review() {
        let dir = tempfile::tempdir().unwrap();
        let mut store =
            store::Store::open(dir.path().join("store.sqlite"), Default::default()).unwrap();
        let now = Timestamp((WEEK_SECONDS * 1_000) as i64 + 1);
        let mut expected = Vec::new();
        store
            .write(now, |tx| {
                for case in 0..7 {
                    let (task, run, approval) = (TaskId::new(), RunId::new(), ApprovalId::new());
                    let (kind, topic) = match case {
                        1 => (AttentionKind::WaitingForYou, Some(AlertTopic::NeedsYou)),
                        2 => (AttentionKind::WaitingForYou, Some(AlertTopic::SlowWork)),
                        _ => (AttentionKind::Question, None),
                    };
                    let run_on_item = if case == 3 { RunId::new() } else { run };
                    let task_state = if case == 4 {
                        TaskState::Working
                    } else {
                        TaskState::AwaitingDecision
                    };
                    let resolved_at = (case == 5).then_some(Timestamp(1));
                    let expires_at = (case == 6).then_some(Timestamp(now.0 + 60_000));
                    tx.put(
                        "task",
                        task,
                        &json!({
                            "task_id": task, "title": "Fixture task", "state": task_state,
                            "current_run": run, "updated_at": 0
                        }),
                    )?;
                    tx.put(
                        "attention",
                        AttentionId::new(),
                        &json!({
                            "task_id": task, "run_id": run_on_item, "kind": kind, "topic": topic,
                            "approval_id": approval, "created_at": 0, "resolved_at": resolved_at
                        }),
                    )?;
                    tx.put(
                        "approval",
                        approval,
                        &json!({
                            "task_id": task, "run_id": run_on_item, "state": ApprovalState::Pending,
                            "requested_at": 0, "expires_at": expires_at
                        }),
                    )?;
                    if case < 2 {
                        expected.push(task);
                    }
                }
                Ok(())
            })
            .unwrap();
        assert!(
            store
                .read(|r| waiting_tasks(r, Timestamp(now.0 - 2)))
                .unwrap()
                .is_empty()
        );
        let candidates = store.read(|r| waiting_tasks(r, now)).unwrap();
        let mut reported: Vec<_> = candidates.iter().filter_map(|c| c.evidence.task).collect();
        reported.sort_unstable();
        expected.sort_unstable();
        assert_eq!(reported, expected);
        assert!(
            candidates
                .iter()
                .all(|candidate| candidate.class == CleanupClass::ProjectApproval
                    && candidate.bytes.is_none())
        );
    }
}
