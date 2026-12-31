// SPDX-License-Identifier: Apache-2.0
// A task cut off when the computer restarted is carried on with one tap
// wherever it is shown, and shows it at the tap. What was lined up to follow
// it says what it waits for.
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore, type Route } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { cutOffIds, cutOffTask } from "../../dev/sim/talkWork";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { Toasts } from "../../design/Toast";
import { openAttention } from "../../state/projection";
import Talk from "../talk/Talk";
import NextUp from "./NextUp";
import Receipt from "./Receipt";
import { AttentionList } from "./shared";
import { taskAttentionReason } from "./taskActivity";
import { pendingQueueItems } from "./useQueue";
import Work from "./Work";

let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const show = (child: ReactNode, route: Route = { screen: "work" }) =>
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, depth: 1, active: true }}>{child}<Toasts /></RouteProvider></AppProvider>);
beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); app.ui.persistNow();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

const host = () => window.__sim!.host;
const state = () => app.session.state.get();
/** The cut-off task in a project nothing else is changing. */
async function cut(over: Parameters<typeof cutOffTask>[1] = {}) {
  act(() => {
    if (!over.projectId) {
      host().runs = host().runs.map((r) => r.run_id === ids.rFlaky ? { ...r, holds_writer: false, state: "completed" as const, ended_at: Date.now() } : r);
      host().tasks = host().tasks.map((t) => t.current_run === ids.rFlaky ? { ...t, state: "completed" as const, revision: t.revision + 1 } : t);
      host().projects = host().projects.map((p) => p.project_id === ids.pTide ? { ...p, active_writer: null } : p);
      host().queue = { ...host().queue, writer: null };
      host().emit({ type: "run_upserted", run: host().runs.find((r) => r.run_id === ids.rFlaky)! });
      host().emit({ type: "task_upserted", task: host().tasks.find((t) => t.current_run === ids.rFlaky)! });
      host().emit({ type: "project_upserted", project: host().projects.find((p) => p.project_id === ids.pTide)! });
      host().emit({ type: "queue_changed", queue: host().queue });
    }
    cutOffTask(host(), over);
  });
  await advance();
  app.ui.selectTask(over.projectId ?? ids.pTide, null);
  return state().tasks[cutOffIds.task]!;
}
const sentBodies = (command: ReturnType<typeof spy>) => command.mock.calls.map(([c]) => c).filter((c) => ["resume_task", "queue_continuation", "reconcile_task"].includes(c.command));
const spy = () => vi.spyOn(app.session, "command");
const continues = () => screen.getAllByRole("button", { name: "Continue" });

