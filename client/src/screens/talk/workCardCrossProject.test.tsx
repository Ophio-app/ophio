// SPDX-License-Identifier: Apache-2.0

import { act, cleanup, fireEvent, render, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { rememberPr, rememberUsual } from "../../app/launchMemory";
import { UiStore, type Route } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { HostSession } from "../../host/session";
import type { NewWork, WorkNeeds } from "../../protocol/types";
import { Toasts } from "../../design/Toast";
import { RouteProvider } from "../../shell/Screen";
import Review from "./Review";
import { resetPath } from "./pathState";
import Talk from "./Talk";

const feature = "cross_project_work_cards_v1";
const notesPath = "/home/sam/Projects/field-notes/";
const needs = (changes: string, read: string[] = []): WorkNeeds => ({
  changes, read, whole_computer: false, internet: false, local_network: false, desktop: false,
});
const host = () => window.__sim!.host;
const tick = async (ms = 300) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
let app: App;
beforeEach(async () => {
  localStorage.clear(); resetPath(); vi.useFakeTimers();
  window.history.replaceState(null, "", "/?cards=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => {
  cleanup(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose();
  window.history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});
const view = (route: Route = { screen: "talk" }) => render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: route.screen === "talk" ? 0 : 1, active: true, route }}>
  {route.screen === "review" ? <Review route={route} /> : <Talk route={{ screen: "talk" }} />}</RouteProvider><Toasts /></AppProvider>);
const open = async (chatId: string, runId: string, suggestions: NewWork[]) => {
  host().runs.find((r) => r.run_id === runId)!.outcome!.report!.new_work = suggestions;
  app.ui.selectProject(ids.pTide);
  app.ui.selectTask(ids.pTide, chatId);
  view(); await tick(900); seeConversation();
};
const card = () => document.querySelector<HTMLElement>(".work-cards")!;
const noteTask: NewWork = { mode: "work", title: "Update the field notes", brief: "Update the README in field-notes.", needs: needs(notesPath) };
const noteFix: NewWork = { ...noteTask, issue: 219, title: "Fix the notes issue", brief: "Fix issue #219 in field-notes." };
const reviewer = { harness: "codex" as const, model: null, effort: null };
const configureNotes = (mode: "through_merge" | "drafts", warning_answered: boolean) => {
  const settings = host().github.settings.get(ids.pTide)!;
  host().github.connectedProjects.add(ids.pNotes);
  host().github.settings.set(ids.pNotes, { ...settings, mode, warning_answered, workflow: { ...settings.workflow, review_with: reviewer } });
};
const creates = (calls: readonly [Parameters<HostSession["command"]>[0], ...unknown[]][]) =>
  calls.map(([b]) => b).filter((b) => b.command === "create_task");

it("one-tap starts on the named target with the chat's agent and the target's own writer and pull request habit", async () => {
  configureNotes("drafts", true);
  rememberPr(app.profile.profileId, ids.pNotes, false);
  const query = vi.spyOn(app.session, "query");
  expect(app.session.state.get().queues[ids.pNotes]).toBeUndefined();
  await open(ids.tOneCard, ids.rOneCard, [noteTask]);
  expect(within(card()).getByText(/^Changes files in field-notes\. /)).toBeTruthy();
  expect(within(card()).queryByText(/More than usual/)).toBeNull();
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Start" })); await tick(900);
  // The chat uses Claude Code; field-notes' own default agent is Codex.
  expect(creates(command.mock.calls)).toEqual([expect.objectContaining({ project_id: ids.pNotes, harness: "claude_code", model: "claude-opus-5-5",
    placement: { mode: "start_now" }, origin: { chat: ids.tOneCard, run: ids.rOneCard, index: 0 } })]);
  expect(creates(command.mock.calls)[0]?.github).toBeFalsy();
  expect(query.mock.calls.some(([q]) => q.kind === "queue" && q.project_id === ids.pNotes)).toBe(false);
  expect(Object.values(app.session.state.get().tasks).find((t) => t.origin?.chat === ids.tOneCard)?.project_id).toBe(ids.pNotes);
});

it("one-tap starts an issue with the target project's saved reviewer", async () => {
  configureNotes("drafts", true);
  await open(ids.tOneCard, ids.rOneCard, [noteFix]);
  expect(within(card()).getByText(/on its own branch and opens a pull request\. The project’s reviewer checks it\./)).toBeTruthy();
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Start" })); await tick(900);
  expect(creates(command.mock.calls)[0]).toMatchObject({ project_id: ids.pNotes, github: { type: "issue", number: 219, review_with: reviewer } });
  expect(Object.values(app.session.state.get().tasks).find((t) => t.origin?.chat === ids.tOneCard)?.github?.check_with).toEqual(reviewer);
});

