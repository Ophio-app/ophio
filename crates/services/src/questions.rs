// SPDX-License-Identifier: Apache-2.0
//! Questions, as the person has them now. An agent checks with `can_ask`
//! before it asks anything, since the person can turn questions off or on
//! while it works. One that asks while they're off gets its question
//! straight back, with word to answer it itself or hold it for the summary
//! that ends its turn, and the person isn't interrupted.

use crate::{
    CompanionHub,
    carry_on::{ApprovalHandoff, CARRY_ON_AFTER},
};
use ports::harness::HOLD_QUESTIONS;
use protocol::{
    Event, ProtocolError, RunId, TaskId,
    model::{DeliveryState, Task, TimelineBody, TimelineItem},
};

impl CompanionHub {
    /// Whether the person has questions on now.
    pub(crate) fn questions_on(&self) -> Result<bool, ProtocolError> {
        Ok(self.read(Self::agent_preferences)?.questions)
    }

    /// What an agent of `task` that asks while it may not is told.
    pub(crate) fn hold_questions(&self, task: &Task) -> &'static str {
        match crate::goal::active(task) {
            true => crate::goal::NO_QUESTIONS,
            false => HOLD_QUESTIONS,
        }
    }

    /// What `can_ask` tells `task`'s agent. A chat working toward a goal
    /// asks the person nothing.
    pub(crate) fn can_ask(&self, task: &Task) -> Result<String, ProtocolError> {
        let live: Option<Task> = self.read(|r| r.get("task", task.task_id))?;
        let task = live.as_ref().unwrap_or(task);
        if !crate::goal::questions_allowed(task, self.questions_on()?) {
            return Ok(self.hold_questions(task).into());
        }
        Ok(format!(
            "Questions are on: ask the person when you need to, in plain words, naming any choices and the one you would pick. If nobody answers in {} minutes, the question comes back to you; then finish what doesn't depend on it and end your turn.",
            CARRY_ON_AFTER.as_secs() / 60
        ))
    }

    /// Notes in the timeline that `run_id`'s question, `title`, went back to
    /// its agent unasked.
    pub(crate) fn held_question(
        &self,
        task_id: TaskId,
        run_id: RunId,
        title: &str,
        handoff: ApprovalHandoff,
    ) -> Result<(), ProtocolError> {
        let goal = self
            .read(|r| r.get::<Task>("task", task_id))?
            .is_some_and(|t| crate::goal::active(&t));
        let description = match handoff {
            ApprovalHandoff::Declined {
                guidance: Some(DeliveryState::QueuedForBoundary),
            } => {
                "Questions are off, so Ophio declined the question and queued guidance for the agent"
            }
            ApprovalHandoff::Declined { guidance: Some(_) } => {
                "Questions are off, so Ophio gave the agent its question back, to answer itself or keep for the end of its turn"
            }
            ApprovalHandoff::Declined { guidance: None } => {
                "Questions are off, so Ophio declined the question but could not confirm that any instructions reached the agent"
            }
            ApprovalHandoff::DenialUnconfirmed => {
                "Questions are off, but Ophio could not confirm that the agent received the denial"
            }
            ApprovalHandoff::Refused => return Ok(()),
        };
        let description = match goal {
            true => description.replacen(
                "Questions are off",
                "This chat works toward a goal on its own",
                1,
            ),
            false => description.to_owned(),
        };
        let now = self.inner.clock.now();
        self.write(|tx| {
            tx.emit(Event::TimelineAppended {
                task_id,
                item: TimelineItem {
                    seq: 0,
                    at: now,
                    run_id: Some(run_id),
                    item: TimelineBody::Note {
                        text: format!("{description}: “{}”", title.trim()),
                        update: None,
                    },
                },
            })?;
            Ok(())
        })
    }
}
