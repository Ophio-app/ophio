// SPDX-License-Identifier: Apache-2.0
//! Next-turn messages own their recipient; they never retarget a running agent.
use super::*;
use queue_completion::AgentChoice;

#[cfg(test)]
#[path = "chat_message_queue_tests.rs"]
mod tests;

const QUEUED: &str = "chat_turn_queue";
const COMMAND: &str = "chat_turn_command";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QueuedTurn {
    command_id: CommandId,
    task_id: TaskId,
    run_id: RunId,
    seq: u64,
    principal: protocol::auth::Principal,
    #[serde(default)]
    started_by: RunStarter,
    choice: AgentChoice,
    conversation: bool,
    mode: TaskMode,
    text: String,
    bundle: Option<Box<AnnotationBundle>>,
    /// It is being given to the agent whose reply ended while helpers still
    /// run. From here it may have been written, so it is never sent again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    handed: bool,
}

/// What a look over the waiting messages found to do once it has committed.
#[derive(Default)]
pub(crate) struct ChatTurns {
    pub starts: Vec<(TaskId, RunId)>,
    /// Messages an agent that is still running may take now.
    pub joins: Vec<CommandId>,
}

impl CompanionHub {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn admit_chat_turn(
        &self,
        tx: &mut store::Write<'_>,
        caller: &Caller,
        trigger: RunTrigger,
        task: &Task,
        text: &str,
        bundle: Option<&AnnotationBundle>,
        choice: AgentChoice,
    ) -> store::Result<()> {
        let RunTrigger {
            command_id,
            started_by,
        } = trigger;
        let run_id = task
            .current_run
            .ok_or_else(|| error(ErrorCode::Conflict, "No active run"))?;
        let run: Run = tx.read().require("run", run_id)?;
        // A reply that ended, with or without helpers still running, has not
        // been stopped by ending: only a Stop turns away its chat's next
        // message.
        // Stopping Ophio's read-only report back stops nothing of theirs.
        let turned_away = if task.state == TaskState::Completed {
            tx.read().get::<bool>("stopped", run_id)?.unwrap_or(false)
                && !crate::chat_report::is_turn(&tx.read(), run_id)?
        } else {
            stopped(&tx.read(), run_id)?
        };
        if turned_away {
            return Err(error(
                ErrorCode::Conflict,
                if still_finishing(&run) || task.state != TaskState::Completed {
                    "This task is stopping; send your message after it stops"
                } else {
                    "This chat was stopped; send your message again"
                },
            )
            .into());
        }
        if let Some(bundle) = bundle {
            crate::results::link_bundle(tx, task.task_id, Some(run_id), bundle)?;
        }
        // What the agent has written so far is shown before this message,
        // as it is for a message handed to the live agent.
        self.partial_boundary(tx, &run)?;
        let seq = tx.emit(Event::TimelineAppended {
            task_id: task.task_id,
            item: TimelineItem {
                seq: 0,
                at: self.inner.clock.now(),
                run_id: Some(run_id),
                item: TimelineBody::UserMessage {
                    text: text.into(),
                    bundle: bundle.cloned().map(Box::new),
                    delivery: DeliveryState::QueuedForBoundary,
                    carried_plan: None,
                },
            },
        })?;
        crate::turned_from_chat::record_message_origin(
            tx,
            task.task_id,
            seq,
            started_by == RunStarter::Person,
        )?;
        tx.put(
            QUEUED,
            command_id,
            &QueuedTurn {
                command_id,
                task_id: task.task_id,
                run_id,
                seq,
                principal: caller.principal,
                started_by,
                choice,
                conversation: task.conversation,
                mode: task.mode,
                text: text.into(),
                bundle: bundle.cloned().map(Box::new),
                handed: false,
            },
        )?;
        // Retain this marker after draining: a late send worker must never
        // mistake an already-started queued message for native steering.
        tx.put(COMMAND, command_id, &true)
    }