it.each([undefined, 219])("starts a read-only plan in the destination (issue %s)", async (issue) => {
  configureNotes("drafts", true);
  rememberUsual(app.profile.profileId, ids.pNotes, "fix", { harness: "claude_code", model: null, effort: null });
  const title = issue ? "Plan the issue fix" : "Plan the notes update";
  await open(ids.tOneCard, ids.rOneCard, [{ ...noteTask, title, mode: "plan", issue }]);
  // Where it runs is said first, before the tap.
  expect(within(card()).getByText(`${issue ? "Plans a fix for issue #219" : "Plans it"} in field-notes and changes nothing until you decide.`)).toBeTruthy();
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Start" })); await tick(900);
  const requests = creates(command.mock.calls);
  expect(requests).toHaveLength(1);
  expect(requests[0]).toMatchObject({ project_id: ids.pNotes, mode: "plan" });
  expect(requests[0]?.access ?? null).toBeNull();
  expect(requests[0]?.github ?? null).toEqual(issue ? { type: "issue", number: issue, review_with: reviewer } : null);
  expect(Object.values(app.session.state.get().tasks).find((t) => t.origin?.chat === ids.tOneCard))
    .toMatchObject({ project_id: ids.pNotes, mode: "plan" });
  expect(app.session.state.get().projects[ids.pNotes]?.active_writer).toBeNull();
});

it("uses the target's read access, not the source chat's", async () => {
  await open(ids.tOneCard, ids.rOneCard, [{ ...noteTask, mode: "ask", needs: needs(" field-notes ", ["/home/sam/Projects/garden-planner/"]) }]);
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Start" })); await tick(900);
  expect(creates(command.mock.calls)[0]).toMatchObject({ project_id: ids.pNotes, mode: "ask", access: {
    read: [ids.pNotes, ids.pGarden], write: [], whole_read: false, whole_write: false, internet: false, local_network: false,
  } });
});

it("falls back to the intended project's Review if the connected host has no cross-project one-tap support", async () => {
  act(() => app.session.state.set((s) => ({ ...s, capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter((f) => f !== feature) } })));
  await open(ids.tOneCard, ids.rOneCard, [noteFix]);
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Review" })); await tick();
  expect(creates(command.mock.calls)).toHaveLength(0);
  expect(app.ui.route()).toMatchObject({ screen: "review", projectId: ids.pNotes });
  expect(app.ui.draft(ids.pNotes, null)?.review?.proposalGithub).toEqual({ type: "issue", number: 219 });
});

it("an older host returns to the chat's project in Review, not one-tap, after a foreign step", async () => {
  act(() => app.session.state.set((s) => ({ ...s, capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter((f) => f !== feature) } })));
  await open(ids.tSet, ids.rSet, [noteTask,
    { title: "Prepare the API change", mode: "work", brief: "Prepare the API change in tidewater-api.", after: 0 },
  ]);
  const add = () => within(document.querySelector<HTMLElement>(".review-foot")!).getByRole<HTMLButtonElement>("button", { name: "Add to Next up" });
  fireEvent.click(within(card()).getByRole("button", { name: "Review tasks" })); await tick();
  cleanup(); view(app.ui.route()); await tick(900);
  fireEvent.click(add()); await tick(1500);
  expect(app.ui.route()).toEqual({ screen: "talk" });
  const before = Object.values(app.session.state.get().tasks).find((t) => t.origin?.chat === ids.tSet)!;
  // Its own project was free and its Next up had never been paused, so it started.
  expect(before.state).toBe("working");
  cleanup(); view(); await tick(900);
  fireEvent.click(within(card()).getByRole("button", { name: "Review next task" })); await tick();
  cleanup(); view(app.ui.route()); await tick(900);
  expect(add().disabled).toBe(true);
  expect(document.body.textContent).toContain("Wait for “Update the field notes” to finish");
  act(() => host().touchTask(before.task_id, { state: "completed" })); await tick();
  expect(add().disabled).toBe(false);
});

