// SPDX-License-Identifier: Apache-2.0
//
// What a chat needs from the person, as steps in the order to take them.
// Summary mode shows one at a time: a request that holds work up first, then
// questions, then a turn that didn't get there, then work it suggests. Each
// step is one decision, except tasks that only make sense together. A step
// stays until it is settled, skipped or overtaken: Øphio having the agent
// report back in between settles nothing.

import type { Approval, AttentionItem, Run, Task, TimelineItem } from "../../protocol/types";
import { isTaskRunning, pendingApprovals, type HostState } from "../../state/projection";
import { alertSaid, isRequest, OPEN_TO_DECIDE, unsettledSaid, type AlertSaid } from "../work/alerts";
import { answeringStore, askKey } from "../work/answering";
import { latestRun } from "../work/logic";
import { asideKeys, asking, needsYou, OLD_MS } from "../work/needsYou";
import { runOutcome, runShown, type RunShown } from "../work/outcome";
import { askedQuestions, type AskedQuestion } from "../work/questions";
import { setAsideStore } from "../work/setAside";
import { mayBeAnswered, openWork, ownQuestions, sameQuestion } from "../work/stand";
import { fromChatId } from "./fromChat";
import { carriesFromCut, cutOffTask } from "./intent";
import { openOnPage } from "./pageQuestions";
import { isSettled, keptTurns, suggestionKey, togetherStore } from "./pathState";
import { reviewStatus } from "./reviewStatus";
import { groups, type Suggestion } from "./workCards";

export type PathStep = { key: string } & (
  /** An approval or a question that holds a turn up until it is answered. */
  | { kind: "request"; approval: Approval; task: Task }
  /** What a turn ended by asking: asked one by one, sent together. */
  | { kind: "questions"; task: Task; run: Run; questions: AskedQuestion[] }
  /** Questions about a page the turn showed. */
  | { kind: "page"; task: Task; run: Run; page: RunShown; count: number }
  /** A turn that failed, stopped short, was cut off, or isn't sure of
   * something. `alerts` is what puts off one the computer raised. */
  | { kind: "ending"; task: Task; run: Run; alerts?: string[] }
  /** A task from this chat that only its own screen can settle. */
  | ({ kind: "look"; task: Task;
    /** What the computer raised about it: the first. `alerts` is what puts the step off. */
    alert?: AttentionItem; alerts?: string[] } & AlertSaid)
  | {
    kind: "suggested"; run: Run; form: "task" | "set" | "together" | "all_issues" | "schedule"; indices: number[];
    /** The steps this one stands for, where the person asked to see several together. */
    covers?: string[];
  }
);

export interface ChatPath {
  steps: PathStep[];
  /** What the person skipped in the latest turn, by the keys to bring back. */
  skipped: string[];
}

const NOTHING: ChatPath = { steps: [], skipped: [] };
const NO_ITEMS: TimelineItem[] = [];

/** How many decisions a step holds, for "2 of 5". */
export const stepSize = (step: PathStep): number =>
  step.kind === "questions" ? step.questions.length : step.kind === "suggested" && step.covers ? step.covers.length : 1;

/** The steps that are one decision each: itself, or those it stands for. */
export const stepKeys = (step: PathStep): string[] => (step.kind === "suggested" && step.covers) || [step.key];

/** What puts a step off, where it can be. A request waits until answered. */
export function skipKeys(step: PathStep): string[] | null {
  switch (step.kind) {
    case "request": return null;
    case "questions": return [askKey(step.run)];
    case "ending": return [askKey(step.run), ...(step.alerts ?? [])];
    case "look": return step.alerts ?? [step.key];
    case "suggested": return step.covers?.map((k) => k.slice(2)) ?? step.indices.map((i) => suggestionKey(step.run.run_id, i));
    default: return [step.key];
  }
}

// Read again only when the timeline changes, not on every streamed word.
const shownIn = new WeakMap<TimelineItem[], Map<string, RunShown[]>>();
function shownBy(items: TimelineItem[], runId: string): RunShown[] {
  let byRun = shownIn.get(items);
  if (!byRun) shownIn.set(items, byRun = new Map());
  let shown = byRun.get(runId);
  if (!shown) byRun.set(runId, shown = runShown(items, runId));
  return shown;
}
export const shownInTurn = (s: HostState, taskId: string, runId: string): RunShown[] =>
  shownBy(s.timelines[taskId]?.items ?? NO_ITEMS, runId);

/** Whether a turn ended in a way the person has a say in. One they stopped
 * themselves isn't news to them. */
