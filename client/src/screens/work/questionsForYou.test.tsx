// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { Toasts } from "../../design/Toast";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { Run, Task } from "../../protocol/types";
import { BottomNav } from "../../shell/BottomNav";
import { RouteProvider } from "../../shell/Screen";
import { resetAnswering } from "./answering";
import { NeedsYouSection } from "./NeedsYouSection";
import { needsCount, needsYou } from "./needsYou";
import { send } from "../talk/send";
import { resetSetAside } from "./setAside";

let app: App;
const tick = (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const id = (n: number) => `0192f7a1-0000-7000-8000-0000000b${String(n).padStart(4, "0")}`;
const state = () => app.session.state.get();

beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear(); resetSetAside(); resetAnswering();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => {} };
  session.start(); await tick(900);
});
afterEach(() => { cleanup(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); });

/** A chat in the notes project that ended by asking, `ago` ms ago. */
function asks(n: number, title: string, question: string, ago: number, conversation = true, suggests: string[] = []) {
  const host = window.__sim!.host, at = Date.now() - ago;
  const task: Task = { ...host.tasks[0]!, task_id: id(n), project_id: ids.pNotes, title, conversation, mode: "ask", state: "completed", current_run: id(n + 500), updated_at: at, target_id: null };
  const run = { ...host.runs[0]!, run_id: id(n + 500), task_id: id(n), state: "completed", admitted_at: at - 1, ended_at: at, children: [],
    outcome: { summary: "It’s ready.", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null, report: { status: "needs_you", questions: suggests.length ? [] : [question], remaining: [], new_work: suggests.map((title) => ({ title, mode: "work", brief: title })) } } } as unknown as Run;
  host.tasks.push(task); host.runs.push(run);
  act(() => { host.emit({ type: "run_upserted", run }); host.emit({ type: "task_upserted", task }); });
}
async function view() {
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route: { screen: "work" }, depth: 0, active: true }}><NeedsYouSection projectId={ids.pNotes} /><BottomNav /></RouteProvider><Toasts /></AppProvider>);
  await tick();
}
const list = () => screen.getByRole("list", { name: "Questions for you" });
const badge = () => Number(/(\d+) needs? attention/.exec(screen.getByRole("button", { name: /^Tasks/ }).getAttribute("aria-label") ?? screen.getByRole("button", { name: /^Tasks/ }).textContent ?? "")?.[1] ?? 0);

it("answers a question with one tap where it is listed, and says what happens next in its place", async () => {
  const before = needsCount(needsYou(state()));
  asks(1, "Harvest page", "Shall I publish the harvest page?", 60_000);
  asks(2, "Seed list", "Which seeds should I order?", 3_600_000);
  await view();
  expect(badge()).toBe(before + 2);
  expect([...list().children].map((li) => li.querySelector(".asks__from")!.textContent)).toEqual([expect.stringMatching(/Harvest page · .* ago/), expect.stringMatching(/Seed list · .* ago/)]);
  // The newest is open with its answers; the other is one line.
  const first = list().children[0] as HTMLElement;
  const seen = vi.fn(); first.scrollIntoView = seen;
  fireEvent.click(within(first).getByRole("button", { name: /^Yes/ }));
  expect(first.textContent).toMatch(/You answered/);
  expect(badge()).toBe(before + 1);
  await tick(900);
  expect(app.session.state.get().tasks[id(1)]!.current_run).not.toBe(id(501));
  expect(list().children[0]).toBe(first);
  expect(first.textContent).toMatch(/The agent (is working on it now|has it)\./);
  // It says so itself, in view, so nothing pops up over the list to say it again.
  expect(seen).toHaveBeenCalledOnce();
  expect(screen.queryByRole("region", { name: "Notifications" })).toBeNull();
  const next = app.session.state.get().runs[app.session.state.get().tasks[id(1)]!.current_run!]!;
  act(() => window.__sim!.host.emit({ type: "run_upserted", run: { ...next, state: "completed", ended_at: Date.now() } }));
  expect(first.textContent).toMatch(/The agent has finished with it\./);
});

it("skips one with an Undo, and folds what is older than three days", async () => {
  asks(1, "Harvest page", "Shall I publish the harvest page?", 60_000);
  asks(2, "Seed list", "Which seeds should I order?", 5 * 24 * 3_600_000);
  asks(3, "Rain barrel", "Should the barrel go by the shed?", 6 * 24 * 3_600_000);
  await view();
  const before = badge();
  expect(screen.getByText("2 questions from more than 3 days ago")).toBeTruthy();
  fireEvent.click(within(list()).getByRole("button", { name: "Skip" }));
  expect(screen.queryByRole("list", { name: "Questions for you" })).toBeNull();
  expect(badge()).toBe(before - 1);
  expect(screen.getByText("Skipped. You can still answer in its chat.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  expect(list().textContent).toContain("Shall I publish the harvest page?");
  expect(badge()).toBe(before);
  fireEvent.click(screen.getByRole("button", { name: "Skip all 2" }));
  expect(screen.queryByText(/from more than 3 days ago/)).toBeNull();
  expect(badge()).toBe(before);
});

it("leads to a chat's suggested tasks instead of asking for words about them", async () => {
  asks(1, "Harvest page", "", 60_000, true, ["Draw the page", "Check it on a phone"]);
  asks(2, "Seed list", "Which seeds should I order?", 3_600_000);
  const open = vi.spyOn(app.ui, "openTask");
  await view();
  const [row, question] = [...list().children] as HTMLElement[];
  expect(row!.textContent).toContain("Suggests 2 tasks: “Draw the page” and 1 more");
  expect(within(row!).queryByRole("textbox")).toBeNull();
  // The question under it is the one that opens ready to answer.
  expect(within(question!).getByRole("textbox")).toBeTruthy();
  fireEvent.click(within(row!).getByRole("button"));
  expect(open).toHaveBeenCalledWith(ids.pNotes, id(1));
});

it("doesn't call a question answered when another message was still on its way", async () => {
  asks(1, "Harvest page", "Shall I publish the harvest page?", 60_000);
  await view();
  const task = state().tasks[id(1)]!;
  const other = send(app, { projectId: task.project_id, draftTaskId: task.task_id, text: "Make the title blue", annotationId: null, label: "Send", expectedRevision: task.revision,
    build: () => ({ command: "resume_task", task_id: task.task_id, text: "Make the title blue" }) }, () => {});
  const first = list().children[0] as HTMLElement;
  fireEvent.click(within(first).getByRole("button", { name: /^Yes/ }));
  await tick(1500); await other;
  // The work went on with the other message, so the question is gone, and
  // the person is told their answer wasn't the one that went.
  expect(screen.queryByText(/You answered/)).toBeNull();
  expect(screen.getByRole("region", { name: "Notifications" }).textContent).toMatch(/That wasn’t sent: another message got there first\./);
});
