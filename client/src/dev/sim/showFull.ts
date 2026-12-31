// SPDX-License-Identifier: Apache-2.0
import { fireEvent, screen, within } from "@testing-library/react";
import { onTestFinished } from "vitest";
import { prefs } from "../../app/prefs";

/** Opens the ⋯ of the chat or task on screen, and gives what is in it. */
export function openMore(scope: HTMLElement = document.body) {
  fireEvent.click(within(scope).getByRole("button", { name: /^More about this (conversation|task)$/ }));
  return within(screen.getByRole("dialog", { name: /^This (conversation|task)$/ }));
}

/** Whether that chat or task shows only its results, as its ⋯ says. */
export function summaryShown(scope?: HTMLElement) {
  const more = openMore(scope);
  const on = more.getByRole<HTMLInputElement>("switch", { name: "Summary" }).checked;
  fireEvent.click(more.getByRole("button", { name: "Close" }));
  return on;
}

/** For tests of the full conversation or receipt. Use the visible switch, on
 * a receipt or in a chat's ⋯; restore this preference after the test, not the
 * rest of the phone settings. */
export function showFull(scope: HTMLElement = document.body) {
  const before = prefs.get();
  onTestFinished(() => prefs.set(p => ({ ...p, chatSummary: before.chatSummary, taskSummary: before.taskSummary })));
  const toggle = within(scope).queryByRole("switch", { name: /^Summary mode for (tasks|chats)$/ });
  if (toggle) {
    if (toggle.getAttribute("aria-checked") === "true") fireEvent.click(toggle);
    return;
  }
  const more = openMore(scope);
  const summary = more.getByRole<HTMLInputElement>("switch", { name: "Summary" });
  if (summary.checked) fireEvent.click(summary);
  fireEvent.click(more.getByRole("button", { name: "Close" }));
}

/** Opens how a message is sent from Message tools, where it is before
 * anything is typed. */
export function openHow(scope: HTMLElement = document.body) {
  fireEvent.click(within(scope).getByRole("button", { name: "Message tools" }));
  fireEvent.click(within(screen.getByRole("dialog", { name: "Message tools" })).getByRole("button", { name: /^How to send/ }));
}

/** Leaves the steps a chat shows one at a time in Summary, for tests of what
 * its conversation holds. */
export function seeConversation() {
  const leave = screen.queryByRole("button", { name: "See the conversation" });
  if (leave) fireEvent.click(leave);
}
