// SPDX-License-Identifier: Apache-2.0
//! A chat started as a goal (`chat_goal_v1`). Its agent works on the goal on
//! its own: no questions for the person, no suggested tasks, schedules or
//! checklist items. It says the goal is done, or that it can't go on without
//! the person, with the `ophio_goal` tool. Whenever one of its turns has
//! truly ended (background work, a late turn Claude Code started itself and
//! any cut-off recovery all settled) without that word, Ophio starts the
//! next turn with a goal check: a follow-up shown as a small Ophio line,
//! never as the person's message.
//!
//! What the person asks for access still reaches them as ever, and the goal
//! waits while it does. Two checks in a row in which the agent did nothing,
//! or 50 checks in all, put the goal on hold for the person; so do a usage
//! limit and a turn that failed or was stopped by Ophio. On hold, the
//! person's next message carries it on. Stop ends it. Once done or stopped,
//! the chat is an ordinary chat again.

use crate::{
    CompanionHub,
    followups::{FOLLOWUP, Followup, FollowupKind},
};
use ports::bridge::GOAL_TOOL;
use protocol::{
    CommandId, ErrorCode, Event, ProtocolError, RunId, TaskId,
    model::{
        AttentionItem, AttentionKind, ChatGoal, GoalRound, GoalState, JudgeVerdict,
        MAX_GOAL_JUDGES, Run, RunState, Task, TimelineBody, TimelineItem,
    },
    time::Timestamp,
};
use serde::{Deserialize, Serialize};

/// How a goal's agent gives a judge the thing itself. Agents it starts with
/// its own program's tools get pictures at most, whatever their model takes.
const JUDGES: &str = "A judge should judge the thing itself: when that is a recording, a video or a picture, ask a model that takes it, as ophio_agents says, with ask_agent and the file in files, not stills of it.";

/// What each turn of a goal did toward it, by run.
pub(crate) const TURN: &str = "goal_turn";
/// How many goal checks in a row its agent did nothing in, by task.
const IDLE: &str = "goal_idle";
/// The alert the goal last raised for the person, by task: resolved when the
/// goal carries on or ends.
const ALERT: &str = "goal_alert";
/// Goal checks in a row with nothing done before Ophio stops asking.
pub(crate) const IDLE_CHECKS: u32 = 2;
/// Goal checks in all before Ophio stops asking, until the person writes.
pub(crate) const MAX_CHECKS: u32 = 50;
/// A goal check repeats the goal up to this many characters, and says so when
/// it leaves some out: the agent judges its work by these words.
const SAID_GOAL: usize = 20_000;

/// What the chat shows where Ophio asked the agent whether the goal is done.
pub(crate) const CHECK_NOTE: &str = "Goal check: Ophio asked the agent whether the goal is done.";

/// What an agent working toward a goal hears when it asks the person
/// anything, and what `can_ask` says.
pub(crate) const NO_QUESTIONS: &str = "This chat works toward a goal on its own, so the person isn't answering questions: don't ask them anything. Decide for yourself, by looking it up or by making the best choice, carry on, and say in your summary what you chose and why. Only if you truly can't go on without them, call the ophio_goal tool with status unable and say exactly what you need.";
/// What it hears when it suggests work or a schedule.
pub(crate) const NO_PROPOSALS: &str = "This chat works toward a goal: don't suggest tasks or schedules for the person. Do the work yourself, and when the goal is done call the ophio_goal tool with status done.";
/// What it hears when it adds to the project's checklist.
pub(crate) const NO_CHECKLIST: &str = "This chat works toward a goal: don't add to the checklist. Do it yourself; if only the person can do it, call the ophio_goal tool with status unable and say exactly what they must do.";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Turn {
    /// The turn Ophio started to ask whether the goal is done.
    #[serde(default)]
    pub check: bool,
    /// The turn that started the goal.
    #[serde(default)]
    pub first: bool,
    /// Its agent did something: a tool call other than reporting.
    #[serde(default)]
    pub worked: bool,
    /// What its agent said with `ophio_goal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<Report>,
    /// It ran out of usage.
    #[serde(default)]
    pub limited: bool,
    /// Its end has been acted on.
    #[serde(default)]
    pub settled: bool,
    /// Ophio is ending it to carry on in a fresh turn with new access: its
    /// end waits until that is over, see [`Restart`].
    #[serde(default)]
    pub restarting: bool,
}

/// Ophio ending a goal's turn `run` to restart it with new access: its end
/// is acted on once that restart is over, whichever way it went. The fresh
/// turn carries the goal on; a turn not restarted after all ends as it did.
pub(crate) struct Restart {
    hub: CompanionHub,
    run: RunId,
}

