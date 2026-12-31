// SPDX-License-Identifier: Apache-2.0
//
// How a task started from a chat's card stands, in the words its row in
// Tasks uses, so the card and the list never disagree: waiting, running,
// needs you, pull request open, merged, failed. It changes in place, and
// nothing about it alerts.

import type { Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import type { Tone } from "../../design/Chip";
import { helpersLabel, helpersWorking, latestRun } from "../work/logic";
import { taskStand } from "../work/stand";
import { taskAttentionReason } from "../work/taskActivity";
import { taskRowBadge } from "./TaskBar";

interface CardLive {
  label: string;
  tone: Tone;
  /** What it waits on the person for, when it does. */
  why: string | null;
  /** What it is doing now, what it stopped at, or what it came to until the
   * chat's own report under the card has said that. */
  now: string | null;
  /** How many helpers its agent has working, where the label doesn't say. */
  helpers: string | null;
}

/** The runs whose results a chat has told, found once per runs record. */
const toldMemo = new WeakMap<HostState["runs"], Set<string>>();
function told(s: HostState, runId: string): boolean {
  let ids = toldMemo.get(s.runs);
  if (!ids) toldMemo.set(s.runs, ids = new Set(Object.values(s.runs).flatMap((r) => r.state === "completed" ? r.reported?.map((x) => x.run_id) ?? [] : [])));
  return ids.has(runId);
}

export function cardLive(s: HostState, task: Task): CardLive {
  const run = latestRun(task, s.runs);
  const why = taskAttentionReason(s, task);
  const badge = taskRowBadge(task, run, s.queues[task.project_id], why);
  const working = helpersWorking(task, run);
  const helpers = working && helpersLabel(working) !== badge.label ? helpersLabel(working) : null;
  const stand = why ? null : taskStand(s, task);
  const now = !stand || (stand.kind === "result" && (!run || told(s, run.run_id))) ? null : stand.kind === "now" ? `Now: ${stand.text}` : stand.text;
  // What needs the person, what is going and what went wrong come first;
  // between turns, its pull request says how far the work has come.
  if (why || badge.tone === "accent" || badge.tone === "stop" || badge.tone === "warn") return { ...badge, why, now, helpers };
  const pr = task.github?.pr;
  if (pr?.state === "merged") return { label: "Merged", tone: "ok", why: null, now: stand?.kind === "result" ? now : null, helpers };
  if (pr?.state === "open") return { label: pr.draft ? "Draft pull request" : "Pull request open", tone: "accent", why: null, now, helpers };
  return { ...badge, why: null, now, helpers };
}
