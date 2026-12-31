// SPDX-License-Identifier: Apache-2.0
//
// Answers in progress, and what was just answered, by the run that asked (`askKey`).
// The same question can be on screen in a chat, on a receipt and under Needs
// you: whichever one is used, the others follow at once, and a half-written
// answer is still there after the app was closed.

import type { Run } from "../../protocol/types";
import { Store, useStore } from "../../state/store";
import { readLocal, writeLocal } from "./local";

/** One question's answer in progress: a tapped answer's label, the person's
 * own words, or both; `passed` once they went on to the next with it. */
export interface Draft { tapped?: string; own?: string; passed?: boolean }

export interface Answering {
  at: number;
  drafts: Record<string, Draft>;
  /** Sent, and not yet followed by the agent's next turn. */
  sent?: string;
}

/** What a run asks now, for what was answered or skipped of it. A message to
 * an agent whose helpers still work goes on with the same run: that settles
 * what it asked before, and anything it asks after it is new. */
export const askKey = (run: Pick<Run, "run_id" | "answered_by">): string =>
  run.answered_by === undefined ? run.run_id : `${run.run_id}@${run.answered_by}`;

const KEY = "answers";
/** Enough for every question someone has open; the rest are long gone. */
const KEPT = 20;
const NONE: Answering = { at: 0, drafts: {} };

const load = (): Record<string, Answering> => {
  const kept = readLocal<unknown>(KEY, {});
  if (!kept || typeof kept !== "object" || Array.isArray(kept)) return {};
  return Object.fromEntries(Object.entries(kept as Record<string, Answering>).filter(([, a]) => a && typeof a.at === "number" && a.drafts && typeof a.drafts === "object"));
};
let store: Store<Record<string, Answering>> | null = null;
const answers = () => store ??= new Store(load());

/** Reads the phone's storage again, for tests. */
export function resetAnswering(): void { store = null; }

function put(runId: string, next: Answering | null): void {
  answers().set((all) => {
    const { [runId]: _was, ...rest } = all;
    const kept = Object.entries(next ? { ...rest, [runId]: next } : rest).sort((a, b) => b[1].at - a[1].at).slice(0, KEPT);
    return Object.fromEntries(kept);
  });
  // What was sent is only remembered while the app is open: the computer has
  // it, and its next turn is what shows that.
  writeLocal(KEY, Object.fromEntries(Object.entries(answers().get()).filter(([, a]) => a.sent === undefined)));
}

/** Every answer in progress or sent, for what counts the questions left. */
export const answeringStore = (): Store<Record<string, Answering>> => answers();

export function useAnswering(runId: string): Answering {
  return useStore(answers(), (all) => all[runId] ?? NONE);
}

/** `question` is the question's own words, so an answer never moves to
 * another question. */
export function draftAnswer(runId: string, question: string, draft: Draft): void {
  const was = answers().get()[runId] ?? NONE;
  const drafts = { ...was.drafts };
  if (draft.tapped || draft.own) drafts[question] = draft;
  else delete drafts[question];
  put(runId, Object.keys(drafts).length || was.sent !== undefined ? { ...was, at: Date.now(), drafts } : null);
}

/** Shows the answer as given from the moment it is tapped. */
export function answerSent(runId: string, said: string): void {
  put(runId, { ...(answers().get()[runId] ?? NONE), at: Date.now(), sent: said });
}

/** It didn't reach the computer: the question is open again, with what was
 * chosen or written still there. */
export function answerFailed(runId: string): void {
  const was = answers().get()[runId];
  if (!was) return;
  const { sent: _sent, ...open } = was;
  put(runId, Object.keys(open.drafts).length ? open : null);
}

/** Long enough for the computer to say that a message now waits in Next up,
 * or that the one that left it started the agent's next turn. */
const SETTLES_MS = 3000;

/** An answer in Next up can be taken out again before the agent reads it.
 * The question is then open again. `waits` is whether the message waits, or
 * null once the task has gone on. */
export function reopenIfTakenBack<S>(runId: string, state: Pick<Store<S>, "get" | "subscribe">, waits: (s: S) => boolean | null): void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const stop = () => { clearTimeout(timer); unsubscribe(); };
  const look = () => {
    const now = waits(state.get());
    if (now === null || answers().get()[runId]?.sent === undefined) return stop();
    if (now) { clearTimeout(timer); timer = undefined; }
    else timer ??= setTimeout(() => { stop(); answerFailed(runId); }, SETTLES_MS);
  };
  const unsubscribe = state.subscribe(look);
  // The answer is marked as sent from the tap, before this is called.
  look();
}

/** It arrived, so nothing of it needs keeping. */
export function answerArrived(runId: string): void {
  const was = answers().get()[runId];
  if (was) put(runId, { ...was, drafts: {} });
}
