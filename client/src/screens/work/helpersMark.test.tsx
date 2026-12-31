// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { HostSession } from "../../host/session";
import type { ChildAgent, Run, Task } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { cardLive } from "../talk/cardLive";
import { conversationBadge } from "../talk/conversation";
import Talk from "../talk/Talk";
import { taskBadge, taskRowBadge } from "../talk/TaskBar";
import Agents from "./Agents";
import { helpersWorking } from "./logic";
import { TaskRow } from "./shared";

let app: App;
const tick = (ms = 300) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  window.history.replaceState(null, "", "?cards=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  app.ui.selectProject(ids.pTide); await tick(100);
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); window.history.replaceState(null, "", "/"); });

const chat = () => window.__sim!.host.tasks.find(t => t.task_id === ids.tCards)!;
const work = () => window.__sim!.host.tasks.find(t => !t.conversation && t.current_run && !t.attention_count && t.state === "completed")!;
const atWork = async (...args: [taskId: string, helpers: number, commands?: number, turn?: boolean]) => { window.__sim!.host.children.atWork(...args); await tick(); };
const onPhone = (id: string) => { const s = app.session.state.get(); const task = s.tasks[id]!; return { task, run: s.runs[task.current_run!]! }; };
const talk = () => { const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>); };
const marks = (el: Element | null | undefined) => [...el?.querySelectorAll(".status-mark") ?? []].map(m => m.getAttribute("title"));

it("counts only helpers still working for a run the computer still keeps", () => {
  const child = (over: Partial<ChildAgent> = {}) => ({ child_id: "c", state: "active", lifetime: "in_process", ended_at: null, ...over }) as ChildAgent;
  const task = { task_id: "t", current_run: "r", state: "completed" } as Task;
  const run = { run_id: "r", task_id: "t", state: "completed", ended_at: 5, holds_writer: true, cleanup_pending: true,
    children: [child(), child({ lifetime: undefined }), child({ ended_at: 3 }), child({ lifetime: "separate_process" }), child({ state: "completed" }), child({ state: "unknown" })] } as unknown as Run;
  expect(helpersWorking(task, run)).toBe(3);
  expect(helpersWorking(task, { ...run, state: "working", ended_at: null, cleanup_pending: false })).toBe(3);
  // The computer let it go, lost track of it, or it is another task's.
  expect(helpersWorking(task, { ...run, holds_writer: false, cleanup_pending: false })).toBe(0);
  expect(helpersWorking(task, { ...run, state: "reconciliation_required", ended_at: null })).toBe(0);
  expect(helpersWorking({ ...task, task_id: "other" }, run)).toBe(0);
  expect(helpersWorking(task, undefined)).toBe(0);
});

it("marks a chat between replies while its helpers work, and offers Archive only once they end", async () => {
  const { task_id: id, title } = chat();
  await atWork(id, 0);
  // The list was chosen; with nothing chosen, Talk opens a chat that replies.
  act(() => app.ui.showTaskList());
  talk(); await tick();
  const row = () => [...document.querySelectorAll(".talk-task-row")].find(el => el.textContent?.includes(title));
  expect(marks(row())).toEqual([]);
  expect(screen.getByRole("button", { name: `Archive ${title}` })).toBeTruthy();
  await atWork(id, 4, 3);
  expect(marks(row())).toEqual(["4 helpers working"]);
  expect(row()!.querySelector('[data-status="helpers"] > span[aria-hidden]')?.textContent).toBe("4");
  expect(screen.queryByRole("button", { name: `Archive ${title}` })).toBeNull();
  // Its agent replying as well: both, side by side.
  await atWork(id, 1, 0, true);
  expect(marks(row())).toEqual(["Replying…", "1 helper working"]);
  // A command alone is no helper.
  await atWork(id, 0, 2);
  expect(marks(row())).toEqual([]);
  await atWork(id, 0);
  expect(screen.getByRole("button", { name: `Archive ${title}` })).toBeTruthy();
});

