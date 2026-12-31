// SPDX-License-Identifier: Apache-2.0
//
// What one part of an open chat asks of another that owns the sheet: the
// message box has the picker for the next message's agent, model and effort,
// and Turn into a task; Live is mounted under the header, so its session
// outlives the message box's own changes. One request at a time, kept until
// the part that answers it takes it, and dropped if it isn't taken soon, so a
// chat opened later doesn't jump into a sheet.

import { useEffect } from "react";
import { useApp } from "../../app/context";
import type { UiStore } from "../../app/ui";
import { Store, useStore } from "../../state/store";

type ChatAsk = "model" | "into_task" | "live";
type Request = { taskId: string; ask: ChatAsk; at: number };

const STALE_MS = 10_000;
const stores = new WeakMap<UiStore, Store<Request | null>>();

function store(ui: UiStore): Store<Request | null> {
  let s = stores.get(ui);
  if (!s) { s = new Store<Request | null>(null); stores.set(ui, s); }
  return s;
}

/** The key a new task or chat in `projectId` is asked under, before it has an id. */
export function newAsk(projectId: string): string {
  return `new:${projectId}`;
}

/** Asks the open chat for one of its sheets. */
export function askChat(ui: UiStore, taskId: string, ask: ChatAsk): void {
  store(ui).set({ taskId, ask, at: Date.now() });
}

/** Runs `take` when the chat `taskId` is asked for one of the sheets in
 * `kinds`. Another part's request is left for it. */
export function useChatAsk<K extends ChatAsk>(taskId: string | undefined, kinds: readonly K[], take: (ask: K) => void): void {
  const { ui } = useApp();
  const s = store(ui);
  const request = useStore(s, (r) => r);
  useEffect(() => {
    if (!taskId || request?.taskId !== taskId || !(kinds as readonly ChatAsk[]).includes(request.ask)) return;
    s.set(null);
    if (Date.now() - request.at <= STALE_MS) take(request.ask as K);
  }, [request, taskId]);
}

/** Runs `ready` when the chat `taskId` is asked for a sheet its message box
 * owns, where the box isn't shown. The request is left for the box. */
export function useComposerWanted(taskId: string | undefined, ready: () => void): void {
  const { ui } = useApp();
  const request = useStore(store(ui), (r) => r);
  const wanted = !!taskId && request?.taskId === taskId && request.ask !== "live";
  useEffect(() => { if (wanted) ready(); }, [wanted, ready]);
}