    pub(crate) fn has_chat_turn(
        &self,
        r: &store::Read<'_>,
        task_id: TaskId,
    ) -> store::Result<bool> {
        Ok(r.list::<QueuedTurn>(QUEUED)?
            .iter()
            .any(|message| message.task_id == task_id))
    }

    pub(crate) fn is_chat_turn_command(
        &self,
        command_id: CommandId,
    ) -> Result<bool, ProtocolError> {
        self.read(|r| Ok(r.get::<bool>(COMMAND, command_id)?.unwrap_or(false)))
    }

    pub(crate) fn fail_chat_turn_command(
        &self,
        tx: &mut store::Write<'_>,
        command_id: CommandId,
    ) -> store::Result<()> {
        fail_undispatched_chat_turn(tx, command_id, self.inner.clock.now())
    }

    pub(crate) fn held_chat_turn(
        &self,
        r: &store::Read<'_>,
        task_id: TaskId,
        seq: u64,
    ) -> store::Result<Option<(RunId, MessageRef)>> {
        Ok(r.list::<QueuedTurn>(QUEUED)?
            .into_iter()
            .find(|m| m.task_id == task_id && m.seq == seq && !m.handed)
            .map(|m| (m.run_id, MessageRef(m.command_id))))
    }

    pub(crate) fn cancel_chat_turn(
        &self,
        tx: &mut store::Write<'_>,
        task_id: TaskId,
        seq: u64,
        revoked: bool,
    ) -> store::Result<bool> {
        let message = tx
            .read()
            .list::<QueuedTurn>(QUEUED)?
            .into_iter()
            .find(|m| m.task_id == task_id && m.seq == seq && (revoked || !m.handed));
        if let Some(message) = message {
            self.settle_chat_turn(tx, &message, DeliveryState::Cancelled, false, revoked)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn cancel_chat_turns(
        &self,
        tx: &mut store::Write<'_>,
        task_id: TaskId,
        stopped: bool,
    ) -> store::Result<()> {
        for message in tx
            .read()
            .list::<QueuedTurn>(QUEUED)?
            .into_iter()
            .filter(|m| m.task_id == task_id)
        {
            self.settle_chat_turn(
                tx,
                &message,
                if stopped {
                    DeliveryState::Cancelled
                } else {
                    DeliveryState::Failed
                },
                stopped,
                false,
            )?;
        }
        Ok(())
    }

    pub(crate) fn withdraw_chat_turns(
        &self,
        tx: &mut store::Write<'_>,
        principal: protocol::auth::Principal,
    ) -> store::Result<()> {
        for message in tx
            .read()
            .list::<QueuedTurn>(QUEUED)?
            .into_iter()
            .filter(|m| m.principal == principal)
        {
            self.settle_chat_turn(tx, &message, DeliveryState::Cancelled, false, true)?;
        }
        Ok(())
    }

    fn settle_chat_turn(
        &self,
        tx: &mut store::Write<'_>,
        message: &QueuedTurn,
        state: DeliveryState,
        stopped: bool,
        revoked: bool,
    ) -> store::Result<()> {
        settle_chat_turn(tx, message, state, stopped, revoked, self.inner.clock.now())
    }

    /// Called inside queue advancement's transaction. One turn per task is
    /// admitted, in message order, with current authority and readiness.
    pub(crate) fn advance_chat_turns(&self, tx: &mut store::Write<'_>) -> store::Result<ChatTurns> {
        let mut messages = tx.read().list::<QueuedTurn>(QUEUED)?;
        messages.sort_by_key(|m| m.seq);
        let mut visited = HashSet::new();
        let mut turns = ChatTurns::default();
        for message in messages {
            if tx
                .read()
                .get::<QueuedTurn>(QUEUED, message.command_id)?
                .is_none()
            {
                continue;
            }
            if !visited.insert(message.task_id) {
                continue;
            }
            let mut task: Task = tx.read().require("task", message.task_id)?;
            let original = tx.read().command(message.command_id)?;
            let allowed = Self::current_caller(
                &tx.read(),
                &Caller {
                    principal: message.principal,
                    grants: protocol::auth::Grants::owner(),
                },
            )
            .is_ok_and(|caller| caller.grants.tasks);
            if !allowed {
                self.withdraw_chat_turns(tx, message.principal)?;
                visited.remove(&message.task_id);
                continue;
            }
            if original.as_ref().is_none_or(|c| {
                matches!(
                    c.stage,
                    CommandStage::Failed
                        | CommandStage::Uncertain
                        | CommandStage::ReconciliationRequired
                )
            }) || task.conversation != message.conversation
                || task.mode != message.mode
                || matches!(
                    task.state,
                    TaskState::Archived
                        | TaskState::Failed
                        | TaskState::Interrupted
                        | TaskState::ReconciliationRequired
                )
            {
                self.cancel_chat_turns(tx, message.task_id, false)?;
                continue;
            }
            if task.state != TaskState::Completed {
                continue;
            }
            let previous: Run = tx.read().require(
                "run",
                task.current_run
                    .ok_or_else(|| error(ErrorCode::Conflict, "No previous chat turn"))?,
            )?;
            if still_finishing(&previous) {
                // Its agent may take the message beside the helpers. One it
                // can't take now waits for them to end.
                if !message.handed
                    && original
                        .as_ref()
                        .is_some_and(|c| c.stage == CommandStage::Observed)
                    && joins_running(&tx.read(), &task, &previous, &message)?
                {
                    turns.joins.push(message.command_id);
                }
                continue;
            }
            if message.handed {
                // The process it was given to ended without saying it had it.
                settle_chat_turn(
                    tx,
                    &message,
                    DeliveryState::Unknown,
                    false,
                    false,
                    self.inner.clock.now(),
                )?;
                visited.remove(&message.task_id);
                continue;
            }
            if tx
                .read()
                .get::<bool>("stopped", previous.run_id)?
                .unwrap_or(false)
                && !crate::chat_report::is_turn(&tx.read(), previous.run_id)?
            {
                self.cancel_chat_turns(tx, message.task_id, true)?;
                continue;
            }
            // Admission is not permission to bypass the send worker's
            // current authority and deadline checks.
            if original
                .as_ref()
                .is_none_or(|c| c.stage != CommandStage::Observed)
            {
                continue;
            }
            let project: Project = tx.read().require("project", task.project_id)?;
            if !cleanup_location_idle(&tx.read(), &project)? {
                // The claim is temporary. Keep the queued message to try again.
                continue;
            }
            let id = CommandId::new();
            let started = tx.attempt(|tx| {
                self.validate_agent_choice(&tx.read(), &task, &message.choice)?;
                if task.harness != message.choice.harness {
                    crate::carry_on::withdraw_for_agent_switch(
                        tx,
                        task.task_id,
                        message.choice.harness,
                        self.inner.clock.now(),
                    )?;
                    task = tx.read().require("task", message.task_id)?;
                }
                message.choice.apply(&mut task);
                // Finishing the previous run only releases the queued message.
                // The sender of that message started this turn.
                let run = self.new_run(
                    tx,
                    &mut task,
                    RunTrigger::new(id, message.started_by),
                    Some(message.text.clone()),
                    message.bundle.clone(),
                    false,
                )?;
                self.track_start_message(tx, task.task_id, Some(run), message.seq)?;
                if message.started_by == RunStarter::Person {
                    crate::proposals::person_turn(tx, run)?;
                }
                let envelope = CommandEnvelope::new(Command::ResumeTask {
                    observed_reply: None,
                    task_id: task.task_id,
                    text: Some(message.text.clone()),
                    bundle: message.bundle.clone(),
                    mode: None,
                    harness: None,
                    model: None,
                    effort: None,
                    carried_plan: None,
                    read_only: false,
                });
                let envelope = CommandEnvelope {
                    command_id: id,
                    ..envelope
                };
                let seq = tx.emit(Event::CommandProgress {
                    command_id: id,
                    stage: CommandStage::HostAccepted,
                    result: None,
                    error: None,
                    detail: None,
                })?;
                tx.command(&store::StoredCommand {
                    envelope,
                    principal: message.principal,
                    receipt: CommandReceipt {
                        command_id: id,
                        status: ReceiptStatus::Accepted,
                        seq: Some(seq),
                        result: None,
                        error: None,
                    },
                    stage: CommandStage::HostAccepted,
                    pending: true,
                    result: None,
                    error: None,
                })?;
                tx.put("task", task.task_id, &task)?;
                tx.emit(Event::TaskUpserted { task: task.clone() })?;
                tx.delete(QUEUED, message.command_id)?;
                crate::history::admit(&tx.read())?;
                Ok(run)
            });
            match started {
                Ok(run) => turns.starts.push((message.task_id, run)),
                Err(store::Error::Rule(reason)) => {
                    self.cancel_chat_turns(tx, message.task_id, false)?;
                    tx.emit(Event::TimelineAppended {
                        task_id: message.task_id,
                        item: TimelineItem {
                            seq: 0,
                            at: self.inner.clock.now(),
                            run_id: Some(message.run_id),
                            item: TimelineBody::Note {
                                text: format!(
                                    "The queued message could not start: {}",
                                    reason.message
                                ),
                                update: None,
                            },
                        },
                    })?;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(turns)
    }

    /// Gives waiting message `command_id` to its chat's agent, whose reply
    /// has ended while helpers it started still run. The helpers go on. The
    /// adapter's `TurnResumed` makes the run work again, in
    /// [`turn_resumed`]; a message it doesn't take stays waiting.
    pub(crate) async fn hand_to_running(&self, command_id: CommandId) -> Result<(), ProtocolError> {
        let Some(message) = self.read(|r| r.get::<QueuedTurn>(QUEUED, command_id))? else {
            return Ok(());
        };
        let Some(run_id) = self
            .read(|r| r.require::<Task>("task", message.task_id))?
            .current_run
        else {
            return Ok(());
        };
        // A change to what the chat may reach is applied to the running agent
        // under this lock: before the message goes, or right after it.
        let access = self.access_lock(message.task_id);
        let _access = access.lock().await;
        // Its process ending waits for this lock, so it never settles a
        // message that is still on its way.
        let lock = self.message_lock(run_id);
        let _guard = lock.lock().await;
        let control = self.inner.runs.lock().await.get(&run_id).cloned();
        let Some(control) = control.filter(|c| c.can_resume_turn()) else {
            return Ok(());
        };
        let mut input = self
            .prompt_for(message.task_id, &message.text, message.bundle.as_deref())
            .await?;
        // Preparing it took time: who may send it, and whether the agent may
        // still take it, count as they are now.
        let goal = self.write(|tx| {
            let r = tx.read();
            let Some(mut message) = r.get::<QueuedTurn>(QUEUED, command_id)? else {
                return Ok(None);
            };
            let allowed = Self::current_caller(
                &r,
                &Caller {
                    principal: message.principal,
                    grants: protocol::auth::Grants::owner(),
                },
            )
            .is_ok_and(|caller| caller.grants.tasks);
            let task: Task = r.require("task", message.task_id)?;
            let run: Run = r.require("run", run_id)?;
            if !allowed || message.handed || !joins_running(&r, &task, &run, &message)? {
                return Ok(None);
            }
            if let Some(bundle) = message.bundle.as_deref() {
                crate::results::link_bundle(tx, task.task_id, Some(run_id), bundle)?;
            }
            message.handed = true;
            tx.put(QUEUED, command_id, &message)?;
            Ok(Some(crate::goal::message_prompt(
                &task,
                message.started_by == RunStarter::Person,
            )))
        })?;
        let Some(goal) = goal else {
            return Ok(());
        };
        if let Some(goal) = goal {
            input.text = format!("{goal}\n\n{}", input.text);
        }
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            if message.started_by == RunStarter::Person {
                control.person_spoke();
            }
            control.resume_turn(MessageRef(command_id), input).await
        })
        .await;
        match result {
            // Nothing of it was written: it waits again.
            Ok(Err(HarnessError::NotActive | HarnessError::Unsupported(_))) => self.write(|tx| {
                if let Some(mut message) = tx.read().get::<QueuedTurn>(QUEUED, command_id)? {
                    message.handed = false;
                    tx.put(QUEUED, command_id, &message)?;
                }
                Ok(())
            }),
            Ok(Ok(_)) => Ok(()),
            // It may have been written. `TurnResumed` says so, or the end of
            // the process leaves it unknown.
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "giving a message to a running agent failed");
                Ok(())
            }
            Err(_) => {
                tracing::warn!("giving a message to a running agent timed out");
                Ok(())
            }
        }
    }
}

/// Whether run `run`, whose reply has ended while helpers it started still
/// run, may take `message` as its next turn. What was fixed when its process
/// started must be what the message asks for: anything else needs a new one.
/// What the chat may reach isn't: a change to that is applied as it runs.
fn joins_running(
    r: &store::Read<'_>,
    task: &Task,
    run: &Run,
    message: &QueuedTurn,
) -> store::Result<bool> {
    let id = run.run_id;
    let starter = message.started_by;
    if !task.conversation
        || task.kind == TaskKind::ComputerUse
        || task.state != TaskState::Completed
        || run.state != RunState::Completed
        || !still_finishing(run)
        || task.current_run != Some(id)
        || task.checking.is_some()
        || task.mode != message.mode
        || run_mode(run, task) != task.mode
        || task.launch_policy != run.launch_policy
        || message.choice
            != (AgentChoice {
                harness: run.harness,
                model: run.requested_model.clone(),
                effort: run.requested_effort.clone(),
            })
        || r.get::<bool>("stopped", id)?.unwrap_or(false)
        || r.get::<bool>("run_process_ended", id)?.unwrap_or(false)
        || r.get::<TaskState>(SIDE_TURN, id)?.is_some()
        || r.get::<RunIntent>("run_intent", id)?
            .is_none_or(|intent| intent.side_turn != Some(false))
        || crate::chat_report::is_turn(r, id)?
        || r.get::<crate::check_lifecycle::DeferredEnd>(crate::check_lifecycle::HELPERS_END, id)?
            .is_some()
    {
        return Ok(false);
    }
    if message
        .bundle
        .as_deref()
        .is_some_and(|b| !b.files.is_empty() || b.feedback.is_some())
        && r.get::<bool>(crate::attached::NO_FOLDER, id)?
            .unwrap_or(false)
    {
        return Ok(false);
    }
    // Which tools a goal's turn has was fixed as well.
    Ok(
        crate::goal::message_prompt(task, starter == RunStarter::Person).is_none()
            || crate::goal::is_turn(r, id)?,
    )
}

/// The agent of run `id` is taking a message after its reply had ended: the
/// run and its task work again, as one piece with what the run did before.
/// Its helpers stay as they are.
pub(crate) fn turn_resumed(
    tx: &mut store::Write<'_>,
    id: RunId,
    message_ref: MessageRef,
    now: protocol::time::Timestamp,
) -> store::Result<bool> {
    let message = tx.read().get::<QueuedTurn>(QUEUED, message_ref.0)?;
    let mut run: Run = tx.read().require("run", id)?;
    let mut task: Task = tx.read().require("task", run.task_id)?;
    // A Stop that came first has settled the message, and ends the process.
    if tx.read().get::<bool>("stopped", id)?.unwrap_or(false)
        || run.ended_at.is_none()
        || task.current_run != Some(id)
    {
        return Ok(false);
    }
    run.state = RunState::Working;
    run.ended_at = None;
    run.cleanup_pending = false;
    run.failure = None;
    let by_person = message
        .as_ref()
        .filter(|m| m.started_by == RunStarter::Person);
    let from_person = by_person.is_some();
    if let Some(message) = by_person {
        crate::reported::answered(tx, &mut run, message.seq)?;
    }
    tx.put("run", id, &run)?;
    tx.delete(LATE_TURN, id)?;
    crate::run_struggle::admit(tx, id)?;
    if let Some(message) = message {
        tx.delete(QUEUED, message.command_id)?;
        let mut messages: Vec<InFlightMessage> =
            tx.read().get("message_delivery", id)?.unwrap_or_default();
        messages.push(InFlightMessage {
            message_ref: Some(message_ref),
            seq: message.seq,
            state: DeliveryState::HostAccepted,
            undispatched: false,
        });
        tx.put("message_delivery", id, &messages)?;
        tx.emit(Event::TimelineAppended {
            task_id: task.task_id,
            item: TimelineItem {
                seq: 0,
                at: now,
                run_id: Some(id),
                item: TimelineBody::Delivery {
                    message_seq: message.seq,
                    state: DeliveryState::HostAccepted,
                    withdrawn_by_stop: false,
                    withdrawn_by_revocation: false,
                },
            },
        })?;
    }
    if from_person {
        crate::proposals::person_turn(tx, id)?;
        tx.delete(crate::more_access::DECLINED, id)?;
    }
    crate::goal::turn_resumed(tx, &mut task, id, message_ref.0, from_person, now)?;
    // The reply that had ended is no longer the news: the end of this one is.
    for mut item in tx.read().task_attention::<AttentionItem>(task.task_id)? {
        if item.run_id == Some(id)
            && item.child_id.is_none()
            && item.approval_id.is_none()
            && item.kind == AttentionKind::Completed
            && item.resolved_at.is_none()
        {
            item.resolved_at = Some(now);
            tx.put("attention", item.attention_id, &item)?;
            tx.emit(Event::AttentionResolved {
                attention_id: item.attention_id,
            })?;
        }
    }
    task.state = TaskState::Working;
    task.updated_at = now;
    task.revision += 1;
    task.attention_count = blocking_attention_count(&tx.read(), task.task_id)?;
    tx.put("task", task.task_id, &task)?;
    tx.emit(Event::RunUpserted { run: Box::new(run) })?;
    tx.emit(Event::TaskUpserted { task })?;
    Ok(true)
}

/// Ophio stopped while these messages were being given to an agent: whether
/// it had them can't be known, and none is sent again.
pub(crate) fn settle_handed(
    tx: &mut store::Write<'_>,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    for message in tx.read().list::<QueuedTurn>(QUEUED)? {
        if message.handed {
            settle_chat_turn(tx, &message, DeliveryState::Unknown, false, false, now)?;
        }
    }
    Ok(())
}

