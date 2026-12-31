// SPDX-License-Identifier: Apache-2.0
//
// Everything that waits for the person, in one place: approvals and other
// requests the computer holds open, and the questions chats and tasks ended
// with. The tab bar's count, the headline, each project's count and the list
// all read this, so a number is never more or less than what is listed.

import { useHost } from "../../app/context";
import { isGithubBilling } from "../../app/githubBilling";
import { isSignInItem } from "../../app/signInFeature";
import type { AttentionItem, Run, Task } from "../../protocol/types";
import { openAttention, reviewAttention, type HostState } from "../../state/projection";
import { useStore } from "../../state/store";
import { answeringStore, askKey, type Answering } from "./answering";
import { isRequest } from "./alerts";
import { fromChatId } from "../talk/fromChat";
import { startingStore, suggestionKey } from "../talk/pathState";
import { latestRun } from "./logic";
import type { AskedQuestion } from "./questions";
import { setAsideStore } from "./setAside";
import { asksYou, mayBeAnswered, openQuestions, openWork, saysLeft, suggests as suggestsLine, taskStand } from "./stand";

/** A chat or task whose last turn ended by asking the person. */
export interface Asking {
  task: Task;
  run: Run;
  /** When it asked. */
  at: number;
  /** Never empty: a turn that ended needing the person without asking
   * anything is put in its own words for what is left. */
  questions: AskedQuestion[];
  /** It asked nothing, only suggested work: its cards in the chat are the
   * decision, and there is nothing to write back. */
  suggests?: true;
}

export interface NeedsYou {
  /** Approvals, questions and unknown outcomes the computer holds open. */
  requests: AttentionItem[];
  /** Questions chats and tasks ended with, newest first. */
  asks: Asking[];
  /** The same from more than `OLD_MS` ago: kept to answer, not counted. */
  older: Asking[];
  /** Agents that aren't signed in, which belong to no project. */
  signIn: AttentionItem[];
  /** One GitHub billing notice can cover several projects. */
  billing: AttentionItem[];
}

/** A question left this long isn't what needs the person now. */
export const OLD_MS = 3 * 24 * 60 * 60 * 1000;

const NOTHING: NeedsYou = { requests: [], asks: [], older: [], signIn: [], billing: [] };

const known = new WeakMap<Run, Asking>();
/** What `task`'s last turn needs the person for, whether or not they skipped
 * it on this device. */
export function asking(s: HostState, task: Task): Asking | null {
  const run = latestRun(task, s.runs);
  if (!run || !asksYou(task, run) || mayBeAnswered(s, task)) return null;
  let questions = openQuestions(s, task), suggests = false;
  if (!questions.length) {
    // One passed on from another task is that task's to answer.
    if (run.outcome?.report?.questions.length) return null;
    suggests = !!task.conversation && !!run.outcome?.report?.new_work.length;
    const open = suggests ? openWork(s, task, run) : [], aside = setAsideStore().get();
    if (suggests && !open.length) return null;
    const left = suggests ? [] : saysLeft(run), offered = open.filter((i) => !(suggestionKey(run.run_id, i) in aside));
    // Skipped ones are still its to bring back once none is left to choose.
    const text = suggests ? suggestsLine(run, offered.length ? offered : open) : left.length ? left.join("\n") : taskStand(s, task)?.text;
    if (!text) return null;
    questions = [{ text, context: "", ask: text, advice: "", kind: left.length ? "do" : "open", answers: [] }];
  }
  const had = known.get(run);
  if (had && had.task === task && !!had.suggests === suggests && sameAsked(had.questions, questions)) return had;
  const now: Asking = { task, run, at: run.ended_at ?? run.admitted_at, questions, ...(suggests ? { suggests: true } : {}) };
  known.set(run, now);
  return now;
}

/** Whether one run still asks the same. The question put together above is
 * made anew each time, so its words are compared. */
const sameAsked = (a: AskedQuestion[], b: AskedQuestion[]): boolean =>
  a.length === b.length && a.every((q, i) => q === b[i] || (q.text === b[i]!.text && q.kind === b[i]!.kind));

/** What puts it off on this device: its run, or each suggestion still open. */
export const asideKeys = (s: Pick<HostState, "tasks">, a: Asking): string[] =>
  a.suggests ? openWork(s, a.task, a.run).map((i) => suggestionKey(a.run.run_id, i)) : [askKey(a.run)];

const sentIn = new WeakMap<Record<string, Answering>, string>();
/** The runs answered and not gone on yet. Not the answers being written, so
 * typing one doesn't count everything again. */
const sentRuns = (all: Record<string, Answering>): string => {
  let ids = sentIn.get(all);
  if (ids === undefined) sentIn.set(all, ids = Object.keys(all).filter((id) => all[id]!.sent !== undefined).sort().join(" "));
  return ids;
};

interface Kept { inputs: unknown[]; needs: NeedsYou }
const kept = new WeakMap<HostState["tasks"], Kept>();

/** What waits for the person on this computer. Words streaming in leave all
 * of its inputs alone, so it is worked out again only when one changes. */
