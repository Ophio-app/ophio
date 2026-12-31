// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { CommandError, HostSession } from "../../host/session";
import { Toasts } from "../../design/Toast";
import { RouteProvider } from "../../shell/Screen";
import type { Query, QueueView } from "../../protocol/types";
import { QueueReview } from "../talk/QueueReview";
import NextUp from "./NextUp";
import { writeLocal } from "./local";
import { workIds } from "../../dev/sim/work";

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


function queueChange(patch: Partial<QueueView>) {
  const host = window.__sim!.host;
  act(() => { host.queue = { ...host.queue, ...patch }; host.emit({ type: "queue_changed", queue: host.queue }); });
}
it.each([false, true])("only removes a reported cross-project dependency when deliberately unchecked: %s", async (uncheck) => {
  const host = window.__sim!.host;
  const item = host.queue.items.find(i => i.item_id === workIds.qBlocked)!;
  const foreignId = "other-project-dependency";
  const unknownId = "unreported-dependency";
  queueChange({ items: host.queue.items.map(i => i.item_id === item.item_id
    ? { ...i, depends_on: [foreignId, unknownId, workIds.qReady] }
    : i) });
  act(() => host.emit({ type: "queue_changed", queue: {
    project_id: ids.pNotes, revision: 1, paused: true, writer: null,
    items: [
      { ...item, item_id: foreignId, task_id: ids.tNotes, position: 0, depends_on: [] },
      { ...item, item_id: "another-foreign-item", task_id: ids.tNotes, position: 1, depends_on: [] },
    ],
  } }));
  const foreignTitle = "Tag last week's notes by topic (field-notes)";
  writeLocal(`${app.profile.profileId}.dependencies.${item.item_id}.${host.queue.revision}`,
    JSON.stringify([workIds.qReady]));
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  const row = screen.getByRole("heading", { name: host.tasks.find(t => t.task_id === item.task_id)!.title }).closest("li")!;
  expect(within(row).getByText(`After: ${foreignTitle}`)).toBeTruthy();
  fireEvent.click(within(row).getByRole("button", { name: "More" }));
  fireEvent.click(within(row).getByRole("button", { name: "What it waits for" }));
  const sheet = within(screen.getByRole("dialog", { name: "What it waits for" }));
  expect(sheet.getAllByText(foreignTitle)).toHaveLength(1);
  const foreign = sheet.getByRole<HTMLInputElement>("checkbox", { name: foreignTitle });
  expect(foreign.checked).toBe(true);
  expect(foreign.disabled).toBe(true);
  const save = sheet.getByRole<HTMLButtonElement>("button", { name: "Save" });
  expect(save.disabled).toBe(true);
  expect(sheet.queryByRole("button", { name: "Remove unavailable dependencies" })).toBeNull();
  await advance();
  fireEvent.click(save);
  expect(sheet.getByText(/A dependency has left Next up/)).toBeTruthy();
  fireEvent.click(sheet.getByRole("button", { name: "Remove unavailable dependencies" }));
  expect(sheet.queryByRole("button", { name: "Remove unavailable dependencies" })).toBeNull();
  fireEvent.click(sheet.getByRole("checkbox", { name: host.tasks.find(t => t.task_id === workIds.waiting)!.title }));
  expect(foreign.disabled).toBe(false);
  if (uncheck) fireEvent.click(foreign);
  expect(foreign.checked).toBe(!uncheck);
  fireEvent.click(save);
  await advance();
  expect(Object.values(app.session.commands.get()).map(c => c.body)).toContainEqual({
    command: "queue_set_dependencies", item_id: item.item_id,
    depends_on: uncheck ? [workIds.qWaiting] : [foreignId, workIds.qWaiting],
  });
});
it.each(["loaded", "newer event", "failed"])("checks a missing project queue before allowing dependency edits: %s", async (outcome) => {
  const host = window.__sim!.host;
  const item = host.queue.items.find(i => i.item_id === workIds.qBlocked)!;
  const foreignId = "unloaded-foreign-dependency";
  queueChange({ items: host.queue.items.map(i => i.item_id === item.item_id
    ? { ...i, depends_on: [foreignId] }
    : i) });
  writeLocal(`${app.profile.profileId}.dependencies.${item.item_id}.${host.queue.revision}`, "[]");
  const otherQueue: QueueView = {
    project_id: ids.pNotes, revision: 2, paused: true, writer: null,
    items: [{ ...item, item_id: foreignId, task_id: ids.tNotes, position: 0, depends_on: [] }],
  };
  const original = host.query.bind(host);
  const query = vi.spyOn(host, "query").mockImplementation(async q => {
    if (q.kind !== "queue" || q.project_id !== ids.pNotes) return original(q);
    await new Promise(resolve => setTimeout(resolve, 500));
    if (outcome === "failed") throw { code: "internal", message: "Queue read failed" };
    return { kind: "queue", queue: outcome === "loaded" ? otherQueue : { ...otherQueue, revision: 1, items: [] } };
  });
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  const row = screen.getByRole("heading", { name: host.tasks.find(t => t.task_id === item.task_id)!.title }).closest("li")!;
  expect(within(row).getByText(/May be in a queue that hasn’t loaded/)).toBeTruthy();
  const isNotesQuery = (q: Query) => q.kind === "queue" && q.project_id === ids.pNotes;
  expect(query.mock.calls.filter(([q]) => isNotesQuery(q))).toHaveLength(0);
  fireEvent.click(within(row).getByRole("button", { name: "More" }));
  fireEvent.click(within(row).getByRole("button", { name: "What it waits for" }));
  const sheet = within(screen.getByRole("dialog", { name: "What it waits for" }));
  const save = sheet.getByRole<HTMLButtonElement>("button", { name: "Save" });
  expect(save.disabled).toBe(true);
  expect(sheet.getByText(/Checking other project queues/)).toBeTruthy();
  expect(sheet.queryByRole("button", { name: "Remove unavailable dependencies" })).toBeNull();
  await advance(250);
  if (outcome === "newer event") act(() => host.emit({ type: "queue_changed", queue: otherQueue }));
  await advance(900);
  expect(query.mock.calls.filter(([q]) => isNotesQuery(q))).toHaveLength(1);
  expect(sheet.queryByRole("button", { name: "Remove unavailable dependencies" })).toBeNull();
  if (outcome === "failed") {
    expect(sheet.getByText(/Couldn’t check all project queues/)).toBeTruthy();
    expect(save.disabled).toBe(true);
  } else {
    expect(sheet.getByRole<HTMLInputElement>("checkbox", { name: "Tag last week's notes by topic (field-notes)" }).checked).toBe(true);
    expect(save.disabled).toBe(false);
    expect(app.session.state.get().queues[ids.pNotes]?.revision).toBe(2);
  }
});
it("updates the order immediately but never announces withdrawn permission before confirmation", async () => {
  render(<><NextUp route={{ screen: "next_up" }} /><Toasts /></>, { wrapper }); await advance();
  const refused = vi.spyOn(app.session, "command").mockImplementationOnce(() => new Promise((_, reject) => {
    setTimeout(() => reject(new CommandError({ code: "conflict", message: "Order changed elsewhere." }, null)), 400);
  }));
  for (const more of screen.getAllByRole("button", { name: "More" })) fireEvent.click(more);
  const rows = () => [...document.querySelectorAll(".work-queue h2")].map((heading) => heading.textContent);
  const before = rows();
  const move = screen.getAllByRole<HTMLButtonElement>("button", { name: "Move up" }).at(-1)!;
  fireEvent.click(move);
  expect(rows().at(-2)).toBe(before.at(-1));
  expect(screen.getByText("Updating queue…")).toBeTruthy();
  expect(screen.getAllByText(/may still start by itself/).length).toBeGreaterThan(0);
  expect(screen.getAllByRole<HTMLButtonElement>("button", { name: "How it starts" }).every((b) => b.disabled)).toBe(true);
  const projected = app.session.state.get().queues[ids.pTide];
  act(() => app.session.state.set((s) => ({ ...s, lastHeardAt: Date.now() })));
  expect(app.session.state.get().queues[ids.pTide]).toBe(projected);
  fireEvent.click(move);
  expect(rows().at(-3)).toBe(before.at(-1));
  await advance();
  expect(refused).toHaveBeenCalledTimes(1);
  expect(rows()).toEqual(before);
  expect(screen.getByText("Order changed elsewhere.")).toBeTruthy();
  expect(screen.queryByText(/may still start by itself/)).toBeNull();
});

