// SPDX-License-Identifier: Apache-2.0
//
// What an open alert about a task needs from the person, in one sentence,
// and where that is settled. The list under Needs you and a chat's steps in
// Summary mode both say it from here. Approvals say it themselves.

import type { AttentionItem, Task } from "../../protocol/types";
import { handBackTarget } from "../../state/handBack";
import type { HostState } from "../../state/projection";
import { cutOffTask, writerHoldState } from "../talk/intent";
import { projectWriter, queueHold } from "./useQueue";

export interface AlertSaid {
  title: string;
  note: string;
  /** The alert's own screen, the task's outcome, or the task itself. */
  opens: "alert" | "receipt" | "task";
}

export const OPEN_TO_DECIDE = "Open the task to see what happened and decide what to do.";

/** A task at the front of Next up that asks before it starts. */
export const isGoAhead = (a: AttentionItem, task: Task | undefined): boolean => a.kind === "waiting_for_you" && task?.state === "accepted" && !a.run_id;

/** Whether an alert is a request to answer: an approval, or a question. */
export const isRequest = (a: AttentionItem): boolean => !!a.approval_id || a.kind === "approval" || a.kind === "question";

/** A task whose turn stopped with nobody knowing how it ended. */
export function unsettledSaid(s: HostState, task: Task): AlertSaid {
  const writer = projectWriter(s, task.project_id);
  const blocks = !!writer && s.runs[writer]?.task_id === task.task_id;
  return {
    title: "It stopped without saying whether it finished",
    note: `Look it over and say how it went.${blocks ? ` Nothing else can change files in ${s.projects[task.project_id]?.name ?? "this project"} until you do.` : ""}`,
    opens: "receipt",
  };
}

/** What `a`, one of `openAttention`, needs. The computer's words are used
 * where it gave any: what they say depends on what raised them. */
export function alertSaid(s: HostState, a: AttentionItem, task: Task): AlertSaid {
  if (isGoAhead(a, task)) {
    const hold = queueHold(s, task.project_id, task.task_id);
    return hold ? { title: "It can’t start yet", note: `${writerHoldState(hold)}.`, opens: "alert" }
      : { title: "It’s next in line", note: "It waits for your OK to start.", opens: "alert" };
  }
  if (a.kind === "reconciliation_required") {
    // Nothing of it is running and it holds nothing up: it only waits to go on.
    if (!a.child_id && cutOffTask(task, s.runs[task.current_run ?? ""])) return { title: "A restart cut this off", note: a.body || "Its work so far is saved.", opens: "task" };
    if (!a.child_id) return task.state === "reconciliation_required" || !a.body ? unsettledSaid(s, task)
      : { title: "It isn’t clear how this ended", note: a.body, opens: "receipt" };
    const label = s.runs[a.run_id ?? ""]?.children.find((c) => c.child_id === a.child_id)?.label;
    return { title: `It isn’t clear whether its helper${label ? ` “${label}”` : ""} finished`, note: a.body || OPEN_TO_DECIDE, opens: "receipt" };
  }
  const paused = handBackTarget(s, task);
  if (paused && a.kind === "waiting_for_you") return { title: "It’s paused until you let it go on", note: `The agent paused on ${paused.label}.`, opens: "task" };
  // The list names the task in the alert's place; its own headline is kept.
  const said = s.attention[a.attention_id]?.title.trim();
  return {
    title: said && said !== task.title.trim() ? said : a.kind === "question" ? "It has a question for you" : "It’s waiting for you",
    note: a.body || (a.kind === "question" ? "Open the task to answer it." : OPEN_TO_DECIDE),
    opens: a.kind === "conflict" ? "receipt" : "task",
  };
}
