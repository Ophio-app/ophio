// SPDX-License-Identifier: Apache-2.0
import type { Run, TimelineItem } from "../../protocol/types";
import { duration, shortAge } from "../../design/time";

export function runningDuration(admittedAt: number, now: number): string {
  const elapsed = Math.max(0, now - admittedAt);
  return `Running · ${elapsed < 60_000 ? duration(elapsed) : shortAge(elapsed)} so far`;
}

/** Only a live run needs a clock. Reconciliation can update ended_at hours later;
 * only agent evidence measures work. */
export function recordedDuration(run: Run, items: TimelineItem[]): string | null {
  if (run.ended_at === null && ["admitted", "dispatching", "working", "awaiting_approval", "awaiting_input", "stopping"].includes(run.state)) return null;
  const evidence = items.filter(i => i.run_id === run.run_id);
  const end = evidence.findLast(i => i.item.kind === "run_ended" && i.item.run_id === run.run_id);
  if (end?.item.kind === "run_ended" && ["completed", "failed", "interrupted"].includes(end.item.state))
    return duration(Math.max(0, end.at - run.admitted_at));
  const times = evidence.filter(i => ["agent_message", "activity", "approval", "run_ended"].includes(i.item.kind)).map(i => i.at);
  if (run.acknowledged_at !== null) times.push(run.acknowledged_at);
  if (!times.length) return "Duration not reported";
  return `At least ${duration(Math.max(0, Math.max(...times) - run.admitted_at))}`;
}
