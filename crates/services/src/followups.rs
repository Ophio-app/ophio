// SPDX-License-Identifier: Apache-2.0
//! What Ophio still has to pass on to a task's agent: an answer given after
//! the agent went on without it, the wake an agent asked for, or another
//! agent's answer to what it asked (`crate::asking`), or what the person did
//! on the project's checklist (`crate::checklist`), or a chat's report on
//! the work it started (`crate::chat_report`). Answers go into an existing
//! turn or start the next one; wakes and reports wait for a free turn. Each
//! is kept until it has gone (answers have a one-day delivery limit).

use crate::{CompanionHub, github_watch::as_creator};
use protocol::{
    ApprovalId, CheckJobId, CommandId, ErrorCode, Event, ProtocolError, TaskId,
    command::{Command, CommandEnvelope, MessageDelivery, ReceiptStatus},
    model::{Project, Run, Task, TaskMode, TaskState, TimelineBody, TimelineItem},
    queue::{QueueAuthorization, QueueView},
    time::Timestamp,
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Still to pass on, by key: one answer per request, one wake per task.
pub(crate) const FOLLOWUP: &str = "task_followup";
/// What the person answered or ticked is kept this long after it was due, so
/// a busy project or a computer that was off a few days doesn't lose it. Then
/// it is dropped, and the task says so. A wake stays pending until delivered
/// or cancelled.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Another agent's answer is kept for less: it holds back the task's merge,
/// so the person hears of it sooner.
const REPLY_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FollowupKind {
    Answer,
    Wake,
    Reply,
    Checklist,
    /// Ophio asking a chat's agent whether its goal is done (`crate::goal`).
    Goal,
    /// Ophio asking a chat's agent, in a read-only turn, to report back on
    /// the work the chat started that has ended (`crate::chat_report`).
    ChatReport,
}

impl FollowupKind {
    /// Waits for a free turn, however long that takes, never steered into
    /// one that runs or queued behind another.
    pub(crate) fn waits(&self) -> bool {
        matches!(self, Self::Wake | Self::Goal | Self::ChatReport)
    }

    /// Starts a read-only turn: one that only reads and answers, takes no
    /// writer and has none of Ophio's tools.
    pub(crate) fn reads_only(&self) -> bool {
        matches!(self, Self::ChatReport)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Followup {
    pub key: String,
    /// What starts the task again, so a restart doesn't start it twice.
    pub command_id: CommandId,
    pub task_id: TaskId,
    pub text: String,
    pub due_at: Timestamp,
    pub made_at: Timestamp,
    pub kind: FollowupKind,
    /// A timed reminder asked for by a goal turn, not by an ordinary chat.
    /// Missing on reminders written before we kept their origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_from_goal: Option<bool>,
    /// A wake sent once more after its turn failed before doing anything
    /// (`crate::wake_retry`). It isn't tried a third time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retried: bool,
}

impl Followup {
    /// The answer to `approval`, to pass on now.
    pub(crate) fn answer(
        task_id: TaskId,
        approval: ApprovalId,
        text: String,
        now: Timestamp,
    ) -> Self {
        Self {
            key: format!("answer:{approval}"),
            command_id: CommandId::new(),
            task_id,
            text,
            due_at: now,
            made_at: now,
            kind: FollowupKind::Answer,
            wake_from_goal: None,
            retried: false,
        }
    }

    /// The wake `task_id`'s agent asked for at `due_at`. A task has one: a
    /// newer wake replaces it.
    pub(crate) fn wake(task_id: TaskId, text: String, due_at: Timestamp, now: Timestamp) -> Self {
        Self {
            key: wake_key(task_id),
            command_id: CommandId::new(),
            task_id,
            text,
            due_at,
            made_at: now,
            kind: FollowupKind::Wake,
            wake_from_goal: Some(false),
            retried: false,
        }
    }

    /// What the agent of `asked`, a task `task_id`'s agent asked for help,
    /// answered, to pass on now.
    pub(crate) fn reply(task_id: TaskId, asked: TaskId, text: String, now: Timestamp) -> Self {
        Self {
            key: format!("reply:{asked}"),
            command_id: CommandId::new(),
            task_id,
            text,
            due_at: now,
            made_at: now,
            kind: FollowupKind::Reply,
            wake_from_goal: None,
            retried: false,
        }
    }

    /// What the person did on the checklist that `task_id`'s agent wrote,
    /// to pass on now: one per item ticked or answered, or question asked.
    pub(crate) fn checklist(key: String, task_id: TaskId, text: String, now: Timestamp) -> Self {
        Self {
            key,
            command_id: CommandId::new(),
            task_id,
            text,
            due_at: now,
            made_at: now,
            kind: FollowupKind::Checklist,
            wake_from_goal: None,
            retried: false,
        }
    }

    /// `chat_id`'s report on the work it started, to ask for at `due_at`.
    /// A chat has one: later ends move it, and a report that went makes way
    /// for the next.
    pub(crate) fn chat_report(chat_id: TaskId, due_at: Timestamp, now: Timestamp) -> Self {
        Self {
            key: crate::chat_report::key(chat_id),
            command_id: CommandId::new(),
            task_id: chat_id,
            text: crate::chat_report::ASK.into(),
            due_at,
            made_at: now,
            kind: FollowupKind::ChatReport,
            wake_from_goal: None,
            retried: false,
        }
    }

    /// A batch copy is only usable while its exact delivery is still stored.
    pub(crate) fn is_current(&self, r: &store::Read<'_>) -> store::Result<bool> {
        Ok(r.get::<Self>(FOLLOWUP, &self.key)?
            .is_some_and(|saved| saved.command_id == self.command_id))
    }

    /// An old goal reminder must not become an ordinary chat message once
    /// the goal stops. A reminder asked for by a later ordinary turn is fine.
    fn obsolete(&self, r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
        Ok(!crate::goal::active(task)
            && (self.kind == FollowupKind::Goal || crate::watching::goal_wake(r, task, self)?))
    }

    /// An accepted delivery is no longer a reason to wait, even before the
    /// worker has erased the stored copy (or if Ophio restarted before that).
    pub(crate) fn was_admitted(&self, r: &store::Read<'_>) -> store::Result<bool> {
        Ok(r.command(self.command_id)?
            .is_some_and(|command| command.receipt.status != ReceiptStatus::Rejected))
    }

    pub(crate) fn require_current(&self, r: &store::Read<'_>) -> store::Result<()> {
        if !self.is_current(r)? {
            return Err(
                crate::error(ErrorCode::Expired, "Follow-up was cancelled or replaced").into(),
            );
        }
        if self.kind.waits()
            && let Some(task) = r.get::<Task>("task", self.task_id)?
            && self.obsolete(r, &task)?
        {
            return Err(crate::error(ErrorCode::Expired, "The goal is no longer working").into());
        }
        Ok(())
    }

    pub(crate) fn put(&self, tx: &mut store::Write<'_>) -> store::Result<()> {
        tx.put(FOLLOWUP, &self.key, self)
    }
}

/// Check locally before issuing a command, rather than recording a refused
/// resume every time the guard looks. The admission transaction still enforces
/// the writer and cleanup gates if anything changes after this check.
/// Whether follow-up `f` for `task` waits for its turn.
pub(crate) fn waiting_for(r: &store::Read<'_>, task: &Task, f: &Followup) -> store::Result<bool> {
    // A terminal run may not yet have applied its goal report. Do not let a
    // wake start another turn and replace that run before the report is read.
    if f.kind == FollowupKind::Wake
        && crate::goal::active(task)
        && crate::goal::turn_unsettled(r, task)?
    {
        return Ok(true);
    }
    if f.kind.reads_only() {
        return reads_wait(r, task);
    }
    waits_for_turn(r, task, f.kind.waits(), carries_on(r, task, f)?)
}

/// Whether a read-only turn of `task` that Ophio asks for waits: for a turn
/// running or still finishing, for the person's own message in Next up,
/// for checks of the last turn, or for its agent to be there. Never for
/// the project's writer, as it takes none.
fn reads_wait(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    if task.checking.is_some() {
        return Ok(true);
    }
    let queued = r
        .get::<QueueView>("queue", task.project_id)?
        .is_some_and(|q| {
            q.items
                .iter()
                .any(|item| item.task_id == task.task_id && item.is_pending())
        });
    if queued {
        return Ok(true);
    }
    if let Some(id) = task.current_run {
        let Some(run) = r.get::<Run>("run", id)? else {
            return Ok(true);
        };
        if !run.state.is_terminal() || crate::runs::still_finishing(&run) {
            return Ok(true);
        }
    }
    let catalog: Vec<protocol::capability::HarnessInfo> =
        r.get("meta", crate::CATALOG)?.unwrap_or_default();
    Ok(catalog
        .iter()
        .find(|info| info.kind == task.harness)
        .is_some_and(|info| {
            domain::task_mode(info, TaskMode::Ask)
                .is_err_and(|e| e.code == ErrorCode::TemporarilyUnavailable)
                || domain::availability(&info.capabilities.resume_session)
                    .is_err_and(|e| e.code == ErrorCode::TemporarilyUnavailable)
        }))
}

/// Whether follow-up `f` carries `task`, a chat cut off with nothing left
/// running, on, as the person's next message would. A goal's check does, and
/// in a chat working toward a goal so does any other: nobody is there to
/// write, so a wake or an answer it waited for that couldn't would leave the
/// goal stuck.
pub(crate) fn carries_on(r: &store::Read<'_>, task: &Task, f: &Followup) -> store::Result<bool> {
    Ok((f.kind == FollowupKind::Goal || crate::goal::active(task))
        && crate::cut_off::carryable(r, task)?)
}

pub(crate) fn waiting_for_turn(
    r: &store::Read<'_>,
    task: &Task,
    wake: bool,
) -> store::Result<bool> {
    waits_for_turn(r, task, wake, false)
}

fn waits_for_turn(
    r: &store::Read<'_>,
    task: &Task,
    wake: bool,
    can_carry_on: bool,
) -> store::Result<bool> {
    // Checks belong to the turn that just ended. Its follow-ups wait until
    // that complete result is published, rather than steering an ended agent.
    if task.checking.is_some() {
        return Ok(true);
    }
    // A wake never bypasses the person's pending turn. An answer may start
    // it with the queued message once the project is free, as before.
    let queued = r
        .get::<QueueView>("queue", task.project_id)?
        .is_some_and(|q| {
            q.items
                .iter()
                .any(|item| item.task_id == task.task_id && item.is_pending())
        });
    if wake && queued {
        return Ok(true);
    }
    if let Some(id) = task.current_run {
        let Some(run) = r.get::<Run>("run", id)? else {
            // Missing evidence is not permission to start another turn.
            return Ok(true);
        };
        let can_start_after = run.state.is_terminal()
            || (can_carry_on && run.state == protocol::model::RunState::ReconciliationRequired);
        if crate::runs::still_finishing(&run)
            || (!can_start_after
                && (wake
                    || !matches!(task.state, TaskState::Working | TaskState::AwaitingDecision)))
        {
            return Ok(true);
        }
    }
    // Keep wakes in their existing, durable per-task slot, not in Next up:
    // a newer wake can replace it there without piling another message onto
    // a queued turn. Even a writer whose state is unknown holds this gate.
    if (wake || task.mode == TaskMode::Work)
        && let Some(writer) = r
            .get::<Project>("project", task.project_id)?
            .and_then(|project| project.active_writer)
    {
        if wake || queued || task.state == TaskState::Accepted {
            return Ok(true);
        }
        if !matches!(task.state, TaskState::Working | TaskState::AwaitingDecision)
            && r.get::<Run>("run", writer)?
                .is_none_or(|holder| holder.task_id == task.task_id)
        {
            return Ok(true);
        }
    }
    // A retained wake has no age limit. Known temporary harness outages must
    // therefore wait locally too, not grow the rejected-command log forever.
    if wake {
        let catalog: Vec<protocol::capability::HarnessInfo> =
            r.get("meta", crate::CATALOG)?.unwrap_or_default();
        if let Some(info) = catalog.iter().find(|info| info.kind == task.harness)
            && (domain::task_mode(info, task.mode)
                .is_err_and(|e| e.code == ErrorCode::TemporarilyUnavailable)
                || (task.current_run.is_some()
                    && domain::availability(&info.capabilities.resume_session)
                        .is_err_and(|e| e.code == ErrorCode::TemporarilyUnavailable)))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a work task's project is held by another task's turn.
fn held_by_another(r: &store::Read<'_>, task: &Task) -> store::Result<bool> {
    if task.mode != TaskMode::Work {
        return Ok(false);
    }
    let Some(project) = r.get::<Project>("project", task.project_id)? else {
        return Ok(false);
    };
    Ok(match project.active_writer {
        Some(run) => match r.check_job(CheckJobId(run.0))? {
            Some(_) => true,
            None => r
                .get::<Run>("run", run)?
                .is_some_and(|run| run.task_id != task.task_id),
        },
        None => false,
    })
}

pub(crate) fn wake_key(task_id: TaskId) -> String {
    format!("wake:{task_id}")
}

/// A change of agent withdraws messages intended for its predecessor,
/// including an already answered request. Delete the stored deliveries, not
/// just pending approvals: a guard may have copied them into a due batch.
/// `require_current` then rejects such copies at admission time. Clearing the
/// wake prevents a later switch back from resurrecting the old reminder.
pub(crate) fn cancel_for_agent_switch(
    tx: &mut store::Write<'_>,
    task_id: TaskId,
    now: Timestamp,
) -> store::Result<()> {
    for (key, followup) in tx.read().entries::<Followup>(FOLLOWUP)? {
        if followup.task_id == task_id {
            tx.delete(FOLLOWUP, &key)?;
        }
    }
    crate::watching::stop_watching(tx, task_id, now)?;
    Ok(())
}

/// Whether anything is still to pass on, so the guard keeps looking.
pub(crate) fn any(r: &store::Read<'_>) -> store::Result<bool> {
    Ok(!r.entries::<Followup>(FOLLOWUP)?.is_empty())
}

impl CompanionHub {
    /// Passes on what is due. Returns how many went.
    pub(crate) async fn pass_on_followups(&self) -> Result<usize, ProtocolError> {
        let _one = self.inner.followups.lock().await;
        let now = self.inner.clock.now();
        let mut due: Vec<Followup> = self.read(|r| {
            Ok((r.entries::<Followup>(FOLLOWUP)?.into_iter())
                .map(|(_, f)| f)
                .filter(|f| f.due_at <= now)
                .collect())
        })?;
        due.sort_by_key(|f| (f.due_at, f.made_at));
        let mut went = 0;
        for f in due {
            match self.pass_on(f, now).await {
                Ok(true) => went += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(code = ?e.code, "passing a follow-up on failed"),
            }
        }
        Ok(went)
    }

    async fn pass_on(&self, mut f: Followup, now: Timestamp) -> Result<bool, ProtocolError> {
        if !self.read(|r| f.is_current(r))? {
            return Ok(false);
        }
        // Started before a restart, say: it went.
        if let Some(command) = self.read(|r| r.command(f.command_id))? {
            if command.receipt.status != ReceiptStatus::Rejected {
                self.drop_followup(&f, None)?;
                return Ok(true);
            }
            if !self.renew_followup(&mut f)? {
                return Ok(false);
            }
        }
        // Sent into a running turn before a restart, say: it went, unless it
        // is known never to have reached the agent.
        match self.read(|r| crate::runs::steered_followup(r, f.command_id))? {
            Some(true) => {
                self.drop_followup(&f, None)?;
                return Ok(true);
            }
            Some(false) if !self.renew_followup(&mut f)? => return Ok(false),
            Some(false) | None => {}
        }
        let task: Option<Task> = self.read(|r| r.get("task", f.task_id))?;
        let Some(task) = task.clone().filter(|t| t.state != TaskState::Archived) else {
            // A question about a checklist whose agent was put away goes to
            // another, so the person still gets an answer.
            if let Some(archived) = task.filter(|_| crate::checklist::is_question(&f.key))
                && let Err(e) = self.ask_about_checklist(&archived, &f).await
            {
                tracing::warn!(code = ?e.code, "asking another agent about the checklist failed");
            }
            self.drop_followup(&f, None)?;
            return Ok(false);
        };
        let kept_for = match f.kind {
            FollowupKind::Reply => REPLY_KEPT_FOR,
            _ => KEPT_FOR,
        };
        if !f.kind.waits() && now.0.saturating_sub(f.due_at.0) > kept_for.as_millis() as i64 {
            let why = match f.kind {
                FollowupKind::Answer => {
                    "Ophio couldn't pass the answer on to the agent within a week, so it stopped trying."
                }
                FollowupKind::Wake | FollowupKind::Goal | FollowupKind::ChatReport => {
                    "Ophio couldn't wake the agent within a week, so it stopped trying."
                }
                FollowupKind::Reply => {
                    "Ophio couldn't pass the other agent's answer on within a day, so it stopped trying."
                }
                FollowupKind::Checklist => {
                    "Ophio couldn't pass what you did on the checklist on to the agent within a week, so it stopped trying. Ask it in Chat, or tick the item again."
                }
            };
            self.drop_followup(&f, Some(why))?;
            return Ok(false);
        }
        if self.read(|r| f.obsolete(r, &task))? {
            self.drop_followup(&f, None)?;
            return Ok(false);
        }
        if f.kind == FollowupKind::ChatReport {
            match self.read(|r| crate::chat_report::ready(r, &task, &f, now))? {
                crate::chat_report::Ready::Ask => {}
                crate::chat_report::Ready::Wait => return Ok(false),
                // The chat keeps its line for each task, as without reports.
                crate::chat_report::Ready::Skip => {
                    self.drop_followup(&f, None)?;
                    return Ok(false);
                }
            }
        }
        if self.read(|r| waiting_for(r, &task, &f))? {
            return Ok(false);
        }
        if f.kind == FollowupKind::Goal && self.read(|r| crate::goal::check_waits(r, &task))? {
            return Ok(false);
        }
        match (task.state, task.current_run) {
            // A goal check asks only between turns.
            (TaskState::Working | TaskState::AwaitingDecision, Some(_))
                if matches!(f.kind, FollowupKind::Goal | FollowupKind::ChatReport) =>
            {
                Ok(false)
            }
            (TaskState::Working | TaskState::AwaitingDecision, Some(run)) => {
                // Sent under the follow-up's own id, so a restart can tell
                // it went.
                let sent = self
                    .send_message_with_followup(
                        &as_creator(&task),
                        f.command_id,
                        run,
                        &f.text,
                        None,
                        MessageDelivery::Steer,
                        Some(&f),
                        None,
                    )
                    .await;
                match sent {
                    Ok(()) => {}
                    // It may have reached the agent: it isn't sent twice.
                    Err(e) if e.code == ErrorCode::OutcomeUnknown => {}
                    // The turn is ending: it starts the next one, under a
                    // new id as these words didn't go.
                    Err(_) => {
                        self.renew_followup(&mut f)?;
                        return Ok(false);
                    }
                }
                self.drop_followup(&f, None)?;
                Ok(true)
            }
            // A goal's turn cut off with nothing left running carries on,
            // as with the person's next message.
            (
                TaskState::Accepted
                | TaskState::Interrupted
                | TaskState::Completed
                | TaskState::Failed
                | TaskState::ReconciliationRequired,
                _,
            ) if task.state != TaskState::ReconciliationRequired
                || self.read(|r| carries_on(r, &task, &f))? =>
            {
                // Answers can wait visibly in Next up. Wakes keep their
                // replaceable per-task slot even if a writer arrived since
                // the local check; admission rechecks before starting the turn.
                let command = match !f.kind.waits()
                    && task.state != TaskState::Accepted
                    && self.read(|r| held_by_another(r, &task))?
                {
                    true => Command::QueueContinuation {
                        task_id: task.task_id,
                        text: f.text.clone(),
                        bundle: None,
                        authorization: QueueAuthorization::AutoStart,
                    },
                    false => Command::ResumeTask {
                        observed_reply: None,
                        harness: None,
                        task_id: task.task_id,
                        text: Some(f.text.clone()),
                        bundle: None,
                        mode: None,
                        carried_plan: None,
                        read_only: f.kind.reads_only(),
                        model: None,
                        effort: None,
                    },
                };
                let mut envelope = CommandEnvelope::new(command);
                envelope.command_id = f.command_id;
                envelope.expected_revision = Some(task.revision);
                let receipt = self
                    .admit_with_followup(&as_creator(&task), envelope, now, None, Some(&f))
                    .await;
                let Some(e) = receipt.error else {
                    self.drop_followup(&f, None)?;
                    return Ok(true);
                };
                match e.code {
                    // The task moved on meanwhile: try again next time.
                    ErrorCode::StaleRevision
                    | ErrorCode::Conflict
                    | ErrorCode::TemporarilyUnavailable => Ok(false),
                    // The goal relied on this check or wake to carry on.
                    // Retiring it without putting the goal on hold would
                    // leave it working with nothing left to start it.
                    _ if f.kind == FollowupKind::Goal
                        || (f.kind == FollowupKind::Wake && crate::goal::active(&task)) =>
                    {
                        self.goal_followup_refused(&f, task.revision, &e.message)?;
                        Ok(false)
                    }
                    // The chat still has its line for each task: no more
                    // need be said than that the report didn't come.
                    _ if f.kind == FollowupKind::ChatReport => {
                        let why = format!(
                            "Ophio couldn't ask the agent to report back on the finished work: {}",
                            e.message
                        );
                        self.drop_followup(&f, Some(&why))?;
                        Ok(false)
                    }
                    _ => {
                        let why =
                            format!("Ophio couldn't pass this on to the agent: {}", e.message);
                        self.drop_followup(&f, Some(&why))?;
                        Ok(false)
                    }
                }
            }
            // Starting, or waiting on a check of what it did: next time.
            _ => Ok(false),
        }
    }

    /// Starts an agent in `archived`'s project, read-only, on the question
    /// `f` carries, which `archived`'s agent can no longer answer. It has
    /// the checklist's read and reply tools and nothing else of Ophio's, so
    /// its answer goes under the question.
    async fn ask_about_checklist(
        &self,
        archived: &Task,
        f: &Followup,
    ) -> Result<(), ProtocolError> {
        let choice = self.chosen_agent(archived, None)?;
        let prompt = format!(
            "The agent that wrote this project's checklist has finished, so Ophio asks you instead. You're read-only here: read the project and the checklist, with checklist_read first, and answer with checklist_reply. You can't change either.\n\n{}",
            crate::checklist::for_another(&f.text)
        );
        let envelope = CommandEnvelope::new(Command::CreateTask {
            goal: false,
            origin: None,
            from_chat: None,
            project_id: archived.project_id,
            kind: protocol::model::TaskKind::Coding,
            mode: Some(TaskMode::Ask),
            title: Some("Question about the checklist".into()),
            prompt,
            bundle: None,
            harness: choice.harness,
            model: choice.model,
            effort: choice.effort,
            launch_policy: None,
            branch: None,
            start: None,
            place: None,
            browser: Some(false),
            github: None,
            mission: None,
            target_id: None,
            placement: protocol::command::TaskPlacement::StartNow,
            agent_chosen: None,
            conversation: None,
            continue_outside: None,
            access: crate::access::held_to(crate::access::held(archived), true),
            review: None,
        });
        let command = envelope.command_id;
        self.write(|tx| crate::checklist::will_answer(tx, command))?;
        let receipt = self.admit(&as_creator(archived), envelope).await;
        self.write(|tx| crate::checklist::wont_answer(tx, command))?;
        match receipt.error {
            None => Ok(()),
            Some(e) => Err(e),
        }
    }

    /// Gives a follow-up a new id after an attempt under its old one didn't
    /// go. False when it was cancelled or replaced meanwhile.
    fn renew_followup(&self, f: &mut Followup) -> Result<bool, ProtocolError> {
        self.write(|tx| {
            if !f.is_current(&tx.read())? {
                return Ok(false);
            }
            f.command_id = CommandId::new();
            f.put(tx)?;
            Ok(true)
        })
    }

    fn drop_followup(&self, f: &Followup, why: Option<&str>) -> Result<(), ProtocolError> {
        let now = self.inner.clock.now();
        self.write(|tx| {
            // A late worker must not delete a newer wake or undo Stop.
            if !f.is_current(&tx.read())? {
                return Ok(());
            }
            if f.kind == FollowupKind::Wake {
                crate::watching::clear_wake(tx, f.task_id, now)?;
            }
            tx.delete(FOLLOWUP, &f.key)?;
            if f.kind == FollowupKind::Reply {
                crate::asking::passed_on(tx, f.task_id, now)?;
                // Losing an answer doesn't authorize merging past its findings.
                if why.is_some()
                    && let Some(pr) = tx
                        .read()
                        .get::<Task>("task", f.task_id)?
                        .and_then(|t| t.github)
                        .and_then(|g| g.pr)
                        .filter(|p| p.state == protocol::github::PrState::Open)
                {
                    crate::github_watch::hold(
                        tx,
                        f.task_id,
                        pr.number,
                        "The helper's answer couldn't reach the agent. Read it in the helper's task before merging.".into(),
                        now,
                        |_| {},
                    )?;
                }
            }
            if let Some(text) = why {
                tx.emit(Event::TimelineAppended {
                    task_id: f.task_id,
                    item: TimelineItem {
                        seq: 0,
                        at: now,
                        run_id: None,
                        item: TimelineBody::Note { text: text.into(), update: None },
                    },
                })?;
            }
            // A goal resting on this answer must not be left working with
            // nothing to start its next turn.
            if f.kind == FollowupKind::Reply && why.is_some() {
                crate::goal::answer_lost(tx, f.task_id, now)?;
            }
            Ok(())
        })
    }

    /// Looks again now, for what was just stored.
    pub(crate) fn wake_guard(&self) {
        self.inner.guard.notify_one();
    }
}

#[cfg(test)]
mod agent_switch_tests {
    use super::*;

    #[test]
    fn old_answer_and_helper_reply_do_not_survive_switch_or_switch_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = store::Store::open(
            dir.path().join("followups.sqlite"),
            store::Retention::default(),
        )
        .unwrap();
        let task = TaskId::new();
        let other = TaskId::new();
        let answer = Followup::answer(task, ApprovalId::new(), "old answer".into(), Timestamp(1));
        let reply = Followup::reply(task, TaskId::new(), "old helper".into(), Timestamp(1));
        let wake = Followup::wake(task, "old reminder".into(), Timestamp(2), Timestamp(1));
        let checklist = Followup::checklist(
            "checklist:old".into(),
            task,
            "old item".into(),
            Timestamp(1),
        );
        let other_answer =
            Followup::answer(other, ApprovalId::new(), "other task".into(), Timestamp(1));
        db.write(Timestamp(1), |tx| {
            for f in [&answer, &reply, &wake, &checklist, &other_answer] {
                f.put(tx)?;
            }
            cancel_for_agent_switch(tx, task, Timestamp(2))?;
            for stale in [&answer, &reply, &wake, &checklist] {
                assert!(!stale.is_current(&tx.read())?);
                assert!(stale.require_current(&tx.read()).is_err());
            }
            assert!(other_answer.is_current(&tx.read())?);
            // The earlier agent may be selected again later; its old answer
            // still has no stored delivery to revive.
            assert!(!answer.is_current(&tx.read())?);
            Ok(())
        })
        .unwrap();
    }
}
