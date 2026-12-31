// SPDX-License-Identifier: Apache-2.0
//! Scheduled tasks (docs/scheduled-tasks.md): work that starts itself on a
//! 5-field cron line in the computer's own time zone.
//!
//! A schedule keeps the work it starts (project, prompt, tool, model,
//! effort, mode, access) and its timing. When a time comes due the computer
//! starts that work as an ordinary task through Next up, as the person's
//! automatic start would, started by Ophio and recorded as scheduled. Every
//! run is a task with its usual Receipt; the schedule keeps a short history.
//!
//! The rules, each in one place here:
//! - A computer that was asleep or off runs the latest missed time once
//!   when it is back, never a backlog ([`crate::schedule_timing`]).
//! - An occurrence fires once: what is to be admitted is kept before it is
//!   admitted, and admitting it again after a restart is deduplicated by
//!   its command id (`Firing`), as the agent-updates check keeps `tried_at`.
//!   An active Clean-up claim delays admission, but not past the next
//!   occurrence or 24 hours.
//! - One at a time: while the previous run is going or waiting, a time that
//!   comes due is skipped and the skip recorded.
//! - Authority: making, changing, pausing, deleting and Run now need the
//!   tasks and approvals grants, like automatic start, and are the person's
//!   alone (`person_only`). The one whose schedule it is (whoever last saved
//!   or resumed it) is checked again at every run; when that no longer
//!   holds, nothing runs and the schedule pauses saying why. A run gets
//!   exactly the saved mode, model and access, never more.
//! - Any tool may run a schedule. Antigravity signed in with Google may too:
//!   Google's terms as of December 2026 let another program start agy
//!   through its supported interfaces. Older phones still read
//!   `refused_tools`, which is now always empty.
//! - A run that stops for an approval or a question waits [`ANSWER_WAIT`]
//!   for an answer, then is stopped cleanly with a note. A run still in Next
//!   up after [`START_WAIT`] is taken out. Nothing waits forever.
//! - After [`PAUSE_AFTER_FAILURES`] failed runs in a row the schedule pauses
//!   itself and raises one Attention item.
//! - A run that goes fine is quiet: no notification, just its history.
//!
//! The target may be one project, a chosen set or the whole computer; only
//! one project runs in this version, and the others are refused plainly.
//! Platform-neutral throughout.
use crate::api::Caller;
use crate::github_watch::{headline_item, raise_item};
use crate::schedule_timing::{self, Zone};
use crate::{CompanionHub, error};
#[path = "scheduled_prompt.rs"]
pub(crate) mod prompt;
use protocol::auth::{Grants, Principal};
use protocol::command::{Command, CommandEnvelope, CommandResult, TaskPlacement};
use protocol::model::{
    Approval, ApprovalState, AttentionItem, AttentionKind, Project, Run, RunState, Task, TaskKind,
    TaskMode, TaskState, TimelineBody, TimelineItem,
};
use protocol::queue::{QueueAuthorization, QueueView};
use protocol::schedule_templates::RunFacts;
use protocol::schedules::{
    CronPreview, MAX_HISTORY, MAX_NAME, MAX_PROJECTS, MAX_PROMPT, MAX_SCHEDULES,
    PAUSE_AFTER_FAILURES, Schedule, ScheduleAction, ScheduleDetail, ScheduleDraft, ScheduleOutcome,
    ScheduleRun, ScheduleTarget, SchedulesView,
};
use protocol::time::Timestamp;
use protocol::{
    AttentionId, CommandId, ErrorCode, Event, ProjectId, ProtocolError, ScheduleId, TaskId,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Each schedule, as [`Kept`], by schedule id.
pub(crate) const SCHEDULES: &str = "schedule";
/// Each schedule's runs, newest first, by schedule id.
const RUNS: &str = "schedule_runs";
/// Which of a chat turn's schedule cards have set up a schedule, by run
/// id: each card sets up one, even after that schedule is deleted.
const SUGGESTIONS_USED: &str = "schedule_suggestions_used";
/// Which schedule, and which of its times, started a task, by task id.
pub(crate) const SCHEDULED_TASK: &str = "scheduled_task";
/// The schedule a `CreateTask` the scheduler admits is for, by command id:
/// the task it makes is recorded as that schedule's run in the same
/// transaction.
const SCHEDULED_COMMAND: &str = "scheduled_command";
/// A scheduled run Ophio is stopping because nobody answered, by task id.
const UNANSWERED_STOP: &str = "schedule_unanswered_stop";

/// How long a scheduled run waits for an answer to an approval or a
/// question before it is stopped. Ophio already lets a turn go on without
/// an answer after ten minutes (`carry_on`), so this never holds the
/// project; four hours lets a morning run's question be seen in the day,
/// and is shorter than the tightest preset (every 6 hours), so the next time
/// finds the last one settled.
pub(crate) const ANSWER_WAIT: Duration = Duration::from_secs(4 * 60 * 60);
/// How long a run may wait in Next up for the project to be free.
pub(crate) const START_WAIT: Duration = Duration::from_secs(4 * 60 * 60);
/// How long a stop Ophio asked for may take before it is forced.
const STOP_GRACE: Duration = Duration::from_secs(5 * 60);
/// The longest the scheduler sleeps while there are schedules: a computer
/// waking from sleep is noticed within this, whatever its timers did.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// A held start also has a time limit if the next occurrence is far off.
const CLEANUP_START_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
/// The shortest wait between looks.
const MIN_LOOK_MS: i64 = 1_000;

const NOT_YET: &str =
    "Schedules for several projects can’t run yet. Choose one project, or the whole computer.";
const NO_HOME: &str =
    "This computer has no Home to run whole-computer schedules in. Choose one project.";
const MAY_NOT_FACTS: &str = "it reads facts about this computer, and whoever made the schedule can no longer manage the computer. Resume it from a phone that can, and it will run as that phone.";
const FACTS_NEED_MANAGE: &str = "This schedule reads facts about this computer, so only a phone that may manage the computer can make or change it.";
const STILL_GOING: &str =
    "The last run of this schedule is still going. Run now once it has finished.";
const MAY_NOT: &str = "whoever made the schedule can no longer start tasks and answer approvals on this computer. Resume it from a phone that can, and it will run as that phone.";
const NO_PROJECT: &str = "Ophio didn’t start this run: its project is no longer on this computer.";
const UNANSWERED_NOTE: &str = "Nobody answered within 4 hours, so Ophio stopped this scheduled run. Its next run starts as usual.";
const NOT_STARTED_NOTE: &str = "The project stayed busy for 4 hours, so Ophio took this scheduled run out of Next up. Its next run starts as usual.";
const SKIPPED_NOTE: &str = "Skipped: the last run was still going.";
const CLEANUP_START_HELD: &str = "This run is waiting for Clean-up to finish in its folder. You don’t need to tap Run now again.";
const CLEANUP_RESTART_HELD: &str = "This run is waiting for Øphio to restart and check an interrupted Clean-up in its folder. You don’t need to tap Run now again.";
const CLEANUP_START_EXPIRED: &str =
    "This run didn’t start in time because Clean-up hadn’t finished with its folder.";
const START_EXPIRED: &str = "This run was still waiting to start after 24 hours.";

fn skipped_paused(project: &str) -> String {
    format!("Skipped: Next up in {project} is paused.")
}

fn run_now_paused(project: &str) -> String {
    format!(
        "Next up in {project} is paused, so Ophio didn’t start this run. Resume Next up there, then Run now."
    )
}

/// A start may have waited for cleanup while a person edited, paused, or
/// deleted the schedule. It must not turn into an ordinary task by mistake.
pub(crate) fn require_firing(
    r: &store::Read<'_>,
    schedule: ScheduleId,
    command: CommandId,
    caller: &Caller,
    now: Timestamp,
    zone: Zone,
) -> store::Result<()> {
    if r.get::<ScheduleId>(SCHEDULED_COMMAND, command)? == Some(schedule)
        && let Some(kept) = r.get::<Kept>(SCHEDULES, schedule)?
        && kept.created_by == caller.principal
        && let Some(firing) = &kept.firing
        && firing.envelope.command_id == command
    {
        let (deadline, note) = firing_deadline(&kept, firing, zone);
        if now >= deadline {
            return Err(error(ErrorCode::Expired, note).into());
        }
        return Ok(());
    }
    Err(error(
        ErrorCode::Conflict,
        "This scheduled start was changed or cancelled.",
    )
    .into())
}

/// Scheduled starts never resume Next up. Recheck its pause and the
/// scheduler's grants at admission, and choose the position against the
/// current queue: people may have changed it while a start waited.
pub(crate) fn queue_position(
    r: &store::Read<'_>,
    command: CommandId,
    project_id: ProjectId,
    caller: &Caller,
    requested: Option<u32>,
) -> store::Result<Option<u32>> {
    let Some(id) = r.get::<ScheduleId>(SCHEDULED_COMMAND, command)? else {
        return Ok(requested);
    };
    let kept: Kept = r.require(SCHEDULES, id)?;
    if !caller.grants.tasks || !caller.grants.approvals {
        return Err(error(ErrorCode::PermissionDenied, MAY_NOT).into());
    }
    // Only the facts about the whole computer need Manage; a start kept
    // before its kind was recorded read the computer's health.
    let needs_manage = kept
        .firing
        .is_some_and(|f| f.facts.is_some() && f.facts_kind.is_none_or(RunFacts::needs_manage));
    if needs_manage && !caller.grants.admin {
        return Err(error(ErrorCode::PermissionDenied, MAY_NOT_FACTS).into());
    }
    let queue = r.get::<QueueView>("queue", project_id)?;
    if queue.as_ref().is_some_and(|q| q.paused) {
        let name = r
            .get::<Project>("project", project_id)?
            .map_or_else(|| "this project".to_owned(), |p| p.name);
        return Err(error(ErrorCode::Conflict, run_now_paused(&name)).into());
    }
    // Ahead of what waits for the person in Next up, after what has started.
    Ok(queue
        .and_then(|q| q.items.iter().position(|item| item.is_pending()))
        .map(|index| index as u32))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    schedule: Schedule,
    /// Whose authority it runs with: whoever last saved or resumed it.
    created_by: Principal,
    /// Times up to here are handled: run, skipped, or passed over while it
    /// was paused or before it was changed.
    through: Timestamp,
    /// The latest time due that the scheduler took, run or skipped. A time
    /// at or before it is never taken again.
    #[serde(default)]
    last_due: Option<Timestamp>,
    /// The run being started, kept before it is admitted.
    #[serde(default)]
    firing: Option<Firing>,
    /// The run started and not yet settled.
    #[serde(default)]
    open: Option<OpenRun>,
    /// The Attention item raised when it paused itself.
    #[serde(default)]
    alert: Option<AttentionId>,
    /// When it last paused, by itself or by the person; none while it
    /// runs, and for one paused before this was kept.
    #[serde(default)]
    paused_at: Option<Timestamp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Firing {
    due_at: Timestamp,
    fired_at: Timestamp,
    manual: bool,
    envelope: CommandEnvelope,
    previous: Option<TaskId>,
    /// Old starts have no flag: they may already have waited for Clean-up.
    #[serde(default)]
    cleanup_held: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cleanup_wait_message: Option<String>,
    /// The facts gathered for this run, for its first turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facts: Option<String>,
    /// Which kind they are, to check at the start that the run may still
    /// have them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facts_kind: Option<RunFacts>,
}

fn firing_deadline(kept: &Kept, firing: &Firing, zone: Zone) -> (Timestamp, &'static str) {
    let limit = after(firing.fired_at, CLEANUP_START_WAIT);
    if firing.cleanup_held == Some(false) {
        // A crash can interrupt admission before it records why the start
        // is waiting. Never replay even that start days later.
        return (limit, START_EXPIRED);
    }
    let next = (!kept.schedule.paused)
        .then(|| schedule_timing::parse(&kept.schedule.cron).ok())
        .flatten()
        .and_then(|line| line.next_after(firing.due_at, zone));
    (
        next.map_or(limit, |next| next.min(limit)),
        CLEANUP_START_EXPIRED,
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenRun {
    task_id: TaskId,
    due_at: Timestamp,
    fired_at: Timestamp,
    manual: bool,
    /// When it ended still waiting for an answer: the earliest request.
    #[serde(default)]
    waiting_since: Option<Timestamp>,
    /// When Ophio asked it to stop because nobody answered.
    #[serde(default)]
    stop_asked_at: Option<Timestamp>,
}

/// What started a task the scheduler started: the schedule and the time it
/// was due. The previous run of the same schedule is found from here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ScheduledTask {
    pub schedule_id: ScheduleId,
    pub due_at: Timestamp,
    #[serde(default)]
    pub manual: bool,
    /// The task the schedule's previous run made, if any.
    #[serde(default)]
    pub previous_task: Option<TaskId>,
    /// Authority frozen with this occurrence, not with a later schedule edit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_owner: Option<Principal>,
    /// Whose current grants gate the facts when this occurrence starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts_owner: Option<Principal>,
}

/// The project a run of a schedule for `target` starts in: the one
/// project, or Home for the whole computer. None when there isn't one.
fn run_project(r: &store::Read<'_>, target: &ScheduleTarget) -> store::Result<Option<ProjectId>> {
    Ok(match target {
        ScheduleTarget::Project { project_id } => r
            .get::<Project>("project", project_id)?
            .map(|p| p.project_id),
        ScheduleTarget::Computer => r
            .list::<Project>("project")?
            .into_iter()
            .find(|p| p.home)
            .map(|p| p.project_id),
        ScheduleTarget::Projects { .. } => None,
    })
}

/// The scheduled start of `task_id`, if a schedule started it.
pub(crate) fn started_by(
    r: &store::Read<'_>,
    task_id: TaskId,
) -> store::Result<Option<ScheduledTask>> {
    r.get(SCHEDULED_TASK, task_id)
}

fn after(at: Timestamp, wait: Duration) -> Timestamp {
    Timestamp(at.0 + wait.as_millis() as i64)
}

fn creator(kept: &Kept) -> Caller {
    Caller {
        principal: kept.created_by,
        grants: Grants::owner(),
    }
}

fn runs_of(r: &store::Read<'_>, id: ScheduleId) -> store::Result<Vec<ScheduleRun>> {
    Ok(r.get::<Vec<ScheduleRun>>(RUNS, id)?.unwrap_or_default())
}

/// Every schedule, with the runs Ophio keeps of it, newest first: for the
/// facts a run about schedules is given (`template_facts`).
pub(crate) fn every_schedule(
    r: &store::Read<'_>,
) -> store::Result<Vec<(Schedule, Vec<ScheduleRun>)>> {
    r.list::<Kept>(SCHEDULES)?
        .into_iter()
        .map(|k| {
            let runs = runs_of(r, k.schedule.schedule_id)?;
            Ok((k.schedule, runs))
        })
        .collect()
}

/// The new branch a scheduled run linked to GitHub commits on,
/// named by Ophio: the project's prefix, the schedule's name, the day, and
/// a short random part so no two runs share one.
fn scheduled_branch(prefix: &str, name: &str, now: Timestamp) -> protocol::model::TaskBranch {
    let day = chrono::DateTime::from_timestamp_millis(now.0)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let random = uuid::Uuid::new_v4().simple().to_string();
    protocol::model::TaskBranch {
        name: format!(
            "{prefix}{}-{day}-{}",
            crate::launchers::slug(name),
            &random[..6]
        ),
        new: true,
    }
}

/// The kind of facts kept for a run under `RUN_FACTS`, by task.
const RUN_FACTS_KIND: &str = "scheduled_run_facts_kind";

/// Why a queued run's facts were left out when it started.
const FACTS_NOT_NOW: &str = "whoever the schedule runs as is no longer allowed them, so Ophio left them out, and the previous run's report with them.";

/// Facts stored before their kind was recorded were the health check.
fn facts_kind(r: &store::Read<'_>, task_id: TaskId) -> store::Result<RunFacts> {
    Ok(r.get(RUN_FACTS_KIND, task_id)?
        .unwrap_or(RunFacts::HealthCheck))
}

/// The occurrence owner's current grants, if the schedule still exists
/// and the owner still has the grant its facts need.
fn facts_allowed(
    r: &store::Read<'_>,
    task: &Task,
    origin: &ScheduledTask,
    kind: RunFacts,
) -> store::Result<Option<Grants>> {
    if r.get::<Kept>(SCHEDULES, origin.schedule_id)?.is_none() {
        return Ok(None);
    }
    let owner = Caller {
        // Older tasks already recorded the principal that created them.
        principal: origin.facts_owner.unwrap_or(task.created_by),
        grants: Grants::owner(),
    };
    let Ok(caller) = CompanionHub::current_caller(r, &owner) else {
        return Ok(None);
    };
    let allowed = if kind.needs_manage() {
        caller.grants.admin
    } else {
        caller.grants.tasks
    };
    Ok(allowed.then_some(caller.grants))
}

/// When each paused schedule paused, where Ophio kept it: for the facts a
/// run about schedules is given.
pub(crate) fn paused_since(
    r: &store::Read<'_>,
) -> store::Result<std::collections::HashMap<ScheduleId, Timestamp>> {
    Ok(r.list::<Kept>(SCHEDULES)?
        .into_iter()
        .filter(|k| k.schedule.paused)
        .filter_map(|k| Some((k.schedule.schedule_id, k.paused_at?)))
        .collect())
}

/// Whether `command` is a run the scheduler is starting.
pub(crate) fn is_scheduled_command(r: &store::Read<'_>, command: CommandId) -> store::Result<bool> {
    Ok(r.get::<ScheduleId>(SCHEDULED_COMMAND, command)?.is_some())
}

/// Records `run` in the history: in place of the entry for its task, or as
/// the newest.
fn record(tx: &mut store::Write<'_>, kept: &mut Kept, run: ScheduleRun) -> store::Result<()> {
    let id = kept.schedule.schedule_id;
    let mut runs = runs_of(&tx.read(), id)?;
    match (run.task_id, runs.first()) {
        (Some(task), Some(first)) if first.task_id == Some(task) => runs[0] = run.clone(),
        _ => match run
            .task_id
            .and_then(|t| runs.iter().position(|r| r.task_id == Some(t)))
        {
            Some(i) => runs[i] = run.clone(),
            None => runs.insert(0, run.clone()),
        },
    }
    runs.truncate(MAX_HISTORY);
    tx.put(RUNS, id, &runs)?;
    kept.schedule.last_run = runs.into_iter().next();
    Ok(())
}

fn keep(tx: &mut store::Write<'_>, kept: &Kept) -> store::Result<()> {
    tx.put(SCHEDULES, kept.schedule.schedule_id, kept)?;
    tx.emit(Event::ScheduleChanged {
        schedule_id: kept.schedule.schedule_id,
    })?;
    Ok(())
}

/// Pauses `kept` by itself, saying why, with one Attention item about it.
fn pause_alone(
    tx: &mut store::Write<'_>,
    kept: &mut Kept,
    reason: String,
    task_id: Option<TaskId>,
    now: Timestamp,
) -> store::Result<()> {
    if kept.schedule.paused {
        return Ok(());
    }
    kept.schedule.paused = true;
    kept.paused_at = Some(now);
    kept.schedule.pause_reason = Some(reason.clone());
    kept.schedule.revision += 1;
    kept.schedule.updated_at = now;
    kept.schedule.next_run_at = None;
    let headline = format!("“{}” is paused", kept.schedule.name);
    let body = format!("{reason} Resume it from Scheduled on the Tasks tab once that’s fixed.");
    let item = match task_id {
        Some(task_id) => headline_item(
            task_id,
            AttentionKind::Failure,
            protocol::notifications::AlertTopic::Failed,
            &headline,
            Some(body),
            now,
        ),
        None => {
            let mut item = headline_item(
                TaskId::new(),
                AttentionKind::Failure,
                protocol::notifications::AlertTopic::Failed,
                &headline,
                Some(body),
                now,
            );
            item.task_id = None;
            item
        }
    };
    resolve_alert(tx, kept, now)?;
    kept.alert = Some(item.attention_id);
    raise_item(tx, item)
}

fn resolve_alert(tx: &mut store::Write<'_>, kept: &mut Kept, now: Timestamp) -> store::Result<()> {
    let Some(id) = kept.alert.take() else {
        return Ok(());
    };
    let Some(mut item) = tx.read().get::<AttentionItem>("attention", id)? else {
        return Ok(());
    };
    if item.resolved_at.is_some() {
        return Ok(());
    }
    item.resolved_at = Some(now);
    tx.put("attention", id, &item)?;
    tx.emit(Event::AttentionResolved { attention_id: id })?;
    if let Some(task_id) = item.task_id {
        crate::runs::recount_attention(tx, task_id)?;
    }
    Ok(())
}

/// Settles the open run as `outcome`, counting it towards pausing.
fn settle(
    tx: &mut store::Write<'_>,
    kept: &mut Kept,
    outcome: ScheduleOutcome,
    note: Option<String>,
    now: Timestamp,
) -> store::Result<()> {
    let Some(open) = kept.open.take() else {
        return Ok(());
    };
    record(
        tx,
        kept,
        ScheduleRun {
            due_at: open.due_at,
            fired_at: open.fired_at,
            manual: open.manual,
            task_id: Some(open.task_id),
            run_id: None,
            outcome,
            note,
            ended_at: Some(now),
        },
    )?;
    count(tx, kept, outcome, Some(open.task_id), now)
}

fn count(
    tx: &mut store::Write<'_>,
    kept: &mut Kept,
    outcome: ScheduleOutcome,
    task_id: Option<TaskId>,
    now: Timestamp,
) -> store::Result<()> {
    if outcome == ScheduleOutcome::Succeeded {
        kept.schedule.failures_in_a_row = 0;
    } else if outcome.is_failure() {
        kept.schedule.failures_in_a_row += 1;
        if kept.schedule.failures_in_a_row >= PAUSE_AFTER_FAILURES {
            let reason = format!(
                "Paused after {} failed runs in a row.",
                kept.schedule.failures_in_a_row
            );
            pause_alone(tx, kept, reason, task_id, now)?;
        }
    }
    keep(tx, kept)
}

/// A run that didn't start, recorded as `outcome`.
fn not_run(
    tx: &mut store::Write<'_>,
    kept: &mut Kept,
    (due_at, manual): (Timestamp, bool),
    outcome: ScheduleOutcome,
    note: String,
    now: Timestamp,
) -> store::Result<()> {
    record(
        tx,
        kept,
        ScheduleRun {
            due_at,
            fired_at: now,
            manual,
            task_id: None,
            run_id: None,
            outcome,
            note: Some(note),
            ended_at: Some(now),
        },
    )?;
    if outcome == ScheduleOutcome::Skipped {
        return keep(tx, kept);
    }
    count(tx, kept, outcome, None, now)
}

/// Drop an unadmitted start without counting it as a failure.
fn discard_firing(
    tx: &mut store::Write<'_>,
    kept: &mut Kept,
    firing: Firing,
    note: &str,
    now: Timestamp,
) -> store::Result<()> {
    tx.delete(SCHEDULED_COMMAND, firing.envelope.command_id)?;
    record(
        tx,
        kept,
        ScheduleRun {
            due_at: firing.due_at,
            fired_at: firing.fired_at,
            manual: firing.manual,
            task_id: None,
            run_id: None,
            outcome: ScheduleOutcome::Skipped,
            note: Some(note.into()),
            ended_at: Some(now),
        },
    )
}

/// The earliest request `task_id` still waits on an answer to.
fn earliest_request(r: &store::Read<'_>, task_id: TaskId) -> store::Result<Option<Timestamp>> {
    Ok(r.list::<Approval>("approval")?
        .into_iter()
        .filter(|a| a.task_id == task_id && a.state == ApprovalState::Pending)
        .map(|a| a.requested_at)
        .min())
}

/// Called as the task `CreateTask` made is stored: when the scheduler
/// admitted it, the task is that schedule's run.
pub(crate) fn made(
    tx: &mut store::Write<'_>,
    command: CommandId,
    task: &Task,
) -> store::Result<()> {
    let Some(id) = tx.read().get::<ScheduleId>(SCHEDULED_COMMAND, command)? else {
        return Ok(());
    };
    tx.delete(SCHEDULED_COMMAND, command)?;
    let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
        return Ok(());
    };
    let Some(firing) = kept.firing.take() else {
        return Ok(());
    };
    if firing.envelope.command_id != command {
        kept.firing = Some(firing);
        return Ok(());
    }
    tx.put(
        SCHEDULED_TASK,
        task.task_id,
        &ScheduledTask {
            schedule_id: id,
            due_at: firing.due_at,
            manual: firing.manual,
            previous_task: firing.previous,
            cleanup_owner: crate::health_facts::actions::opted_in(&kept.schedule)
                .then_some(kept.created_by),
            facts_owner: Some(kept.created_by),
        },
    )?;
    if let Some(facts) = &firing.facts {
        tx.put(crate::schedule_templates::RUN_FACTS, task.task_id, facts)?;
        if let Some(kind) = firing.facts_kind {
            tx.put(RUN_FACTS_KIND, task.task_id, &kind)?;
        }
    }
    kept.open = Some(OpenRun {
        task_id: task.task_id,
        due_at: firing.due_at,
        fired_at: firing.fired_at,
        manual: firing.manual,
        waiting_since: None,
        stop_asked_at: None,
    });
    record(
        tx,
        &mut kept,
        ScheduleRun {
            due_at: firing.due_at,
            fired_at: firing.fired_at,
            manual: firing.manual,
            task_id: Some(task.task_id),
            run_id: None,
            outcome: ScheduleOutcome::Running,
            note: None,
            ended_at: None,
        },
    )?;
    keep(tx, &kept)
}

/// The open scheduled run of `task`, and its schedule.
fn open_for(r: &store::Read<'_>, task: &Task) -> store::Result<Option<Kept>> {
    let Some(started) = started_by(r, task.task_id)? else {
        return Ok(None);
    };
    let Some(kept) = r.get::<Kept>(SCHEDULES, started.schedule_id)? else {
        return Ok(None);
    };
    Ok(kept
        .open
        .as_ref()
        .is_some_and(|o| o.task_id == task.task_id)
        .then_some(kept))
}

/// Whether `task` is a schedule's run that hasn't settled.
pub(crate) fn is_open(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    Ok(open_for(r, task)?.is_some())
}

/// Whether this failure will be the one that pauses its schedule. The run is
/// still open while the digest captures its final result, so count the failure
/// that is about to settle.
pub(crate) fn will_pause_after_failure(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    let Some(kept) = open_for(r, task)? else {
        return Ok(false);
    };
    Ok(!kept.schedule.paused
        && kept.schedule.failures_in_a_row.saturating_add(1) >= PAUSE_AFTER_FAILURES)
}

/// `task`'s scheduled run was recorded as having succeeded, then its agent
/// failed, or left its result unconfirmed, in a turn it began by itself. The
/// run is recorded as failed instead and counts toward pausing the schedule,
/// as if it had ended that way. A later run of the schedule already recorded
/// leaves it as it is.
pub(crate) fn failed_late(
    tx: &mut store::Write<'_>,
    task: &Task,
    now: Timestamp,
) -> store::Result<()> {
    let Some(started) = started_by(&tx.read(), task.task_id)? else {
        return Ok(());
    };
    let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, started.schedule_id)? else {
        return Ok(());
    };
    let id = kept.schedule.schedule_id;
    let mut runs = runs_of(&tx.read(), id)?;
    let Some(last) = runs.first_mut() else {
        return Ok(());
    };
    if last.task_id != Some(task.task_id) || last.outcome != ScheduleOutcome::Succeeded {
        return Ok(());
    }
    last.outcome = ScheduleOutcome::Failed;
    tx.put(RUNS, id, &runs)?;
    kept.schedule.last_run = runs.first().cloned();
    // Its success had reset the count: the failures in a row before it
    // count again, and this one with them.
    let before = runs
        .iter()
        .skip(1)
        .filter(|run| run.outcome == ScheduleOutcome::Succeeded || run.outcome.is_failure())
        .take_while(|run| run.outcome.is_failure())
        .count();
    kept.schedule.failures_in_a_row = u32::try_from(before).unwrap_or(u32::MAX);
    count(
        tx,
        &mut kept,
        ScheduleOutcome::Failed,
        Some(task.task_id),
        now,
    )
}

/// Whether the end of `task`'s run is a scheduled run going fine, which
/// tells nobody: nothing it asked is still waiting for an answer.
pub(crate) fn quiet_success(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    if open_for(r, task)?.is_none() {
        return Ok(false);
    }
    for a in r.list::<Approval>("approval")? {
        if a.task_id == task.task_id
            && a.state == ApprovalState::Pending
            && !crate::carry_on::blocks(r, &a)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

impl CompanionHub {
    pub(crate) fn schedule_zone(&self) -> Zone {
        self.inner
            .schedule_zone
            .lock()
            .map(|z| *z)
            .unwrap_or(Zone::Local)
    }

    #[cfg(test)]
    pub(crate) fn set_schedule_zone(&self, zone: Zone) {
        *self.inner.schedule_zone.lock().unwrap() = zone;
    }

    /// Settles a scheduled run as its turn ends, in the same transaction.
    pub(crate) fn schedule_run_ended(
        &self,
        tx: &mut store::Write<'_>,
        task: &Task,
        state: RunState,
        now: Timestamp,
    ) -> store::Result<bool> {
        let Some(mut kept) = open_for(&tx.read(), task)? else {
            return Ok(false);
        };
        let unanswered = tx
            .read()
            .get::<bool>(UNANSWERED_STOP, task.task_id)?
            .is_some();
        let outcome = match state {
            RunState::Completed => match earliest_request(&tx.read(), task.task_id)? {
                Some(since) => {
                    // Ended while still asking: it waits for the answer.
                    if let Some(open) = kept.open.as_mut() {
                        open.waiting_since = Some(since);
                        let run = ScheduleRun {
                            due_at: open.due_at,
                            fired_at: open.fired_at,
                            manual: open.manual,
                            task_id: Some(open.task_id),
                            run_id: None,
                            outcome: ScheduleOutcome::Waiting,
                            note: None,
                            ended_at: None,
                        };
                        record(tx, &mut kept, run)?;
                    }
                    keep(tx, &kept)?;
                    self.inner.schedules.notify_one();
                    return Ok(false);
                }
                None => ScheduleOutcome::Succeeded,
            },
            RunState::Failed | RunState::ReconciliationRequired => ScheduleOutcome::Failed,
            RunState::Interrupted if unanswered => ScheduleOutcome::Unanswered,
            RunState::Interrupted => ScheduleOutcome::Stopped,
            _ => return Ok(false),
        };
        let note = if unanswered {
            tx.delete(UNANSWERED_STOP, task.task_id)?;
            crate::carry_on::let_go(tx, task.task_id, now)?;
            Some(UNANSWERED_NOTE.to_owned())
        } else {
            None
        };
        let succeeded = outcome == ScheduleOutcome::Succeeded;
        settle(tx, &mut kept, outcome, note, now)?;
        self.inner.schedules.notify_one();
        Ok(succeeded)
    }

    fn schedule_view(&self, kept: &Kept, zone: Zone) -> Schedule {
        let mut s = kept.schedule.clone();
        let line = schedule_timing::parse(&s.cron).ok();
        if let Some(line) = &line {
            // Descriptions saved by earlier versions can be out of date.
            // The cron line is authoritative; displaying it makes no edit.
            s.when = line.words();
        }
        s.next_run_at = if s.paused {
            None
        } else {
            line.and_then(|line| line.next_after(kept.through.max(self.inner.clock.now()), zone))
        };
        s
    }

    pub(crate) async fn schedules_view(&self) -> Result<SchedulesView, ProtocolError> {
        let zone = self.schedule_zone();
        let (kept, computer) = self.read(|r| {
            Ok((
                r.list::<Kept>(SCHEDULES)?,
                crate::computer_name::effective(r, &self.inner.hostname)?.0,
            ))
        })?;
        let mut schedules: Vec<Schedule> =
            kept.iter().map(|k| self.schedule_view(k, zone)).collect();
        schedules.sort_by(|a, b| {
            (a.paused, a.next_run_at.map_or(i64::MAX, |t| t.0), &a.name).cmp(&(
                b.paused,
                b.next_run_at.map_or(i64::MAX, |t| t.0),
                &b.name,
            ))
        });
        Ok(SchedulesView {
            schedules,
            computer,
            time_zone: zone.name(),
            refused_tools: Vec::new(),
        })
    }

    pub(crate) fn schedule_detail(
        &self,
        id: ScheduleId,
    ) -> Result<Option<ScheduleDetail>, ProtocolError> {
        let zone = self.schedule_zone();
        self.read(|r| {
            let Some(kept) = r.get::<Kept>(SCHEDULES, id)? else {
                return Ok(None);
            };
            let mut runs = runs_of(r, id)?;
            for run in &mut runs {
                if let Some(task_id) = run.task_id {
                    run.run_id = match prompt::launch_id(r, task_id)? {
                        Some(initial) => Some(initial),
                        // Older occurrences did not save the launch id. Their
                        // task was created for the occurrence, so its first
                        // admitted run is still the one in this history row.
                        None => r.history_first_run(task_id)?.map(|run| run.run_id),
                    };
                }
            }
            Ok(Some(ScheduleDetail {
                schedule: self.schedule_view(&kept, zone),
                runs,
            }))
        })
    }

    pub(crate) fn schedule_preview(&self, cron: &str) -> CronPreview {
        let zone = self.schedule_zone();
        match schedule_timing::parse(cron) {
            Ok(line) => CronPreview {
                when: Some(line.words()),
                problem: None,
                // Strictly after now, so never a time already past.
                next: line.upcoming(self.inner.clock.now(), zone, 3),
            },
            Err(problem) => CronPreview {
                when: None,
                problem: Some(problem),
                next: Vec::new(),
            },
        }
    }

    /// Carries out a person's change to a schedule, once admitted.
    pub(crate) async fn schedule_action(
        &self,
        caller: &Caller,
        envelope: &CommandEnvelope,
        action: &ScheduleAction,
    ) -> Result<Option<CommandResult>, ProtocolError> {
        if caller.principal == Principal::System {
            return Err(error(
                ErrorCode::PermissionDenied,
                "Only a person makes or changes a schedule.",
            ));
        }
        let now = self.inner.clock.now();
        let result = match action {
            ScheduleAction::Save { schedule } => {
                let id = self.save_schedule(caller, envelope, schedule).await?;
                Some(CommandResult::ScheduleSaved { schedule_id: id })
            }
            ScheduleAction::SetPaused {
                schedule_id,
                paused,
            } => {
                let paused = *paused;
                self.write(|tx| {
                    let mut kept: Kept = tx.read().require(SCHEDULES, schedule_id)?;
                    // A change suggested in a chat applies only to the
                    // schedule as its agent saw it.
                    if envelope.expected_revision.is_some() {
                        domain::revision(envelope.expected_revision, kept.schedule.revision)?;
                    }
                    if kept.schedule.paused == paused {
                        return Ok(());
                    }
                    kept.schedule.paused = paused;
                    kept.schedule.revision += 1;
                    kept.schedule.updated_at = now;
                    kept.paused_at = paused.then_some(now);
                    if paused {
                        kept.schedule.pause_reason = None;
                        if let Some(firing) = kept.firing.take() {
                            discard_firing(tx, &mut kept, firing, "This run was cancelled because the schedule was paused before it started.", now)?;
                        }
                    } else {
                        // Times passed while paused are not run; it runs as
                        // the one who resumed it.
                        kept.schedule.pause_reason = None;
                        kept.schedule.failures_in_a_row = 0;
                        kept.through = now;
                        kept.created_by = caller.principal;
                        resolve_alert(tx, &mut kept, now)?;
                    }
                    keep(tx, &kept)
                })?;
                None
            }
            ScheduleAction::Delete { schedule_id } => {
                self.write(|tx| {
                    let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, schedule_id)? else {
                        return Ok(());
                    };
                    if envelope.expected_revision.is_some() {
                        domain::revision(envelope.expected_revision, kept.schedule.revision)?;
                    }
                    resolve_alert(tx, &mut kept, now)?;
                    if let Some(firing) = &kept.firing {
                        tx.delete(SCHEDULED_COMMAND, firing.envelope.command_id)?;
                    }
                    tx.delete(SCHEDULES, schedule_id)?;
                    tx.delete(RUNS, schedule_id)?;
                    tx.emit(Event::ScheduleChanged {
                        schedule_id: *schedule_id,
                    })?;
                    Ok(())
                })?;
                None
            }
            ScheduleAction::RunNow { schedule_id } => {
                let kept = self
                    .read(|r| r.get::<Kept>(SCHEDULES, schedule_id))?
                    .ok_or_else(|| error(ErrorCode::NotFound, "That schedule was deleted."))?;
                self.fire(kept, now, true).await?
            }
        };
        self.inner.schedules.notify_one();
        Ok(result)
    }

    async fn save_schedule(
        &self,
        caller: &Caller,
        envelope: &CommandEnvelope,
        draft: &ScheduleDraft,
    ) -> Result<ScheduleId, ProtocolError> {
        let invalid = |m: &str| error(ErrorCode::InvalidRequest, m);
        let name = draft.name.trim();
        if name.is_empty() {
            return Err(invalid("Give the schedule a name."));
        }
        if name.chars().count() > MAX_NAME {
            return Err(invalid("That name is too long."));
        }
        let prompt = draft.work.prompt.trim();
        if prompt.is_empty() {
            return Err(invalid("Say what the scheduled task should do."));
        }
        if prompt.chars().count() > MAX_PROMPT {
            return Err(invalid("That is too long for a scheduled task."));
        }
        let line = schedule_timing::parse(&draft.cron).map_err(|m| invalid(&m))?;
        if let ScheduleTarget::Projects { project_ids } = &draft.target {
            if project_ids.is_empty() || project_ids.len() > MAX_PROJECTS {
                return Err(invalid("Choose between 1 and 50 projects."));
            }
            return Err(error(ErrorCode::Unsupported, NOT_YET));
        }
        // Facts about the whole computer are the Manage permission's to
        // hand an agent, redacted as they are.
        if draft.work.facts.is_some_and(RunFacts::needs_manage) && !caller.grants.admin {
            return Err(error(ErrorCode::PermissionDenied, FACTS_NEED_MANAGE));
        }
        // Saving commits on a local branch is work on one project's code.
        if draft.work.pull_request
            && (draft.work.mode != TaskMode::Work || draft.target.single_project().is_none())
        {
            return Err(invalid(
                "Only Work for one project can save commits to a local branch. Scheduled runs never upload.",
            ));
        }
        let now = self.inner.clock.now();
        // Only a new schedule records the chat card it was suggested on.
        let suggested = draft
            .suggested
            .clone()
            .filter(|_| draft.schedule_id.is_none());
        // What an agent wrote must read as it is: no characters a person
        // can't see, even if a phone let them through.
        if suggested.is_some()
            && (crate::chat_schedules::hidden_characters(name)
                || crate::chat_schedules::hidden_characters(prompt))
        {
            return Err(invalid(
                "The name or instructions hold characters you can't see. Type them again and save.",
            ));
        }
        let mut work = draft.work.clone();
        work.prompt = prompt.to_owned();
        work.title = match work.title.trim() {
            "" => name.to_owned(),
            title => title.chars().take(MAX_NAME).collect(),
        };
        let id = self.write(|tx| {
            if draft.work.facts == Some(RunFacts::ProjectActivity) {
                let home = match &draft.target {
                    ScheduleTarget::Computer => true,
                    ScheduleTarget::Project { project_id } => tx
                        .read()
                        .get::<Project>("project", project_id)?
                        .is_some_and(|p| p.home),
                    ScheduleTarget::Projects { .. } => false,
                };
                if home {
                    return Err(
                        invalid("Project briefing needs one project; Home isn't one.").into(),
                    );
                }
            }
            if run_project(&tx.read(), &draft.target)?.is_none() {
                let why = match draft.target {
                    ScheduleTarget::Computer => NO_HOME,
                    _ => "That project is no longer on this computer.",
                };
                return Err(error(ErrorCode::NotFound, why).into());
            }
            // Whether the card's instructions were the person's own words.
            let mut from_person = false;
            let existing = match draft.schedule_id {
                Some(id) => {
                    let kept: Kept = tx
                        .read()
                        .get(SCHEDULES, id)?
                        .ok_or_else(|| error(ErrorCode::NotFound, "That schedule was deleted."))?;
                    domain::revision(envelope.expected_revision, kept.schedule.revision)?;
                    Some(kept)
                }
                None => {
                    if let Some(at) = &suggested {
                        from_person = crate::chat_schedules::check_suggested(&tx.read(), at)?;
                        if let Some(made) = tx
                            .read()
                            .list::<Kept>(SCHEDULES)?
                            .into_iter()
                            .find(|k| k.schedule.suggested.as_ref() == Some(at))
                        {
                            return Err(error(
                                ErrorCode::Conflict,
                                "This suggestion is already set up.",
                            )
                            .with_detail(serde_json::json!({
                                "schedule_id": made.schedule.schedule_id
                            }))
                            .into());
                        }
                        // One card makes one schedule, even after it is deleted.
                        let mut used: Vec<u32> =
                            tx.read().get(SUGGESTIONS_USED, at.run)?.unwrap_or_default();
                        if used.contains(&at.index) {
                            return Err(error(
                                ErrorCode::Conflict,
                                "This suggestion was set up once already, and that schedule has since been deleted. Make a new one from Scheduled.",
                            )
                            .into());
                        }
                        used.push(at.index);
                        tx.put(SUGGESTIONS_USED, at.run, &used)?;
                    }
                    if tx.read().list::<Kept>(SCHEDULES)?.len() >= MAX_SCHEDULES {
                        return Err(invalid(
                            "This computer has as many schedules as it keeps. Delete one first.",
                        )
                        .into());
                    }
                    None
                }
            };
            let kept = match existing {
                Some(mut kept) => {
                    // Edited instructions apply only to times after the edit.
                    kept.through = now;
                    if let Some(firing) = kept.firing.take() {
                        discard_firing(tx, &mut kept, firing, "This run was cancelled because the schedule was edited before it started.", now)?;
                    }
                    let s = &mut kept.schedule;
                    s.name = name.to_owned();
                    s.target = draft.target.clone();
                    s.work = work.clone();
                    s.cron = line.text().to_owned();
                    s.when = line.words();
                    s.template = draft.template.clone().or(s.template.take());
                    s.revision += 1;
                    s.updated_at = now;
                    kept.created_by = caller.principal;
                    kept
                }
                None => Kept {
                    schedule: Schedule {
                        schedule_id: ScheduleId::new(),
                        revision: 1,
                        name: name.to_owned(),
                        target: draft.target.clone(),
                        work: work.clone(),
                        cron: line.text().to_owned(),
                        when: line.words(),
                        template: draft.template.clone(),
                        from_task: draft.from_task,
                        suggested: suggested.clone(),
                        instructions_from_person: from_person,
                        paused: false,
                        pause_reason: None,
                        created_at: now,
                        updated_at: now,
                        next_run_at: None,
                        failures_in_a_row: 0,
                        last_run: None,
                    },
                    created_by: caller.principal,
                    through: now,
                    last_due: None,
                    firing: None,
                    open: None,
                    alert: None,
                    paused_at: None,
                },
            };
            keep(tx, &kept)?;
            Ok(kept.schedule.schedule_id)
        })?;
        Ok(id)
    }

    /// One look at every schedule: finishes a start a restart interrupted,
    /// settles or stops what has waited too long, and starts what is due.
    /// Says how long until it needs to look again; `None` when there are no
    /// schedules and no pending digest windows.
    pub(crate) async fn schedules_once(&self) -> Option<Duration> {
        let _one = self.inner.scheduling.lock().await;
        let now = self.inner.clock.now();
        if let Err(e) = self.write(|tx| crate::schedule_digest::process_due(tx, now)) {
            tracing::error!(code = ?e.code, "schedule digests could not be processed");
            return Some(LOOK_EVERY);
        }
        let ids = match self.read(|r| r.list::<Kept>(SCHEDULES)) {
            Ok(kept) => kept
                .into_iter()
                .map(|k| k.schedule.schedule_id)
                .collect::<Vec<_>>(),
            Err(e) => {
                tracing::error!(code = ?e.code, "schedules could not be read");
                return Some(LOOK_EVERY);
            }
        };
        if ids.is_empty() {
            return match self.read(crate::schedule_digest::next_due) {
                Ok(Some(due)) => Some(Duration::from_millis(
                    (due.0 - now.0)
                        .max(MIN_LOOK_MS)
                        .min(LOOK_EVERY.as_millis() as i64) as u64,
                )),
                Ok(None) => None,
                Err(e) => {
                    tracing::error!(code = ?e.code, "schedule digest timing could not be read");
                    Some(LOOK_EVERY)
                }
            };
        }
        for id in &ids {
            if let Err(e) = self.look_at(*id).await {
                tracing::error!(code = ?e.code, "a schedule could not be looked at");
            }
        }
        Some(self.next_look().unwrap_or(LOOK_EVERY))
    }

    async fn look_at(&self, id: ScheduleId) -> Result<(), ProtocolError> {
        let Some(kept) = self.read(|r| r.get::<Kept>(SCHEDULES, id))? else {
            return Ok(());
        };
        if let Some(firing) = kept.firing.clone() {
            let now = self.inner.clock.now();
            let (deadline, note) = firing_deadline(&kept, &firing, self.schedule_zone());
            if now < deadline {
                let _ = self.admit_firing(&kept, firing).await?;
                return Ok(());
            }
            self.write(|tx| {
                let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                    return Ok(());
                };
                if kept.firing.as_ref().is_some_and(|current| {
                    current.envelope.command_id == firing.envelope.command_id
                }) {
                    kept.firing = None;
                    discard_firing(tx, &mut kept, firing, note, now)?;
                    keep(tx, &kept)?;
                }
                Ok(())
            })?;
        }
        if kept.open.is_some() {
            self.look_at_open(id).await?;
        }
        let Some(kept) = self.read(|r| r.get::<Kept>(SCHEDULES, id))? else {
            return Ok(());
        };
        if kept.schedule.paused {
            return Ok(());
        }
        let now = self.inner.clock.now();
        let Ok(line) = schedule_timing::parse(&kept.schedule.cron) else {
            return Ok(());
        };
        if let Some(due) = line.latest_due(kept.through, now, self.schedule_zone()) {
            match self.fire(kept, due, false).await {
                Ok(_) => {}
                Err(e) if e.code == ErrorCode::Conflict => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// How long until a time is due or a wait runs out, at most a minute.
    fn next_look(&self) -> Result<Duration, ProtocolError> {
        let zone = self.schedule_zone();
        let now = self.inner.clock.now();
        let kept = self.read(|r| r.list::<Kept>(SCHEDULES))?;
        let mut soonest = after(now, LOOK_EVERY);
        if let Some(due) = self.read(crate::schedule_digest::next_due)? {
            soonest = soonest.min(due);
        }
        for k in &kept {
            // A held start is retried on a wake or the regular look, but
            // must be dropped as soon as its deadline comes up.
            if let Some(firing) = &k.firing {
                soonest = soonest.min(firing_deadline(k, firing, zone).0);
            } else if !k.schedule.paused
                && let Some(next) = schedule_timing::parse(&k.schedule.cron)
                    .ok()
                    .and_then(|l| l.next_after(k.through, zone))
            {
                soonest = soonest.min(next);
            }
        }
        // Never look again at once: a time that is somehow due and not
        // taken waits a moment instead of spinning.
        Ok(Duration::from_millis(
            (soonest.0 - now.0).max(MIN_LOOK_MS) as u64
        ))
    }

    /// Starts the run for `due_at` if the schedule is still at this revision.
    async fn fire(
        &self,
        kept: Kept,
        due_at: Timestamp,
        manual: bool,
    ) -> Result<Option<CommandResult>, ProtocolError> {
        let id = kept.schedule.schedule_id;
        let revision = kept.schedule.revision;
        #[cfg(test)]
        preflight_hold::wait(id).await;
        // Gathered before the start is kept, so a restart finds the same
        // facts; not when this time won't start a run anyway.
        let facts = match kept.schedule.work.facts {
            // The empty block tells launch to gather Project briefing then.
            Some(RunFacts::ProjectActivity) => Some((RunFacts::ProjectActivity, String::new())),
            Some(facts)
                if kept.firing.is_none()
                    && kept.open.is_none()
                    && (manual || !kept.schedule.paused) =>
            {
                let previous_run = if facts == RunFacts::Overnight {
                    self.read(|r| prompt::previous_morning_briefing(r, &runs_of(r, id)?))?
                } else {
                    None
                };
                let about = crate::template_facts::FactsFor {
                    project: kept.schedule.target.single_project(),
                    previous_run,
                };
                Some((facts, self.facts_for_run(facts, manual, about).await))
            }
            _ => None,
        };
        // Its named branch needs the project's GitHub workflow on, `origin`
        // on GitHub, and the person signed in to GitHub; without them the
        // run works as its instructions say for a run with no branch. A
        // GitHub that is only out of reach still gives it its branch: the
        // run starts from the default branch this computer has. Decided
        // again below from the schedule as it is then, so an edit
        // meanwhile is never overruled.
        let on_github = match kept.schedule.target.single_project() {
            Some(project_id)
                if kept.schedule.work.pull_request && kept.schedule.work.mode == TaskMode::Work =>
            {
                let ready = self.inner.github.is_some()
                    && self
                        .github_settings(project_id)
                        .is_ok_and(|s| s.mode != protocol::github::GithubMode::Off)
                    && self.on_github(project_id).await.is_ok()
                    && match self.github() {
                        Ok(gh) => !matches!(
                            crate::github::login(&*gh).await,
                            Err(e) if e.code == ErrorCode::AccountNotReady
                        ),
                        Err(_) => false,
                    };
                ready.then_some(project_id)
            }
            _ => None,
        };
        let now = self.inner.clock.now();
        let mut already_waiting = None;
        let firing = self.write(|tx| {
            let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                return Ok(None);
            };
            if kept.schedule.revision != revision {
                // Leave the edited schedule's timing alone. The next look
                // will work out what is due from that schedule instead.
                if manual {
                    return Err(error(
                        ErrorCode::Conflict,
                        "This schedule changed. Try Run now again.",
                    )
                    .into());
                }
                return Ok(None);
            }
            if let Some(firing) = &kept.firing {
                if manual {
                    if firing.cleanup_held != Some(false) {
                        already_waiting = Some(
                            firing
                                .cleanup_wait_message
                                .clone()
                                .unwrap_or_else(|| CLEANUP_START_HELD.into()),
                        );
                    } else {
                        return Err(error(
                            ErrorCode::Conflict,
                            "This run is already getting ready to start.",
                        )
                        .into());
                    }
                }
                return Ok(None);
            }
            if !manual {
                kept.through = kept.through.max(now);
                // A time no later than one already taken is not taken
                // again, whatever the clock or the zone did meanwhile.
                if kept.last_due.is_some_and(|last| due_at <= last) {
                    keep(tx, &kept)?;
                    return Ok(None);
                }
                kept.last_due = Some(due_at);
            }
            if kept.open.is_some() {
                if manual {
                    return Err(error(ErrorCode::Conflict, STILL_GOING).into());
                }
                not_run(
                    tx,
                    &mut kept,
                    (due_at, manual),
                    ScheduleOutcome::Skipped,
                    SKIPPED_NOTE.into(),
                    now,
                )?;
                return Ok(None);
            }
            if !manual && kept.schedule.paused {
                return Ok(None);
            }
            // What stops it until someone changes something pauses it at
            // once: running it again would only fail the same way.
            let stopped =
                |tx: &mut store::Write<'_>, kept: &mut Kept, why: String| -> store::Result<()> {
                    // A person's Run now hears why at once instead.
                    if manual {
                        return Err(error(ErrorCode::PermissionDenied, why).into());
                    }
                    record(
                        tx,
                        kept,
                        ScheduleRun {
                            due_at,
                            fired_at: now,
                            manual,
                            task_id: None,
                            run_id: None,
                            outcome: ScheduleOutcome::Refused,
                            note: Some(why.clone()),
                            ended_at: Some(now),
                        },
                    )?;
                    kept.schedule.failures_in_a_row += 1;
                    pause_alone(tx, kept, why, None, now)?;
                    keep(tx, kept)
                };
            let grants = CompanionHub::current_caller(&tx.read(), &creator(&kept))
                .map(|c| c.grants)
                .ok();
            if !grants.as_ref().is_some_and(|g| g.tasks && g.approvals) {
                stopped(
                    tx,
                    &mut kept,
                    format!("Ophio didn’t start this run: {MAY_NOT}"),
                )?;
                return Ok(None);
            }
            if kept.schedule.work.facts.is_some_and(RunFacts::needs_manage)
                && !grants.as_ref().is_some_and(|g| g.admin)
            {
                stopped(
                    tx,
                    &mut kept,
                    format!("Ophio didn’t start this run: {MAY_NOT_FACTS}"),
                )?;
                return Ok(None);
            }
            if let ScheduleTarget::Projects { .. } = kept.schedule.target {
                stopped(
                    tx,
                    &mut kept,
                    format!("Ophio didn’t start this run. {NOT_YET}"),
                )?;
                return Ok(None);
            }
            let Some(project_id) = run_project(&tx.read(), &kept.schedule.target)? else {
                let why = match kept.schedule.target {
                    ScheduleTarget::Computer => format!("Ophio didn’t start this run. {NO_HOME}"),
                    _ => NO_PROJECT.into(),
                };
                stopped(tx, &mut kept, why)?;
                return Ok(None);
            };
            let Some(project) = tx.read().get::<Project>("project", project_id)? else {
                stopped(tx, &mut kept, NO_PROJECT.into())?;
                return Ok(None);
            };
            // A paused Next up stays paused: the person, or a failed run,
            // said nothing starts by itself there. The time is skipped, not
            // failed, and Run now says so. For the whole computer that is
            // Home's Next up.
            let queue: Option<QueueView> = tx.read().get("queue", project_id)?;
            if queue.as_ref().is_some_and(|q| q.paused) {
                if manual {
                    return Err(error(ErrorCode::Conflict, run_now_paused(&project.name)).into());
                }
                not_run(
                    tx,
                    &mut kept,
                    (due_at, manual),
                    ScheduleOutcome::Skipped,
                    skipped_paused(&project.name),
                    now,
                )?;
                return Ok(None);
            }
            let w = &kept.schedule.work;
            // Checked for this project, and still asked for: the run works
            // on a new branch of Ophio's naming, its own and no other.
            let settings: protocol::github::GithubSettings = tx
                .read()
                .get(crate::github::SETTINGS, project_id)?
                .unwrap_or_default();
            let branch = (on_github == Some(project_id)
                && w.pull_request
                && w.mode == TaskMode::Work
                && settings.mode != protocol::github::GithubMode::Off)
                .then(|| scheduled_branch(&settings.branch_prefix, &kept.schedule.name, now));
            let (facts_kind, facts) = facts
                .or_else(|| {
                    // A previous occurrence may have settled during preflight.
                    w.facts.map(|kind| {
                        (
                            kind,
                            crate::template_facts::unavailable(
                                "they weren't gathered before this start.",
                            ),
                        )
                    })
                })
                .unzip();
            let envelope = CommandEnvelope::new(Command::CreateTask {
                goal: false,
                origin: None,
                from_chat: None,
                project_id,
                kind: TaskKind::Coding,
                mode: Some(w.mode),
                title: Some(w.title.clone()),
                prompt: w.prompt.clone(),
                bundle: None,
                harness: w.harness,
                model: w.model.clone(),
                effort: w.effort.clone(),
                launch_policy: w.launch_policy,
                github: branch
                    .is_some()
                    .then(|| Box::new(protocol::github::GithubLink::NewPr)),
                branch,
                start: None,
                place: None,
                browser: w.browser,
                mission: None,
                target_id: None,
                placement: TaskPlacement::Queue {
                    // Chosen against the live queue when this is admitted.
                    position: None,
                    authorization: QueueAuthorization::AutoStart,
                },
                agent_chosen: Some(true),
                conversation: None,
                continue_outside: None,
                access: w.access.clone(),
                review: None,
            });
            let previous = runs_of(&tx.read(), id)?.iter().find_map(|r| r.task_id);
            let firing = Firing {
                due_at,
                fired_at: now,
                manual,
                envelope,
                previous,
                cleanup_held: Some(false),
                cleanup_wait_message: None,
                facts,
                facts_kind,
            };
            tx.put(SCHEDULED_COMMAND, firing.envelope.command_id, &id)?;
            kept.firing = Some(firing.clone());
            keep(tx, &kept)?;
            Ok(Some((kept, firing)))
        })?;
        let waiting = match firing {
            Some((kept, firing)) => self.admit_firing(&kept, firing).await?,
            None => already_waiting,
        };
        Ok(waiting
            .filter(|_| manual)
            .map(|message| CommandResult::ScheduleStartWaiting { message }))
    }

    /// A command admitted for a schedule. Boxed, as Run now admits it while
    /// its own command is being carried out.
    fn admit_scheduled<'a>(
        &'a self,
        caller: &'a Caller,
        schedule: ScheduleId,
        envelope: CommandEnvelope,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = protocol::CommandReceipt> + Send + 'a>>
    {
        Box::pin(self.admit_with_context(
            caller,
            envelope,
            self.inner.clock.now(),
            None,
            crate::commands::AdmissionContext {
                started_by: ports::RunStarter::Ophio,
                scheduled: Some(schedule),
                ..Default::default()
            },
        ))
    }

    /// Admits a kept start: the first time, or again after a restart, when
    /// the command id makes a second admission the first one's receipt.
    async fn admit_firing(
        &self,
        kept: &Kept,
        firing: Firing,
    ) -> Result<Option<String>, ProtocolError> {
        let caller = creator(kept);
        let id = kept.schedule.schedule_id;
        let receipt = self
            .admit_scheduled(&caller, id, firing.envelope.clone())
            .await;
        let failed = receipt.error;
        let command = firing.envelope.command_id;
        // Admission does not keep a rejection caused by a cleanup location
        // claim. Leave the original time and command ID to try again.
        if let Some(failure) = failed
            .as_ref()
            .filter(|failure| crate::health_facts::actions::location_busy(failure))
        {
            let message = if crate::health_facts::actions::waiting_for_restart(failure) {
                CLEANUP_RESTART_HELD
            } else {
                CLEANUP_START_HELD
            };
            return self.write(|tx| {
                let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                    return Ok(None);
                };
                let Some(current) = kept
                    .firing
                    .as_mut()
                    .filter(|f| f.envelope.command_id == command)
                else {
                    return Ok(None);
                };
                if current.cleanup_held != Some(true)
                    || current.cleanup_wait_message.as_deref() != Some(message)
                {
                    current.cleanup_held = Some(true);
                    current.cleanup_wait_message = Some(message.into());
                    keep(tx, &kept)?;
                }
                Ok(Some(message.into()))
            });
        }
        let expired = failed.as_ref().filter(|e| {
            e.code == ErrorCode::Expired
                && matches!(e.message.as_str(), CLEANUP_START_EXPIRED | START_EXPIRED)
        });
        let manual = firing.manual;
        let project_id = match &firing.envelope.body {
            Command::CreateTask { project_id, .. } => Some(*project_id),
            _ => None,
        };
        let now = self.inner.clock.now();
        self.write(|tx| {
            let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                tx.delete(SCHEDULED_COMMAND, command)?;
                return Ok(());
            };
            let still = kept
                .firing
                .as_ref()
                .is_some_and(|f| f.envelope.command_id == command);
            if !still {
                return Ok(());
            }
            kept.firing = None;
            if let Some(expired) = expired {
                discard_firing(tx, &mut kept, firing, &expired.message, now)?;
                return keep(tx, &kept);
            }
            tx.delete(SCHEDULED_COMMAND, command)?;
            // Next up paused after the time was taken: skipped, as when it
            // was paused before.
            let paused = match (&failed, project_id) {
                (Some(e), Some(project_id)) if e.code == ErrorCode::Conflict => tx
                    .read()
                    .get::<QueueView>("queue", project_id)?
                    .filter(|q| q.paused)
                    .and(tx.read().get::<Project>("project", project_id)?),
                _ => None,
            };
            match (&failed, paused) {
                (Some(_), Some(project)) => not_run(
                    tx,
                    &mut kept,
                    (firing.due_at, manual),
                    ScheduleOutcome::Skipped,
                    skipped_paused(&project.name),
                    now,
                ),
                (Some(e), None) => not_run(
                    tx,
                    &mut kept,
                    (firing.due_at, manual),
                    ScheduleOutcome::Refused,
                    format!("Ophio didn’t start this run: {}", e.message),
                    now,
                ),
                // Admitted before, and the task recorded then.
                (None, _) => keep(tx, &kept),
            }
        })?;
        match failed {
            Some(e) if manual => Err(e),
            Some(_) => Ok(None),
            None => {
                self.progress_queues();
                Ok(None)
            }
        }
    }

    /// Settles an open run the end of its turn didn't (its task removed, or
    /// an answer that came without a new turn), and stops one that waited
    /// too long to start or for an answer.
    async fn look_at_open(&self, id: ScheduleId) -> Result<(), ProtocolError> {
        let now = self.inner.clock.now();
        let Some(kept) = self.read(|r| r.get::<Kept>(SCHEDULES, id))? else {
            return Ok(());
        };
        let Some(open) = kept.open.clone() else {
            return Ok(());
        };
        let (task, run, item) = self.read(|r| {
            let task = r.get::<Task>("task", open.task_id)?;
            let run = match task.as_ref().and_then(|t| t.current_run) {
                Some(run) => r.get::<Run>("run", run)?,
                None => None,
            };
            let item = match &task {
                Some(t) => r.get::<QueueView>("queue", t.project_id)?.and_then(|q| {
                    let revision = q.revision;
                    q.items
                        .into_iter()
                        .find(|i| i.task_id == t.task_id && i.is_pending())
                        .map(|i| (i, revision))
                }),
                None => None,
            };
            Ok((task, run, item))
        })?;
        let Some(task) = task.filter(|t| t.state != TaskState::Archived) else {
            return self.write(|tx| {
                let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                    return Ok(());
                };
                settle(
                    tx,
                    &mut kept,
                    ScheduleOutcome::Stopped,
                    Some("Its task was removed.".into()),
                    now,
                )
            });
        };
        // Still in Next up.
        if let Some((item, revision)) = item {
            // Time spent waiting for admission wasn't spent in Next up.
            if after(item.added_at, START_WAIT) <= now {
                let mut envelope = CommandEnvelope::new(Command::QueueRemove {
                    item_id: item.item_id,
                });
                envelope.expected_revision = Some(revision);
                let receipt = self.admit(&creator(&kept), envelope).await;
                // Still there, it may yet start: settled only once it's out,
                // so the next time can't run beside it. Tried again next look.
                if let Some(e) = &receipt.error
                    && e.code != ErrorCode::NotFound
                {
                    tracing::info!(code = ?e.code, "a scheduled run could not be taken out of Next up");
                    return Ok(());
                }
                self.write(|tx| {
                    let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                        return Ok(());
                    };
                    settle(
                        tx,
                        &mut kept,
                        ScheduleOutcome::NotStarted,
                        Some(NOT_STARTED_NOTE.into()),
                        now,
                    )
                })?;
                self.progress_queues();
            }
            return Ok(());
        }
        let live = run.as_ref().is_some_and(|r| !r.state.is_terminal());
        let asked = self.read(|r| earliest_request(r, task.task_id))?;
        if let Some(since) = asked.or(open.waiting_since)
            && after(since, ANSWER_WAIT) <= now
        {
            if live {
                let force = open
                    .stop_asked_at
                    .is_some_and(|at| after(at, STOP_GRACE) <= now);
                if open.stop_asked_at.is_none() || force {
                    self.stop_unanswered(&kept, &task, force).await?;
                }
                return Ok(());
            }
            // The turn ended asking: what it asked is let go, and said so.
            return self.write(|tx| {
                let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                    return Ok(());
                };
                crate::carry_on::let_go(tx, task.task_id, now)?;
                tx.emit(Event::TimelineAppended {
                    task_id: task.task_id,
                    item: TimelineItem {
                        seq: 0,
                        at: now,
                        run_id: task.current_run,
                        item: TimelineBody::Note {
                            text: UNANSWERED_NOTE.into(),
                            update: None,
                        },
                    },
                })?;
                settle(
                    tx,
                    &mut kept,
                    ScheduleOutcome::Unanswered,
                    Some(UNANSWERED_NOTE.into()),
                    now,
                )
            });
        }
        // Answered, or nothing left to answer, with no turn going: it ended
        // as its task did.
        if !live && asked.is_none() && open.waiting_since.is_some() {
            let outcome = match task.state {
                TaskState::Completed => ScheduleOutcome::Succeeded,
                TaskState::Failed | TaskState::ReconciliationRequired => ScheduleOutcome::Failed,
                TaskState::Interrupted => ScheduleOutcome::Stopped,
                _ => return Ok(()),
            };
            return self.write(|tx| {
                let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)? else {
                    return Ok(());
                };
                settle(tx, &mut kept, outcome, None, now)
            });
        }
        Ok(())
    }

    /// Stops a scheduled run nobody answered, as its creator, the way the
    /// guard over runs stops one: Next up isn't paused by it.
    async fn stop_unanswered(
        &self,
        kept: &Kept,
        task: &Task,
        force: bool,
    ) -> Result<(), ProtocolError> {
        let id = kept.schedule.schedule_id;
        let now = self.inner.clock.now();
        if force
            && let Some(run) = task.current_run
            && !self.read(|r| Ok(r.get::<Run>("run", run)?.is_some_and(|r| r.force_stoppable)))?
        {
            return Ok(());
        }
        let envelope = CommandEnvelope::new(Command::StopTask {
            task_id: task.task_id,
            force,
        });
        let command_id = envelope.command_id;
        self.write(|tx| {
            tx.put(crate::watchdog::GUARD_STOP, command_id, &true)?;
            tx.put(UNANSWERED_STOP, task.task_id, &true)?;
            if let Some(mut kept) = tx.read().get::<Kept>(SCHEDULES, id)?
                && let Some(open) = kept.open.as_mut()
            {
                open.stop_asked_at = Some(now);
                tx.put(SCHEDULES, id, &kept)?;
            }
            Ok(())
        })?;
        let receipt = self.admit(&creator(kept), envelope).await;
        if let Some(e) = receipt.error {
            self.write(|tx| tx.delete(crate::watchdog::GUARD_STOP, command_id))?;
            if e.code != ErrorCode::AlreadyResolved {
                tracing::info!(code = ?e.code, "a scheduled run nobody answered could not be stopped");
            }
        }
        Ok(())
    }
}

/// Lets a test hold one schedule's start after the scheduler read it and
/// before it is kept, where facts and GitHub checks would otherwise wait.
#[cfg(test)]
pub(crate) mod preflight_hold {
    use protocol::ScheduleId;
    use std::sync::Mutex;
    use tokio::sync::oneshot::{self, Receiver, Sender};

    type Hold = (ScheduleId, Sender<()>, Receiver<()>);
    static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

    /// Holds the next start of `schedule`: the first receiver hears once it
    /// is held there, and the sender lets it go on.
    pub(crate) fn hold(schedule: ScheduleId) -> (Receiver<()>, Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, blocked) = oneshot::channel();
        HOLDS.lock().unwrap().push((schedule, entered, blocked));
        (waiting, release)
    }

    pub(super) async fn wait(schedule: ScheduleId) {
        let held = {
            let mut holds = HOLDS.lock().unwrap();
            let at = holds.iter().position(|(id, _, _)| *id == schedule);
            at.map(|at| holds.swap_remove(at))
        };
        if let Some((_, entered, blocked)) = held {
            let _ = entered.send(());
            let _ = blocked.await;
        }
    }
}
