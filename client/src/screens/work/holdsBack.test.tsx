// SPDX-License-Identifier: Apache-2.0
// Tasks, Running and Next up say the one thing that holds work back, once, and
// what comes next, instead of a state the person has to work out.
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { Toasts } from "../../design/Toast";
import type { AttentionItem, Run, Task, TaskProgress } from "../../protocol/types";
import NextUp from "./NextUp";
import { AttentionList, TaskRow } from "./shared";
import { pendingQueueItems, projectWriter, queueState } from "./useQueue";
import { writerHold } from "../talk/intent";
import { openAttention } from "../../state/projection";
import Work from "./Work";
import { runningElsewhere, stillLeft } from "./WorkRoot";

let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const wrapper = ({ children }: { children: ReactNode }) => <AppProvider app={app}><RouteProvider value={{ tab: "work", route: { screen: "work" }, depth: 1, active: true }}>{children}</RouteProvider></AppProvider>;
beforeEach(async () => {
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing simulated profile");
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
  app.ui.selectTask(ids.pTide, null);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); app.ui.persistNow();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

const flaky = () => window.__sim!.host.tasks.find((t) => t.task_id === window.__sim!.host.runs.find((r) => r.run_id === ids.rFlaky)!.task_id)!;
const section = (name: string) => within(screen.getByRole("heading", { name }).closest("section")!);

/** The run changing tidewater-api's files stops with nobody knowing how it ended, as the computer reports it. */
async function unresolved() {
  const host = window.__sim!.host;
  const run = { ...host.runs.find((r) => r.run_id === ids.rFlaky)!, state: "reconciliation_required" as const };
  const task: Task = { ...flaky(), state: "reconciliation_required", revision: flaky().revision + 1 };
  const item: AttentionItem = {
    attention_id: "0192f7a1-0000-7000-8000-00000000a7e2", kind: "reconciliation_required", title: "Outcome unknown",
    body: null, task_id: task.task_id, run_id: run.run_id, approval_id: null, created_at: Date.now(), resolved_at: null, priority: 8,
  };
  host.runs = host.runs.map((r) => (r.run_id === run.run_id ? run : r));
  host.tasks = host.tasks.map((t) => (t.task_id === task.task_id ? task : t));
  const closed = host.attention.filter((a) => a.task_id === task.task_id).map((a) => ({ ...a, resolved_at: Date.now() }));
  host.attention = [...host.attention.filter((a) => a.task_id !== task.task_id), ...closed, item];
  act(() => {
    host.emit({ type: "run_upserted", run });
    host.emit({ type: "task_upserted", task });
    for (const a of [...closed, item]) host.emit({ type: "attention_upserted", item: a });
  });
  await advance();
  return task;
}
/** Everything lined up asks before it starts. */
function askFirst() {
  const host = window.__sim!.host;
  host.queue = { ...host.queue, items: host.queue.items.map((i) => i.state.state === "started" ? i : { ...i, authorization: "ask_before_start" as const, depends_on: [], state: i === pendingQueueItems(host.queue)[0] ? { state: "awaiting_start" as const } : i.state }) };
  act(() => host.emit({ type: "queue_changed", queue: host.queue }));
}

it("says once, on Tasks, that a task stopped without an answer holds the project, and what to do", async () => {
  const task = await unresolved();
  render(<Work route={{ screen: "work" }} />, { wrapper });
  await advance();
  const needs = section("Needs you").getByRole("button", { name: new RegExp(task.title) });
  expect(needs.textContent).toContain("It stopped without saying whether it finished. Look it over and say how it went. Nothing else can change files in tidewater-api until you do.");
  fireEvent.click(screen.getByRole("radio", { name: /^Open/ }));
  expect(screen.getAllByText(/Nothing else can change files/)).toHaveLength(1);
});

it("never calls a task ready while the one holding the project has no known result, and offers the way to clear it", async () => {
  await unresolved();
  askFirst();
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper });
  await advance();
  expect(screen.queryByText(/Ready — needs your go-ahead|^Needs your go-ahead$/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Review and start" })).toBeNull();
  const first = section("Check this first");
  fireEvent.click(first.getByRole("button", { name: "Check how it went" }));
  expect(app.ui.route()).toEqual({ screen: "receipt", taskId: flaky().task_id });
  // It is the one lit action on the screen.
  expect(document.querySelectorAll(".btn--primary")).toHaveLength(1);
});

it("lets a go-ahead be given only once the project's files are free", async () => {
  const s = app.session.state.get(), q = window.__sim!.host.queue;
  const ask = { ...q, paused: false, items: pendingQueueItems(q).map((i, n) => n ? i : { ...i, state: { state: "awaiting_start" as const } }) };
  const auto = { ...ask, items: ask.items.map((i, n) => n ? i : { ...i, state: { state: "waiting" as const } }) };
  const hold = writerHold(projectWriter(s, ids.pTide), s)!;
  const stuck = { ...hold, unresolved: true };
  expect(queueState(ask)).toBe("Needs your go-ahead");
  expect(queueState(ask, undefined, hold)).toBe("Waiting");
  expect(queueState(auto, undefined, hold)).toBe("Running");
  expect(queueState(auto, undefined, stuck)).toBe("Waiting");
  expect(queueState({ ...auto, paused: true }, undefined, stuck)).toBe("Paused");
});

it("finds what holds a project from the project when its queue hasn't said, and drops one that let go", async () => {
  const s = app.session.state.get(), queue = s.queues[ids.pTide]!;
  const without = { ...s, queues: { ...s.queues, [ids.pTide]: { ...queue, writer: null } } };
  expect(projectWriter(without, ids.pTide)).toBe(ids.rFlaky);
  const done = { ...without, runs: { ...s.runs, [ids.rFlaky]: { ...s.runs[ids.rFlaky]!, state: "completed" as const, holds_writer: false } } };
  expect(projectWriter(done, ids.pTide)).toBeNull();
});

it("names the task that waits above instead of leaving Running empty", () => {
  expect(runningElsewhere([])).toBe("Nothing is running right now.");
  expect(runningElsewhere([], null, "Home")).toBe("Nothing is running in Home right now.");
  expect(runningElsewhere(["Tidy the README"])).toBe("Nothing is running right now. “Tidy the README” waits for you above.");
  expect(runningElsewhere(["One", "Two"], "Helpers are still finishing.")).toBe("Helpers are still finishing. 2 tasks wait for you above.");
  const child = (label: string) => ({ child_id: label, state: "active", ended_at: null, label });
  const run = (id: string, ...children: unknown[]) => ({ run_id: id, task_id: id, state: "completed", ended_at: 5, holds_writer: true, cleanup_pending: true, children }) as unknown as Run;
  const task = (id: string, title: string) => ({ task_id: id, current_run: id, state: "completed", title }) as unknown as Task;
  const runs = { a: run("a", child("Wide layout")), b: run("b", child("Narrow layout")), c: run("c") };
  expect(stillLeft({ runs }, [task("c", "Tidy the README")])).toBeNull();
  expect(stillLeft({ runs }, [task("a", "Compare layouts")])).toBe("A helper from “Compare layouts” is still running.");
  expect(stillLeft({ runs }, [task("a", "Compare layouts"), task("b", "Check spacing")])).toBe("Helpers from 2 tasks are still running.");
});

it("says which step a running task is on and what comes next, for this run only", async () => {
  const task = app.session.state.get().tasks[ids.tDash]!;
  const progress = (run_id: string): TaskProgress => ({ run_id, at: Date.now(), steps: [
    { text: "Open the dashboard", state: "done" }, { text: "Compare the chart", state: "working" }, { text: "Write up what changed", state: "pending" },
  ] });
  const shown = render(<TaskRow task={{ ...task, state: "working", progress: progress(task.current_run!) }} />, { wrapper });
  expect(document.querySelector(".work-row-step")?.textContent).toBe("Step 2 of 3 · Next: Write up what changed");
  shown.rerender(<TaskRow task={{ ...task, state: "working", progress: progress("an-earlier-run") }} />);
  expect(document.querySelector(".work-row-step")).toBeNull();
});

it("says what comes of an answer given in the list, with a way to the task", async () => {
  render(<><AttentionList projectId={ids.pTide} /><Toasts /></>, { wrapper });
  await advance();
  const approval = openAttention(app.session.state.get()).find((a) => a.approval_id && a.task_id === flaky().task_id)!;
  expect(approval).toBeTruthy();
  fireEvent.click(screen.getAllByRole("button", { name: /^Allow/ })[0]!);
  await advance(900);
  const said = screen.getByText(/^Allowed\. “.+” (carries on|waits for \d+ more answers?)\.$/);
  fireEvent.click(within(said.closest<HTMLElement>(".toast")!).getByRole("button", { name: "Open" }));
  expect(app.ui.get().tab).toBe("talk");
});
