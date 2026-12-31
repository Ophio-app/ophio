// SPDX-License-Identifier: Apache-2.0
//
// Carry on and Try again go to the task as they are tapped. A task the
// project's writer holds can't start yet, so its message waits in Next up
// and the task carries on once the project is free. An answer to what a turn
// asked goes the same way.

import { useState } from "react";
import { shallowEqual, useApp, useHost, useUi, type App } from "../../app/context";
import { draftKey } from "../../app/ui";
import { toast } from "../../design/Toast";
import type { Run, Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { askKey, reopenIfTakenBack } from "./answering";
import { latestRun, sideRun } from "./logic";
import { messageWaits } from "./stand";
import { settle } from "../../host/expected";
import { cutOffTask, writerHold, type WriterHold } from "../talk/intent";
import { send, type SendOutcome } from "../talk/send";

/** A question asked beside the task, such as what happened, that a restart
 * cut off. It is asked again as one, so its agent still only reads. */
const cutOffQuestion = (task: Task, run: Run | undefined): boolean => cutOffTask(task, run) && sideRun(task, run);

/** Why a message didn't go; `unsure` when it may have arrived after all. */
export interface Unsent { detail: string; unsure?: boolean }

/** What holds `task` back from carrying on now, if anything. Only work
 * waits for the project's writer; a read-only task can start beside it. */
export function carryOnHold(s: Pick<HostState, "projects" | "runs" | "tasks" | "control">, task: Task): WriterHold | null {
  return (task.mode ?? "work") === "work" && !cutOffQuestion(task, s.runs[task.current_run ?? ""]) ? writerHold(s.projects[task.project_id]?.active_writer, s, task.task_id) : null;
}

/** Sends `text` as the task's next turn, now or through Next up when
 * `held`. It goes through the task's own draft, so an answer that never
 * comes is checked there rather than sent twice. */
export function carryOn(app: App, task: Task, text: string, held: boolean, inPlace = false, question = cutOffQuestion(task, app.session.state.get().runs[task.current_run ?? ""])): Promise<SendOutcome> {
  return send(app, {
    projectId: task.project_id,
    draftTaskId: task.task_id,
    text,
    annotationId: null,
    card: true,
    inPlace,
    label: held ? "Put in Next up" : "Continue",
    expectedRevision: task.revision,
    build: () => held
      ? { command: "queue_continuation", task_id: task.task_id, text, authorization: "auto_start" }
      : { command: "resume_task", task_id: task.task_id, text,
        ...(question && { read_only: true }) },
  }, () => {});
}

/** Shows a cut-off task as carried on from the tap, as the computer records
 * it: its notice answered, and it starting, or in Next up when `held`. */
function expectCarriedOn(app: App, task: Task, run: Run, held: boolean) {
  const { state } = app.session, at = Date.now();
  const drop = state.expect((s) => {
    const now = s.tasks[task.task_id], was = s.runs[run.run_id];
    if (!now || !was || !cutOffTask(now, was)) return s;
    const attention = { ...s.attention };
    for (const item of Object.values(attention)) if (item.kind === "reconciliation_required" && item.run_id === run.run_id && item.resolved_at === null)
      attention[item.attention_id] = { ...item, resolved_at: at };
    return { ...s, attention,
      tasks: { ...s.tasks, [now.task_id]: { ...now, state: held ? "interrupted" : "dispatching" } },
      runs: { ...s.runs, [was.run_id]: { ...was, state: "interrupted", ended_at: was.ended_at ?? at, carried_on: { at, by: { kind: "device", device_id: app.profile.deviceId } } } } };
  });
  return (ok: boolean) => ok ? settle(state, drop, (s) => {
    const now = s.tasks[task.task_id];
    return !now || now.current_run !== run.run_id || (held && !cutOffTask(now, s.runs[run.run_id]));
  }) : drop();
}

/** Sending `task` its next turn from wherever it is shown; `inPlace` where
 * that also shows what came of it. */
export function useCarryOn(task: Task, inPlace = false) {
  const app = useApp();
  const [carrying, setCarrying] = useState(false);
  const hold = useHost((s) => carryOnHold(s, task), shallowEqual);
  // A message still on its way, or not known to have arrived, is settled
  // first, so a second tap never sends it twice.
  const inDoubt = useUi((s) => {
    const phase = s.drafts[draftKey(task.project_id, task.task_id)]?.attempt?.phase;
    return phase === "sending" || phase === "unknown";
  });
  /** Null once it arrived, else what went wrong. */
  const carry = async (text: string): Promise<Unsent | null> => {
    setCarrying(true);
    try {
      const { session } = app;
      const asked = latestRun(task, session.state.get().runs);
      // Read before the task is shown carried on, which hides that it was one.
      const question = cutOffQuestion(task, asked);
      const landed = asked && cutOffTask(task, asked) ? expectCarriedOn(app, task, asked, hold !== null) : null;
      const sent = await carryOn(app, task, text, hold !== null, inPlace, question);
      landed?.(sent.ok && !sent.joined);
      // Its card left at the tap, so what went wrong is said where it's seen.
      const unsent: Unsent | null = sent.ok ? null : { detail: sent.attempt.detail ?? "Try again.", unsure: sent.attempt.phase === "unknown" };
      if (landed && unsent) toast(`“${task.title}” ${unsent.unsure ? "may not have been continued" : "wasn’t continued"}. ${unsent.detail}`, { tone: "stop" });
      // What went was a message already on its way, not this one. Once that
      // one is there the work goes on, and the question leaves the screen
      // with it, so this is said where it stays in view.
      if (sent.joined) {
        if (sent.ok) toast("That wasn’t sent: another message got there first.");
        return { detail: "Another message was still on its way. Try again." };
      }
      if (unsent) return unsent;
      if (hold && asked) reopenIfTakenBack(askKey(asked), session.state, (s) => {
        const now = s.tasks[task.task_id];
        const run = now && latestRun(now, s.runs);
        return run && askKey(run) === askKey(asked) ? messageWaits(s, now) : null;
      });
      return null;
    } finally {
      setCarrying(false);
    }
  };
  return { hold, inDoubt, carrying, carry };
}