function endedShort(task: Task, run: Run): boolean {
  const outcome = runOutcome(task, run);
  return !!outcome && (outcome.kind === "failed" || outcome.kind === "unfinished" || outcome.kind === "cut_off" || (outcome.kind === "done" && outcome.doubts.length > 0));
}

/** The turns that can still wait on the person, newest first: the latest, and
 * those before it when Øphio only had the agent report back, which answers
 * nothing. `held` goes on to the turn whose question they answered here: its
 * other steps are still ahead of them. */
function openTurns(s: HostState, chat: Task, latest: Run | undefined, kept: Run | undefined): { turns: Run[]; held: Run[] } {
  if (!latest) return { turns: [], held: [] };
  if (!latest.chat_report && (!kept || kept === latest)) return { turns: [latest], held: [latest] };
  const all = Object.values(s.runs).filter((r) => r.task_id === chat.task_id).sort((a, b) => b.admitted_at - a.admitted_at);
  const back = (from: number) => {
    const own = all.findIndex((r, i) => i >= from && !r.chat_report);
    return own < 0 ? all : all.slice(0, own + 1);
  };
  const turns = latest.chat_report ? back(0) : [latest];
  return { turns, held: kept && !turns.includes(kept) && all.includes(kept) ? back(all.indexOf(kept)) : turns };
}

/** When a turn was over, or began while it isn't. */
const endedAt = (run: Run): number => run.ended_at ?? run.admitted_at;

/** Whether a turn still finishing up has something to settle before the work
 * it suggests. Its suggestions wait for that, so nothing is put in front of a
 * step the person is already reading. */
function asksFirst(s: HostState, chatId: string, run: Run): boolean {
  const report = run.outcome?.report;
  return !!report && (report.questions.length > 0 || report.status === "unfinished" || shownInTurn(s, chatId, run.run_id).some((p) => openOnPage(chatId, p, run) > 0));
}