/// Restart and terminal command settlement must release the queued message,
/// leaving its visible delivery failed so the person can send it again.
pub(crate) fn fail_undispatched_chat_turn(
    tx: &mut store::Write<'_>,
    command_id: CommandId,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    if let Some(message) = tx.read().get::<QueuedTurn>(QUEUED, command_id)? {
        settle_chat_turn(tx, &message, DeliveryState::Failed, false, false, now)?;
    }
    Ok(())
}

fn settle_chat_turn(
    tx: &mut store::Write<'_>,
    message: &QueuedTurn,
    state: DeliveryState,
    stopped: bool,
    revoked: bool,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    // Once it has been given to an agent, nothing can be said to have kept it
    // from being read.
    let (state, stopped, revoked) = match message.handed {
        true => (DeliveryState::Unknown, false, false),
        false => (state, stopped, revoked),
    };
    tx.delete(QUEUED, message.command_id)?;
    tx.emit(Event::TimelineAppended {
        task_id: message.task_id,
        item: TimelineItem {
            seq: 0,
            at: now,
            run_id: Some(message.run_id),
            item: TimelineBody::Delivery {
                message_seq: message.seq,
                state,
                withdrawn_by_stop: stopped,
                withdrawn_by_revocation: revoked,
            },
        },
    })?;
    Ok(())
}
