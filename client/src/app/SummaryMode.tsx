// SPDX-License-Identifier: Apache-2.0
import type { Task } from "../protocol/types";
import { useStore } from "../state/store";
import { prefs } from "./prefs";
import "./summaryMode.css";

/** A reading preference only. Neither the transcript nor what the agent sees changes. */
function preference(task: Task) {
  return task.conversation ? "chatSummary" : "taskSummary";
}

export function useSummaryMode(task: Task | null | undefined): boolean {
  return useStore(prefs, p => !!task && p[preference(task)] !== false);
}

/** Turns it over for every chat, or every task. */
export function toggleSummary(task: Task): void {
  const key = preference(task);
  prefs.set(p => ({ ...p, [key]: p[key] === false }));
}

export function SummaryToggle({ task }: { task: Task }) {
  const summary = useSummaryMode(task);
  return (
    <button type="button" className="summary-toggle" role="switch" aria-checked={summary}
      aria-label={`Summary mode for ${task.conversation ? "chats" : "tasks"}`}
      title={summary ? "Show full history" : "Show results, questions and files"}
      onClick={() => toggleSummary(task)}>
      Summary<span aria-hidden="true" />
    </button>
  );
}
