// SPDX-License-Identifier: Apache-2.0
//! One more try for a reminder whose agent closed before it did anything.
//! An agent sometimes fails as it starts (its connection to Ophio's tools
//! didn't come up, say), so the turn a reminder started ends with nothing
//! done and the reminder used up. When every sign says that turn changed
//! nothing, Ophio sends the same reminder once more, a minute later. The
//! person hears of it only if that fails too.

use crate::followups::{FOLLOWUP, Followup, FollowupKind, wake_key};
use protocol::{
    CommandId, RunId,
    capability::HarnessInfo,
    model::{ActivityStatus, Run, RunState, Task, TaskState, TaskWake, TimelineBody},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// The reminder that started a task's latest woken turn, by task: a task has
/// one, and the next takes its place.
const SENT: &str = "wake_sent";
const AGAIN_AFTER_MS: i64 = 60_000;
const PAGE_SIZE: usize = 64;
pub(crate) const NOTE: &str =
    "The agent closed before it could do anything. Ophio will wake it once more in a minute.";

#[derive(Serialize, Deserialize)]
struct Sent {
    followup: Followup,
    wake: TaskWake,
}

/// Remembers the reminder `followup` as the command that starts its turn is
/// taken, while `task` still shows what it waited for.
pub(crate) fn sent(tx: &store::Write<'_>, task: &Task, followup: &Followup) -> store::Result<()> {
    let once_more = followup.kind == FollowupKind::Wake
        && !followup.retried
        && followup.text.starts_with(crate::watching::WAKE)
        && followup.wake_from_goal != Some(true)
        && !crate::goal::active(task);
    match task.wake.clone().filter(|_| once_more) {
        Some(wake) => tx.put(
            SENT,
            task.task_id,
            &Sent {
                followup: followup.clone(),
                wake,
            },
        ),
        None => tx.delete(SENT, task.task_id),
    }
}

/// How the turn came to its end, as `CompanionHub::end_run` knows it.
pub(crate) struct Ended {
    pub state: RunState,
    pub helpers_running: bool,
    /// The project's checks looked at what it changed.
    pub checked: bool,
}

/// As `run` ends: puts the reminder that started it back when it failed
/// before anything ran, and shows `task` as waiting for it. The caller
/// stores `task`, and says so with `NOTE`. Must be asked before
/// `run_struggle::finish` lets go of what the run did.
pub(crate) fn again(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    run: &Run,
    ended: &Ended,
    now: Timestamp,
) -> store::Result<bool> {
    if !ended.state.is_terminal() {
        return Ok(false);
    }
    let Some(Sent {
        mut followup,
        mut wake,
    }) = tx.read().get::<Sent>(SENT, task.task_id)?
    else {
        return Ok(false);
    };
    if started_by(&tx.read(), run.run_id)? != Some(followup.command_id) {
        return Ok(false);
    }
    tx.delete(SENT, task.task_id)?;
    if ended.state != RunState::Failed
        || ended.helpers_running
        || ended.checked
        || !may_wake(&tx.read(), task, run, &followup)?
        || !did_nothing(&tx.read(), run, &followup.text)?
    {
        return Ok(false);
    }
    let at = Timestamp(now.0.saturating_add(AGAIN_AFTER_MS));
    // A new id: the one that started this turn has been used.
    followup.command_id = CommandId::new();
    followup.due_at = at;
    followup.retried = true;
    followup.put(tx)?;
    wake.at = at;
    task.wake = Some(wake);
    Ok(true)
}

fn started_by(r: &store::Read<'_>, run: RunId) -> store::Result<Option<CommandId>> {
    #[derive(Deserialize)]
    struct Intent {
        command_id: CommandId,
    }
    Ok(r.get::<Intent>("run_intent", run)?.map(|i| i.command_id))
}

/// Whether waking the agent again is still what the person and the task
/// want, and could go differently.
fn may_wake(
    r: &store::Read<'_>,
    task: &Task,
    run: &Run,
    followup: &Followup,
) -> store::Result<bool> {
    let ours = task.current_run == Some(run.run_id)
        && task.harness == run.harness
        && task.state != TaskState::Archived
        && !crate::goal::active(task)
        && !r.get::<bool>("stopped", run.run_id)?.unwrap_or(false)
        && r.get::<TaskState>(crate::runs::SIDE_TURN, run.run_id)?
            .is_none();
    // A reminder it asked for in this turn, or since, takes this one's place.
    let replaced = r
        .get::<Followup>(FOLLOWUP, wake_key(task.task_id))?
        .is_some_and(|newer| newer.command_id != followup.command_id);
    // These ends are acted on at once: by the agent that asked, the review,
    // the pull request or the schedule.
    let acted_on = crate::asking::is_consulted(r, task.task_id)?
        || crate::review_loop::role(task).is_some()
        || (task.github.as_deref()).is_some_and(|g| g.link.read_only())
        || crate::schedules::is_open(r, task)?;
    if !ours || replaced || acted_on {
        return Ok(false);
    }
    // Out of usage, it would only fail again.
    let catalog: Vec<HarnessInfo> = r.get("meta", crate::CATALOG)?.unwrap_or_default();
    Ok(!catalog
        .iter()
        .any(|info| info.kind == run.harness && info.usage_limit.is_some()))
}

/// Whether nothing `run` did can have had an effect. A step counts as not
/// run only when the agent said so: one left without an end may have run.
fn did_nothing(r: &store::Read<'_>, run: &Run, reminder: &str) -> store::Result<bool> {
    let quiet_end = run.children.is_empty()
        && run.outcome.as_ref().is_none_or(|o| {
            o.changed_files.is_empty()
                && o.checks.is_empty()
                && o.still_active.is_empty()
                && o.report.is_none()
        });
    if !quiet_end {
        return Ok(false);
    }
    let Some(window) = crate::run_struggle::window(r, run.run_id)? else {
        return Ok(false);
    };
    // Newest first, so the first word on a step is its last.
    let mut settled = HashSet::new();
    let mut before = None;
    loop {
        let (page, more) = r.timeline(run.task_id, before, PAGE_SIZE)?;
        before = page.first().map(|item| item.seq);
        for item in page.into_iter().rev() {
            if item.seq <= window.admitted_after {
                return Ok(true);
            }
            if item.run_id != Some(run.run_id) {
                continue;
            }
            let nothing = match item.item {
                TimelineBody::Activity {
                    key, status, call, ..
                } => match key {
                    Some(key) if settled.contains(&key) => true,
                    key => {
                        let never_ran = key
                            .as_ref()
                            .is_some_and(|key| window.not_executed.contains(key))
                            || (status == ActivityStatus::Failed
                                && call.is_some_and(|c| c.not_executed));
                        settled.extend(key);
                        never_ran
                    }
                },
                // The person said something else to it meanwhile.
                TimelineBody::UserMessage { text, .. } => text == reminder,
                // Something has to be updated before it can start.
                TimelineBody::Note { update, .. } => update.is_none(),
                TimelineBody::Approval { .. }
                | TimelineBody::Receipt { .. }
                | TimelineBody::Shown { .. } => false,
                TimelineBody::AgentMessage { .. }
                | TimelineBody::Delivery { .. }
                | TimelineBody::RunStarted { .. }
                | TimelineBody::RunEnded { .. } => true,
            };
            if !nothing {
                return Ok(false);
            }
        }
        if !more {
            return Ok(true);
        }
    }
}