export function chatPath(s: HostState, chat: Task): ChatPath {
  if (!chat.conversation || chat.state === "archived" || s.grants?.tasks === false) return NOTHING;
  const aside = setAsideStore().get(), answers = answeringStore().get();
  const id = chat.task_id;
  const latest = latestRun(chat, s.runs);
  const own: PathStep[] = [], theirs: PathStep[] = [], steps: PathStep[] = [], skipped: string[] = [];
  const add = (to: PathStep[], step: PathStep, mine: boolean) => {
    const keys = skipKeys(step);
    if (!keys?.every((k) => k in aside)) to.push(step);
    else if (mine) skipped.push(...keys);
  };
  const needs = needsYou(s);
  const { turns, held } = openTurns(s, chat, latest, s.runs[keptTurns().get()[id] ?? ""]);
  // What an earlier turn left open grows old like any question.
  const recent = (run: Run) => run === latest || endedAt(run) >= Date.now() - OLD_MS;

  // 1. Requests: the chat's own turn waits on these, then its tasks'.
  if (s.grants?.approvals) {
    const request = (approval: Approval, task: Task): PathStep => ({ kind: "request", key: `r:${approval.approval_id}/${approval.requested_at}`, approval, task });
    if (chat.current_run && isTaskRunning(s, chat))
      for (const a of pendingApprovals(s, id)) if (a.run_id === chat.current_run) own.push(request(a, chat));
    const seen = new Set<string>();
    for (const item of needs.requests) {
      const task = s.tasks[item.task_id!]!;
      if (fromChatId(task) !== id || seen.has(task.task_id)) continue;
      seen.add(task.task_id);
      const waiting = pendingApprovals(s, task.task_id);
      for (const a of waiting) theirs.push(request(a, task));
    }
  }
  steps.push(...own, ...theirs);

  // 2. Its own questions, then those about a page it showed.
  const asked = needs.asks.find((a) => a.task.task_id === id) ?? needs.older.find((a) => a.task.task_id === id);
  const mine = asked ?? asking(s, chat);
  // Where it only suggested work, the work is the step: see 5.
  if (mine && !mine.suggests) {
    if (asked) steps.push({ kind: "questions", key: `q:${askKey(mine.run)}`, task: chat, run: mine.run, questions: mine.questions });
    else if (askKey(mine.run) in aside && answers[askKey(mine.run)]?.sent === undefined) skipped.push(askKey(mine.run));
  }
  // Asked before a report came in between: still open, and asked once.
  if (!mayBeAnswered(s, chat)) for (const run of turns.slice(1)) {
    if (run.state !== "completed" || run.human_resolution || run.outcome?.report?.status !== "needs_you" || answers[askKey(run)]?.sent !== undefined) continue;
    const since = turns.slice(0, turns.indexOf(run)).flatMap((r) => askedQuestions(r.outcome?.report));
    const questions = ownQuestions(s, run).filter((q) => !since.some((later) => sameQuestion(q, later)));
    if (questions.length && recent(run)) add(steps, { kind: "questions", key: `q:${askKey(run)}`, task: chat, run, questions }, true);
  }
  const running = isTaskRunning(s, chat), pages = new Set<string>();
  if (!running) for (const run of held) {
    for (const page of run.state === "completed" && recent(run) ? shownInTurn(s, id, run.run_id) : []) {
      // Shown again since, it is the later one's to ask.
      if (page.shown.what !== "preview" || pages.has(page.shown.preview_id)) continue;
      pages.add(page.shown.preview_id);
      const count = openOnPage(id, page, run);
      if (count) add(steps, { kind: "page", key: `p:${run.run_id}:${page.key}`, task: chat, run, page, count }, true);
    }
  }

  // 3. What the tasks it started ask, then what else the computer says they
  // need. One step for each task, whatever was raised about it.
  for (const a of needs.asks) if (a.task.task_id !== id && fromChatId(a.task) === id)
    steps.push(a.suggests ? { kind: "look", key: `l:${a.run.run_id}`, task: a.task, title: a.questions[0]!.ask, note: "Open the chat to choose what to start.", opens: "task", alerts: asideKeys(s, a) }
      : { kind: "questions", key: `q:${askKey(a.run)}`, task: a.task, run: a.run, questions: a.questions });
  const raised = alertsOf(s, needs.requests, chat);
  for (const [task, alerts] of raised) {
    const [alert] = alerts;
    // One a restart cut off is carried on right here.
    const run = latestRun(task, s.runs);
    if (run && cutOffTask(task, run) && alerts.every((a) => a.kind === "reconciliation_required" && !a.child_id)) {
      add(steps, { kind: "ending", key: `e:${askKey(run)}`, task, run, alerts: alerts.map(alertKey) }, true);
      continue;
    }
    add(steps, { kind: "look", key: `l:${task.task_id}`, task, alert: alert!, alerts: alerts.map(alertKey), ...alertSaid(s, alert!, task) }, true);
  }

  // 4. Turns that didn't get there: its own, then the tasks it reports. Its
  // own is the last one the person started: they answer it by writing.
  const last = turns.at(-1);
  for (const run of running || chat.state === "reconciliation_required" ? [] : last && last !== latest && !last.chat_report ? [latest!, last] : latest ? [latest] : [])
    if (!run.human_resolution && endedShort(chat, run) && !mayBeAnswered(s, chat) && (run === latest || (recent(run) && !chat.wake)))
      add(steps, { kind: "ending", key: `e:${askKey(run)}`, task: chat, run }, true);
  const seen = new Set<string>();
  for (const from of held) for (const ref of recent(from) ? from.reported ?? [] : []) {
    const task = s.tasks[ref.task_id], run = s.runs[ref.run_id];
    if (!task || !run || task.state === "archived" || task.current_run !== run.run_id || isTaskRunning(s, task) || seen.has(task.task_id)) continue;
    seen.add(task.task_id);
    // Its alert is the same trip to the same task.
    const told = steps.some((x) => x.key === `l:${task.task_id}`) || !!raised.get(task)?.some((a) => a.kind !== "reconciliation_required");
    const review = reviewStatus(task);
    if (review?.priority === 0) { if (!told) add(steps, { kind: "look", key: `l:${run.run_id}:${review.title}`, task, title: review.title, note: OPEN_TO_DECIDE, opens: "receipt" }, false); }
    else if (task.state === "reconciliation_required" && !cutOffTask(task, run)) { if (!raised.has(task)) add(steps, { kind: "look", key: `l:${run.run_id}`, task, ...unsettledSaid(s, task) }, false); }
    else if (!(cutOffTask(task, run) && raised.has(task)) && !run.human_resolution && endedShort(task, run) && !mayBeAnswered(s, task)) add(steps, { kind: "ending", key: `e:${askKey(run)}`, task, run }, false);
  }

  // 5. Work it suggests, newest turn first. Writing something else is the
  // person's answer to the rest, which stays in the conversation.
  for (const from of held) {
    if (!from.outcome?.report?.new_work.length || endedAt(from) < Date.now() - OLD_MS) continue;
    if (from === latest && running && asksFirst(s, id, from)) continue;
    const work = from.outcome.report.new_work as Suggestion[];
    const waiting = new Set(openWork(s, chat, from));
    const open = (i: number) => waiting.has(i);
    const g = groups(work);
    // A scheduled chat's follow-ups are confirmed one by one, in no order.
    const sets = from.outcome.report.scheduled ? [] : g.sets;
    const loose = from.outcome.report.scheduled ? [...g.sets.flat(), ...g.loose] : g.loose;
    const suggested: PathStep[] = [];
    const one = (form: "task" | "set" | "all_issues" | "schedule", indices: number[]) => {
      if (indices.some(open)) add(suggested, { kind: "suggested", key: `w:${from.run_id}:${indices[0]}`, run: from, form, indices }, true);
    };
    for (const set of sets) one("set", set);
    const key = (i: number) => suggestionKey(from.run_id, i), passed = (i: number) => open(i) && key(i) in aside;
    // Seen together, those skipped or already dealt with stay out, so none
    // starts with the rest. One just started keeps its place in the card.
    const shown = loose.filter((i) => !passed(i) && !isSettled(aside, key(i))), left = shown.filter(open);
    if (togetherStore.get() === from.run_id && shown.length > 1 && left.length) {
      suggested.push({ kind: "suggested", key: `w:${from.run_id}:together`, run: from, form: "together", indices: shown, covers: left.map((i) => `w:${key(i)}`) });
      skipped.push(...loose.filter(passed).map(key));
    } else for (const i of loose) one("task", [i]);
    if (!from.outcome.report.scheduled) for (const i of g.allIssues) one("all_issues", [i]);
    for (const i of g.schedules) one("schedule", [i]);
    steps.push(...suggested.sort((a, b) => (a as { indices: number[] }).indices[0]! - (b as { indices: number[] }).indices[0]!));
  }
  return steps.length || skipped.length ? { steps, skipped } : NOTHING;
}

