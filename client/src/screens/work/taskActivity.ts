// SPDX-License-Identifier: Apache-2.0
import type { Approval, AttentionItem, Run, TargetControlView, Task } from "../../protocol/types";
import { helpersFinishing, isTaskRunning, leftRunning, stillFinishing, openAttention, pendingApprovals, type HostState } from "../../state/projection";
import { handBackReason, handBackTarget } from "../../state/handBack";
import { controlStatus } from "../control/controlStatus";
import { carriesFromCut } from "../talk/intent";
import { checkingLabel } from "../../app/checksFeature";

export function runEnded(run: Run | undefined): boolean {
  return !!run && (run.ended_at !== null || ["completed", "failed", "interrupted", "reconciliation_required"].includes(run.state));
}
/** Transient status belongs only to the task's current, still-running run. */
export function taskActivity(state: HostState, task: Task | undefined) {
  if (!task || !isTaskRunning(state, task)) return undefined;
  const activity = state.activity[task.task_id];
  return activity?.runId === task.current_run ? activity : undefined;
}
export function taskStatus(task: Task, run: Run | undefined, view?: TargetControlView): string | null {
  const checking = checkingLabel(task);
  if (checking) return checking;
  if (run && helpersFinishing(run)) {
    const { left, commands } = leftRunning(run);
    return !left || commands < left ? "Helpers are still finishing"
      : left === 1 ? "A background command is still running" : "Background commands are still running";
  }
  if (run && stillFinishing(run)) return "Waiting for what it started to end";
  if (runEnded(run) || !["accepted", "dispatching", "working", "awaiting_decision"].includes(task.state)) return null;
  return controlStatus(task, run, view);
}

/** All rows on a screen read the same snapshot. Count and find the highest
 * priority item once, not by filtering the whole list twice for each row. */
const byTask = new WeakMap<HostState, Map<string, { first: AttentionItem; count: number }>>();
export function taskAttention(state: HostState, taskId: string) {
  let index = byTask.get(state);
  if (!index) {
    index = new Map();
    for (const item of openAttention(state)) {
      if (!item.task_id) continue;
      const entry = index.get(item.task_id);
      if (entry) entry.count++;
      else index.set(item.task_id, { first: item, count: 1 });
    }
    byTask.set(state, index);
  }
  return index.get(taskId);
}

/** A current blocker explains the next action; live activity cannot explain it. */
export function taskAttentionReason(state: HostState, task: Task): string | null {
  return attentionReason(state, task, () => pendingApprovals(state, task.task_id)[0], () => taskAttention(state, task.task_id)?.first);
}

/** Pending approvals and open items are indexed once for the list. */
export function taskAttentionReasons(state: HostState, tasks: Task[]): Record<string, string | null> {
  return Object.fromEntries(tasks.map(t => [t.task_id, taskAttentionReason(state, t)]));
}

function attentionReason(state: HostState, task: Task, pendingApproval: () => Approval | undefined, openItem: () => AttentionItem | undefined): string | null {
  const target = handBackTarget(state, task);
  if (target) return handBackReason(target);
  const approval = pendingApproval();
  if (approval) return `${approval.kind === "question" ? "Question waiting" : "Approval needed"} · ${approval.title}`;
  const item = openItem();
  if (item && item.kind === "reconciliation_required" && carriesFromCut(state, task))
    return task.conversation ? "Cut off · Reply to carry on" : "Cut off · Tap Continue to carry on";
  if (item) return item.body || (item.kind === "reconciliation_required" ? "Outcome unknown · Review what happened" : "Waiting for your reply");
  return task.state === "awaiting_decision" ? task.status_line || "Waiting for your reply" : null;
}

/** A row's line without what its state word already says: no "Next up" under
 * In Next up, and "Review what happened" rather than the whole "Outcome
 * unknown · Review what happened" under Outcome unknown. */
export function besideBadge(line: string | null | undefined, badge: string): string | null {
  const text = line?.trim();
  if (!text) return null;
  const word = badge.trim().toLowerCase();
  if (text.toLowerCase().startsWith(`${word} · `)) return text.slice(word.length + 3);
  const bare = (s: string) => s.toLowerCase().replace(/^in /, "").replace(/[.…]+$/, "");
  return bare(text) === bare(badge) || (bare(text).length > 3 && word.includes(bare(text))) ? null : text;
}

/** Tasks that wait for the person ahead of the rest, each group in its own order. */
export function needsYouFirst(tasks: Task[], reasons: Record<string, string | null>): Task[] {
  return [...tasks.filter(t => reasons[t.task_id]), ...tasks.filter(t => !reasons[t.task_id])];
}
