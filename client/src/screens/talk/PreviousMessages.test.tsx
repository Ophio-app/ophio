// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { goalHistoryIds, seedGoalHistory } from "../../dev/sim/goalHistory";
import { ids } from "../../dev/sim/scenario";
import { createSimPlatform } from "../../dev/sim/platform";
import { NotConnectedError, HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import type { TimelineItem } from "../../protocol/types";
import { applyTimelinePage } from "../../state/projection";
import { Transcript } from "./Transcript";

let app: App;
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const tick = async (ms = 250) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

async function goal() {
  await act(async () => {
    const seeded = seedGoalHistory(window.__sim!.host, [{ blob: new Blob(["picture"], { type: "image/png" }), name: "small.png", caption: "The new first screen." }]);
    await vi.advanceTimersByTimeAsync(300);
    await seeded;
  });
  show(goalHistoryIds.chat);
  await tick(600);
}
function show(taskId: string) {
  function Chat() { return <Transcript summary task={app.session.state.get().tasks[taskId]!} agent="Claude Code" />; }
  return render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 1, active: true, route: { screen: "talk" } }}><Chat /></RouteProvider></AppProvider>);
}
/** Every size is 0 here, so each page asks for the next until the start. */
const readAll = async () => { for (let page = 0; page < 8; page++) await tick(600); };
const button = () => screen.queryByRole("button", { name: "View previous messages" });
const conversation = () => screen.getByRole("list", { name: "Conversation" }).textContent;
const sheet = () => screen.getByRole("dialog", { name: "Previous messages" });
const parts = () => [...sheet().textContent!.matchAll(/Part (\d+)\./g)].map(m => Number(m[1]));

it("opens a goal's earlier messages over the chat, back to its start, and leaves the chat as it was", async () => {
  await goal();
  const before = conversation();
  expect(before).not.toContain("Part 1.");
  expect(screen.queryByRole("button", { name: "Show earlier messages" })).toBeNull();
  fireEvent.click(button()!);
  await readAll();
  const read = parts();
  expect(read[0]).toBe(1);
  expect(read).toEqual(read.map((_, i) => i + 1));
  expect(read.length).toBeGreaterThanOrEqual(23);
  expect(within(sheet()).getAllByText("The new first screen.")).toHaveLength(5);
  expect(sheet().textContent).toContain("Keep the illustration on the first screen.");
  expect(sheet().textContent).not.toContain("Ran the setup tests");
  expect(within(sheet()).queryByRole("button", { name: /earlier messages/i })).toBeNull();
  expect(conversation()).toBe(before);
  // The chat's own pages weren't read for it.
  expect(app.session.state.get().timelines[goalHistoryIds.chat]!.hasMore).toBe(true);
});

it("says why it can't read on, and tries again", async () => {
  await goal();
  const read = vi.spyOn(app.session, "loadMessages").mockRejectedValueOnce(new NotConnectedError());
  fireEvent.click(button()!);
  await tick();
  expect(screen.getByText("Couldn’t load earlier messages")).toBeTruthy();
  expect(read).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await readAll();
  expect(screen.queryByText("Couldn’t load earlier messages")).toBeNull();
  expect(parts()[0]).toBe(1);
});

it("waits for the computer when it's away, then reads on by itself", async () => {
  await goal();
  await act(async () => { window.__sim!.offline(); await vi.advanceTimersByTimeAsync(100); });
  fireEvent.click(button()!);
  await tick();
  expect(within(sheet()).getByText(`Earlier messages load once ${app.profile.name} is connected.`)).toBeTruthy();
  act(() => window.__sim!.online());
  await readAll();
  expect(parts()[0]).toBe(1);
});

/** The chat about headers, holding `items`. */
function chat(items: TimelineItem[], hasMore: boolean) {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = { ...session.state.get().tasks[ids.tHeaders]!, conversation: true, current_run: null };
  session.state.set(s => applyTimelinePage({ ...s, tasks: { ...s.tasks, [task.task_id]: task } }, task.task_id, items, hasMore));
  show(task.task_id);
}
function exchanges(count: number): TimelineItem[] {
  return Array.from({ length: count }, (_, n) => n + 1).flatMap((n): TimelineItem[] => [
    { seq: n * 10, at: n * 1000, run_id: `run-${n}`, item: { kind: "user_message", text: `Question ${n}`, bundle: null, delivery: "native_delivered" } },
    { seq: n * 10 + 1, at: n * 1000 + 1, run_id: `run-${n}`, item: { kind: "agent_message", text: `Looking into ${n}`, partial: false } },
    { seq: n * 10 + 2, at: n * 1000 + 2, run_id: `run-${n}`, item: { kind: "agent_message", text: `Answer ${n}`, partial: false } },
  ]);
}

it("gives an ordinary chat each question and its answer", async () => {
  const all = exchanges(6);
  vi.spyOn(app.session, "loadMessages").mockResolvedValue({ items: all.slice(0, 9) });
  chat(all.slice(9), true);
  await tick();
  fireEvent.click(button()!);
  await tick();
  const text = sheet().textContent!;
  expect(text).toContain("Question 1");
  expect(text).toContain("Answer 3");
  expect(text).not.toContain("Looking into");
  // What the chat itself still shows isn't repeated.
  expect(text).not.toContain("Answer 6");
  expect(conversation()).toContain("Answer 6");
});

it("isn't offered for a chat with nothing before what it shows", async () => {
  chat(exchanges(1), false);
  await tick();
  expect(conversation()).toContain("Answer 1");
  expect(button()).toBeNull();
});