it("opens Review for the target's merge warning, then queues the cross-project rest without resuming a paused queue", async () => {
  configureNotes("through_merge", false);
  const tide = host().github.settings.get(ids.pTide)!;
  host().github.settings.set(ids.pTide, { ...tide, warning_answered: true, workflow: { ...tide.workflow, review_with: undefined } });
  const settings = host().github.settings.get(ids.pNotes)!;
  // The queues exist on the computer, but a fresh phone has neither in its
  // projection. Don’t emit queue events just to make the card work.
  host().talk.put({ project_id: ids.pNotes, revision: 1, paused: false, writer: null, items: [] }, false);
  host().talk.put({ project_id: ids.pGarden, revision: 1, paused: true, writer: null, items: [] }, false);
  expect(app.session.state.get().queues[ids.pNotes]).toBeUndefined();
  expect(app.session.state.get().queues[ids.pGarden]).toBeUndefined();
  await open(ids.tSet, ids.rSet, [noteFix,
    { title: "Record the API change", mode: "work", brief: "Record the change in tidewater-api.", after: 0 },
    { title: "Update the planner", mode: "work", brief: "Update the release checklist.", needs: needs("garden-planner"), after: 1 },
  ]);
  expect(within(card()).getByText("This project merges by itself. Confirm that in Review first.")).toBeTruthy();
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(within(card()).getByRole("button", { name: "Review tasks" })); await tick();
  expect(app.ui.route()).toMatchObject({ screen: "review", projectId: ids.pNotes });
  expect(app.ui.draft(ids.pNotes, null)?.review).toMatchObject({ origin: { chat: ids.tSet, run: ids.rSet, index: 0, reviewed: true }, placement: "queue" });
  cleanup(); view(app.ui.route()); await tick(900);
  const create = () => within(document.querySelector<HTMLElement>(".review-foot")!).getByRole<HTMLButtonElement>("button", { name: "Add to Next up" });
  expect(create().disabled).toBe(true);
  // The setting belongs to the destination, not the chat's GitHub project.
  act(() => {
    host().github.settings.set(ids.pNotes, { ...settings, warning_answered: true });
    host().emit({ type: "github_changed", project_id: ids.pNotes });
  }); await tick(900);
  fireEvent.click(create()); await tick(1500);
  expect(creates(command.mock.calls)[0]).toMatchObject({ project_id: ids.pNotes, github: { type: "issue", number: 219, review_with: reviewer } });
  expect(app.ui.draft(ids.pNotes, null)?.attempt?.detail).toBeUndefined();
  expect(app.ui.route()).toEqual({ screen: "talk" });
  expect(app.ui.get().taskByProject[ids.pTide]).toBe(ids.tSet);
  cleanup(); view(); await tick(900);
  const rest = within(card()).getByRole("button", { name: "Start the rest" });
  act(() => { fireEvent.click(rest); fireEvent.click(rest); }); await tick(1800);
  const commands = creates(command.mock.calls);
  expect(commands.map((b) => b.origin?.index)).toEqual([0, 1, 2]);
  expect(commands.slice(1)).toMatchObject([
    { project_id: ids.pTide, placement: { mode: "queue", authorization: "auto_start" } },
    // Its Next up is paused: it keeps its go-ahead there, for when that is resumed.
    { project_id: ids.pGarden, placement: { mode: "queue", authorization: "auto_start" } },
  ]);
  expect(commands[2]?.github).toBeFalsy();
  expect(command.mock.calls.some(([b]) => b.command === "resume_task" || b.command === "send_message")).toBe(false);
  const { tasks, queues } = app.session.state.get();
  expect(queues[ids.pGarden]?.paused).toBe(true);
  const made = Object.values(tasks).filter((t) => t.origin?.chat === ids.tSet).sort((a, b) => a.origin!.index - b.origin!.index);
  expect(made.map((t) => t.project_id)).toEqual([ids.pNotes, ids.pTide, ids.pGarden]);
  const [first, second, third] = made.map((t) => queues[t.project_id]?.items.find((item) => item.task_id === t.task_id));
  expect(second?.depends_on).toEqual([first?.item_id]);
  expect(third?.depends_on).toEqual([second?.item_id]);
});

it("waits for missing queues before offering Start all and keeps newer queue events over late replies", async () => {
  const running = { project_id: ids.pNotes, revision: 1, paused: false, writer: null, items: [] };
  host().talk.put(running, false);
  const realQuery = app.session.query.bind(app.session);
  let release = () => {};
  const delayed = new Promise<void>((resolve) => { release = resolve; });
  const query = vi.spyOn(app.session, "query").mockImplementation((q) =>
    q.kind === "queue" && q.project_id === ids.pNotes
      ? realQuery(q).then(async (answer) => { await delayed; return answer; })
      : realQuery(q));
  await open(ids.tSet, ids.rSet, [noteTask, { ...noteTask, title: "Check the field notes", mode: "ask", after: 0 }]);
  const set = within(card());
  expect(set.queryByRole("button", { name: "Start all" })).toBeNull();
  expect(set.getByText(/Next up’s state isn’t known/)).toBeTruthy();
  fireEvent.click(set.getByRole("button", { name: /^2 tasks, in order/ }));
  await tick();
  expect(query.mock.calls.filter(([q]) => q.kind === "queue" && q.project_id === ids.pNotes)).toEqual([[{ kind: "queue", project_id: ids.pNotes }]]);

  act(() => host().talk.put({ ...running, revision: 2, paused: true }));
  await tick();
  await act(async () => { release(); });
  expect(app.session.state.get().queues[ids.pNotes]).toMatchObject({ revision: 2, paused: true });
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(set.getByRole("button", { name: "Start all" })); await tick(1500);
  expect(creates(command.mock.calls)).toHaveLength(2);
  expect(creates(command.mock.calls).map((b) => b.placement)).toEqual([
    { mode: "queue", position: null, authorization: "auto_start" },
    { mode: "queue", position: null, authorization: "auto_start" },
  ]);
  expect(app.session.state.get().queues[ids.pNotes]?.paused).toBe(true);
});

