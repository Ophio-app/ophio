// SPDX-License-Identifier: Apache-2.0
//
// Where a chat or task stands, in one line: what it asks, what it is doing,
// what it waits for, what it left, why it failed, or what it came to. Every
// list says it the same way, so what matters is known before opening it.

import type { ProgressStep, Run, Task } from "../../protocol/types";
import { isTaskRunning, type HostState } from "../../state/projection";
import { fromTurn } from "../talk/fromChat";
import { isSettled, startingStore, suggestionKey } from "../talk/pathState";
import { latestRun } from "./logic";
import { failureSaid, wakeSaid } from "./outcome";
import { ACTION, askedQuestions, sentences, type AskedQuestion } from "./questions";
import { setAsideStore } from "./setAside";
import { taskActivity, taskAttentionReason } from "./taskActivity";

export type StandKind = "blocked" | "asks" | "now" | "waits" | "left" | "failed" | "result";

export interface Stand {
  kind: StandKind;
  text: string;
  /** Further questions, or things left, beyond the one in `text`. */
  more: number;
}

const LINE_MAX = 180;

/** `text` cut at a word, for a line that has to stay a line. */
export function clipped(text: string, max = LINE_MAX): string {
  const flat = text.replace(/\s+/gu, " ").trim();
  return flat.length <= max ? flat : `${flat.slice(0, max).replace(/\s+\S*$/u, "").replace(/[\s,;:.–—-]+$/u, "")}…`;
}

/** Markdown's marks taken out of one line. */
const unmarked = (line: string): string => line
  .replace(/!\[[^\]]*\]\([^)]*\)/gu, "")
  .replace(/\[([^\]]+)\]\([^)]*\)/gu, "$1")
  .replace(/(\*\*|__|~~|`)/gu, "")
  .replace(/(^|[\s(])[*_](\S(?:.*?\S)?)[*_](?=$|[\s).,;:!?])/gu, "$1$2")
  .replace(/^\s*(?:[-*+]|\d+[.)])\s+/u, "")
  .trim();

/** An agent's passing remark as plain words, for a place too small for
 * Markdown. Code and quotes are left out. */
export function plainWords(text: string): string {
  let fence = false;
  return text.split("\n").flatMap((raw) => {
    if (/^\s*(?:```|~~~)/u.test(raw)) { fence = !fence; return []; }
    if (fence || /^\s*(?:>|\||<|[-*_]{3,}\s*$)/u.test(raw)) return [];
    return unmarked(raw.replace(/^\s*#{1,6}\s+/u, "")) || [];
  }).join("\n");
}

/** The opening words of a reply: its first sentence of prose, or its first
 * two where the first says next to nothing ("Done."). */
