// SPDX-License-Identifier: Apache-2.0
use crate::{CompanionHub, api::Caller, error, internal};
use protocol::health_facts::{
    CleanupActionResult, CleanupActionStatus, CleanupCandidate, CleanupClass, CleanupKind,
    CleanupReviewItem, CleanupRunReview,
};
use protocol::{
    CommandId, ErrorCode, Event, ProjectId, ProtocolError, RunId,
    auth::Principal,
    model::{
        Project, ReportStatus, Run, RunReport, RunState, ScheduledRunSummary, Task, TaskState,
    },
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::super::{
    app_cleanup, project_cleanup,
    remove_linux::{self, RecoveryOutcome, RecoveryStage, Snapshot},
};

const LEDGER: &str = "cleanup_review_v1";
const ACTIVE: &str = "cleanup_active_location_v1";
const KEPT_STAGE: &str = "cleanup_kept_stage_v1";
const LIMIT: usize = 32;
const TEXT_LIMIT: usize = 512;
const INVALID_SELECTION: &str = "Those items are no longer available for removal on this receipt. Open the receipt again to see what happened.";
const NO_REVIEW: &str = "This run does not have a Clean-up review.";
const INTERRUPTED: &str =
    "Ophio stopped before it could confirm what happened. It did not try again.";
const BATCH_STOPPED: &str =
    "Ophio could not finish recording this batch. It did not try to remove this item.";
const RECOVERY_PENDING: &str = "An interrupted Clean-up item may have files waiting to be recovered. Ophio will check it when it restarts, without trying to remove it again.";
const RECOVERY_WAITING: &str = "An interrupted Clean-up is waiting for Øphio to restart and check its files. It will not try to remove this folder again.";
const RECOVERED_LEFTOVER: &str =
    "Files remain here after an interrupted Clean-up. Ophio will not remove them again.";
const LOCATION_BUSY: &str = "Ophio Clean-up is checking or removing something in this folder. Try again when that finishes.";

pub(super) fn location_busy(failure: &ProtocolError) -> bool {
    failure.code == ErrorCode::TemporarilyUnavailable
        && matches!(failure.message.as_str(), LOCATION_BUSY | RECOVERY_WAITING)
}

pub(super) fn waiting_for_restart(failure: &ProtocolError) -> bool {
    failure.code == ErrorCode::TemporarilyUnavailable && failure.message == RECOVERY_WAITING
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    candidate: CleanupCandidate,
    anchor: PathBuf,
    snapshot: Snapshot,
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    entries: BTreeMap<String, Entry>,
    /// Kept before the side effect. An interrupted attempt is never replayed.
    claimed: BTreeMap<String, Option<CommandId>>,
}

/// Kept until the receipt has its outcome. Task admission reads these
/// records, not review or queued approval rows, in its own transaction.
#[derive(Serialize, Deserialize)]
struct ActiveLocation {
    run: RunId,
    path: PathBuf,
    stage: Option<RecoveryStage>,
    erase_started: bool,
    #[serde(default)]
    recovery_pending: bool,
}

impl ActiveLocation {
    fn new(run: RunId, path: &Path) -> Self {
        Self {
            run,
            path: path.to_owned(),
            stage: None,
            erase_started: false,
            recovery_pending: false,
        }
    }
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
struct KeptStage {
    stage: RecoveryStage,
    kind: CleanupKind,
}

pub(super) async fn staging_candidates(
    hub: &CompanionHub,
) -> Result<Vec<CleanupCandidate>, ProtocolError> {
    let recorded = hub.read(|read| read.entries::<KeptStage>(KEPT_STAGE))?;
    if recorded.is_empty() {
        return Ok(Vec::new());
    }
    let (candidates, missing) = tokio::task::spawn_blocking(move || {
        let mut candidates = Vec::new();
        let mut missing = Vec::new();
        for (id, record) in recorded {
            if let Some(candidate) = staging_candidate(&record) {
                candidates.push(candidate);
            } else if remove_linux::stage_is_missing(&record.stage) {
                missing.push((id, record));
            }
        }
        (candidates, missing)
    })
    .await
    .map_err(|_| internal("Clean-up could not check files waiting to be recovered"))?;
    if !missing.is_empty() {
        hub.write(|tx| prune_staging_records(tx, missing))?;
    }
    Ok(candidates)
}

fn prune_staging_records(
    tx: &mut store::Write<'_>,
    missing: Vec<(String, KeptStage)>,
) -> store::Result<()> {
    for (id, record) in missing {
        // An item could have completed while the scan was off the store lock.
        if tx.read().get::<KeptStage>(KEPT_STAGE, &id)?.as_ref() == Some(&record) {
            tx.delete(KEPT_STAGE, &id)?;
        }
    }
    Ok(())
}

/// Use the app data directory and verified build parents only.
pub(super) async fn sweep_staging(
    hub: &CompanionHub,
    builds: Vec<PathBuf>,
) -> Result<(), ProtocolError> {
    let hub = hub.clone();
    tokio::task::spawn_blocking(move || {
        // Don't wait for a removal, which may be between making its empty
        // directory and recording the name. The next scan can check again.
        let Ok(_sweeping) = hub.inner.cleanup_staging.try_write() else {
            return Ok(());
        };
        let (projects, kept, active) = hub.read(|r| {
            Ok((
                r.list::<Project>("project")?,
                r.list::<KeptStage>(KEPT_STAGE)?,
                r.list::<ActiveLocation>(ACTIVE)?,
            ))
        })?;
        let protected_projects = projects
            .iter()
            .flat_map(|project| [PathBuf::from(&project.host_path), registered(project)])
            .collect::<BTreeSet<_>>();
        let protected = |path: &Path| {
            protected_projects
                .iter()
                .any(|project| project.starts_with(path))
                || kept
                    .iter()
                    .any(|record| record.stage.item.starts_with(path))
                || active.iter().any(|claim| active_overlaps(claim, path))
        };
        let mut parents = BTreeSet::new();
        if let Some(data) = hub.inner.private.first()
            && !active.iter().any(|claim| active_overlaps(claim, data))
        {
            let _ = remove_linux::sweep_empty_stages(data, None, protected);
            parents.insert(data.clone());
        }
        for build in builds {
            let Some(parent) = build.parent() else {
                continue;
            };
            if !protects_project(&projects, &build)
                && let Some(root) = build_anchor(&build, &projects)
                && !active.iter().any(|claim| active_overlaps(claim, parent))
                && parents.insert(parent.to_owned())
            {
                let _ = remove_linux::sweep_empty_stages(&root, Some(&build), protected);
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| internal("Clean-up could not check empty staging folders"))?
}

fn staging_candidate(record: &KeptStage) -> Option<CleanupCandidate> {
    let path = remove_linux::staged_leftover(&record.stage)?;
    Some(CleanupCandidate {
        kind: record.kind,
        class: CleanupClass::WarnOnly,
        location: path.to_str()?.to_owned(),
        bytes: None,
        idle_seconds: 0,
        reason: RECOVERED_LEFTOVER.into(),
        evidence: Default::default(),
    })
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn active_overlaps(active: &ActiveLocation, path: &Path) -> bool {
    overlaps(path, &active.path)
        || active
            .stage
            .as_ref()
            .is_some_and(|stage| overlaps(path, &stage.item))
}

fn location_busy_message(active: &[ActiveLocation], path: &Path) -> Option<&'static str> {
    if active
        .iter()
        .any(|claim| claim.recovery_pending && active_overlaps(claim, path))
    {
        Some(RECOVERY_WAITING)
    } else if active.iter().any(|claim| active_overlaps(claim, path)) {
        Some(LOCATION_BUSY)
    } else {
        None
    }
}

pub(super) fn ensure_location_idle(read: &store::Read<'_>, path: &Path) -> store::Result<()> {
    let active = read.list::<ActiveLocation>(ACTIVE)?;
    if let Some(message) = location_busy_message(&active, path) {
        return Err(error(ErrorCode::TemporarilyUnavailable, message).into());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn test_claim_location(tx: &mut store::Write<'_>, path: &Path) -> store::Result<()> {
    let run = RunId::new();
    tx.put(ACTIVE, run, &ActiveLocation::new(run, path))
}

#[cfg(test)]
pub(crate) fn test_claim_recovery(tx: &mut store::Write<'_>, path: &Path) -> store::Result<()> {
    let run = RunId::new();
    let mut claim = ActiveLocation::new(run, path);
    claim.recovery_pending = true;
    tx.put(ACTIVE, run, &claim)
}

#[cfg(test)]
pub(crate) fn test_release_location(tx: &mut store::Write<'_>, path: &Path) -> store::Result<()> {
    for (id, claim) in tx.read().entries::<ActiveLocation>(ACTIVE)? {
        if claim.path == path {
            tx.delete(ACTIVE, id)?;
        }
    }
    Ok(())
}

fn review(run: &Run) -> Option<&CleanupRunReview> {
    run.outcome
        .as_ref()?
        .report
        .as_ref()?
        .scheduled
        .as_ref()?
        .cleanup
        .as_ref()
}

fn summary(run: &mut Run) -> &mut ScheduledRunSummary {
    run.outcome
        .get_or_insert_with(crate::runs::empty_outcome)
        .report
        .get_or_insert_with(|| RunReport {
            question_options: Vec::new(),
            status: ReportStatus::Done,
            questions: Vec::new(),
            remaining: Vec::new(),
            new_work: Vec::new(),
            scheduled: None,
        })
        .scheduled
        .get_or_insert_with(|| ScheduledRunSummary {
            headline: "Clean-up check finished".into(),
            findings: Vec::new(),
            actions: Vec::new(),
            nothing_new: false,
            cleanup: None,
        })
}

fn publish(tx: &mut store::Write<'_>, run: Run) -> store::Result<()> {
    tx.put("run", run.run_id, &run)?;
    tx.emit(Event::RunUpserted { run: Box::new(run) })?;
    Ok(())
}

fn save_ledger(tx: &mut store::Write<'_>, run: RunId, ledger: &Ledger) -> store::Result<()> {
    if ledger.entries.is_empty() {
        tx.delete(LEDGER, run)?;
    } else {
        tx.put(LEDGER, run, ledger)?;
    }
    Ok(())
}

pub(super) fn reserve(
    tx: &mut store::Write<'_>,
    run: RunId,
    ids: &[String],
    command: CommandId,
) -> store::Result<()> {
    let read = tx.read();
    let receipt: Run = read
        .get("run", run)?
        .filter(|r: &Run| review(r).is_some())
        .ok_or_else(|| error(ErrorCode::NotFound, NO_REVIEW))?;
    let mut ledger: Ledger = read.get(LEDGER, run)?.unwrap_or_default();
    validate_selection(&ledger, review(&receipt).expect("review checked"), ids)?;
    ledger
        .claimed
        .extend(ids.iter().cloned().map(|id| (id, Some(command))));
    save_ledger(tx, run, &ledger)
}

fn validate_selection(
    ledger: &Ledger,
    review: &CleanupRunReview,
    ids: &[String],
) -> Result<(), ProtocolError> {
    let mut seen = BTreeSet::new();
    if ids.is_empty()
        || ids.len() > LIMIT
        || ids.iter().any(|id| {
            id.len() != 36
                || !seen.insert(id)
                || ledger.claimed.contains_key(id)
                || review.results.iter().any(|result| &result.id == id)
                || ledger.entries.get(id).is_none_or(|entry| {
                    entry.candidate.class != CleanupClass::ProjectApproval
                        || entry.candidate.kind != CleanupKind::BuildFolder
                        || !review.candidates.iter().any(|item| {
                            item.id.as_ref() == Some(id)
                                && item.kind == entry.candidate.kind
                                && item.class == entry.candidate.class
                                && item.location == entry.candidate.location
                        })
                })
        })
    {
        return Err(error(ErrorCode::InvalidRequest, INVALID_SELECTION));
    }
    Ok(())
}

fn roots(projects: &[Project]) -> Vec<PathBuf> {
    projects
        .iter()
        .filter(|p| !p.home && !p.one_off)
        .map(|p| PathBuf::from(&p.host_path))
        .collect()
}

fn registered(project: &Project) -> PathBuf {
    let path = PathBuf::from(&project.host_path);
    path.canonicalize().unwrap_or(path)
}

fn protects_project(projects: &[Project], path: &Path) -> bool {
    projects.iter().any(|project| {
        let root = registered(project);
        root.starts_with(path) || Path::new(&project.host_path).starts_with(path)
    })
}

fn anchor(
    candidate: &CleanupCandidate,
    projects: &[Project],
    private: Option<&Path>,
) -> Option<PathBuf> {
    let path = Path::new(&candidate.location);
    // Never remove a registered checkout, a folder that holds one, or any
    // part of a project's primary checkout other than the exact linked
    // worktree/cache that the Git scanner identified.
    if !path.is_absolute() || protects_project(projects, path) {
        return None;
    }
    match (candidate.class, candidate.kind) {
        (CleanupClass::OphioLeftover, CleanupKind::TaskScratch) => {
            let root = private?;
            (path.parent() == Some(root.join("scratch").as_path())).then(|| root.to_path_buf())
        }
        (CleanupClass::ProjectApproval, CleanupKind::BuildFolder) => build_anchor(path, projects),
        _ => None,
    }
}

fn build_anchor(path: &Path, projects: &[Project]) -> Option<PathBuf> {
    roots(projects)
        .into_iter()
        .filter(|root| path != root && path.starts_with(root) && root.join(".git").is_dir())
        .max_by_key(|root| root.components().count())
}

type ProjectFolder = (ProjectId, String, bool, bool);

fn project_folders(projects: &[Project]) -> Vec<ProjectFolder> {
    projects
        .iter()
        .map(|p| (p.project_id, p.host_path.clone(), p.home, p.one_off))
        .collect()
}

/// Path overlaps with Home do not imply every Home task uses this folder.
/// Remember Home separately so only a live native run there blocks cleanup.
fn watched_projects(projects: &[Project], path: &Path) -> BTreeMap<ProjectId, bool> {
    projects
        .iter()
        .filter(|p| overlaps(path, &registered(p)))
        .map(|p| (p.project_id, p.home))
        .collect()
}

fn home_run_is_live(run: &Run) -> bool {
    run.ended_at.is_none()
        && !run.nothing_running
        && matches!(
            run.state,
            RunState::Dispatching
                | RunState::Working
                | RunState::AwaitingApproval
                | RunState::AwaitingInput
                | RunState::Stopping
        )
}

fn no_task_uses(
    read: &store::Read<'_>,
    watched: &BTreeMap<ProjectId, bool>,
) -> store::Result<bool> {
    if watched.is_empty() {
        return Ok(true);
    }
    for task in read.list::<Task>("task")? {
        let Some(&home) = watched.get(&task.project_id) else {
            continue;
        };
        if home {
            if let Some(run_id) = task.current_run
                && read
                    .get::<Run>("run", run_id)?
                    .as_ref()
                    .is_some_and(home_run_is_live)
            {
                return Ok(false);
            }
            continue;
        }
        if task.checking.is_some()
            || matches!(
                task.state,
                TaskState::Accepted
                    | TaskState::Dispatching
                    | TaskState::Working
                    | TaskState::AwaitingDecision
                    | TaskState::ReconciliationRequired
            )
        {
            return Ok(false);
        }
        if let Some(run_id) = task.current_run
            && let Some(run) = read.get::<Run>("run", run_id)?
            && (!run.state.is_terminal() || crate::runs::still_finishing(&run))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn without_action(candidate: &CleanupCandidate) -> &'static str {
    match candidate.kind {
        CleanupKind::GitWorktree => {
            "Ophio does not remove whole worktrees. It leaves the checkout and its branch in place."
        }
        CleanupKind::BuildFolder => {
            "Ophio could not establish a safe removal location or verify this folder. It was left alone."
        }
        CleanupKind::TaskScratch => {
            "Ophio could not verify this temporary folder for removal. It was left alone."
        }
        CleanupKind::OldWaitingTask => {
            "This task is still waiting for you. Open the task to decide what to do with it."
        }
        _ => "Ophio only reports this kind of item. It was left alone.",
    }
}

fn scan_review(
    mut candidates: Vec<CleanupCandidate>,
    projects: &[Project],
    private: Option<&Path>,
) -> (CleanupRunReview, Ledger, bool) {
    // Keep warning rows first if the receipt has to leave out findings. Avoid
    // selecting both a linked worktree and a cache that removing it includes.
    candidates.sort_by_key(|c| {
        (
            c.class != CleanupClass::WarnOnly,
            c.kind,
            c.location.clone(),
        )
    });
    let mut truncated = candidates.len() > LIMIT;
    let mut ledger = Ledger::default();
    let mut selected = BTreeSet::<PathBuf>::new();
    let mut review = CleanupRunReview {
        candidates: Vec::new(),
        results: Vec::new(),
    };
    for candidate in candidates.into_iter().take(LIMIT) {
        if candidate.location.len() > TEXT_LIMIT || candidate.location.chars().any(char::is_control)
        {
            truncated = true;
            continue;
        }
        let path = Path::new(&candidate.location);
        let mut item = CleanupReviewItem {
            id: None,
            kind: candidate.kind,
            class: candidate.class,
            location: candidate.location.clone(),
            bytes: candidate.bytes,
            reason: candidate.reason.clone(),
        };
        if candidate.class != CleanupClass::WarnOnly {
            if selected.iter().any(|parent| path.starts_with(parent)) {
                truncated = true;
                continue;
            }
            let offered = anchor(&candidate, projects, private)
                .ok_or_else(|| without_action(&candidate).to_owned())
                .and_then(|root| {
                    let snapshot = remove_linux::capture(path, &root)?;
                    // A cache must have Git evidence even if the repository was
                    // moved between selecting the registered root and opening it.
                    (snapshot.verified_linked_checkout()
                        == (candidate.kind == CleanupKind::BuildFolder))
                        .then_some((root, snapshot))
                        .ok_or_else(|| without_action(&candidate).to_owned())
                });
            match offered {
                Ok((anchor, snapshot)) => {
                    let id = RunId::new().to_string();
                    item.id = Some(id.clone());
                    selected.insert(path.to_owned());
                    if candidate.class == CleanupClass::OphioLeftover {
                        ledger.claimed.insert(id.clone(), None);
                    }
                    ledger.entries.insert(
                        id,
                        Entry {
                            candidate,
                            anchor,
                            snapshot,
                        },
                    );
                }
                Err(reason) => item.reason = reason,
            }
        }
        review.candidates.push(item);
    }
    (review, ledger, truncated)
}

fn has_manage(read: &store::Read<'_>, caller: &Caller, approving: bool) -> bool {
    matches!(
        caller.principal,
        Principal::LocalOwner | Principal::Device { .. }
    ) && CompanionHub::current_caller(read, caller)
        .is_ok_and(|c| c.grants.admin && (!approving || c.grants.approvals))
}

pub(super) async fn finish(
    hub: &CompanionHub,
    run: RunId,
    owner: Principal,
) -> Result<(), ProtocolError> {
    let caller = Caller {
        principal: owner,
        grants: protocol::auth::Grants::owner(),
    };
    if !hub.read(|r| Ok(has_manage(r, &caller, false)))? {
        return Ok(());
    }
    let projects = hub.read(|r| r.list::<Project>("project"))?;
    let private = hub.inner.private.first().cloned();
    let now = hub.inner.clock.now();
    let app = app_cleanup::app_candidates(hub, now).await?;
    let (review, ledger, truncated) = tokio::task::spawn_blocking(move || {
        let mut observations = app;
        observations.extend(project_cleanup::project_candidates(
            roots(&projects),
            SystemTime::now(),
        ));
        scan_review(observations, &projects, private.as_deref())
    })
    .await
    .map_err(|_| internal("Clean-up scan stopped"))?;
    let installed = hub.write(|tx| {
        let read = tx.read();
        let Some(mut receipt) = read.get::<Run>("run", run)? else {
            return Ok(false);
        };
        if receipt.state != RunState::Completed
            || receipt.ended_at.is_none()
            || receipt.cleanup_pending
            || !has_manage(&read, &caller, false)
            || self::review(&receipt).is_some()
        {
            return Ok(false);
        }
        let summary = summary(&mut receipt);
        summary.nothing_new &= review.candidates.is_empty() && !truncated;
        // The agent reports what it found. Only the companion reports what
        // the companion removed; never accept an agent's claims of removal.
        summary.actions.clear();
        if truncated {
            summary.findings.push(
                "There were more findings than fit in this review. Ophio left the rest alone."
                    .into(),
            );
        }
        summary.cleanup = Some(review);
        save_ledger(tx, run, &ledger)?;
        publish(tx, receipt)?;
        Ok(!ledger.claimed.is_empty())
    })?;
    if installed {
        execute(hub, &caller, run, None, None).await?;
    }
    Ok(())
}

fn compatible(report: &CleanupCandidate, current: &CleanupCandidate) -> bool {
    report.kind == current.kind
        && report.class == current.class
        && report.location == current.location
        && report.evidence == current.evidence
}

pub(super) async fn execute(
    hub: &CompanionHub,
    caller: &Caller,
    run: RunId,
    command: impl Into<Option<CommandId>>,
    deadline: Option<Timestamp>,
) -> Result<(), ProtocolError> {
    let command = command.into();
    let ledger: Ledger = hub.read(|r| Ok(r.get(LEDGER, run)?.unwrap_or_default()))?;
    let ids: Vec<_> = ledger
        .claimed
        .into_iter()
        .filter_map(|(id, claim)| (claim == command).then_some(id))
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let project = command.is_some();
    // Neither the health query's cache nor an earlier scheduled run is used
    // here. A failed scan produces skips, not a retry or implied permission.
    let observations = if project {
        let projects = hub.read(|r| r.list::<Project>("project"));
        match projects {
            Ok(projects) => tokio::task::spawn_blocking(move || {
                project_cleanup::project_candidates(roots(&projects), SystemTime::now())
            })
            .await
            .ok(),
            Err(_) => None,
        }
    } else {
        app_cleanup::app_candidates(hub, hub.inner.clock.now())
            .await
            .ok()
    };
    let worker_hub = hub.clone();
    let caller = caller.clone();
    let worker = run_items(hub, project, ids, move |id| {
        let removal = Removal {
            hub: &worker_hub,
            caller: &caller,
            run,
            command,
            deadline,
        };
        // Hold this from before the stage can exist until any leftover is
        // recorded. If removal fails, the persistent claim still protects it.
        let _staging = worker_hub
            .inner
            .cleanup_staging
            .read()
            .map_err(|_| internal("Clean-up could not protect files in staging"))?;
        let outcome = removal.remove_one(id, observations.as_deref());
        removal.finish_item(id, outcome)
    })
    .await;
    if worker.is_err() {
        // A failed persistence operation must not strand the other batch
        // selections. Preserve any staged item for recovery, never retry it.
        let stopped = hub.write(|tx| abandon_unstarted(tx, run, command));
        if stopped.as_ref().is_ok_and(|(released, _)| *released) {
            wake_waiting_work(hub);
        }
        if stopped.is_err() || stopped.is_ok_and(|(_, pending)| pending) {
            return Err(error(ErrorCode::Internal, RECOVERY_PENDING));
        }
    }
    worker
}

async fn run_items(
    hub: &CompanionHub,
    project: bool,
    ids: Vec<String>,
    process: impl Fn(&str) -> Result<bool, ProtocolError> + Send + Sync + 'static,
) -> Result<(), ProtocolError> {
    let process = std::sync::Arc::new(process);
    for id in ids {
        // Serialize a scratch item's live recheck, removal, and receipt with
        // scratch creation and collection. The worker owns the guard so it
        // cannot be released by a cancelled async wait while removal runs.
        let scratch = if project {
            None
        } else {
            Some(hub.inner.scratch.clone().write_owned().await)
        };
        let process = process.clone();
        let released = tokio::task::spawn_blocking(move || {
            let _scratch = scratch;
            process(&id)
        })
        .await
        .map_err(|_| internal("Clean-up action stopped"))??;
        if released {
            wake_waiting_work(hub);
        }
    }
    Ok(())
}

fn wake_waiting_work(hub: &CompanionHub) {
    hub.progress_queues();
    hub.wake_checks();
    hub.inner.schedules.notify_one();
}

struct Removal<'a> {
    hub: &'a CompanionHub,
    caller: &'a Caller,
    run: RunId,
    command: Option<CommandId>,
    deadline: Option<Timestamp>,
}

impl Removal<'_> {
    fn project(&self) -> bool {
        self.command.is_some()
    }

    fn check_authority(&self, read: &store::Read<'_>) -> store::Result<()> {
        if *self.hub.inner.shutdown.borrow()
            || self
                .deadline
                .is_some_and(|d| d <= self.hub.inner.clock.now())
        {
            return Err(error(
                ErrorCode::Expired,
                "The request ended before Ophio could remove this item.",
            )
            .into());
        }
        if !has_manage(read, self.caller, self.project()) {
            return Err(error(
                ErrorCode::PermissionDenied,
                "This device no longer has permission to remove this item.",
            )
            .into());
        }
        Ok(())
    }

    fn check_store(
        &self,
        read: &store::Read<'_>,
        entry: &Entry,
        layout: &[ProjectFolder],
        watched: &BTreeMap<ProjectId, bool>,
    ) -> store::Result<()> {
        self.check_authority(read)?;
        let projects = read.list::<Project>("project")?;
        if project_folders(&projects) != layout {
            return Err(error(
                ErrorCode::Conflict,
                "Ophio's project folders changed while it was checking this item.",
            )
            .into());
        }
        if projects
            .iter()
            .any(|p| watched.get(&p.project_id) == Some(&false) && p.active_writer.is_some())
            || !no_task_uses(read, watched)?
            || (!self.project()
                && !app_cleanup::scratch_still_idle(
                    read,
                    &entry.candidate,
                    self.hub.inner.clock.now(),
                )?)
        {
            return Err(error(
                ErrorCode::TemporarilyUnavailable,
                "An Ophio task or check may be using this location now.",
            )
            .into());
        }
        Ok(())
    }

    fn remove_one(
        &self,
        id: &str,
        observations: Option<&[CleanupCandidate]>,
    ) -> Result<u64, String> {
        let entry = self
            .hub
            .read(|read| {
                let mut ledger: Ledger = read.get(LEDGER, self.run)?.unwrap_or_default();
                Ok(ledger
                    .entries
                    .remove(id)
                    .filter(|_| ledger.claimed.get(id) == Some(&self.command)))
            })
            .map_err(preflight_error)?
            .ok_or("This item is no longer available for removal.")?;
        if entry.candidate.kind == CleanupKind::GitWorktree
            || entry.snapshot.verified_linked_checkout() != self.project()
        {
            return Err("Ophio could not confirm the kind of folder it had checked.".into());
        }
        let path = Path::new(&entry.candidate.location);
        let observations = observations.ok_or("Ophio could not check this item again.")?;
        if !observations
            .iter()
            .any(|current| compatible(&entry.candidate, current))
        {
            return Err("This item changed or is now in use. Ophio could not confirm that it was still safe to remove.".into());
        }
        // Resolve project paths off the store lock. The following short
        // transactions compare their persisted layout before trusting it.
        let projects = self
            .hub
            .read(|r| r.list::<Project>("project"))
            .map_err(preflight_error)?;
        if anchor(
            &entry.candidate,
            &projects,
            self.hub.inner.private.first().map(PathBuf::as_path),
        )
        .as_ref()
            != Some(&entry.anchor)
        {
            return Err("This item is no longer in the location Ophio checked.".into());
        }
        let layout = project_folders(&projects);
        let watched = watched_projects(&projects, path);
        self.hub
            .write(|tx| {
                let read = tx.read();
                self.check_store(&read, &entry, &layout, &watched)?;
                ensure_location_idle(&read, path)?;
                tx.put(ACTIVE, id, &ActiveLocation::new(self.run, path))
            })
            .map_err(preflight_error)?;

        // All Git checks, /proc scans, directory walks and unlink operations
        // run outside the store lock. Meanwhile the live location claim keeps
        // task admission and folder changes from entering this location.
        let phase = |stage: Option<&RecoveryStage>| {
            self.hub
                .write(|tx| {
                    let read = tx.read();
                    self.check_store(&read, &entry, &layout, &watched)?;
                    let mut active: ActiveLocation = read.require(ACTIVE, id)?;
                    if active.run != self.run || active.path != path || active.erase_started {
                        return Err(error(
                            ErrorCode::Conflict,
                            "Ophio lost its removal claim for this item.",
                        )
                        .into());
                    }
                    match stage {
                        Some(stage)
                            if active.stage.is_none()
                                && stage.original == path
                                && stage.root == entry.anchor =>
                        {
                            active.stage = Some(stage.clone());
                        }
                        None if active.stage.is_some() => active.erase_started = true,
                        _ => {
                            return Err(error(
                                ErrorCode::Conflict,
                                "Ophio could not record where it was moving this item.",
                            )
                            .into());
                        }
                    }
                    tx.put(ACTIVE, id, &active)
                })
                .map_err(preflight_error)
        };
        remove_linux::remove_with_hooks(
            path,
            &entry.anchor,
            &entry.snapshot,
            |stage| {
                phase(Some(stage))?;
                #[cfg(test)]
                {
                    let pause = {
                        let mut hook = self.hub.inner.cleanup_pause.lock().unwrap();
                        if hook.as_ref().is_some_and(|(watched, _)| watched == path) {
                            hook.take()
                        } else {
                            None
                        }
                    };
                    if let Some((_, pause)) = pause {
                        pause(&stage.item);
                    }
                }
                Ok(())
            },
            || phase(None),
        )
    }

    fn finish_item(&self, id: &str, outcome: Result<u64, String>) -> Result<bool, ProtocolError> {
        // Only failed removals can leave something in staging. Probe the
        // recorded private directory before taking the receipt write lock.
        let leftover = if outcome.is_err() {
            self.hub
                .read(|read| read.get::<ActiveLocation>(ACTIVE, id))?
                .filter(|active| active.run == self.run)
                .and_then(|active| active.stage)
                .filter(|stage| !remove_linux::stage_is_missing(stage))
        } else {
            None
        };
        self.hub.write(|tx| {
            let read = tx.read();
            let Some(mut ledger) = read.get::<Ledger>(LEDGER, self.run)? else {
                return Ok(false);
            };
            if ledger.claimed.get(id) != Some(&self.command) {
                return Ok(false);
            }
            if let Some(mut receipt) = read.get::<Run>("run", self.run)? {
                record(&mut receipt, id.to_owned(), outcome);
                publish(tx, receipt)?;
            }
            ledger.claimed.remove(id);
            if let Some(entry) = ledger.entries.remove(id)
                && let Some(stage) = leftover
            {
                tx.put(
                    KEPT_STAGE,
                    id,
                    &KeptStage {
                        stage,
                        kind: entry.candidate.kind,
                    },
                )?;
            }
            save_ledger(tx, self.run, &ledger)?;
            tx.delete(ACTIVE, id)?;
            Ok(true)
        })
    }
}

fn preflight_error(failure: ProtocolError) -> String {
    if failure.code == ErrorCode::Internal || failure.code == ErrorCode::NotFound {
        return "Ophio could not verify the saved removal details for this item.".into();
    }
    failure.message
}

fn abandon_unstarted(
    tx: &mut store::Write<'_>,
    run: RunId,
    command: Option<CommandId>,
) -> store::Result<(bool, bool)> {
    let Some(mut ledger) = tx.read().get::<Ledger>(LEDGER, run)? else {
        return Ok((false, false));
    };
    let mut receipt = tx.read().get::<Run>("run", run)?;
    let mut released = false;
    let mut pending = false;
    for (id, claim) in std::mem::take(&mut ledger.claimed) {
        if claim != command {
            ledger.claimed.insert(id, claim);
            continue;
        }
        let active: Option<ActiveLocation> = tx.read().get(ACTIVE, &id)?;
        if let Some(mut active) = active.filter(|active| active.run == run)
            && let Some(stage) = active.stage.clone()
        {
            pending = true;
            active.recovery_pending = true;
            tx.put(ACTIVE, &id, &active)?;
            if let Some(entry) = ledger.entries.get(&id) {
                tx.put(
                    KEPT_STAGE,
                    &id,
                    &KeptStage {
                        stage,
                        kind: entry.candidate.kind,
                    },
                )?;
            }
            ledger.claimed.insert(id, claim);
            continue;
        }
        ledger.entries.remove(&id);
        tx.delete(ACTIVE, &id)?;
        if let Some(receipt) = &mut receipt {
            record(receipt, id, Err(BATCH_STOPPED.into()));
        }
        released = true;
    }
    if released {
        save_ledger(tx, run, &ledger)?;
    }
    if let Some(mut receipt) = receipt {
        let changed = if pending {
            let findings = &mut summary(&mut receipt).findings;
            if findings.iter().any(|finding| finding == RECOVERY_PENDING) {
                false
            } else {
                findings.push(RECOVERY_PENDING.into());
                true
            }
        } else {
            false
        };
        if released || changed {
            publish(tx, receipt)?;
        }
    }
    Ok((released, pending))
}

fn record(run: &mut Run, id: String, outcome: Result<u64, String>) {
    let summary = summary(run);
    let Some(review) = &mut summary.cleanup else {
        return;
    };
    let result = match outcome {
        Ok(bytes) => CleanupActionResult {
            id,
            status: CleanupActionStatus::Removed,
            bytes: Some(bytes.min(protocol::MAX_SAFE_INTEGER)),
            reason: None,
        },
        Err(reason) => CleanupActionResult {
            id,
            status: CleanupActionStatus::Skipped,
            bytes: None,
            reason: Some(reason),
        },
    };
    review.results.push(result);
    let removed = review
        .results
        .iter()
        .filter(|r| r.status == CleanupActionStatus::Removed)
        .count();
    let skipped = review.results.len() - removed;
    let freed = review
        .results
        .iter()
        .filter_map(|r| r.bytes)
        .fold(0_u64, u64::saturating_add);
    let mut actions = Vec::new();
    let items = |count| if count == 1 { "item" } else { "items" };
    if removed > 0 {
        actions.push(format!(
            "Ophio removed {removed} {}, freeing about {}.",
            items(removed),
            space(freed)
        ));
    }
    if skipped > 0 {
        actions.push(format!(
            "Ophio skipped {skipped} {}. It did not try again.",
            items(skipped)
        ));
    }
    summary.actions = actions;
    summary.nothing_new = false;
}

fn space(bytes: u64) -> String {
    let mut amount = bytes as f64;
    for unit in ["bytes", "KB", "MB", "GB", "TB", "PB"] {
        if amount < 1024.0 || unit == "PB" {
            return if unit == "bytes" {
                format!("{bytes} {unit}")
            } else {
                format!("{amount:.1} {unit}")
            };
        }
        amount /= 1024.0;
    }
    unreachable!()
}

/// At startup there is no other Ophio process using this database. Restore
/// on disk without keeping a SQLite write transaction open, then record what
/// we can verify. A repeat crash never changes this into a deletion attempt.
pub(crate) fn recover(db: &mut store::Store, now: Timestamp) -> store::Result<()> {
    for (key, mut ledger) in db.read(|read| read.entries::<Ledger>(LEDGER))? {
        if ledger.claimed.is_empty() {
            continue;
        }
        let Ok(run) = key.parse::<RunId>() else {
            continue;
        };
        let mut receipt = db.read(|read| read.get::<Run>("run", run))?;
        let claimed = std::mem::take(&mut ledger.claimed);
        let mut leftovers = BTreeMap::new();
        let mut missing = Vec::new();
        for id in claimed.keys() {
            let active = db.read(|read| read.get::<ActiveLocation>(ACTIVE, id))?;
            let entry = ledger.entries.remove(id);
            let reason = interrupted_reason(run, entry.as_ref(), active.as_ref());
            if let Some(entry) = entry
                && let Some(stage) = active
                    .filter(|active| active.run == run)
                    .and_then(|active| active.stage)
                && !remove_linux::stage_is_missing(&stage)
            {
                leftovers.insert(
                    id,
                    KeptStage {
                        stage,
                        kind: entry.candidate.kind,
                    },
                );
            }
            if let Some(record) = db.read(|read| read.get::<KeptStage>(KEPT_STAGE, id))?
                && remove_linux::stage_is_missing(&record.stage)
            {
                missing.push((id.clone(), record));
            }
            if let Some(receipt) = &mut receipt {
                let summary = summary(receipt);
                summary
                    .findings
                    .retain(|finding| finding != RECOVERY_PENDING);
                record(receipt, id.clone(), Err(reason));
            }
        }
        db.write(now, |tx| {
            for id in claimed.keys() {
                tx.delete(ACTIVE, id)?;
                if let Some(stage) = leftovers.get(id) {
                    tx.put(KEPT_STAGE, id, stage)?;
                }
            }
            prune_staging_records(tx, missing)?;
            if let Some(receipt) = receipt {
                publish(tx, receipt)?;
                save_ledger(tx, run, &ledger)?;
            } else {
                tx.delete(LEDGER, run)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn interrupted_reason(
    run: RunId,
    entry: Option<&Entry>,
    active: Option<&ActiveLocation>,
) -> String {
    let Some(active) = active.filter(|active| active.run == run) else {
        return INTERRUPTED.into();
    };
    let Some(stage) = &active.stage else {
        return "Ophio stopped before moving this folder. It did not try again.".into();
    };
    let located = || {
        format!(
            "Ophio stopped before it could finish. Check {} for remaining files. It did not try again.",
            stage.item.display()
        )
    };
    let Some(entry) = entry.filter(|entry| {
        active.path == Path::new(&entry.candidate.location)
            && active.path == stage.original
            && stage.root == entry.anchor
    }) else {
        return located();
    };
    match remove_linux::recover_stage(stage, &entry.snapshot, active.erase_started) {
        RecoveryOutcome::Restored => format!(
            "Ophio stopped before it could finish and put the folder back at {}. It did not try again.",
            stage.original.display(),
        ),
        RecoveryOutcome::NotMoved => format!(
            "Ophio stopped, and the folder is at its original location: {}. It did not try again.",
            stage.original.display(),
        ),
        RecoveryOutcome::Located(path) => format!(
            "Ophio stopped before it could finish. Check {} for remaining files. It did not try again.",
            path.display(),
        ),
        RecoveryOutcome::Gone => format!(
            "Ophio stopped before it could finish recording this item. It found no folder at {} or {} and cannot confirm how much space was freed.",
            stage.original.display(),
            stage.item.display(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{TaskId, capability::HarnessKind};
    use std::{fs, panic::AssertUnwindSafe};

    fn review_run(run_id: RunId, at: Timestamp) -> Run {
        let mut run = Run {
            chat_handover: None,
            helpers_checked: None,
            human_resolution: None,
            carried_on: None,
            force_stoppable: false,
            failure: None,
            cleanup_pending: false,
            nothing_running: false,
            run_id,
            task_id: TaskId::new(),
            harness: HarnessKind::Codex,
            requested_model: None,
            actual_model: None,
            requested_effort: None,
            launch_policy: None,
            actual_effort: None,
            account_label: None,
            native_session: None,
            state: RunState::Completed,
            admitted_at: at,
            dispatched_at: None,
            acknowledged_at: None,
            ended_at: Some(at),
            children: Vec::new(),
            earlier_children: None,
            outcome: None,
            holds_writer: false,
            mode: None,
            revisions: None,
            follow_up: None,
            reported: Vec::new(),
            chat_report: false,
            answered_by: None,
        };
        summary(&mut run).cleanup = Some(CleanupRunReview {
            candidates: Vec::new(),
            results: Vec::new(),
        });
        run
    }

    fn scratch_candidate(path: &Path) -> CleanupCandidate {
        CleanupCandidate {
            kind: CleanupKind::TaskScratch,
            class: CleanupClass::OphioLeftover,
            location: path.to_str().unwrap().into(),
            bytes: Some(4096),
            idle_seconds: 500_000,
            reason: "Temporary fixture".into(),
            evidence: Default::default(),
        }
    }

    #[test]
    fn only_live_home_runs_hold_cleanup() {
        let now = Timestamp::now();
        let mut run = review_run(RunId::new(), now);
        run.ended_at = None;
        for state in [
            RunState::Admitted,
            RunState::ReconciliationRequired,
            RunState::Completed,
        ] {
            run.state = state;
            assert!(!home_run_is_live(&run), "{state:?}");
        }
        for state in [
            RunState::Dispatching,
            RunState::Working,
            RunState::AwaitingApproval,
            RunState::AwaitingInput,
            RunState::Stopping,
        ] {
            run.state = state;
            assert!(home_run_is_live(&run), "{state:?}");
        }
        run.ended_at = Some(now);
        assert!(!home_run_is_live(&run));
    }

    #[test]
    fn cleanup_overflow_counts_unshowable_and_nested_candidates() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("scratch/bb11cc22dd33");
        let child = path.join("nested");
        fs::create_dir_all(&child).unwrap();
        let oversized = root.join("x".repeat(TEXT_LIMIT));
        crate::health_facts::fs_safety::with_test_process_scope(None, || {
            let (review, _, shortened) = scan_review(
                vec![
                    scratch_candidate(&path),
                    scratch_candidate(&child),
                    scratch_candidate(&oversized),
                ],
                &[],
                Some(&root),
            );
            assert!(shortened);
            assert_eq!(review.candidates.len(), 1);
            assert!(review.candidates[0].id.is_some());
            let (_, _, shortened) = scan_review(
                vec![
                    scratch_candidate(&path),
                    scratch_candidate(&path.join("bad\nname")),
                ],
                &[],
                Some(&root),
            );
            assert!(shortened);
        });
    }

    #[tokio::test]
    async fn a_scratch_reader_can_run_between_removal_items_but_not_during_one() {
        use std::{
            future::{Future, poll_fn},
            task::Poll,
            time::Duration,
        };

        let tmp = tempfile::tempdir().unwrap();
        let hub = CompanionHub::builder()
            .data_dir(tmp.path())
            .build()
            .await
            .unwrap();
        let (entered, mut items) = tokio::sync::mpsc::unbounded_channel();
        let (resume, blocked) = std::sync::mpsc::channel();
        let blocked = std::sync::Mutex::new(blocked);
        let worker_hub = hub.clone();
        let worker = tokio::spawn(async move {
            run_items(
                &worker_hub,
                false,
                vec!["first".into(), "second".into()],
                move |id| {
                    entered.send(id.to_owned()).unwrap();
                    if id == "first" {
                        blocked
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap();
                    }
                    Ok(false)
                },
            )
            .await
        });
        let wait = Duration::from_secs(5);
        assert_eq!(
            tokio::time::timeout(wait, items.recv())
                .await
                .unwrap()
                .as_deref(),
            Some("first")
        );
        let reader = hub.inner.scratch.read();
        tokio::pin!(reader);
        assert!(poll_fn(|cx| Poll::Ready(reader.as_mut().poll(cx).is_pending())).await);
        resume.send(()).unwrap();
        let guard = tokio::time::timeout(wait, reader).await.unwrap();
        assert!(matches!(
            items.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        drop(guard);
        assert_eq!(
            tokio::time::timeout(wait, items.recv())
                .await
                .unwrap()
                .as_deref(),
            Some("second")
        );
        worker.await.unwrap().unwrap();
        hub.shutdown().await.unwrap();
    }

    fn test_stage_record(root: &Path, path: &Path) -> KeptStage {
        let mut record = None;
        crate::health_facts::fs_safety::with_test_process_scope(None, || {
            let snapshot = remove_linux::capture(path, root).unwrap();
            let result = remove_linux::remove_with_hooks(
                path,
                root,
                &snapshot,
                |stage| {
                    record = Some(stage.clone());
                    Err("Stop before moving the folder".into())
                },
                || unreachable!(),
            );
            assert!(result.is_err());
        });
        KeptStage {
            stage: record.unwrap(),
            kind: CleanupKind::TaskScratch,
        }
    }

    #[tokio::test]
    async fn health_scan_removes_only_unclaimed_empty_private_stage_names() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let hub = CompanionHub::builder()
            .data_dir(root.clone())
            .build()
            .await
            .unwrap();
        let scratch = root.join("scratch/aa11bb22cc33");
        fs::create_dir_all(&scratch).unwrap();
        let record = test_stage_record(&root, &scratch);
        let recorded = record.stage.item.parent().unwrap().to_owned();
        let stage = |parent: &Path| parent.join(format!(".ophio-cleanup-{}", uuid::Uuid::new_v4()));
        let orphan = stage(&root);
        let with_files = stage(&root);
        let linked = stage(&root);
        let unrelated = stage(&scratch);
        let public_mode = stage(&root);
        let partial_name = root.join(".ophio-cleanup-partial");
        let wrong_version = root.join(".ophio-cleanup-11111111-1111-1111-8111-111111111111");
        let wrong_case = root.join(".ophio-cleanup-AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA");
        for dir in [
            &orphan,
            &recorded,
            &with_files,
            &unrelated,
            &public_mode,
            &partial_name,
            &wrong_version,
            &wrong_case,
        ] {
            fs::create_dir(dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::set_permissions(&public_mode, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&unrelated, &linked).unwrap();
        fs::write(with_files.join(".hidden"), b"keep me").unwrap();
        hub.write(|tx| {
            tx.put(KEPT_STAGE, "keep", &record)?;
            test_claim_location(tx, &scratch)
        })
        .unwrap();

        hub.collect_health_facts().await.unwrap();
        assert!(
            orphan.is_dir(),
            "the active scratch claim protects its staging parent"
        );
        hub.write(|tx| test_release_location(tx, &scratch)).unwrap();
        hub.collect_health_facts().await.unwrap();
        assert!(fs::symlink_metadata(&orphan).is_err());
        for kept in [
            &recorded,
            &with_files,
            &unrelated,
            &public_mode,
            &partial_name,
            &wrong_version,
            &wrong_case,
        ] {
            assert!(kept.is_dir(), "{}", kept.display());
        }
        assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert_eq!(fs::read(with_files.join(".hidden")).unwrap(), b"keep me");
        assert!(hub.read(|r| r.text(KEPT_STAGE, "keep")).unwrap().is_some());
        hub.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn staging_scan_prunes_only_the_proven_missing_record() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let hub = CompanionHub::builder()
            .data_dir(root.clone())
            .build()
            .await
            .unwrap();
        let path = root.join("scratch/aa11bb22cc33");
        fs::create_dir_all(&path).unwrap();
        let missing = test_stage_record(&root, &path);
        let unreadable = test_stage_record(&root, &path);
        let dangling = test_stage_record(&root, &path);
        let unreadable_path = unreadable.stage.item.parent().unwrap();
        fs::create_dir(unreadable_path).unwrap();
        fs::set_permissions(unreadable_path, fs::Permissions::from_mode(0o000)).unwrap();
        symlink(
            root.join("missing-target"),
            dangling.stage.item.parent().unwrap(),
        )
        .unwrap();
        hub.write(|tx| {
            tx.put(KEPT_STAGE, "missing", &missing)?;
            tx.put(KEPT_STAGE, "unreadable", &unreadable)?;
            tx.put(KEPT_STAGE, "dangling", &dangling)
        })
        .unwrap();

        // A missing ancestor leaves the scan unable to verify the stage root.
        let scratch = root.join("scratch");
        let moved_scratch = root.join("scratch-moved");
        fs::rename(&scratch, &moved_scratch).unwrap();
        assert!(staging_candidates(&hub).await.unwrap().is_empty());
        assert!(
            hub.read(|r| r.text(KEPT_STAGE, "missing"))
                .unwrap()
                .is_some()
        );
        fs::rename(&moved_scratch, &scratch).unwrap();

        assert!(staging_candidates(&hub).await.unwrap().is_empty());
        let keys = hub.read(|r| r.entries::<KeptStage>(KEPT_STAGE)).unwrap();
        assert_eq!(
            keys.into_iter().map(|(key, _)| key).collect::<Vec<_>>(),
            ["dangling", "unreadable"]
        );
        fs::set_permissions(unreadable_path, fs::Permissions::from_mode(0o700)).unwrap();
        hub.shutdown().await.unwrap();
    }

    #[test]
    fn startup_keeps_unreadable_staging_records_even_without_the_active_claim() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let path = root.join("scratch/aa11bb22cc33");
        fs::create_dir_all(&path).unwrap();
        let unreadable = test_stage_record(&root, &path);
        let missing = test_stage_record(&root, &path);
        let container = unreadable.stage.item.parent().unwrap();
        fs::create_dir(container).unwrap();
        fs::set_permissions(container, fs::Permissions::from_mode(0o000)).unwrap();

        let at = Timestamp::now();
        let mut db = store::Store::open(root.join("db"), store::Retention::default()).unwrap();
        db.write(at, |tx| {
            let ledger = Ledger {
                claimed: BTreeMap::from([("keep".into(), None), ("drop".into(), None)]),
                ..Default::default()
            };
            tx.put(LEDGER, RunId::new(), &ledger)?;
            tx.put(KEPT_STAGE, "keep", &unreadable)?;
            tx.put(KEPT_STAGE, "drop", &missing)
        })
        .unwrap();
        recover(&mut db, at).unwrap();
        assert!(db.read(|r| r.text(KEPT_STAGE, "keep")).unwrap().is_some());
        assert!(db.read(|r| r.text(KEPT_STAGE, "drop")).unwrap().is_none());
        fs::set_permissions(container, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn cleanup_restart_restores_intact_data_or_reports_the_exact_path_without_overwriting() {
        for new_original in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let path = root.join("scratch/bb11cc22dd33");
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("fixture"), b"the approved data").unwrap();
            let db_path = root.join("fixture.sqlite");
            let mut db = store::Store::open(&db_path, store::Retention::default()).unwrap();
            let run = RunId::new();
            let id = RunId::new().to_string();
            let unstarted = RunId::new().to_string();
            let at = Timestamp::now();
            crate::health_facts::fs_safety::with_test_process_scope(None, || {
                let snapshot = remove_linux::capture(&path, &root).unwrap();
                let entry = Entry {
                    candidate: scratch_candidate(&path),
                    anchor: root.clone(),
                    snapshot: snapshot.clone(),
                };
                db.write(at, |tx| {
                    publish(tx, review_run(run, at))?;
                    save_ledger(
                        tx,
                        run,
                        &Ledger {
                            entries: BTreeMap::from([
                                (id.clone(), entry.clone()),
                                (unstarted.clone(), entry),
                            ]),
                            claimed: BTreeMap::from([
                                (id.clone(), None),
                                (unstarted.clone(), None),
                            ]),
                        },
                    )
                })
                .unwrap();
                let interruption = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    remove_linux::remove_with_hooks(
                        &path,
                        &root,
                        &snapshot,
                        |stage| {
                            db.write(at, |tx| {
                                let mut active = ActiveLocation::new(run, &path);
                                active.stage = Some(stage.clone());
                                tx.put(ACTIVE, &id, &active)
                            })
                            .unwrap();
                            Ok(())
                        },
                        || -> Result<(), String> {
                            panic!("test interruption after the move and before any removal");
                        },
                    )
                }));
                assert!(interruption.is_err());
            });
            let active: ActiveLocation = db.read(|r| r.require(ACTIVE, &id)).unwrap();
            let staged = active.stage.unwrap().item;
            assert!(!path.exists());
            assert_eq!(
                fs::read(staged.join("fixture")).unwrap(),
                b"the approved data"
            );
            db.write(at, |tx| {
                assert_eq!(abandon_unstarted(tx, run, None)?, (true, true));
                let mut receipt: Run = tx.read().require("run", run)?;
                assert!(
                    summary(&mut receipt)
                        .findings
                        .iter()
                        .any(|text| text == RECOVERY_PENDING)
                );
                let ledger: Ledger = tx.read().require(LEDGER, run)?;
                assert!(ledger.claimed.contains_key(&id));
                assert!(!ledger.claimed.contains_key(&unstarted));
                Ok(())
            })
            .unwrap();
            let failure = db
                .read(|read| ensure_location_idle(read, &path))
                .unwrap_err();
            let store::Error::Rule(failure) = failure else {
                panic!("expected a temporary recovery refusal: {failure}");
            };
            assert_eq!(failure.message, RECOVERY_WAITING);
            assert!(location_busy(&failure));
            drop(db);
            if new_original {
                fs::create_dir(&path).unwrap();
                fs::write(path.join("fixture"), b"a new folder").unwrap();
            }
            let mut db = store::Store::open(&db_path, store::Retention::default()).unwrap();
            recover(&mut db, at).unwrap();
            recover(&mut db, at).unwrap(); // A second startup does not replay a result or removal.
            db.read(|read| {
                let mut receipt: Run = read.require("run", run)?;
                assert!(
                    !summary(&mut receipt)
                        .findings
                        .iter()
                        .any(|text| text == RECOVERY_PENDING)
                );
                let results = &review(&receipt).unwrap().results;
                let kept = read.get::<KeptStage>(KEPT_STAGE, &id)?;
                assert_eq!(results.len(), 2);
                let result = results.iter().find(|result| result.id == id).unwrap();
                assert_eq!(result.status, CleanupActionStatus::Skipped);
                let reason = result.reason.as_ref().unwrap();
                if new_original {
                    assert!(reason.contains(staged.to_str().unwrap()), "{reason}");
                    assert_eq!(
                        fs::read(staged.join("fixture")).unwrap(),
                        b"the approved data"
                    );
                    assert_eq!(fs::read(path.join("fixture")).unwrap(), b"a new folder");
                    let candidate = staging_candidate(&kept.unwrap()).expect("still reported");
                    assert_eq!(candidate.location, staged.to_str().unwrap());
                    assert_eq!(candidate.class, CleanupClass::WarnOnly);
                    let (review, ledger, _) = scan_review(vec![candidate], &[], Some(&root));
                    assert!(review.candidates[0].id.is_none());
                    assert!(ledger.entries.is_empty());
                } else {
                    assert!(kept.is_none());
                    assert!(reason.contains("put the folder back"), "{reason}");
                    assert_eq!(
                        fs::read(path.join("fixture")).unwrap(),
                        b"the approved data"
                    );
                    assert!(!staged.exists());
                }
                ensure_location_idle(read, &path)
            })
            .unwrap();
        }
    }
}
