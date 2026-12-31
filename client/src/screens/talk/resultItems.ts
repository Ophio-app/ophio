// SPDX-License-Identifier: Apache-2.0
import type { Run, Shown, Task, TimelineItem } from "../../protocol/types";
import { reachesRunStart, runShown, type RunShown } from "../work/outcome";
import { fromChatId } from "./fromChat";

export type Visual = Extract<Shown, { what: "media" | "preview" }>;
export type ResultItem = Omit<RunShown, "seq"> & { shown: Visual };
export const isVisual = (shown: Shown): shown is Visual => shown.what === "media" || shown.what === "preview";
export const isResult = (item: RunShown): item is RunShown & { shown: Visual } => isVisual(item.shown);

// A page can be shared again with different questions. The copy in Chat
// carries the same timestamp as the original in Tasks.
const identity = (shown: Visual, at: number) => shown.what === "media"
  ? `media:${shown.artifact_id}` : `preview:${at}:${shown.preview_id}`;

export interface ChatResultHistory {
  chatId: string;
  projectId: string;
  visible: Set<string>;
  reported: Set<string>;
  windows: Map<string, { after: number; through: number }>;
}

/** Only loaded deliveries count: on a cold open the originals may be a page
 * back in Chat. The receipt fills in until that page actually appears. */
export function chatResults(chat: Task, items: TimelineItem[], runs: Run[]): Map<string, ChatResultHistory> {
  const visible = new Set<string>();
  for (const { item, at } of items) {
    if (item.kind === "shown" && isVisual(item.shown)) visible.add(identity(item.shown, at));
  }
  // A waiting task can be reported again after the same turn ends. Keep
  // each report's own time window rather than overwriting the first one.
  const history = new Map<string, ChatResultHistory>();
  const last = new Map<string, number>();
  const reported = new Set<string>();
  const reports = runs.filter(r => r.reported?.length).sort((a, b) => a.admitted_at - b.admitted_at);
  for (const report of reports) {
    const windows: ChatResultHistory["windows"] = new Map();
    for (const ref of report.reported!) {
      reported.add(ref.run_id);
      windows.set(ref.run_id, { after: last.get(ref.task_id) ?? 0, through: report.admitted_at });
    }
    for (const ref of report.reported!) last.set(ref.task_id, report.admitted_at);
    history.set(report.run_id, { chatId: chat.task_id, projectId: chat.project_id, visible, reported, windows });
  }
  return history;
}

/** Older computers could report the final check alone. Walk back from that
 * turn, never past another reported run (even one in this same report).
 * Invitations and checklists still belong to the exact reported turn. */
export function reportShown(items: TimelineItem[], task: Task, run: Run, chat: ChatResultHistory) {
  const window = chat.windows.get(run.run_id);
  const own = runShown(items, run.run_id, window?.through);
  const start = reachesRunStart(items, run.run_id);
  const earlier: RunShown[] = [];
  let more = !start;
  if (window && start && !own.some(isResult) && task.project_id === chat.projectId && fromChatId(task) === chat.chatId) {
    const first = items.findIndex(i => i.item.kind === "run_started" && i.item.run_id === run.run_id);
    more = true;
    for (let i = first - 1; i >= 0; i--) {
      const { item, seq, at, run_id } = items[i]!;
      if (at <= window.after || at < task.created_at || (run_id && run_id !== run.run_id && chat.reported.has(run_id))) {
        more = false;
        break;
      }
      if (!run_id || run_id === run.run_id || at > run.admitted_at || at > window.through) continue;
      if (item.kind === "shown" && isVisual(item.shown)) earlier.push({ key: `s${seq}`, seq, at, shown: item.shown });
    }
  }
  const seen = new Set<string>();
  const shown = [...earlier.reverse(), ...own].filter(r => {
    if (!isResult(r)) return true;
    const id = identity(r.shown, r.at);
    if ((window && r.at <= window.after) || chat.visible.has(id) || seen.has(id)) return false;
    seen.add(id);
    return true;
  });
  return { shown, more };
}