export function opening(text: string): string | null {
  let fence = false;
  const prose: string[] = [];
  let heading = "";
  for (const raw of text.split("\n")) {
    if (/^\s*(?:```|~~~)/u.test(raw)) { fence = !fence; continue; }
    if (fence || /^\s*(?:>|\||<|[-*_]{3,}\s*$)/u.test(raw)) continue;
    const line = unmarked(raw.replace(/^\s*#{1,6}\s+/u, ""));
    if (/^\s*#{1,6}\s/u.test(raw)) { heading ||= line; if (prose.length) break; continue; }
    if (!line) { if (prose.length) break; continue; }
    // A list's items are lines of their own, not one running sentence.
    if (prose.length && /^\s*(?:[-*+]|\d+[.)])\s/u.test(raw)) break;
    prose.push(line);
  }
  const [first, second] = sentences(prose.join(" "));
  const said = first && second && first.split(" ").length < 4 ? `${first} ${second}` : first;
  return clipped((said ?? "").replace(/:$/u, "")) || heading || null;
}

const lines = new WeakMap<object, string | null>();
/** What a run came to, in the agent's own first words. */
export function resultLine(run: Run | undefined): string | null {
  const outcome = run?.outcome;
  if (!outcome?.summary) return null;
  let line = lines.get(outcome);
  if (line === undefined) lines.set(outcome, line = opening(outcome.summary));
  return line;
}

const COMMON = new Set("about also and any are been before can did does for from has have into its just more now off once one only our out over shall should than that the their them then there these they this those too two use want was were what when where which while will with would yes you your".split(" "));
const words = (text: string): Set<string> =>
  new Set((text.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []).filter((w) => w.length > 2 && !COMMON.has(w)));

const TURNS = new Set("not never no without instead before after until unless".split(" "));
/** The words an answer turns on: what would be done, whether or when, and
 * any number. Two questions that differ in one ask different things, however
 * alike the rest is. */
const decides = (text: string): string => {
  const flat = text.toLowerCase().replace(/n[’']t\b/gu, " not");
  const verbs = (flat.match(/\p{L}+/gu) ?? []).filter((w) => TURNS.has(w) || ACTION.test(w));
  const numbers = flat.match(/\p{L}*\p{N}[\p{L}\p{N}]*(?:[.:,-]\p{N}[\p{L}\p{N}]*)*/gu) ?? [];
  return [...new Set([...verbs, ...numbers])].sort().join(" ");
};
/** Names in a question: words with a capital that don't open a sentence. */
const names = (text: string): string[] =>
  (text.match(/(?<=[\p{Ll}\p{N}”"’')][,;:]? [“"‘'(]?)\p{Lu}[\p{L}\p{N}]+/gu) ?? []).map((w) => w.toLowerCase());

const stem = (w: string) => w.replace(/(?<=\p{L}{3})s$/u, "");
/** Whether two agents ask the person the same thing, one of them in more
 * words, as a chat does when it passes on a question from a task it started.
 * Where each has a word of its own ("to staging", "to production") they may
 * differ in what an answer turns on. Asking twice costs a glance; hiding a
 * question that differs costs its answer. */
export function sameQuestion(a: AskedQuestion, b: AskedQuestion): boolean {
  if (a.text === b.text) return true;
  const one = words(a.ask), two = words(b.ask);
  const [small, large, short, long] = one.size <= two.size ? [one, two, a.ask, b.ask] : [two, one, b.ask, a.ask];
  if (small.size < 3 || decides(a.ask) !== decides(b.ask)) return false;
  const all = new Set(long.toLowerCase().match(/[\p{L}\p{N}]+/gu));
  if (names(short).some((n) => !all.has(n))) return false;
  const has = new Set([...large].map(stem));
  return [...small].every((w) => has.has(stem(w)));
}

/** The places in a chat turn's suggested work that no task was made from yet. */
export function notStarted(s: Pick<HostState, "tasks">, chat: Task, run: Run): number[] {
  const work = run.outcome?.report?.new_work ?? [];
  if (!work.length || !chat.conversation) return [];
  const taken = new Set(fromTurn(s.tasks, run.run_id).flatMap((t) => (t.origin?.chat === chat.task_id ? [t.origin.index] : [])));
  return work.flatMap((_, i) => (taken.has(i) ? [] : [i]));
}

/** A chat turn's suggestions that still wait for the person: not started from
 * any device, nor on their way from this one. Skipped ones are still open. */
export function openWork(s: Pick<HostState, "tasks">, chat: Task, run: Run): number[] {
  const starting = startingStore.get(), aside = setAsideStore().get();
  return notStarted(s, chat, run).filter((i) => {
    const key = suggestionKey(run.run_id, i);
    return !(key in starting) && !isSettled(aside, key);
  });
}

/** The same without the ones skipped on this device: what its chat shows. */
const shownWork = (s: Pick<HostState, "tasks">, chat: Task, run: Run): number[] =>
  openWork(s, chat, run).filter((i) => !(suggestionKey(run.run_id, i) in setAsideStore().get()));

/** "Suggests 4 tasks: “Copy the old settings” and 3 more". */
export function suggests(run: Run, left: number[]): string {
  const work = left.map((i) => run.outcome!.report!.new_work[i]!);
  const noun = work.every((w) => w.schedule) ? "schedule" : "task";
  const title = `“${clipped(work[0]!.title, 100)}”`;
  return work.length === 1 ? `Suggests a ${noun}: ${title}` : `Suggests ${work.length} ${noun}s: ${title} and ${work.length - 1} more`;
}

/** What a turn that needs the person without asking anything says is left. */
export const saysLeft = (run: Run): string[] => (run.outcome?.report?.remaining ?? []).map((r) => r.trim()).filter(Boolean);

type Known = Pick<HostState, "tasks" | "runs">;

/** The questions in a run's report that are its own to answer. One a chat
 * passes on from a task it reports is answered at that task, where the
 * answer is acted on, and asked once. */
export function ownQuestions(s: Known, run: Run | undefined): AskedQuestion[] {
  const all = askedQuestions(run?.outcome?.report);
  if (!all.length || !run?.reported?.length) return all;
  const theirs = run.reported.flatMap((r) => askedQuestions(s.runs[r.run_id]?.outcome?.report));
  return theirs.length ? all.filter((q) => !theirs.some((t) => sameQuestion(q, t))) : all;
}

/** Whether a task's last turn ended by asking the person, and nothing has
 * happened since that could answer it. */
export function asksYou(task: Task, run: Run | undefined): boolean {
  return !!run && run.state === "completed" && !run.human_resolution && run.outcome?.report?.status === "needs_you"
    && task.state === "completed" && (!task.current_run || task.current_run === run.run_id);
}

type NextUpKnown = Pick<HostState, "queues" | "waitsInNextUp" | "unreadAnswers">;
/** Whether a message to `task` waits in Next up for the project to be free.
 * Before Next up is read, as it was when this phone last knew. */
export function messageWaits(s: NextUpKnown, task: Task): boolean {
  const queue = s.queues[task.project_id];
  return queue ? queue.items.some((i) => i.task_id === task.task_id && i.state.state !== "started")
    : s.waitsInNextUp?.[task.project_id]?.includes(task.task_id) ?? false;
}
/** Whether it may be answered already, for what would ask the person: one
 * waits, or Next up is being read to find out. */
export const mayBeAnswered = (s: NextUpKnown, task: Task): boolean =>
  messageWaits(s, task) || (!!s.unreadAnswers?.[task.task_id] && !s.queues[task.project_id]);

const NONE: AskedQuestion[] = [];
/** What `task` asks the person now and hasn't been answered: none while a
 * message already waits for it. */
export function openQuestions(s: HostState, task: Task): AskedQuestion[] {
  const run = latestRun(task, s.runs);
  return asksYou(task, run) && !mayBeAnswered(s, task) ? ownQuestions(s, run) : NONE;
}

/** The tasks a report turn's questions came from that haven't gone on since. */
const stillAsking = (s: Known, run: Run): Task[] => (run.reported ?? []).flatMap((r) => {
  const task = s.tasks[r.task_id];
  return task && task.current_run === r.run_id && asksYou(task, s.runs[r.run_id]) ? [task] : [];
});

/** The step a turn is on: the one it works on, or else the first it hasn't
 * begun. */
export function currentStep(steps: readonly ProgressStep[]): { step: ProgressStep; at: number; next: ProgressStep | null } | null {
  let at = steps.findIndex((s) => s.state === "working");
  if (at < 0) at = steps.findIndex((s) => s.state === "pending");
  return at < 0 ? null : { step: steps[at]!, at: at + 1, next: steps.slice(at + 1).find((s) => s.state === "pending") ?? null };
}

/** What the agent said it is doing now, from the turn that is running. */
export function doingNow(s: HostState, task: Task): string | null {
  if (!isTaskRunning(s, task)) return null;
  const p = task.progress?.run_id === task.current_run ? task.progress : undefined;
  const said = p?.saying ? opening(p.saying) : null;
  if (said) return said;
  const step = p ? currentStep(p.steps) : null;
  if (step) return clipped(step.step.text);
  return p?.doing ? clipped(p.doing) : taskActivity(s, task)?.text ?? null;
}

interface Kept { aside: unknown; starting: unknown; stands: Map<string, Stand | null> }
const kept = new WeakMap<HostState, Kept>();

/** Where `task` stands. Null when there is nothing to say that its state
 * word doesn't already say. */
export function taskStand(s: HostState, task: Task): Stand | null {
  // What this phone skipped or is starting changes the count of suggestions.
  const aside = setAsideStore().get(), starting = startingStore.get();
  let known = kept.get(s);
  if (known?.aside !== aside || known.starting !== starting) kept.set(s, known = { aside, starting, stands: new Map() });
  const had = known.stands.get(task.task_id);
  if (had !== undefined) return had;
  const stand = read(s, task);
  known.stands.set(task.task_id, stand);
  return stand;
}

function read(s: HostState, task: Task): Stand | null {
  const run = latestRun(task, s.runs);
  const say = (kind: StandKind, text: string | null | undefined, more = 0): Stand | null => text ? { kind, text: clipped(text), more } : null;
  if (asksYou(task, run) && run) {
    if (messageWaits(s, task)) return say("waits", "Your message waits in Next up");
    if (mayBeAnswered(s, task)) return null;
    const own = ownQuestions(s, run), all = askedQuestions(run.outcome?.report);
    if (own[0]) return say("asks", own[0].ask, own.length - 1);
    if (all[0]) {
      // Asked by a task it reports: open until that task is answered.
      const asking = stillAsking(s, run);
      if (asking.some((t) => !mayBeAnswered(s, t))) return say("asks", all[0].ask, all.length - 1);
      if (asking.length) return asking.every((t) => !messageWaits(s, t)) ? null : say("waits", "Your answer waits in Next up");
      const going = run.reported?.map((r) => s.tasks[r.task_id]).find((t) => t && isTaskRunning(s, t));
      return say(going ? "waits" : "result", going ? `Waiting for “${going.title}”` : resultLine(run));
    }
    // Suggested work is what it needs the person for, until each is started
    // or skipped.
    if (task.conversation && run.outcome?.report?.new_work.length) {
      const left = shownWork(s, task, run);
      return left.length ? say("asks", suggests(run, left)) : say("result", resultLine(run));
    }
    return say("asks", saysLeft(run)[0] ?? resultLine(run) ?? "It needs your answer or action to go on.");
  }
  const blocked = taskAttentionReason(s, task);
  if (blocked) return say("blocked", blocked);
  if (task.state === "accepted" || task.state === "reconciliation_required") return null;
  // A turn that has said its last word has a result, whatever it left to end.
  if (!run || (isTaskRunning(s, task) && !run.outcome)) return say("now", doingNow(s, task));
  if (task.wake) return say("waits", wakeSaid(task.wake) ?? "It will check back on its own.");
  const left = run.outcome?.report?.remaining ?? [];
  if (run.human_resolution) return say("result", resultLine(run));
  switch (run.state) {
    case "failed": return say("failed", failureSaid(run) ?? resultLine(run) ?? "It ended before it was done.");
    case "interrupted": return left[0] ? say("left", `Left to do: ${left[0]}`, left.length - 1) : say("result", resultLine(run));
    case "completed": return run.outcome?.report?.status === "unfinished" && left[0]
      ? say("left", `Left to do: ${left[0]}`, left.length - 1) : say("result", resultLine(run));
    default: return null;
  }
}