it("starts the rest of six path-routed tasks after the reviewed task that is already working", async () => {
  const source = ids.pTide;
  const destination = ids.pNotes;
  const sourcePath = host().projects.find((p) => p.project_id === source)!.host_path;
  const titles = ["Build handoffs", "Verify handoffs", "Finish trust screens", "Exchange contributions", "Review submissions", "Record credit"];
  const suggestions = titles.map((title, index): NewWork => {
    const elsewhere = index > 0 && index < 5;
    return {
      title, brief: `Do ${title}`, mode: "work", after: index > 0 ? index - 1 : undefined,
      needs: { ...needs(elsewhere ? notesPath : "", [elsewhere ? sourcePath : notesPath]),
        changes: elsewhere ? notesPath : null, internet: true },
    };
  });
  const chat = host().tasks.find((t) => t.task_id === ids.tSet)!;
  const turn = host().runs.find((r) => r.run_id === ids.rSet)!;
  const firstTask = "0192f7a1-0000-7000-8000-0000000002aa";
  const firstRun = "0192f7a1-0000-7000-8000-0000000003aa";
  // The earlier Review started immediately, not from a queue entry.
  act(() => {
    host().tasks.unshift({ ...chat, task_id: firstTask, title: titles[0]!, conversation: false,
      mode: "work", state: "working", current_run: firstRun,
      origin: { chat: ids.tSet, run: ids.rSet, index: 0, reviewed: true } });
    host().runs.unshift({ ...turn, task_id: firstTask, run_id: firstRun, state: "working", outcome: null, ended_at: null });
    host().emit({ type: "task_upserted", task: host().tasks[0]! });
    host().emit({ type: "run_upserted", run: host().runs[0]! });
    host().talk.put({ project_id: source, revision: 1, paused: false, writer: firstRun, items: [] });
    host().talk.put({ project_id: destination, revision: 1, paused: false, writer: null, items: [] }, false);
  });
  rememberPr(app.profile.profileId, source, false);
  rememberPr(app.profile.profileId, destination, false);
  expect(app.session.state.get().queues[destination]).toBeUndefined();
  await open(ids.tSet, ids.rSet, suggestions);
  const set = within(card());
  expect(set.getByRole("button", { name: /^6 tasks, in order/ })).toBeTruthy();
  expect(set.getByText("Also works in field-notes.")).toBeTruthy();
  expect(set.getByText(/6 ask for more than usual/)).toBeTruthy();
  expect(set.queryByRole("button", { name: "Review next task" })).toBeNull();
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(set.getByRole("button", { name: "Start the rest" })); await tick(2400);
  const submitted = creates(command.mock.calls);
  expect(submitted.map((c) => c.origin?.index)).toEqual([1, 2, 3, 4, 5]);
  expect(submitted.map((c) => c.project_id)).toEqual([destination, destination, destination, destination, source]);
  expect(submitted.map((c) => c.placement)).toEqual(Array(5).fill({ mode: "queue", position: null, authorization: "auto_start" }));
  const { tasks, queues } = app.session.state.get();
  const ordered = Object.values(tasks).filter((t) => t.origin?.chat === ids.tSet).sort((a, b) => a.origin!.index - b.origin!.index);
  expect(ordered).toHaveLength(6);
  expect(ordered.slice(1).every((t) => t.current_run == null)).toBe(true);
  const items = ordered.map((t) => queues[t.project_id]?.items.find((i) => i.task_id === t.task_id));
  expect(items[0]?.state).toEqual({ state: "started", run_id: firstRun });
  for (let k = 1; k < items.length; k++) {
    expect(items[k]?.depends_on).toEqual([items[k - 1]?.item_id]);
    expect(items[k]?.state.state).toBe("blocked");
  }
});