/** What puts one alert off: a later turn it is raised for is news again. */
const alertKey = (a: AttentionItem): string => `l:${a.attention_id}/${a.run_id ?? ""}`;

/** What the computer raised about the chat's tasks beside requests, which are
 * steps of their own, the most pressing first. Of the chat's own, only a turn
 * nobody knows the end of: the rest is in the conversation already. */
function alertsOf(s: HostState, open: AttentionItem[], chat: Task): Map<Task, AttentionItem[]> {
  const out = new Map<Task, AttentionItem[]>();
  for (const a of open) {
    const task = s.tasks[a.task_id!]!;
    if (a.approval_id || a.kind === "approval") continue;
    if (task.task_id === chat.task_id) {
      if (a.kind !== "reconciliation_required" || a.child_id) continue;
      // Writing back carries on, so there is nothing to look over.
      if (carriesFromCut(s, task)) continue;
    } else if (fromChatId(task) !== chat.task_id) continue;
    out.set(task, [...(out.get(task) ?? []), a]);
  }
  const rank = (a: AttentionItem) => (isRequest(a) ? 1000 : 0) + (a.child_id ? 0 : 500) + a.priority;
  for (const all of out.values()) all.sort((a, b) => rank(b) - rank(a) || a.created_at - b.created_at);
  return out;
}

/** The first of the chat's own tasks, or the chat itself, that still needs the
 * person where no step says so: an approval this phone may not answer, say. */
export function withoutStep(s: HostState, chat: Task): Task | null {
  const { steps, skipped } = chatPath(s, chat);
  const told = new Set(steps.flatMap((x) => (x.kind === "suggested" ? [] : [x.task.task_id])));
  for (const a of needsYou(s).requests) {
    const task = s.tasks[a.task_id!]!;
    if ((task.task_id === chat.task_id || fromChatId(task) === chat.task_id) && !told.has(task.task_id) && !skipped.includes(alertKey(a))) return task;
  }
  return null;
}

const sameStep = (a: PathStep, b: PathStep): boolean => {
  if (a.key !== b.key || a.kind !== b.kind) return false;
  if (a.kind === "request" && b.kind === "request") return a.approval === b.approval && a.task === b.task;
  if (a.kind === "look" && b.kind === "look") return a.title === b.title && a.note === b.note && a.opens === b.opens && a.task === b.task && a.alert?.attention_id === b.alert?.attention_id && a.alerts?.join() === b.alerts?.join();
  if (a.kind === "suggested" && b.kind === "suggested") return a.run === b.run && a.indices.join() === b.indices.join() && stepKeys(a).join() === stepKeys(b).join();
  if (a.kind === "page" && b.kind === "page") return a.count === b.count && a.run === b.run && a.task === b.task;
  return "run" in a && "run" in b && a.run === b.run && "task" in a && "task" in b && a.task === b.task;
};
/** Whether two readings hold the same steps, so nothing shown changes. */
export const samePath = (a: ChatPath, b: ChatPath): boolean => a === b
  || a.steps.length === b.steps.length && a.skipped.join() === b.skipped.join() && a.steps.every((x, i) => sameStep(x, b.steps[i]!));
