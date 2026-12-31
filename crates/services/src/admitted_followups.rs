// SPDX-License-Identifier: Apache-2.0
use super::*;

/// The run and conversation row accepted for this command never change, even
/// if the task starts another turn before its send worker runs.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Followup {
    pub run_id: RunId,
    pub seq: u64,
    #[serde(default)]
    pub started_by: RunStarter,
    #[serde(default)]
    pub choice: Option<queue_completion::AgentChoice>,
}

impl CompanionHub {
    pub(crate) fn admit_followup(
        &self,
        tx: &mut store::Write<'_>,
        trigger: RunTrigger,
        task: &Task,
        text: &str,
        bundle: Option<&AnnotationBundle>,
    ) -> store::Result<u64> {
        let RunTrigger {
            command_id,
            started_by,
        } = trigger;
        let id = task
            .current_run
            .ok_or_else(|| error(ErrorCode::Conflict, "No active run"))?;
        if let Some(bundle) = bundle {
            crate::results::link_bundle(tx, task.task_id, Some(id), bundle)?;
        }
        let run: Run = tx.read().require("run", id)?;
        self.partial_boundary(tx, &run)?;
        let seq = tx.emit(Event::TimelineAppended {
            task_id: task.task_id,
            item: TimelineItem {
                seq: 0,
                at: self.inner.clock.now(),
                run_id: Some(id),
                item: TimelineBody::UserMessage {
                    text: text.into(),
                    bundle: bundle.cloned().map(Box::new),
                    delivery: DeliveryState::HostAccepted,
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
            "followup",
            command_id,
            &Followup {
                run_id: id,
                seq,
                started_by,
                choice: Some(queue_completion::AgentChoice::of(task)),
            },
        )?;
        let mut messages: Vec<InFlightMessage> =
            tx.read().get("message_delivery", id)?.unwrap_or_default();
        messages.push(InFlightMessage {
            message_ref: Some(MessageRef(command_id)),
            seq,
            state: DeliveryState::HostAccepted,
            undispatched: true,
        });
        tx.put("message_delivery", id, &messages)?;
        Ok(seq)
    }
}

/// Only an undispatched message is known not to have reached the adapter.
/// Removing its tracking entry makes execution, run-end and restart
/// settlement idempotent; native uncertainty must stay uncertain.
pub(crate) fn fail_undispatched_followup(
    tx: &mut store::Write<'_>,
    command_id: CommandId,
    now: protocol::time::Timestamp,
) -> store::Result<()> {
    let Some(message) = tx.read().get::<Followup>("followup", command_id)? else {
        return Ok(());
    };
    let id = message.run_id;
    let mut messages: Vec<InFlightMessage> =
        tx.read().get("message_delivery", id)?.unwrap_or_default();
    let Some(index) = messages
        .iter()
        .position(|m| m.message_ref == Some(MessageRef(command_id)) && m.undispatched)
    else {
        return Ok(());
    };
    messages.remove(index);
    tx.put("message_delivery", id, &messages)?;
    let run: Run = tx.read().require("run", id)?;
    tx.emit(Event::TimelineAppended {
        task_id: run.task_id,
        item: TimelineItem {
            seq: 0,
            at: now,
            run_id: Some(id),
            item: unsent(tx, id, message.seq)?,
        },
    })?;
    Ok(())
}

/// Whether words admitted into a running turn under `command_id` may have
/// reached its agent: `None` when nothing was admitted under it, `Some(false)`
/// only when they are known never to have been written to the agent (still
/// undispatched, or settled as failed or cancelled).
pub(crate) fn steered_followup(
    r: &store::Read<'_>,
    command_id: CommandId,
) -> store::Result<Option<bool>> {
    let Some(message) = r.get::<Followup>("followup", command_id)? else {
        return Ok(None);
    };
    let messages: Vec<InFlightMessage> = r
        .get("message_delivery", message.run_id)?
        .unwrap_or_default();
    if let Some(tracked) = messages
        .iter()
        .find(|m| m.message_ref == Some(MessageRef(command_id)))
    {
        return Ok(Some(!tracked.undispatched));
    }
    // Settled: the latest delivery note for these words says how.
    let task_id = r.require::<Run>("run", message.run_id)?.task_id;
    let mut before = None;
    loop {
        let (items, more) = r.timeline(task_id, before, 200)?;
        for item in items.iter().rev() {
            if item.seq <= message.seq {
                return Ok(Some(true));
            }
            if let TimelineBody::Delivery {
                message_seq, state, ..
            } = &item.item
                && *message_seq == message.seq
            {
                return Ok(Some(!matches!(
                    state,
                    DeliveryState::Failed | DeliveryState::Cancelled
                )));
            }
        }
        match items.first() {
            Some(oldest) if more => before = Some(oldest.seq),
            _ => return Ok(Some(true)),
        }
    }
}
