// SPDX-License-Identifier: Apache-2.0
//
// What a run came to, for the top of its receipt: what it needs from the
// person, what it left undone, the separate work it found, or that it is
// done. The agent's own report says which where it gave one (see
// `ophio-outcome` in the agents' instructions); otherwise the run's state
// does. The agent's word decides what is offered next, never what is
// verified: a turn it called done that left a failed check, a helper
// running or an unknown is finished, and needs a look, not done.

import { readOnlyLink } from "../../app/github";
import type { NewWork, Run, Shown, Task, TaskWake, TimelineItem } from "../../protocol/types";
import { checkSaid } from "./checkNames";
import { openUnknowns } from "./logic";
import { cutOffTask } from "../talk/intent";
import { askedQuestions, askTitle } from "./questions";
import { excerpt } from "./stopProgress";

type OutcomeKind = "waiting" | "needs_you" | "watching" | "unfinished" | "cut_off" | "stopped" | "failed" | "done";

export interface Outcome {
  kind: OutcomeKind;
  title: string;
  /** A line under the title; null when the title and items say it all. */
  detail: string | null;
  /** The agent's questions, what it left undone, or its doubts when it is
   * finished with more than one. */
  items: string[];
  /** Separate work it proposes, each to start as a task of its own. */
  newWork: NewWork[];
  /** The agent said so, rather than Ophio reading it from the run. */
  reported: boolean;
  /** What it left in doubt, where it is otherwise done, each named in a
   * sentence: a done outcome with any is titled "Finished, needs a look". */
  doubts: string[];
}

/**
 * What the person reads about a task's wait, or null when there's nothing
 * fit to show. The agent's own reminder (`reason` on a wake it asked for)
 * is never shown: only its plain sentence for the person. A wait for an
 * answer is Ophio's own wording ("Codex’s answer to “…”"), so older
 * computers that send no sentence still show that.
 */
export function wakeSaid(wake: TaskWake): string | null {
  const plain = wake.person_reason?.trim();
  if (plain) return plain;
  return wake.answer ? wake.reason : null;
}

const sentence = (text: string): string => `${text.charAt(0).toUpperCase()}${text.slice(1)}${/[.?!…]$/u.test(text) ? "" : "."}`;

/** Why a run failed, in plain words, with what stayed unsettled when it did.
 * Null where the computer recorded neither, as older ones don't. */
export function failureSaid(run: Run): string | null {
  const why = run.failure?.trim();
  const all = [...new Set([...(why ? [why] : []), ...openUnknowns(run).map((u) => u.trim())])];
  return all.length ? all.map(sentence).join(" ") : null;
}

/** Each failed check no later run of the same check replaced; a denied one
 * never ran, so it replaces nothing. */
export function failingChecks(run: Run): NonNullable<Run["outcome"]>["checks"] {
  const checks = run.outcome?.checks ?? [];
  const key = (c: (typeof checks)[number]) => c.command ?? c.name;
  return checks.filter((c, i) => c.status === "failed"
    && !(run.outcome?.verification && checks.slice(i + 1).some((later) => later.status !== "not_run" && key(later) === key(c))));
}

/** What a finished run leaves to look at, each thing named: "2 checks failed"
 * or "something isn't confirmed" sends the person off to find out which.
 * There is a line here for each that `runDoubts` counts. */
function doubtsSaid(run: Run): string[] {
  const verified = run.outcome?.verification;
  const failing = failingChecks(run);
  const failed = verified ? verified.failed + (verified.failed_not_rerun ?? 0) : failing.length;
  const said = [...new Set(failing.map(checkSaid))];
  const which = said.length <= 2 && said.length === failing.length && failed === failing.length && !said.includes(null) ? said.join(" and ") : null;
  const plural = failed > 1 || which === "the tests";
  const again = verified && verified.failed_not_rerun === failed ? ` and ${plural ? "weren’t" : "wasn’t"} run again` : "";
  const named = (items: string[], one: (name: string) => string, many: string) =>
    items.length === 1 ? one(excerpt(items[0]!, 60)) : items.length ? `${items.length} ${many}` : "";
  const active = run.children.filter((c) => c.state === "active");
  const labels = (of: typeof active) => of.map((c) => c.label || "a helper");
  const rest = run.outcome?.still_active ?? [];
  const unknown = openUnknowns(run);
  return [
    failed ? `${which ?? (failed === 1 ? "A check" : `${failed} checks`)} failed${again}` : "",
    named(labels(active.filter((c) => c.lifetime !== "separate_process")), (name) => `Its helper “${name}” is still working`, "helpers are still working"),
    named(labels(active.filter((c) => c.lifetime === "separate_process")), (name) => `“${name}” is still running in the background`, "commands are still running in the background"),
    ...rest.slice(0, 1).map((what) => `Still running: ${excerpt(what)}${rest.length > 1 ? ` (and ${rest.length - 1} more)` : ""}`),
    named(labels(run.children.filter((c) => c.state === "unknown")), (name) => `Its helper “${name}” didn’t say how it ended`, "helpers didn’t say how they ended"),
    ...unknown.slice(0, 1).map((what) => `Not confirmed: ${excerpt(what)}${unknown.length > 1 ? ` (and ${unknown.length - 1} more)` : ""}`),
  ].filter(Boolean).map(sentence);
}

