// SPDX-License-Identifier: Apache-2.0
//
// A button that already says what to send, such as Start on work an agent
// found or Carry out this plan, sends it rather than leaving it in a draft.
// It goes through Review, which sends at once unless something there needs
// choosing, so every check Review makes still applies. Kept in memory only:
// after a restart nothing sends on its own.

import { flushSync } from "react-dom";
import { draftKey, type ReviewIntent, type Route, type Tab, type UiStore } from "../../app/ui";
import { toast } from "../../design/Toast";

const asked = new Set<string>();

/** The next Review of this draft sends as soon as nothing stands in its way. */
export function sendOnOpen(projectId: string, taskId: string | null): void {
  asked.add(draftKey(projectId, taskId));
}

/** Whether a button asked this draft's Review to send it, without taking the ask. */
export const sendAsked = (projectId: string, taskId: string | null): boolean => asked.has(draftKey(projectId, taskId));

/** Takes the ask, so it sends at most once. */
export function takeSendAsk(projectId: string, taskId: string | null): void {
  asked.delete(draftKey(projectId, taskId));
}

type MarkupSend = { projectId: string; taskId: string | null; annotationId: string; intent?: ReviewIntent };
const markupSends = new WeakMap<UiStore, { request: MarkupSend; tab: Tab; returnTo: Route | undefined }>();

export function pictureNotSent(reason: string): void {
  toast(`Picture not sent. ${reason} Your draft is kept.`, { tone: "stop" });
}

/** Only a matching composer shown by this return may take the request. */
export function sendMarkupOnReturn(ui: UiStore, request: MarkupSend): void {
  const { tab, stacks } = ui.get();
  const handoff = { request, tab, returnTo: stacks[tab].at(-2) };
  try {
    // Let the returning composer claim in its layout effect. If it isn't there
    // in this commit, a later mount or reconnect must not send the picture.
    flushSync(() => {
      markupSends.set(ui, handoff);
      ui.back();
    });
  } finally {
    if (markupSends.get(ui) === handoff) {
      markupSends.delete(ui);
      pictureNotSent("The screen you returned to can’t send this picture right now.");
    }
  }
}

export function takeMarkupSend(ui: UiStore, projectId: string, taskId: string | null, annotationId: string | null): MarkupSend | undefined {
  const handoff = markupSends.get(ui);
  if (!handoff || handoff.tab !== ui.get().tab || handoff.returnTo !== ui.route()) return;
  const ask = handoff.request;
  if (ask.projectId !== projectId || ask.taskId !== taskId || ask.annotationId !== annotationId) return;
  markupSends.delete(ui);
  return ask;
}