impl Restart {
    /// Marks run `run_id`, if it is a goal's unsettled turn, as being
    /// restarted, inside the write that stops it. Says whether it did: the
    /// guard itself is made with [`Restart::after`] only once that write has
    /// committed. Its drop writes, so dropping it while the database is still
    /// locked (a later step of the same write failing) would deadlock.
    pub(crate) fn mark(tx: &mut store::Write<'_>, run_id: RunId) -> store::Result<bool> {
        let Some(mut turn) = tx.read().get::<Turn>(TURN, run_id)? else {
            return Ok(false);
        };
        if turn.settled {
            return Ok(false);
        }
        turn.restarting = true;
        tx.put(TURN, run_id, &turn)?;
        Ok(true)
    }

    /// The guard for a mark that has committed. Never call it inside a write.
    pub(crate) fn after(hub: &CompanionHub, marked: bool, run_id: RunId) -> Option<Self> {
        marked.then(|| Self {
            hub: hub.clone(),
            run: run_id,
        })
    }
}

impl Drop for Restart {
    fn drop(&mut self) {
        let run = self.run;
        let over = self.hub.write(|tx| {
            if let Some(mut turn) = tx.read().get::<Turn>(TURN, run)? {
                turn.restarting = false;
                tx.put(TURN, run, &turn)?;
            }
            Ok(())
        });
        if over.and_then(|()| self.hub.goal_turn_ended(run)).is_err() {
            tracing::warn!("acting on a restarted goal turn's end failed");
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Report {
    pub done: bool,
    pub note: String,
}

/// The goal a chat starts with: the person's first message.
pub(crate) fn started(text: &str, now: Timestamp) -> ChatGoal {
    ChatGoal {
        text: text.trim().to_owned(),
        state: GoalState::Working,
        note: None,
        checks: 0,
        started_at: now,
        ended_at: None,
        judged: None,
    }
}

/// Whether `task` is a chat still working toward its goal.
pub(crate) fn active(task: &Task) -> bool {
    task.conversation && task.goal.as_deref().is_some_and(ChatGoal::active)
}

/// The key of task `task_id`'s next goal check, in the follow-ups.
pub(crate) fn key(task_id: TaskId) -> String {
    format!("goal:{task_id}")
}

/// An answer `task_id`'s agent was waiting for, from an agent it asked,
/// couldn't reach it and was dropped. Dropping it also ended the wait for
/// it, so a goal resting between turns on that answer would stay working
/// with nothing left to start its next turn: it goes on hold for the
/// person instead. A turn of it still to end, or anything else still to
/// pass on to it, carries it on as before.
pub(crate) fn answer_lost(
    tx: &mut store::Write<'_>,
    task_id: TaskId,
    now: Timestamp,
) -> store::Result<()> {
    let Some(mut task) = tx.read().get::<Task>("task", task_id)? else {
        return Ok(());
    };
    if !active(&task) || task.wake.is_some() || turn_unsettled(&tx.read(), &task)? {
        return Ok(());
    }
    let pending =
        (tx.read().entries::<Followup>(FOLLOWUP)?.iter()).any(|(_, f)| f.task_id == task_id);
    if pending {
        return Ok(());
    }
    let why = "The answer from the agent it asked couldn't reach it.".to_owned();
    hold(tx, &mut task, None, why, now)?;
    put_task(tx, task, now)
}

/// Whether run `run_id` is a turn of a goal: it reports on it, and suggests
/// nothing. Fixed for the turn, so its bridge binding doesn't change.
pub(crate) fn is_turn(r: &store::Read<'_>, run_id: RunId) -> store::Result<bool> {
    Ok(r.get::<Turn>(TURN, run_id)?.is_some())
}

/// A wake can't replace the current goal turn until its outcome was applied.
pub(crate) fn turn_unsettled(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    let Some(run_id) = task.current_run else {
        return Ok(false);
    };
    Ok(r.get::<Turn>(TURN, run_id)?
        .is_some_and(|turn| !turn.settled))
}

/// Whether the person may be asked questions in `task` now.
pub(crate) fn questions_allowed(task: &Task, on: bool) -> bool {
    on && !active(task)
}

fn said(goal: &ChatGoal) -> String {
    match goal.text.char_indices().nth(SAID_GOAL) {
        Some((at, _)) => format!(
            "{}…\n\n(Ophio left out the rest of the goal here. All of it is in the message that set the goal.)",
            &goal.text[..at]
        ),
        None => goal.text.clone(),
    }
}

/// What a goal check asks the agent.
fn check_text(goal: &ChatGoal) -> String {
    format!(
        "Ophio goal check: is the goal fully done? If it is, call the ophio_goal tool with status done and a short summary for the person. If not, carry on working on it now, and whenever something has judged the work, call it with status judged and what each judge said; the person isn't answering questions, so decide for yourself. Only if you truly can't make progress without the person, call it with status unable and say exactly what you need.\n\nThe goal: {}",
        said(goal)
    )
}

/// Whether run `run_id` is a goal check.
pub(crate) fn is_check(r: &store::Read<'_>, run_id: RunId) -> store::Result<bool> {
    Ok(r.get::<Turn>(TURN, run_id)?.is_some_and(|t| t.check))
}

/// A new turn of `task` has started as run `run_id`, admitted as
/// `command_id`. A goal still being worked on counts every full turn toward
/// it; the person's own message carries a goal on hold on, and starts its
/// counts again. `first` says it is the chat's first turn. Side questions
/// never reach here: they are not turns of the goal.
pub(crate) fn turn_started(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    run_id: RunId,
    command_id: CommandId,
    from_person: bool,
    first: bool,
    now: Timestamp,
) -> store::Result<()> {
    let task_id = task.task_id;
    let Some(goal) = task.goal.as_deref_mut() else {
        return Ok(());
    };
    if !task.conversation {
        return Ok(());
    }
    let check = tx
        .read()
        .get::<Followup>(FOLLOWUP, key(task_id))?
        .is_some_and(|f| f.command_id == command_id);
    if check {
        if !goal.active() {
            return Ok(());
        }
        goal.state = GoalState::Checking;
        goal.checks = goal.checks.saturating_add(1);
    } else {
        match goal.state {
            GoalState::Working | GoalState::Checking => goal.state = GoalState::Working,
            GoalState::Unable if from_person => {
                goal.state = GoalState::Working;
                goal.note = None;
                tx.emit(Event::TimelineAppended {
                    task_id,
                    item: TimelineItem {
                        seq: 0,
                        at: now,
                        run_id: Some(run_id),
                        item: TimelineBody::Note {
                            text: "Carrying the goal on.".into(),
                            update: None,
                        },
                    },
                })?;
            }
            _ => return Ok(()),
        }
        if from_person {
            goal.checks = 0;
            tx.delete(IDLE, task_id)?;
            resolve_alert(tx, task_id, now)?;
        }
        // This turn goes on toward the goal: a check waiting for it would
        // only ask again.
        tx.delete(FOLLOWUP, key(task_id))?;
    }
    let turn = Turn {
        check,
        first: first && !check,
        ..Turn::default()
    };
    tx.put(TURN, run_id, &turn)
}

/// What Ophio puts before the agent's message for run `run_id` of `task`:
/// how a goal works, on its first turn; a reminder of the goal on a turn
/// the person or an answer started. A goal check says it all itself.
pub(crate) fn turn_prompt(
    r: &store::Read<'_>,
    run_id: RunId,
    task: &Task,
) -> store::Result<Option<String>> {
    let Some(turn) = r.get::<Turn>(TURN, run_id)? else {
        return Ok(None);
    };
    let Some(goal) = task.goal.as_deref().filter(|g| g.active()) else {
        return Ok(None);
    };
    if turn.check {
        return Ok(None);
    }
    if !turn.first {
        return Ok(Some(carries_on(goal)));
    }
    Ok(Some(format!(
        "Ophio: the person started this chat as a goal: their message below is the goal. Work on it on your own until it is done, making reasonable decisions yourself. In this chat the person isn't answering questions, and Ophio takes no suggested tasks, schedules or checklist items, so leave new_work out of your report. You can still ask for access you need with request_access; the person answers that as usual. Whenever your turn ends without the goal done, Ophio asks you whether it is and you carry on. Whenever another agent, or anything else that gives a score, has judged the work, call the ophio_goal tool with status judged and what each judge said, so the person can follow the scores; then carry on. {JUDGES} When the goal is fully done, call it with status done and a short summary for the person. Only if you truly can't go on without the person, call it with status unable and say exactly what you need."
    )))
}

/// What a message during a goal starts with: the agent takes it into account
/// and carries on.
fn carries_on(goal: &ChatGoal) -> String {
    format!(
        "Ophio: this chat still works toward its goal, on your own. Take the message below into account and carry on. After each round of judging, call the ophio_goal tool with status judged and what each judge said. When the goal is fully done, call it with status done and a short summary; only if you truly can't go on without the person, with status unable.\n\nThe goal: {}",
        said(goal)
    )
}

/// What Ophio puts before a message that joins `task`'s agent while it still
/// runs, if the chat works toward a goal or a message from the person sets
/// it going again.
pub(crate) fn message_prompt(task: &Task, from_person: bool) -> Option<String> {
    (task.goal.as_deref())
        .filter(|goal| {
            task.conversation && (goal.active() || goal.state == GoalState::Unable && from_person)
        })
        .map(carries_on)
}

/// Run `run_id` works again on message `command_id`, after its turn ended
/// while helpers still ran: a new turn of the goal, if it was one. A goal it
/// already said is done stays said so, unless it says otherwise.
pub(crate) fn turn_resumed(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    run_id: RunId,
    command_id: CommandId,
    from_person: bool,
    now: Timestamp,
) -> store::Result<()> {
    let Some(before) = tx.read().get::<Turn>(TURN, run_id)? else {
        return Ok(());
    };
    turn_started(tx, task, run_id, command_id, from_person, false, now)?;
    let done = before.report.filter(|report| report.done);
    if done.is_some()
        && !before.settled
        && let Some(mut turn) = tx.read().get::<Turn>(TURN, run_id)?
    {
        turn.report = done;
        tx.put(TURN, run_id, &turn)?;
    }
    Ok(())
}

/// Run `run_id` of `task` did something with `tool`. A goal check's first
/// such step means it is working on the goal again; the caller stores and
/// publishes `task`.
pub(crate) fn worked(
    tx: &mut store::Write<'_>,
    run_id: RunId,
    task: &mut Task,
    tool: &str,
) -> store::Result<()> {
    let Some(mut turn) = tx.read().get::<Turn>(TURN, run_id)? else {
        return Ok(());
    };
    if turn.worked || tool.contains(GOAL_TOOL) || tool.contains(ports::bridge::QUESTIONS_TOOL) {
        return Ok(());
    }
    turn.worked = true;
    tx.put(TURN, run_id, &turn)?;
    if turn.check
        && task.current_run == Some(run_id)
        && let Some(goal) = task
            .goal
            .as_deref_mut()
            .filter(|g| g.state == GoalState::Checking)
    {
        goal.state = GoalState::Working;
    }
    Ok(())
}

/// Run `run_id` ran out of usage.
pub(crate) fn limited(tx: &mut store::Write<'_>, run_id: RunId) -> store::Result<()> {
    if let Some(mut turn) = tx.read().get::<Turn>(TURN, run_id)? {
        turn.limited = true;
        tx.put(TURN, run_id, &turn)?;
    }
    Ok(())
}

/// The person stopped `task`'s goal: Ophio carries it on no more. Whether it
/// was still theirs to stop.
pub(crate) fn stop(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    now: Timestamp,
) -> store::Result<bool> {
    end(
        tx,
        task,
        "You stopped the goal.",
        "Stopped the goal. Ophio won't carry it on.",
        now,
    )
}

/// `task`, a chat working toward a goal, became a task: a task has no goal,
/// so the goal ends, and the chat says so. Ophio carries it on no more.
pub(crate) fn turned_into_task(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    now: Timestamp,
) -> store::Result<()> {
    end(
        tx,
        task,
        "The chat became a task, so the goal ended.",
        "The chat became a task, so its goal ended. Ophio won't carry the goal on.",
        now,
    )
    .map(|_| ())
}

/// Remove the automatic work and previous alert for a goal that no longer
/// carries on, leaving unrelated reminders and deliveries alone.
fn clear_pending(tx: &mut store::Write<'_>, task: &mut Task, now: Timestamp) -> store::Result<()> {
    tx.delete(FOLLOWUP, key(task.task_id))?;
    crate::watching::cancel_goal_wake(tx, task)?;
    tx.delete(IDLE, task.task_id)?;
    resolve_alert(tx, task.task_id, now)
}

/// Ends `task`'s goal, still going or on hold, as stopped: `note` on it,
/// `said` in the chat. Whether there was one to end.
fn end(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    note: &str,
    said: &str,
    now: Timestamp,
) -> store::Result<bool> {
    let Some(goal) = task
        .goal
        .as_deref_mut()
        .filter(|g| g.active() || g.state == GoalState::Unable)
    else {
        return Ok(false);
    };
    goal.state = GoalState::Stopped;
    goal.ended_at = Some(now);
    goal.note = Some(note.into());
    clear_pending(tx, task, now)?;
    tx.emit(Event::TimelineAppended {
        task_id: task.task_id,
        item: TimelineItem {
            seq: 0,
            at: now,
            run_id: None,
            item: TimelineBody::Note {
                text: said.into(),
                update: None,
            },
        },
    })?;
    Ok(true)
}

/// Whether task `task_id` has a goal to stop with no turn of it running.
pub(crate) fn stoppable_between_turns(r: &store::Read<'_>, task_id: TaskId) -> store::Result<bool> {
    let Some(task) = r.get::<Task>("task", task_id)? else {
        return Ok(false);
    };
    if !task
        .goal
        .as_deref()
        .is_some_and(|g| g.active() || g.state == GoalState::Unable)
        || task.checking.is_some()
    {
        return Ok(false);
    }
    Ok(match task.current_run {
        None => true,
        Some(id) => r
            .get::<Run>("run", id)?
            .is_none_or(|run| run.state.is_terminal() && !crate::runs::still_finishing(&run)),
    })
}

fn resolve_alert(tx: &mut store::Write<'_>, task_id: TaskId, now: Timestamp) -> store::Result<()> {
    let Some(id) = tx.read().get::<protocol::AttentionId>(ALERT, task_id)? else {
        return Ok(());
    };
    tx.delete(ALERT, task_id)?;
    if let Some(mut item) = tx.read().get::<AttentionItem>("attention", id)?
        && item.resolved_at.is_none()
    {
        item.resolved_at = Some(now);
        tx.put("attention", id, &item)?;
        tx.emit(Event::AttentionResolved { attention_id: id })?;
    }
    Ok(())
}

/// Puts `task`'s goal on hold for the person, saying why, after run
/// `run_id` if a turn's end led here. The person hears it once: in the
/// goal's own alert, unless that run's end already raised one that stands
/// (a failure, or a turn left for them to check). Never held for the
/// morning: the goal waits on them. The caller stores and publishes `task`.
fn hold(
    tx: &mut store::Write<'_>,
    task: &mut Task,
    run_id: Option<RunId>,
    why: String,
    now: Timestamp,
) -> store::Result<()> {
    let task_id = task.task_id;
    let stands = match run_id {
        Some(id) => end_alert_stands(&tx.read(), task_id, id)?,
        None => false,
    };
    let Some(goal) = task.goal.as_deref_mut() else {
        return Ok(());
    };
    goal.state = GoalState::Unable;
    goal.note = Some(why.clone());
    clear_pending(tx, task, now)?;
    if !stands {
        let mut item = crate::runs::end_attention(
            task,
            run_id.unwrap_or_default(),
            AttentionKind::WaitingForYou,
            Some(why.clone()),
            now,
        );
        item.run_id = run_id;
        tx.put(ALERT, task_id, &item.attention_id)?;
        tx.put("attention", item.attention_id, &item)?;
        tx.emit(Event::AttentionUpserted { item })?;
    }
    tx.emit(Event::TimelineAppended {
        task_id,
        item: TimelineItem {
            seq: 0,
            at: now,
            run_id,
            item: TimelineBody::Note {
                text: format!("Goal on hold: {why} Reply to carry it on."),
                update: None,
            },
        },
    })
    .map(|_| ())
}

/// Whether run `run_id`'s end raised an alert the person sees now and
/// still has: it failed, or was left for them to check.
fn end_alert_stands(r: &store::Read<'_>, task_id: TaskId, run_id: RunId) -> store::Result<bool> {
    Ok(r.task_attention::<AttentionItem>(task_id)?.iter().any(|a| {
        a.run_id == Some(run_id)
            && a.resolved_at.is_none()
            && a.child_id.is_none()
            && a.approval_id.is_none()
            && !a.quiet
            && !a.schedule_digest_deferred
            && matches!(
                a.kind,
                AttentionKind::Failure | AttentionKind::ReconciliationRequired
            )
    }))
}

/// How a goal's turn that has truly ended leaves it.
enum Next {
    /// Done: the agent's summary.
    Done(String),
    /// On hold for the person, saying why.
    Unable(String),
    /// Ask it whether the goal is done.
    Check,
    /// Wait: something else starts its next turn.
    Wait,
}

impl CompanionHub {
    /// What `ophio_goal` answers run `run_id`'s agent.
    pub(crate) fn goal_report(
        &self,
        run_id: RunId,
        done: bool,
        note: String,
    ) -> Result<String, ProtocolError> {
        if self.run_tools_closed(run_id)? {
            return Err(crate::error(ErrorCode::Expired, "Run is no longer active"));
        }
        let note = note.trim().to_owned();
        if note.is_empty() {
            return Err(crate::error(
                ErrorCode::InvalidRequest,
                "Say in a few words what was done, or exactly what you need.",
            ));
        }
        self.write(|tx| {
            let run: Run = tx.read().require("run", run_id)?;
            let task: Task = tx.read().require("task", run.task_id)?;
            let turn = tx.read().get::<Turn>(TURN, run_id)?;
            let Some(mut turn) = turn.filter(|_| active(&task) && task.current_run == Some(run_id))
            else {
                return Err(crate::error(
                    ErrorCode::Conflict,
                    "This chat isn't working toward a goal now.",
                )
                .into());
            };
            turn.report = Some(Report { done, note });
            tx.put(TURN, run_id, &turn)?;
            Ok(())
        })?;
        Ok(match done {
            true => "Noted: the goal is done. End your turn now with your summary for the person.",
            false => "Noted. End your turn now: Ophio tells the person what you need, and their reply comes as your next message.",
        }
        .into())
    }

    /// What `ophio_goal` answers when run `run_id`'s agent passes on what the
    /// goal's judges said. A new round replaces the one before; more of the
    /// same numbered round adds to it, as judges answer minutes apart. One
    /// that answers after a later round has begun changes nothing.
    pub(crate) fn goal_judged(
        &self,
        run_id: RunId,
        round: Option<u32>,
        judges: Vec<JudgeVerdict>,
    ) -> Result<String, ProtocolError> {
        if self.run_tools_closed(run_id)? {
            return Err(crate::error(ErrorCode::Expired, "Run is no longer active"));
        }
        if judges.is_empty() {
            return Err(crate::error(
                ErrorCode::InvalidRequest,
                "Give each judge's verdict in judges.",
            ));
        }
        let now = self.inner.clock.now();
        let newer = self.write(|tx| {
            let run: Run = tx.read().require("run", run_id)?;
            let mut task: Task = tx.read().require("task", run.task_id)?;
            if !is_turn(&tx.read(), run_id)? || !active(&task) || task.current_run != Some(run_id) {
                return Err(crate::error(
                    ErrorCode::Conflict,
                    "This chat isn't working toward a goal now.",
                )
                .into());
            }
            let goal = task.goal.as_deref_mut().expect("active goal");
            let shown = goal.judged.as_ref().and_then(|last| last.round);
            if let (Some(this), Some(shown)) = (round, shown)
                && this < shown
            {
                return Ok(Some((this, shown)));
            }
            let mut all = match goal.judged.take() {
                Some(last) if round.is_some() && last.round == round => last.judges,
                _ => Vec::new(),
            };
            // A judge heard from before has its new word in the old one's
            // place. Two of the same name in one report are two judges.
            let mut again = vec![false; all.len()];
            for judge in judges {
                let earlier = (all.iter().zip(&again))
                    .position(|(known, again)| !again && known.name == judge.name);
                match earlier {
                    Some(i) => {
                        all[i] = judge;
                        again[i] = true;
                    }
                    None => all.push(judge),
                }
            }
            if all.len() > MAX_GOAL_JUDGES {
                return Err(crate::error(
                    ErrorCode::LimitExceeded,
                    format!("A round has at most {MAX_GOAL_JUDGES} judges."),
                )
                .into());
            }
            goal.judged = Some(GoalRound {
                round,
                judges: all,
                at: now,
            });
            put_task(tx, task, now)?;
            Ok(None)
        })?;
        if let Some((this, shown)) = newer {
            return Ok(format!(
                "Not shown: the person already sees round {shown}, which counts as newer than round {this}. If this is the latest round, report it again numbered above {shown}. Either way this doesn't end the goal, so carry on with it."
            ));
        }
        Ok("Noted: the person sees this round's scores and feedback in the chat. This doesn't end the goal, so carry on with it.".into())
    }

    /// Acts on the end of run `run_id`, a turn of a goal, once it has truly
    /// ended: its process has exited or is confirmed gone, nothing it
    /// started still runs, no late turn or checks are still to finish it.
    /// Before that, and once acted on, it does nothing.
    pub(crate) fn goal_turn_ended(&self, run_id: RunId) -> Result<(), ProtocolError> {
        self.goal_turn_end(run_id, false)
    }

    /// The person said, in What happened, how goal turn `run_id` ended,
    /// which Ophio couldn't confirm: their word is the turn's end, and the
    /// goal goes on from it, or waits for them.
    pub(crate) fn goal_turn_reconciled(&self, run_id: RunId) -> Result<(), ProtocolError> {
        self.goal_turn_end(run_id, true)
    }

    /// As [`Self::goal_turn_ended`]; `final_word`: Ophio has just started
    /// again, or the person has said how the turn ended, so nothing of it is
    /// still to end or report.
    fn goal_turn_end(&self, run_id: RunId, final_word: bool) -> Result<(), ProtocolError> {
        let now = self.inner.clock.now();
        let zone = self.schedule_zone();
        let checked = self.write(|tx| {
            let Some(mut turn) = tx.read().get::<Turn>(TURN, run_id)? else {
                return Ok(false);
            };
            if turn.settled || turn.restarting {
                return Ok(false);
            }
            let Some(run) = tx.read().get::<Run>("run", run_id)? else {
                return Ok(false);
            };
            let mut task: Task = tx.read().require("task", run.task_id)?;
            if task.current_run != Some(run_id) || !active(&task) {
                // Another turn took over, or the goal ended: nothing to do.
                turn.settled = true;
                tx.put(TURN, run_id, &turn)?;
                return Ok(false);
            }
            // Cut off: its end isn't known. That, too, is an end to act on.
            let cut_off = run.state == RunState::ReconciliationRequired;
            if !run.state.is_terminal() && !cut_off {
                return Ok(false);
            }
            let ended = tx
                .read()
                .get::<bool>("run_process_ended", run_id)?
                .unwrap_or(false)
                || run.nothing_running;
            // After a restart nothing is still to come: what didn't end
            // before it never reports, and is acted on as it stands. Nor
            // after the person's word on how it ended.
            if (!final_word
                && (!ended
                    || crate::runs::still_finishing(&run)
                    || crate::runs::late_turn_pending(&tx.read(), run_id)?
                    || tx
                        .read()
                        .get::<crate::check_lifecycle::DeferredEnd>(
                            crate::check_lifecycle::HELPERS_END,
                            run_id,
                        )?
                        .is_some()))
                || task.checking.is_some()
            {
                return Ok(false);
            }
            turn.settled = true;
            tx.put(TURN, run_id, &turn)?;
            match self.goal_next(tx, &task, &run, &turn)? {
                Next::Wait => return Ok(true),
                Next::Check => {
                    let goal = task.goal.as_deref().expect("active goal");
                    let f = Followup {
                        key: key(task.task_id),
                        command_id: CommandId::new(),
                        task_id: task.task_id,
                        text: check_text(goal),
                        due_at: now,
                        made_at: now,
                        kind: FollowupKind::Goal,
                        wake_from_goal: None,
                        retried: false,
                    };
                    f.put(tx)?;
                    return Ok(true);
                }
                Next::Done(summary) => {
                    let goal = task.goal.as_deref_mut().expect("active goal");
                    goal.state = GoalState::Done;
                    goal.ended_at = Some(now);
                    goal.note = Some(summary.clone());
                    clear_pending(tx, &mut task, now)?;
                    let mut item = crate::runs::end_attention(
                        &task,
                        run_id,
                        AttentionKind::Completed,
                        Some(summary.clone()),
                        now,
                    );
                    item.quiet = crate::runs::quiet_end(&tx.read(), run_id, &task, &item)?;
                    item.schedule_digest_deferred = crate::schedule_digest::capture(
                        tx,
                        &task,
                        &run,
                        RunState::Completed,
                        now,
                        zone,
                        Some(&item),
                    )?;
                    tx.put(ALERT, task.task_id, &item.attention_id)?;
                    tx.put("attention", item.attention_id, &item)?;
                    tx.emit(Event::AttentionUpserted { item })?;
                    tx.emit(Event::TimelineAppended {
                        task_id: task.task_id,
                        item: TimelineItem {
                            seq: 0,
                            at: now,
                            run_id: Some(run_id),
                            item: TimelineBody::Note {
                                text: format!("Goal done: {summary}"),
                                update: None,
                            },
                        },
                    })?;
                }
                Next::Unable(why) => hold(tx, &mut task, Some(run_id), why, now)?,
            }
            put_task(tx, task, now)?;
            Ok(false)
        })?;
        if checked {
            self.wake_guard();
        }
        Ok(())
    }

    fn goal_next(
        &self,
        tx: &mut store::Write<'_>,
        task: &Task,
        run: &Run,
        turn: &Turn,
    ) -> store::Result<Next> {
        let goal = task.goal.as_deref().expect("active goal");
        if let Some(report) = &turn.report {
            return Ok(match report.done {
                true => Next::Done(report.note.clone()),
                false => Next::Unable(report.note.clone()),
            });
        }
        if turn.limited {
            return Ok(Next::Unable(
                "The agent ran out of usage, so the goal waits until the limit lifts.".into(),
            ));
        }
        match run.state {
            // The person said in What happened how it ended: that stands.
            RunState::Completed if run.human_resolution.is_some() => {}
            RunState::Failed if run.human_resolution.is_some() => {
                return Ok(Next::Unable(
                    "You said in What happened that the agent's turn didn't finish.".into(),
                ));
            }
            RunState::Completed if !crate::runs::still_finishing(run) => {}
            RunState::Failed => {
                return Ok(Next::Unable("The agent stopped with an error.".into()));
            }
            // Not the person's Stop, which ends the goal: Ophio's own.
            RunState::Interrupted => {
                return Ok(Next::Unable(
                    "Ophio stopped the agent's turn before the goal was done.".into(),
                ));
            }
            // Cut off, with nothing left running: the check carries it on,
            // as a person writing to a cut-off chat would.
            _ if run.nothing_running && crate::cut_off::settled_but_unknown(run) => {}
            // Cut off with something it started perhaps still running, or
            // ended while helpers or leftovers were still to be confirmed
            // gone when Ophio restarted: only the person can check.
            _ => {
                return Ok(Next::Unable(
                    "Ophio couldn't confirm that everything the agent's turn started has stopped. Open What happened to check it.".into(),
                ));
            }
        }
        let idle = match turn.check && !turn.worked {
            true => tx.read().get::<u32>(IDLE, task.task_id)?.unwrap_or(0) + 1,
            false => 0,
        };
        tx.put(IDLE, task.task_id, &idle)?;
        if idle >= IDLE_CHECKS {
            return Ok(Next::Unable("Twice in a row, asked whether the goal was done, the agent neither did anything nor said it was done, so Ophio stopped asking.".into()));
        }
        if goal.checks >= MAX_CHECKS {
            return Ok(Next::Unable(format!(
                "Ophio has asked the agent {MAX_CHECKS} times whether the goal is done without it saying so, and stopped asking."
            )));
        }
        // It asked to be woken: that turn carries the goal on. A wake that
        // already started this turn may still be stored if the guard is late
        // cleaning up. It cannot start the next one too.
        let r = tx.read();
        let pending = match r.get::<Followup>(FOLLOWUP, crate::followups::wake_key(task.task_id))? {
            Some(wake) => !wake.was_admitted(&r)?,
            None => task.wake.as_ref().is_some_and(|wake| wake.answer),
        };
        if pending {
            return Ok(Next::Wait);
        }
        Ok(Next::Check)
    }

    /// An automatic check or wake couldn't reach its agent for a reason
    /// retrying won't change. Retire it and put the goal on hold together.
    pub(crate) fn goal_followup_refused(
        &self,
        f: &Followup,
        revision: u64,
        why: &str,
    ) -> Result<(), ProtocolError> {
        let now = self.inner.clock.now();
        self.write(|tx| {
            // A late refusal must not undo Stop, a newer reminder, or a
            // person carrying the goal on during this admission attempt.
            if !f.is_current(&tx.read())? {
                return Ok(());
            }
            let mut task: Task = tx.read().require("task", f.task_id)?;
            if !active(&task) || task.revision != revision {
                return Ok(());
            }
            tx.delete(FOLLOWUP, &f.key)?;
            let action = match f.kind {
                FollowupKind::Wake => {
                    task.wake = None;
                    "wake the agent to carry on with the goal"
                }
                _ => "ask the agent whether the goal is done",
            };
            let why = format!("Ophio couldn't {action}: {why}");
            hold(tx, &mut task, None, why, now)?;
            put_task(tx, task, now)
        })
    }

    /// After a restart: acts on the end of each goal's last turn, if it
    /// ended while Ophio was away or was cut off by the restart. Its goal
    /// check, if one was waiting, is kept with the follow-ups and goes as
    /// they do.
    pub(crate) fn resume_goals(&self) -> Result<(), ProtocolError> {
        // No restart for new access outlives the Ophio that began it. Only a
        // goal's current turn matters: an older one is never acted on again.
        let now = self.inner.clock.now();
        let runs: Vec<RunId> = self.write(|tx| {
            let mut runs = Vec::new();
            for mut task in tx.read().list::<Task>("task")? {
                if active(&task) {
                    runs.extend(task.current_run);
                } else if task.goal.is_some() && crate::watching::cancel_goal_wake(tx, &mut task)? {
                    // Older versions left these behind even after the goal
                    // ended. An ordinary wake from a later turn stays.
                    put_task(tx, task, now)?;
                }
            }
            for &id in &runs {
                if let Some(mut turn) = tx.read().get::<Turn>(TURN, id)?
                    && turn.restarting
                {
                    turn.restarting = false;
                    tx.put(TURN, id, &turn)?;
                }
            }
            Ok(runs)
        })?;
        for run in runs {
            if let Err(e) = self.goal_turn_end(run, true) {
                tracing::warn!(code = ?e.code, "carrying a goal on after a restart failed");
            }
        }
        Ok(())
    }
}

/// Stores and publishes `task`, changed by its goal.
fn put_task(tx: &mut store::Write<'_>, mut task: Task, now: Timestamp) -> store::Result<()> {
    task.revision += 1;
    task.updated_at = now;
    task.attention_count = crate::runs::blocking_attention_count(&tx.read(), task.task_id)?;
    tx.put("task", task.task_id, &task)?;
    tx.emit(Event::TaskUpserted { task }).map(|_| ())
}

/// Whether a goal check for `task` must wait: the person has a request
/// for access open, or another message for the agent is still to go.
pub(crate) fn check_waits(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    if !active(task) {
        return Ok(true);
    }
    let asked = r
        .task_attention::<AttentionItem>(task.task_id)?
        .iter()
        .any(|a| {
            a.resolved_at.is_none()
                && matches!(a.kind, AttentionKind::Approval | AttentionKind::Question)
        });
    let other = r
        .entries::<Followup>(FOLLOWUP)?
        .iter()
        .any(|(_, f)| f.task_id == task.task_id && f.kind != FollowupKind::Goal);
    Ok(asked || other)
}