export function runOutcome(task: Task, run: Run | undefined): Outcome | null {
  if (!run) return null;
  // The agent can be finished while the computer still checks its work.
  // Keep earlier runs' history, but do not offer Archive for this turn yet.
  if (task.state === "working" && task.checking && run.run_id === task.current_run) return null;
  const report = run.outcome?.report;
  // A review files what it finds as issues itself; those are its new work.
  const newWork = readOnlyLink(task.github?.link) ? [] : (report?.new_work ?? []);
  const said = { newWork, reported: !!report, doubts: [] as string[] };
  const left = report?.remaining ?? [];
  // Nothing of it is left running, so it only waits for the person's word.
  if (cutOffTask(task, run))
    return { ...said, kind: "cut_off", title: "A restart cut this off", detail: "Its work so far is saved. Continue, and the same agent checks what’s done, then carries on.", items: [] };
  // Its next turn is starting: what this one came to is behind it.
  if (task.state === "dispatching" && run.run_id === task.current_run) return null;
  switch (run.state) {
    case "awaiting_approval":
      return { ...said, kind: "waiting", title: "Waiting for you", detail: "It’s asking for your approval in the conversation.", items: [] };
    case "awaiting_input":
      return { ...said, kind: "waiting", title: "Waiting for you", detail: "It asked you something in the conversation.", items: [] };
    case "admitted": case "dispatching": case "working": case "stopping": case "reconciliation_required":
      return null;
  }
  if (run.human_resolution?.resolution === "mark_failed")
    return { ...said, kind: "failed", title: "Didn’t finish", detail: "You marked it failed. Say what to fix, or have it try again.", items: left };
  if (run.state === "failed")
    return { ...said, kind: "failed", title: "Didn’t finish", detail: failureSaid(run) ?? "It ended before it was done, and the computer didn’t record why.", items: left };
  if (run.state === "interrupted")
    return { ...said, kind: "stopped", title: "Stopped before it finished", detail: left.length ? "Left to do:" : "Carry on to pick up where it stopped.", items: left };
  if (report?.status === "needs_you")
    return { ...said, kind: "needs_you", title: askTitle(askedQuestions(report)), detail: report.questions.length ? null : left.join("\n") || "It needs your answer or action to go on.", items: report.questions };
  // It asked Ophio to wake it to go on, or asked another agent and waits
  // for the answer, so nothing is the person's to do; that is what is left.
  if (task.wake && run.run_id === task.current_run)
    return { ...said, kind: "watching", title: task.wake.answer ? "Waiting for an answer" : "Watching", detail: wakeSaid(task.wake) ?? "It's waiting to check back on its work.", items: [] };
  if (report?.status === "unfinished")
    return { ...said, kind: "unfinished", title: "Not finished", detail: left.length ? "Left to do:" : "It stopped with work left.", items: left };
  const doubts = doubtsSaid(run);
  if (doubts.length)
    return { ...said, doubts, kind: "done", title: "Finished, needs a look", detail: doubts.length === 1 ? doubts[0]! : null, items: doubts.length > 1 ? doubts : [] };
  return { ...said, kind: "done", title: "Done", detail: null, items: [] };
}

/** What Carry on and Try again send as the task's next turn. */
export const CARRY_ON = "Carry on with what’s left.";
export const LOOK_INTO = "Look into what’s still unsettled from your last turn, and tell me plainly what you found.";
export const TRY_AGAIN = "That didn’t work. Try again, and say what you changed.";

const MODE: Record<NewWork["mode"], string> = { work: "Work", plan: "Plan", ask: "Ask" };

/** One line about a piece of new work: how it would run, and its issue. */
export function newWorkMeta(w: NewWork): string {
  return [MODE[w.mode], w.issue ? `#${w.issue}` : ""].filter(Boolean).join(" · ");
}

/** Something a run showed the person, where the conversation has it. */
export interface RunShown {
  key: string;
  /** Where on the timeline it is. */
  seq: number;
  at: number;
  shown: Shown;
}

/** What a run showed the person, oldest first: each picture, preview or ask
 * once, where it was last shown. Chat reports stop at the report time and
 * match each share of a preview separately: its questions may have changed. */
export function runShown(items: TimelineItem[], runId: string, reportAt?: number): RunShown[] {
  const latest = new Map<string, RunShown>();
  for (const it of items) {
    if (it.run_id !== runId || it.item.kind !== "shown" || (reportAt !== undefined && it.at > reportAt)) continue;
    const s = it.item.shown;
    const id = s.what === "media" ? `m${s.artifact_id}` : s.what === "preview" ? `p${reportAt === undefined ? "" : it.at}:${s.preview_id}`
      : s.what === "checklist" ? `c${s.title}` : `a${s.action}`;
    latest.delete(id);
    latest.set(id, { key: `s${it.seq}`, seq: it.seq, at: it.at, shown: s });
  }
  return [...latest.values()];
}

/** Whether `items` reach back to where the run started, so they hold all it showed. */
export function reachesRunStart(items: TimelineItem[], runId: string): boolean {
  return items.some((it) => it.item.kind === "run_started" && it.item.run_id === runId);
}