export function needsYou(s: HostState): NeedsYou {
  const aside = setAsideStore().get(), answers = answeringStore().get();
  // By the hour, so a question also grows old while nothing else happens.
  const hour = Math.floor(Date.now() / 3_600_000);
  const inputs = [s.runs, s.queues, s.waitsInNextUp, s.unreadAnswers, s.projects, s.attention, s.approvals, s.control, s.targets, aside, sentRuns(answers), startingStore.get(), hour];
  const had = kept.get(s.tasks);
  if (had && had.inputs.every((x, i) => x === inputs[i])) return had.needs;

  const open = openAttention(s);
  const requests = open.filter((a) => { const t = a.task_id ? s.tasks[a.task_id] : undefined; return !!t && !!s.projects[t.project_id]; });
  // A task with a request open is answered there first. Anything else raised
  // about it, a helper nobody knows the end of, say, answers no question.
  const waiting = new Set(requests.filter(isRequest).map((a) => a.task_id));
  const all: Asking[] = [];
  const since = Date.now() - OLD_MS;
  for (const task of Object.values(s.tasks)) {
    if (task.state !== "completed" || waiting.has(task.task_id) || !s.projects[task.project_id]) continue;
    const a = asking(s, task);
    // Old suggestions stay in their chat and aren't brought up again.
    if (a && (a.suggests ? a.at >= since && !asideKeys(s, a).every((k) => k in aside) : !(askKey(a.run) in aside)) && answers[askKey(a.run)]?.sent === undefined) all.push(a);
  }
  all.sort((a, b) => b.at - a.at || a.run.run_id.localeCompare(b.run.run_id));
  const signIn = open.filter(isSignInItem);
  const billing = open.filter(isGithubBilling);
  const needs = requests.length || all.length || signIn.length || billing.length
    ? { requests, asks: all.filter((a) => a.at >= since), older: all.filter((a) => a.at < since), signIn, billing } : NOTHING;
  kept.set(s.tasks, { inputs, needs });
  return needs;
}

/** The number of things that need the person. Older questions and, being in
 * no project, computer notices don't count towards one project. */
export const needsCount = (n: NeedsYou): number => n.requests.length + n.asks.length + n.signIn.length + n.billing.length;

/** The part of `needsYou` in one project, or with null in all of them. */
export function needsYouIn(s: HostState, projectId: string | null): NeedsYou {
  const all = needsYou(s);
  if (projectId === null || all === NOTHING) return all;
  const here = (t: Task | undefined) => t?.project_id === projectId;
  return {
    requests: all.requests.filter((a) => here(s.tasks[a.task_id!])),
    asks: all.asks.filter((a) => here(a.task)),
    older: all.older.filter((a) => here(a.task)),
    signIn: [], billing: [],
  };
}

/** Whether `task`'s question is still the person's to answer: not answered,
 * nor set aside, however long ago it was asked. */
const byTask = new WeakMap<NeedsYou, Set<string>>();
export function isAsking(s: HostState, taskId: string): boolean {
  const n = needsYou(s);
  let ids = byTask.get(n);
  if (!ids) byTask.set(n, ids = new Set([...n.asks, ...n.older].map((a) => a.task.task_id)));
  return ids.has(taskId);
}

const byChat = new WeakMap<NeedsYou, Map<string, WaitingFromChat>>();
/** What a chat started that waits for the person: the newest, and how many
 * more. Older questions stay with their tasks. */
export interface WaitingFromChat { task: Task; asks: AskedQuestion | null; more: number }
export function waitingFromChat(s: HostState, chatId: string): WaitingFromChat | undefined {
  const n = needsYou(s);
  let all = byChat.get(n);
  if (!all) {
    byChat.set(n, all = new Map());
    const waiting = [
      ...n.requests.map((a) => ({ task: s.tasks[a.task_id!]!, asks: n.asks.find((x) => x.task.task_id === a.task_id)?.questions[0] ?? null })),
      ...n.asks.map((a) => ({ task: a.task, asks: a.questions[0]! })),
    ];
    const seen = new Set<string>();
    for (const w of waiting) {
      const chat = fromChatId(w.task);
      if (!chat || seen.has(w.task.task_id)) continue;
      seen.add(w.task.task_id);
      const had = all.get(chat);
      if (had) had.more++; else all.set(chat, { ...w, more: 0 });
    }
  }
  return all.get(chatId);
}

/** Results to look at, without the ones that are listed as a question. */
export const resultsToSee = (s: HostState): AttentionItem[] =>
  reviewAttention(s).filter((a) => !a.task_id || !isAsking(s, a.task_id));

/** Reads something from what needs the person, again as soon as an answer is
 * sent, a suggestion started or a question set aside, which the computer's state doesn't show. */
export function useNeeds<T>(select: (s: HostState) => T, equal?: (a: T, b: T) => boolean): T {
  useStore(setAsideStore(), (x) => x);
  useStore(answeringStore(), sentRuns);
  useStore(startingStore, (x) => x);
  // A new function each time, so what those changed is read again.
  return useHost((s) => select(s), equal);
}

/** What waits in each project, for a list of projects. */
export function needsByProject(s: HostState): Record<string, number> {
  const n = needsYou(s), out: Record<string, number> = {};
  const add = (id: string | undefined) => { if (id) out[id] = (out[id] ?? 0) + 1; };
  for (const a of n.requests) add(s.tasks[a.task_id!]?.project_id);
  for (const a of n.asks) add(a.task.project_id);
  return out;
}