it("says the same at the top of the chat", async () => {
  const { task_id: id } = chat();
  await atWork(id, 2);
  act(() => app.ui.selectTask(ids.pTide, id));
  talk(); await tick();
  seeConversation();
  expect(marks(document.querySelector(".chat-head__state"))).toEqual(["2 helpers working"]);
  await atWork(id, 2, 0, true);
  expect(marks(document.querySelector(".chat-head__state"))).toEqual(["Replying…", "2 helpers working"]);
});

it("shows a task at work in its helpers, not finished and needing a look", async () => {
  const { task_id: id } = work();
  await atWork(id, 2);
  const { task, run } = onPhone(id);
  expect(taskBadge(task, run)).toEqual({ label: "2 helpers working", tone: "accent" });
  expect(taskRowBadge(task, run, undefined, "Question waiting · Which region?").label).toBe("Needs you");
  expect(conversationBadge({ ...task, conversation: true, state: "archived" }, run, undefined, null)).toBeNull();
  expect(cardLive(app.session.state.get(), task)).toMatchObject({ label: "2 helpers working", helpers: null });
  const route = { screen: "agents" as const };
  const { rerender } = render(<AppProvider app={app}><TaskRow task={task} /></AppProvider>);
  expect(marks(document.querySelector(".work-row-state"))).toEqual(["2 helpers working"]);
  await atWork(id, 2, 0, true);
  const now = onPhone(id).task;
  expect(cardLive(app.session.state.get(), now)).toMatchObject({ label: "Working", helpers: "2 helpers working" });
  rerender(<AppProvider app={app}><TaskRow task={now} /></AppProvider>);
  expect(marks(document.querySelector(".work-row-state"))).toEqual(["Working", "2 helpers working"]);
  await atWork(id, 2);
  rerender(<AppProvider app={app}><RouteProvider value={{ tab: "work", depth: 1, active: true, route }}><Agents route={route} /></RouteProvider></AppProvider>);
  await tick();
  expect(marks(screen.getByRole("heading", { name: task.title }).closest("article"))).toContain("2 helpers working");
});

it("says on a started task's card what it is doing, then what it came to until the chat has said so", () => {
  const base = app.session.state.get(), task = { ...work(), task_id: "card", current_run: "card-run", state: "working", attention_count: 0, wake: undefined, checking: undefined,
    progress: { run_id: "card-run", at: Date.now(), saying: "I’m adding the missing tests now. Then I’ll run them.", steps: [] } } as unknown as Task;
  const run = { ...base.runs[work().current_run!]!, run_id: "card-run", task_id: "card", state: "working", ended_at: null, outcome: null, children: [] } as unknown as Run;
  const at = (t: Partial<Task>, r: Partial<Run>) => {
    const now = { ...task, ...t };
    return cardLive({ ...base, attention: {}, tasks: { ...base.tasks, card: now }, runs: { ...base.runs, "card-run": { ...run, ...r } } }, now);
  };
  expect(at({}, {})).toMatchObject({ label: "Working", now: "Now: I’m adding the missing tests now." });
  const outcome = { summary: "The two sums are right now.", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null };
  expect(at({ state: "completed" }, { state: "completed", ended_at: 5, outcome } as unknown as Partial<Run>)).toMatchObject({ now: "The two sums are right now.", why: null });
  // Once a finished turn of the chat has told it, the row doesn't say it again.
  const chat = (state: Run["state"]) => ({ ...run, run_id: "chat-run", task_id: "chat", state, reported: [{ task_id: "card", run_id: "card-run" }] }) as unknown as Run;
  const ended = { ...run, state: "completed", ended_at: 5, outcome } as unknown as Run, card = { ...task, state: "completed" } as Task;
  const beside = (r: Run) => cardLive({ ...base, attention: {}, tasks: { ...base.tasks, card }, runs: { ...base.runs, "card-run": ended, "chat-run": r } }, card);
  expect(beside(chat("working"))?.now).toBe("The two sums are right now.");
  expect(beside(chat("completed"))).toMatchObject({ now: null, why: null });
  expect(at({ state: "completed" }, { state: "completed", ended_at: 5, outcome: { ...outcome, report: { status: "unfinished", questions: [], remaining: ["Run the slow tests"], new_work: [] } } } as unknown as Partial<Run>).now).toBe("Left to do: Run the slow tests");
});