it("keeps start permission unchanged while the computer considers or rejects it", async () => {
  render(<><NextUp route={{ screen: "next_up" }} /><Toasts /></>, { wrapper }); await advance();
  const row = within(screen.getAllByText("Asks you first")[0]!.closest("li")!);
  fireEvent.click(row.getByRole("button", { name: "More" }));
  fireEvent.click(row.getByRole("button", { name: "How it starts" }));
  // Two choices, with the mark on the one it is set to: neither is a button that might only be saying so.
  const choices = within(within(screen.getByRole("dialog")).getByRole("radiogroup", { name: "When its turn comes" }));
  const button = choices.getByRole<HTMLButtonElement>("radio", { name: /^Start by itself/ });
  const ask = choices.getByRole<HTMLButtonElement>("radio", { name: /^Ask me first/ });
  expect([button, ask].map((b) => b.getAttribute("aria-checked"))).toEqual(["false", "true"]);
  vi.spyOn(app.session, "command").mockImplementationOnce(() => new Promise((_, reject) => {
    setTimeout(() => reject(new CommandError({ code: "conflict", message: "Permission not changed." }, null)), 500);
  }));
  fireEvent.click(button);
  expect(button.disabled).toBe(true);
  expect(screen.getByText("Changing it on the computer…")).toBeTruthy();
  expect(ask.getAttribute("aria-checked")).toBe("true");
  expect(row.getByText("Asks you first")).toBeTruthy();
  await advance();
  expect(button.disabled).toBe(false);
  expect(screen.getByText("Permission not changed.")).toBeTruthy();
  expect(ask.getAttribute("aria-checked")).toBe("true");
  expect(row.getByText("Asks you first")).toBeTruthy();
});