describe("Continue is one tap where the task is met", () => {
  const places: [string, () => ReactNode, Route][] = [
    ["the notice among what needs you", () => <AttentionList projectId={ids.pTide} />, { screen: "work" }],
    ["the task's own screen", () => <Receipt route={{ screen: "receipt", taskId: cutOffIds.task }} />, { screen: "receipt", taskId: cutOffIds.task }],
    ["Chat", () => <Talk route={{ screen: "talk" }} />, { screen: "talk" }],
    ["Next up", () => <NextUp route={{ screen: "next_up" }} />, { screen: "next_up" }],
  ];
  it.each(places)("%s", async (name, child, route) => {
    const task = await cut();
    if (name === "Chat") act(() => app.ui.openTask(task.project_id, task.task_id));
    show(child(), route);
    await advance(900);
    // One plain statement of what happened, and no question about how it went.
    expect(screen.queryByText("It stopped without saying whether it finished")).toBeNull();
    // In the list, the other task whose ending nobody knows keeps its own mark.
    expect(screen.queryAllByText("Outcome unknown")).toHaveLength(name.startsWith("the notice") ? 1 : 0);
    expect(screen.queryByRole("button", { name: "Ask the agent what happened" })).toBeNull();
    expect(continues()).toHaveLength(1);
    const command = spy();
    fireEvent.click(continues()[0]!);
    // It shows at the tap, before the computer has answered.
    expect(state().tasks[task.task_id]!.state).toBe("dispatching");
    expect(openAttention(state()).some((a) => a.task_id === task.task_id)).toBe(false);
    expect(host().tasks.find((t) => t.task_id === task.task_id)!.state).toBe("reconciliation_required");
    await advance(900);
    expect(sentBodies(command)).toEqual([expect.objectContaining({ command: "resume_task", task_id: task.task_id })]);
    expect(sentBodies(command)[0]).not.toHaveProperty("read_only");
    expect(host().runs.find((r) => r.run_id === cutOffIds.run)).toMatchObject({ state: "interrupted", carried_on: { by: { kind: "device" } } });
    expect(state().tasks[task.task_id]!.current_run).not.toBe(cutOffIds.run);
    expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
  });

  it("comes back, and says so where he is looking, when the computer refuses", async () => {
    const task = await cut();
    show(<AttentionList projectId={ids.pTide} />);
    // Since the phone last heard, the computer found something still running.
    host().runs = host().runs.map((r) => r.run_id === cutOffIds.run ? { ...r, cleanup_pending: true } : r);
    fireEvent.click(continues()[0]!);
    expect(state().tasks[task.task_id]!.state).toBe("dispatching");
    await advance(900);
    expect(state().tasks[task.task_id]!.state).toBe("reconciliation_required");
    expect(openAttention(state()).some((a) => a.task_id === task.task_id)).toBe(true);
    expect(continues()).toHaveLength(1);
    expect(screen.getByText(new RegExp(`“${task.title}” wasn’t continued\\. .*can’t confirm`))).toBeTruthy();
  });

  it("waits first in Next up while another task changes the project's files", async () => {
    const task = await cut({ projectId: ids.pTide });
    expect(state().projects[ids.pTide]!.active_writer).toBe(ids.rFlaky);
    show(<AttentionList projectId={ids.pTide} />);
    expect(screen.getByText(/^Continue waits in Next up\./)).toBeTruthy();
    const command = spy();
    fireEvent.click(continues()[0]!);
    expect(state().tasks[task.task_id]!.state).toBe("interrupted");
    await advance(900);
    expect(sentBodies(command)).toEqual([expect.objectContaining({ command: "queue_continuation", task_id: task.task_id })]);
    expect(pendingQueueItems(state().queues[ids.pTide])[0]!.task_id).toBe(task.task_id);
    expect(state().tasks[task.task_id]!.state).toBe("interrupted");
  });

  it("asks a question again as a question, so its agent still changes nothing", async () => {
    await cut({ run: { mode: "ask" } });
    show(<Receipt route={{ screen: "receipt", taskId: cutOffIds.task }} />, { screen: "receipt", taskId: cutOffIds.task });
    await advance();
    const command = spy();
    fireEvent.click(continues()[0]!);
    await advance(900);
    expect(sentBodies(command)).toEqual([expect.objectContaining({ command: "resume_task", read_only: true })]);
  });
});

it("still lets him say how it ended, folded away", async () => {
  const task = await cut();
  show(<Receipt route={{ screen: "receipt", taskId: task.task_id }} />, { screen: "receipt", taskId: task.task_id });
  await advance();
  expect(screen.getByText("Mark completed").closest("details")?.open).toBe(false);
  expect(screen.getByText("Mark failed").closest("details")).toBeTruthy();
  expect(taskAttentionReason(state(), task)).toBe("Cut off · Tap Continue to carry on");
});

it("keeps the review when it isn't known that nothing runs", async () => {
  const task = await cut({ run: { nothing_running: false } });
  show(<Receipt route={{ screen: "receipt", taskId: task.task_id }} />, { screen: "receipt", taskId: task.task_id });
  await advance();
  expect(screen.getByText("It stopped without saying whether it finished")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Continue" })).toBeNull();
});

it("says what lined-up work waits for, and leaves starting it to him", async () => {
  const task = await cut();
  const first = pendingQueueItems(host().queue)[0]!;
  host().queue = { ...host().queue, items: host().queue.items.map((i) => i === first ? { ...i, authorization: "auto_start" as const, state: { state: "waiting" as const }, depends_on: [] } : i) };
  act(() => host().emit({ type: "queue_changed", queue: host().queue }));
  await advance();
  show(<NextUp route={{ screen: "next_up" }} />, { screen: "next_up" });
  await advance();
  const said = `Waiting for you to continue “${task.title}”`;
  expect(screen.getAllByText(new RegExp(said)).length).toBeGreaterThan(0);
  expect(within(screen.getByRole("heading", { name: "Cut off by a restart" }).closest("section")!).getByRole("button", { name: "Continue" })).toBeTruthy();
  cleanup();
  show(<Work route={{ screen: "work" }} />);
  await advance();
  expect(screen.getByRole("button", { name: /^Open Next up/ }).textContent).toContain(said);
});
