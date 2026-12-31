// SPDX-License-Identifier: Apache-2.0
import type { QueueView, Run, Task } from "../../protocol/types";
import { isActiveTask } from "../../state/projection";
import { runMode } from "./logic";
import { failingChecks } from "./outcome";
import { awaitsFirstRun } from "./queueStatus";
import { asksYou } from "./stand";

/** What happened to a task since the person last looked, most pressing first.
 * Each task is in one group: how its last run in that time ended. */
const ENDINGS = ["failed", "silent", "asks", "failing", "unfinished", "stopped", "finished", "proposed"] as const;
type Ending = (typeof ENDINGS)[number];

interface ReturnBrief extends Record<Ending, string[]> {
  changedFiles: number;
  /** Finished tasks with a helper that was still going at last word. */
  helpers: string[];
  remaining: string[];
  queued: string[];
  titles: Record<string, string>;
}

const WORKING = new Set<Run["state"]>(["dispatching", "working", "awaiting_approval", "awaiting_input", "stopping"]);

/** Only what was recorded: silence is never read as a finish. */
function endingOf(task: Task | undefined, run: Run): Ending {
  if (run.state === "failed") return "failed";
  if (run.state === "interrupted") return "stopped";
  if (run.state !== "completed") return "silent";
  if (task && asksYou(task, run)) return "asks";
  if (failingChecks(run).some((c) => c.provenance !== "inferred")) return "failing";
  if (run.outcome?.report?.status === "unfinished") return "unfinished";
  return task && runMode(task, run) === "plan" ? "proposed" : "finished";
}

/** Only recorded end times enter the interval. */
export function buildBrief(projectId: string, since: number, tasks: Task[], runs: Run[], queue?: QueueView): ReturnBrief {
  const projectTasks = tasks.filter((t) => t.project_id === projectId);
  const byId = new Map(projectTasks.map((t) => [t.task_id, t]));
  const pending = new Set(queue?.items.filter((item) => item.state.state !== "started").map((item) => item.task_id));
  const latest = new Map<string, Run>();
  const ended = new Map<string, Run>();
  const paths = new Set<string>();
  const newer = (into: Map<string, Run>, run: Run) => {
    const previous = into.get(run.task_id);
    if (!previous || previous.admitted_at < run.admitted_at) into.set(run.task_id, run);
  };
  for (const run of runs) {
    if (!byId.has(run.task_id)) continue;
    newer(latest, run);
    if (run.ended_at === null || run.ended_at <= since) continue;
    newer(ended, run);
    for (const file of run.outcome?.changed_files ?? []) paths.add(file.path);
  }
  const result: ReturnBrief = {
    failed: [], silent: [], asks: [], failing: [], unfinished: [], stopped: [], finished: [], proposed: [],
    changedFiles: paths.size, helpers: [], remaining: [], queued: [], titles: {},
  };
  const add = (group: string[], id: string) => {
    group.push(id);
    result.titles[id] = byId.get(id)!.title;
  };
  for (const run of [...ended.values()].sort((a, b) => a.admitted_at - b.admitted_at || a.run_id.localeCompare(b.run_id))) {
    // Started again since: how the earlier run ended is no longer the news.
    if (latest.get(run.task_id) !== run) continue;
    const ending = endingOf(byId.get(run.task_id), run);
    // Its answer is on the way: it waits for the project, not for the person.
    add(ending === "asks" && pending.has(run.task_id) ? result.queued : result[ending], run.task_id);
    if (run.children.some((child) => child.state === "active")) add(result.helpers, run.task_id);
  }
  for (const task of projectTasks) {
    const run = latest.get(task.task_id);
    if (isActiveTask(task) && (run ? run.ended_at === null && WORKING.has(run.state) : task.state !== "accepted")) add(result.remaining, task.task_id);
    else if (!run && awaitsFirstRun(task) && pending.has(task.task_id)) add(result.queued, task.task_id);
  }
  return result;
}

/** One short sentence for each thing that happened, most pressing first. What
 * an agent couldn't confirm, and who ran which check, is in each task. */
export function digestSentences(brief: ReturnBrief): { lead: string; details: string[] } {
  // One task is named: a count of one leaves the person to go and find it.
  const say = (ids: string[], one: string, many = one) =>
    ids.length === 1 ? `“${brief.titles[ids[0]!]}” ${one}.` : ids.length ? `${ids.length} tasks ${many}.` : "";
  const [lead = "Nothing new since you last looked.", ...details] = [
    say(brief.failed, "didn’t finish"),
    say(brief.silent, "stopped without saying whether it finished", "stopped without saying whether they finished"),
    say(brief.asks, "needs your answer", "need your answers"),
    say(brief.failing, "finished with a failing check", "finished with failing checks"),
    say(brief.unfinished, "has more left to do", "have more left to do"),
    say(brief.finished, "finished"),
    say(brief.proposed, "has a plan for you to read", "have plans for you to read"),
    say(brief.stopped, "was stopped", "were stopped"),
    say(brief.helpers, "still has a helper working", "still have helpers working"),
    say(brief.remaining, "is still going", "are still going"),
    say(brief.queued, "is waiting in Next up", "are waiting in Next up"),
    brief.changedFiles ? `${brief.changedFiles} ${brief.changedFiles === 1 ? "file" : "files"} changed.` : "",
  ].filter(Boolean);
  return { lead, details };
}
