// SPDX-License-Identifier: Apache-2.0
//
// What Talk's chat header (TalkHeader.tsx) shares with the rest of the app:
// a task's one state word. The ⋯ sheet is TaskMore.tsx, and Talk's list of
// conversations Conversations.tsx.

import { checkingLabel } from "../../app/checksFeature";
import type { UiStore } from "../../app/ui";
import { Store } from "../../state/store";
import type { Tone } from "../../design/Chip";
import type { QueueView, Run, Task, TaskState } from "../../protocol/types";
import { decisionLabel, helpersLabel, helpersWorking, planProposed, reportLabel, runDoubts } from "../work/logic";
import { acceptedLabel, unstartedQueueItem } from "../work/queueStatus";

const TASK_STATE: Record<TaskState, { label: string; tone: Tone }> = {
  accepted: { label: "Waiting to start", tone: "neutral" },
  dispatching: { label: "Starting", tone: "accent" },
  working: { label: "Working", tone: "accent" },
  awaiting_decision: { label: "Needs you", tone: "warn" },
  interrupted: { label: "Stopped", tone: "neutral" },
  completed: { label: "Finished", tone: "ok" },
  failed: { label: "Failed", tone: "stop" },
  reconciliation_required: { label: "Outcome unknown", tone: "warn" },
  archived: { label: "Archived", tone: "neutral" },
};

const WATCHING: { label: string; tone: Tone } = { label: "Watching", tone: "neutral" };
const WAITING: { label: string; tone: Tone } = { label: "Waiting", tone: "neutral" };

const RUN_STATE: Record<Run["state"], { label: string; tone: Tone }> = {
  admitted: TASK_STATE.dispatching,
  dispatching: TASK_STATE.dispatching,
  working: TASK_STATE.working,
  awaiting_approval: TASK_STATE.awaiting_decision,
  awaiting_input: TASK_STATE.awaiting_decision,
  stopping: { label: "Stopping", tone: "warn" },
  interrupted: TASK_STATE.interrupted,
  completed: TASK_STATE.completed,
  failed: TASK_STATE.failed,
  reconciliation_required: TASK_STATE.reconciliation_required,
};

// Starting a task closes Review, and the control that started it goes with
// it. The new task's heading takes focus once Talk shows the task, so a
// screen reader says what started and how it stands.
const headingRequests = new WeakMap<UiStore, Store<string | null>>();
export function taskHeadingFocus(ui: UiStore): Store<string | null> {
  let request = headingRequests.get(ui);
  if (!request) { request = new Store<string | null>(null); headingRequests.set(ui, request); }
  return request;
}

/**
 * A task's one state word beside what it needs from the person. The computer
 * keeps reporting a task working while it waits on the person, such as for
 * input to be given back, so a task with a reason says Needs you instead. So
 * does a task Next up holds for the person's go-ahead: it starts on nothing else.
 */
export function taskRowBadge(task: Task, run: Run | undefined, queue: QueueView | undefined, reason: string | null): { label: string; tone: Tone } {
  const badge = taskBadge(task, run, queue);
  if (!reason) return badge;
  if (badge === TASK_STATE.working || badge === WATCHING || badge === WAITING || badge.label === helpersBadge(task, run)?.label) return TASK_STATE.awaiting_decision;
  return unstartedQueueItem(task, run ? [run] : [], queue)?.state.state === "awaiting_start" ? TASK_STATE.awaiting_decision : badge;
}

/** Its helpers still work: said by their own mark, with how many. */
export function helpersBadge(task: Task, run: Run | undefined): { label: string; tone: Tone } | null {
  const n = helpersWorking(task, run);
  return n ? { label: helpersLabel(n), tone: "accent" } : null;
}

const NEEDS_A_LOOK = { label: "Finished, needs a look", tone: "warn" } as const;
const UNKNOWN_STATE = { label: "Status unknown", tone: "neutral" } as const;
export function taskBadge(task: Task, run?: Run, queue?: QueueView): { label: string; tone: Tone } {
  if (task.state === "archived") return TASK_STATE.archived;
  const checking = checkingLabel(task);
  if (checking) return { label: checking, tone: "accent" };
  if (run?.task_id !== task.task_id) run = undefined;
  const label = decisionLabel(run);
  if (label) return { label, tone: "neutral" };
  // What the agent said its turn came to, where it has questions or work left.
  const reported = reportLabel(task, run);
  if (reported) return { label: reported, tone: "warn" };
  if (planProposed(task, run)) return { label: "Plan proposed", tone: "ok" };
  // A newer run can reach the phone before the task's current_run and state.
  if (run && run.run_id !== task.current_run) return RUN_STATE[run.state] ?? UNKNOWN_STATE;
  // Between turns, an agent waiting on something it was asked to watch is
  // watching, or waiting for another agent's answer, and the project is free.
  if (task.wake && !["accepted", "dispatching", "working", "awaiting_decision"].includes(task.state)) return task.wake.answer ? WAITING : WATCHING;
  // Its own turn ended, but the work goes on in its helpers.
  const helpers = task.state === "completed" ? helpersBadge(task, run) : null;
  if (helpers) return helpers;
  // Finished with a failed check, something still running or an unknown is not done.
  if (task.state === "completed" && run && runDoubts(run).length) return NEEDS_A_LOOK;
  return task.state === "accepted" ? { ...TASK_STATE.accepted, label: acceptedLabel(task, run ? [run] : [], queue) } : TASK_STATE[task.state] ?? UNKNOWN_STATE;
}
