// SPDX-License-Identifier: Apache-2.0
//
// What this phone knows about a chat's steps before the computer says so: a
// suggestion just started, which its step leaves at the tap, and whether the
// person went back to the conversation with steps still open.

import { toast } from "../../design/Toast";
import { Store } from "../../state/store";
import { readLocal, writeLocal } from "../work/local";
import { setAside, setAsideStore } from "../work/setAside";

export const suggestionKey = (runId: string, index: number): string => `${runId}:${index}`;

/** Suggestions on their way to the computer, or done in the chat itself. */
export const startingStore = new Store<Record<string, true>>({});

export function markStarting(keys: readonly string[], on: boolean): void {
  startingStore.set((all) => {
    if (on) return { ...all, ...Object.fromEntries(keys.map((k) => [k, true as const])) };
    const gone = new Set(keys);
    return Object.fromEntries(Object.entries(all).filter(([k]) => !gone.has(k)));
  });
}

const settledKey = (key: string): string => `done:${key}`;
/** A schedule or a run of every issue isn't a task of the chat, so the
 * computer's tasks don't show that it was set up: this phone keeps it. */
export function markSettled(key: string): void {
  if (!(settledKey(key) in setAsideStore().get())) setAside([settledKey(key)]);
}
export const isSettled = (aside: Record<string, number>, key: string): boolean => settledKey(key) in aside;

const KEPT = "keptTurns";
/** The turn whose suggestions stay open after its question was answered here,
 * by chat: the answer starts a new turn, and the person hasn't reached them. */
let kept: Store<Record<string, string>> | null = null;
export function keptTurns(): Store<Record<string, string>> {
  if (kept) return kept;
  const saved = readLocal<unknown>(KEPT, {});
  return kept = new Store(saved && typeof saved === "object" && !Array.isArray(saved) ? saved as Record<string, string> : {});
}
export function keepTurn(chatId: string, runId: string): void {
  const { [chatId]: was, ...rest } = keptTurns().get();
  if (was !== runId) saveKept({ ...rest, [chatId]: runId });
}
export function dropTurn(chatId: string): void {
  const { [chatId]: was, ...rest } = keptTurns().get();
  if (was) saveKept(rest);
}
function saveKept(next: Record<string, string>): void {
  keptTurns().set(() => Object.fromEntries(Object.entries(next).slice(-100)));
  writeLocal(KEPT, keptTurns().get());
}

/** The turn whose separate suggestions the person asked to see together. */
export const togetherStore = new Store<string | null>(null);

let saying: (() => void) | null = null;
/** What became of the step that just left, over the next one. Settling
 * several quickly shows the latest, not a pile. */
export function sayStep(text: string, opts?: Parameters<typeof toast>[1]): void {
  saying?.();
  saying = toast(text, { passing: true, ...opts });
}
/** Takes that down early, once the screen says it itself. */
export function hushStep(): void {
  saying?.();
  saying = null;
}

/** Forgets what is only on this phone, for tests. */
export function resetPath(): void {
  hushStep();
  kept = null;
  startingStore.set(() => ({}));
  togetherStore.set(() => null);
}