it("resumes from Next up's own button at the tap, and puts it back with a toast if the computer refuses", async () => {
  queueChange({ paused: true, pause_reason: "Next up starts paused. Resume it to let tasks start." });
  render(<><NextUp route={{ screen: "next_up" }} /><Toasts /></>, { wrapper }); await advance();
  const refused = vi.spyOn(app.session, "command").mockImplementationOnce(() => new Promise((_, reject) => {
    setTimeout(() => reject(new CommandError({ code: "conflict", message: "Next up changed on the computer." }, null)), 400);
  }));
  fireEvent.click(screen.getByRole("button", { name: "Resume Next up" }));
  await act(async () => { await Promise.resolve(); });
  expect(screen.queryByRole("button", { name: "Resume Next up" })).toBeNull();
  expect(screen.getByText("Resuming…")).toBeTruthy();
  expect(screen.queryByText("Next up running")).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Pause Next up" }).disabled).toBe(false);
  expect(refused.mock.calls.at(-1)?.[0]).toEqual({ command: "queue_resume", project_id: ids.pTide });
  await advance(900);
  expect(screen.getByText(/Next up changed on the computer/).closest(".toast")?.className).toContain("toast--stop");
  expect(screen.getByRole("button", { name: "Resume Next up" })).toBeTruthy();
  expect(app.session.state.get().queues[ids.pTide]?.paused).toBe(true);
});
it("says while paused that the task already running, by name, isn't stopped, and drops that on Resume", async () => {
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  const state = app.session.state.get();
  const running = state.tasks[state.runs[state.queues[ids.pTide]!.writer!]!.task_id]!;
  const said = `“${running.title}” is already running, and pausing doesn’t stop it.`;
  expect(screen.queryByText(said)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Pause Next up" })); await advance();
  expect(screen.getByText("Paused")).toBeTruthy();
  expect(screen.getByText(said)).toBeTruthy();
  expect(screen.queryByText(/admi(tted|ssion)|receipt/i)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Resume Next up" })); await advance();
  expect(screen.queryByText(said)).toBeNull();
});
const starts = (id: string) => window.__sim!.host.queue.items.find((i) => i.item_id === id)!;
it("says when a go-ahead runs out, with its day, and shows one that has run out as asking first", async () => {
  vi.setSystemTime(new Date(2026, 11, 22, 11, 40));
  const tomorrow = new Date(2026, 11, 23, 3, 9).getTime();
  const q = window.__sim!.host.queue;
  queueChange({ items: q.items.map((i) => i.item_id === workIds.qReady ? { ...i, authorization: "auto_start", authorization_expires_at: tomorrow }
    : i.item_id === workIds.qWaiting ? { ...i, authorization: "auto_start", authorization_expires_at: new Date(2026, 9, 1).getTime() }
    : { ...i, authorization: "ask_before_start", authorization_expires_at: undefined }) });
  // Long enough for the screen's own clock, which ticks once a second, to read the set day.
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance(1500);
  const title = (id: string) => app.session.state.get().tasks[starts(id).task_id]!.title;
  const row = (id: string) => within(screen.getAllByText(title(id)).map((t) => t.closest("li")).find((li) => li !== null)!);
  expect(row(workIds.qReady).queryByText("Starts by itself")).toBeNull();
  expect(row(workIds.qReady).getByText(/^Starts by itself until tomorrow at .*3:09.*it asks you first\.$/)).toBeTruthy();
  expect(row(workIds.qWaiting).getByText("Asks you first")).toBeTruthy();
  expect(row(workIds.qWaiting).queryByText(/^Starts by itself/)).toBeNull();
});
it("lets everything waiting start by itself in one tap, the front one last, and carries on when Next up changes under it", async () => {
  const q = window.__sim!.host.queue;
  queueChange({ items: q.items.map((i) => ({ ...i, authorization: "ask_before_start" as const, authorization_expires_at: undefined })) });
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  const command = vi.spyOn(app.session, "command");
  // Another phone changes Next up just as the first one is sent.
  command.mockImplementationOnce(() => new Promise((_, reject) => {
    setTimeout(() => {
      queueChange({ revision: window.__sim!.host.queue.revision + 1 });
      reject(new CommandError({ code: "stale_revision", message: "Next up changed." }, null));
    }, 100);
  }));
  const asked = screen.getByText(/^\d+ tasks here ask you before they start$/);
  expect(screen.getByText(/they run in order without asking you again\. Any that hasn’t started in a week asks you first\./)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Let them all start by themselves" }));
  await advance(50);
  expect(screen.getByText("Setting them to start by themselves…")).toBeTruthy();
  for (let i = 0; i < 12; i++) await advance();
  expect(asked.isConnected && asked.textContent).toBeFalsy();
  const sent = command.mock.calls.map(([body]) => body).filter((b) => b.command === "queue_set_authorization");
  expect(sent.every((b) => b.authorization === "auto_start")).toBe(true);
  // The refused one goes once more, then each of the rest once.
  expect(sent[0]).toEqual(sent[1]);
  const order = sent.slice(1).map((b) => starts(b.item_id).position);
  expect(order).toEqual([...order].sort((a, b) => b - a));
  expect(new Set(order).size).toBe(order.length);
  expect(sent.slice(1).map((b) => starts(b.item_id).authorization)).toEqual(order.map(() => "auto_start"));
  expect(screen.queryByRole("button", { name: "Let them all start by themselves" })).toBeNull();
});
it("explains an initial pause and a Stop pause, shows only the latest queue receipt", async () => {
  queueChange({ paused: true, pause_reason: "Next up starts paused. Resume it to let tasks start." });
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  expect(screen.getByText("Next up starts paused. Resume it to let tasks start.")).toBeTruthy();
  for (let i = 0; i < 3; i++) {
    fireEvent.click(screen.getByRole("button", { name: "Resume Next up" })); await advance();
    queueChange({ paused: true });
  }
  expect(screen.getAllByText("Sent to studio")).toHaveLength(1);
  queueChange({ pause_reason: "Next up paused when you stopped “Writer”, so nothing starts by itself. Resume when you’re ready." });
  expect(screen.getByText(/Next up paused when you stopped/)).toBeTruthy();
});
it("describes running, stopping, unresolved and absent writers accurately", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === host.queue.writer)!;
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  expect(screen.getByText("Waiting for your approval. Other work can start when this task finishes.")).toBeTruthy();
  act(() => host.emit({ type: "run_upserted", run: { ...run, state: "working" } }));
  expect(screen.getByText("Running. This task is changing files.")).toBeTruthy();
  act(() => host.emit({ type: "run_upserted", run: { ...run, state: "stopping" } }));
  expect(screen.getByText("Stopping. The computer is checking what ended.")).toBeTruthy();
  act(() => host.emit({ type: "run_upserted", run: { ...run, state: "reconciliation_required" } }));
  expect(screen.getByText(/It stopped without saying whether it finished/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Check how it went" }));
  expect(app.ui.route()).toMatchObject({ screen: "receipt", taskId: run.task_id });
  act(() => host.emit({ type: "run_upserted", run: { ...run, state: "completed", holds_writer: true } }));
  expect(screen.getByText("This task has ended. The computer is checking that nothing is still changing this project.")).toBeTruthy();
  expect(screen.queryByText("Running. This task is changing files.")).toBeNull();
  act(() => host.emit({ type: "run_upserted", run: { ...run, state: "completed", holds_writer: false } }));
  // Nothing holds the project: the list starts at once, with no line saying so.
  const holding = () => screen.queryByRole("heading", { name: /^(Changing files now|Check this first)$/ });
  expect(holding()).toBeNull();
  queueChange({ writer: "unreported-writer" });
  expect(screen.getByText("The computer hasn’t said what is using this project")).toBeTruthy();
  queueChange({ writer: null });
  act(() => host.emit({ type: "project_upserted", project: { ...host.projects.find(p => p.project_id === ids.pTide)!, active_writer: null } }));
  expect(holding()).toBeNull();
  expect(screen.queryByText(/current task/)).toBeNull();
});
it("opens the task that is changing files from its row", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === host.queue.writer)!;
  const task = app.session.state.get().tasks[run.task_id]!;
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  fireEvent.click(screen.getByRole("button", { name: new RegExp(`^${task.title}`) }));
  expect(app.ui.get().tab).toBe("talk");
  expect(app.ui.get().taskByProject[task.project_id]).toBe(task.task_id);
});
it("ignores unrelated queue revisions and offers one paused start; protects changed requests and unsaved edits", async () => {
  const host = window.__sim!.host;
  const item = host.queue.items.find(i => i.item_id === workIds.qReady)!;
  render(<QueueReview route={{ screen: "review", projectId: ids.pTide, taskId: item.task_id }} itemId={item.item_id} />, { wrapper }); await advance();
  queueChange({ revision: host.queue.revision + 1, paused: true });
  expect(screen.queryByText("The task or queue changed")).toBeNull();
  expect(screen.queryByText(/Your edits are kept/)).toBeNull();
  // An earlier task still waits, so this one can't start yet and the paused
  // note waits until it could.
  expect(screen.getByText("An earlier task is still waiting.")).toBeTruthy();
  expect(screen.queryByText("Only this task will start. The rest of Next up stays paused.")).toBeNull();
  expect(screen.queryByRole("button", { name: "Resume Next up" })).toBeNull();
  expect(screen.getByRole("button", { name: "Start only this task" })).toBeTruthy();
  expect(host.queue.paused).toBe(true);
  fireEvent.change(screen.getByLabelText("Queued prompt"), { target: { value: "My unsaved changes" } });
  queueChange({ revision: host.queue.revision + 1 });
  expect(screen.getByText("The task or queue changed")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Review current request" }));
  fireEvent.change(screen.getByLabelText("Queued prompt"), { target: { value: item.request?.prompt } });
  queueChange({ revision: host.queue.revision + 1, items: host.queue.items.map(i => i.item_id === item.item_id ? { ...i, request: { prompt: "Changed elsewhere", bundle: null } } : i) });
  expect(screen.getByText("The task or queue changed")).toBeTruthy();
});

it("removes Stop receipt ready after the person decides the outcome", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === host.queue.writer)!;
  const task = host.tasks.find(t => t.task_id === run.task_id)!;
  const promise = app.session.command({ command: "stop_task", task_id: task.task_id, force: false }, { label: "Stop task" });
  await advance(1300); await promise;
  act(() => host.emit({ type: "task_upserted", task: { ...task, state: "reconciliation_required" } }));
  render(<NextUp route={{ screen: "next_up" }} />, { wrapper }); await advance();
  expect(screen.getByText("Stop receipt ready")).toBeTruthy();
  act(() => host.emit({ type: "task_upserted", task: { ...task, state: "completed" } }));
  expect(screen.queryByText("Stop receipt ready")).toBeNull();
});
