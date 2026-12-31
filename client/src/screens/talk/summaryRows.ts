// SPDX-License-Identifier: Apache-2.0
import type { Run, Task } from "../../protocol/types";
import { isActiveTask } from "../../state/projection";
import { isVisual, type ResultItem } from "./resultItems";
import type { Row } from "./timeline";

/** Still at work, so its last words so far are not its reply. */
export const unfinishedRun = (run: Run): boolean => ["admitted", "dispatching", "working", "stopping", "awaiting_approval"].includes(run.state);

/** Whether a turn's end says more than that it finished: that it was cut off,
 * or what came of the work it started or suggests. */
export const endNeeded = (row: Extract<Row, { kind: "run_ended" }>, run: Run | undefined): boolean =>
  !!row.cutOff || row.withdrawn > 0 || row.state !== "completed" || !row.resumed && (!!run?.reported?.length || !!run?.outcome?.report?.new_work.length);

/** What the agent has said so far, row by row, with which reply it belongs
 * to and whether its run has ended since. One run gives several replies when
 * it takes a message after its first, so a message sent to a run that had
 * ended starts another reply. */
export function saidInReplies(all: Row[]): { row: Extract<Row, { kind: "agent" }>; reply: string; ended: boolean }[] {
  const lastEnd = new Map(all.flatMap((r, i) => r.kind === "run_ended" ? [[r.runId, i] as const] : []));
  const answered = new Map<string, number>();
  const over = new Set<string>();
  let exchange = 0;
  return all.flatMap((row, i) => {
    if (row.kind === "run_ended") over.add(row.runId);
    if (row.kind === "user") {
      exchange++;
      for (const run of over) answered.set(run, (answered.get(run) ?? 0) + 1);
      over.clear();
    }
    if (row.kind !== "agent" || !row.text.trim()) return [];
    const { runId } = row;
    return [{ row, reply: runId ? `${runId}:${answered.get(runId) ?? 0}` : `exchange:${exchange}`, ended: !!runId && (lastEnd.get(runId) ?? -1) > i }];
  });
}

/** Reduce the display only. Keep each Chat exchange, but open a Task on its
 * current result. Never label intermediate narration a result while working.
 * Pending decisions come directly from the live store, not paged history. */
export function summaryRows(all: Row[], task: Task, runs: Run[], latest: Run | undefined, focused = false): Row[] {
  const chat = !!task.conversation;
  const lastReply = all.findLast(r => r.kind === "agent");
  const current = latest?.run_id ?? task.current_run ?? (lastReply?.kind === "agent" ? lastReply.runId : undefined);
  // While a decision leads, keep its context beside it instead of starting
  // again with the oldest question in a long Chat.
  const conversation = chat && !focused;
  const byId = new Map(runs.map(r => [r.run_id, r]));
  const replies = new Map<string, Row>();
  for (const { row, reply, ended } of saidInReplies(all)) {
    if (!conversation && row.runId && row.runId !== current) continue;
    const run = row.runId ? byId.get(row.runId) : undefined;
    if (run && !ended && unfinishedRun(run)) continue;
    if (!run && (!row.runId || row.runId === current && !ended) && isActiveTask(task) && task.state !== "awaiting_decision") continue;
    replies.set(conversation ? reply : "current", row);
  }
  const keep = new Set(replies.values());
  const start = all.findLastIndex(r => r.kind === "run_started" && r.runId === current);
  const visuals = new Map<string, ResultItem>();
  const list = all.filter((row, index) => {
    switch (row.kind) {
      case "agent": return keep.has(row);
      case "user": return conversation || !!row.bundle?.files?.length || row.delivery !== "native_delivered";
      case "receipt": return row.outcome !== "confirmed";
      case "decision": case "helpers_checked": return row.runId === current;
      case "note": return !!row.update;
      case "run_ended":
        return !!row.cutOff || row.withdrawn > 0 || (chat && (conversation || row.runId === current) && endNeeded(row, byId.get(row.runId)));
      case "results": return !chat || conversation || index >= start;
      case "shown": {
        const { shown, key, at } = row;
        if (chat) return conversation || index >= start;
        if (!isVisual(shown)) return index >= start;
        // Each share of a preview can have a different set of questions.
        // Surface this turn's questions, keep earlier pages in the picker.
        if (shown.what === "preview" && shown.questions?.length && index >= start) return true;
        const id = shown.what === "media" ? `m:${shown.artifact_id}` : `p:${at}:${shown.preview_id}`;
        visuals.delete(id);
        visuals.set(id, { shown, key, at });
        return false;
      }
      default: return false;
    }
  });
  if (!chat) {
    // Show the answer before older files, even if it arrived after them.
    const answer = list.findLastIndex(r => r.kind === "agent");
    if (answer > 0) list.unshift(...list.splice(answer, 1));
    const items = [...visuals.values()].reverse();
    if (items.length) list.push({ kind: "results", key: `media:${task.task_id}:${current}`, at: items[0]!.at, fromTask: task.task_id, items });
  } else {
    // Chat opens on the reply. Don't leave its files above that opening line.
    const answer = list.findLastIndex(r => r.kind === "agent" && r.runId === current);
    const question = list.findLastIndex(r => r.kind === "user");
    const file = list.findIndex((r, i) => i > question && (r.kind === "shown" || r.kind === "results") && all.indexOf(r) >= start);
    if (file >= 0 && answer > file) list.splice(file, 0, ...list.splice(answer, 1));
  }
  return list;
}
