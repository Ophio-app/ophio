// SPDX-License-Identifier: Apache-2.0
//
// Summary mode when a chat needs the person: one thing on screen at a time,
// in order, each leaving as it is dealt with, and nothing lost on the way.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { Toasts } from "../../design/Toast";
import { flowIds, seedFlow } from "../../dev/sim/flow";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { openMore, seeConversation, showFull } from "../../dev/sim/showFull";
import { CommandError, HostSession } from "../../host/session";
import type { AttentionItem, Run, RunOutcome, Task } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { isTaskRunning } from "../../state/projection";
import { resetAnswering } from "../work/answering";
import { needsYou } from "../work/needsYou";
import { resetSetAside, setAsideStore } from "../work/setAside";
import { chatPath, stepSize, type PathStep } from "./path";
import { nextNeed } from "./PathBar";
import { markSettled, resetPath, suggestionKey } from "./pathState";
import Talk from "./Talk";

let app: App;
const host = () => window.__sim!.host;
const tick = async (ms = 600) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear(); resetSetAside(); resetAnswering(); resetPath();
  window.history.replaceState(null, "", "/?cards=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  act(() => {
    seedFlow(host());
    // Nothing else changes files in the project.
    const project = { ...host().projects.find((p) => p.project_id === ids.pTide)!, active_writer: null };
    host().projects = host().projects.map((p) => p.project_id === ids.pTide ? project : p);
    host().emit({ type: "project_upserted", project });
  });
  await tick();
});
afterEach(() => {
  cleanup(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose();
  window.history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks();
});

const state = () => app.session.state.get();
const stepsOf = (id: string) => chatPath(state(), state().tasks[id]!);
const kinds = (steps: PathStep[]) => steps.map((x) => (x.kind === "suggested" ? x.form : x.kind));
const runOf = (id: string): Run => host().runs.find((r) => r.run_id === state().tasks[id]!.current_run)!;
/** The computer changes a chat's latest turn. */
const change = async (id: string, run: Partial<Run>, outcome?: Partial<RunOutcome>) => {
  const was = runOf(id), next = { ...was, ...run, ...(outcome && { outcome: { ...was.outcome!, ...outcome } }) };
  host().runs = host().runs.map((r) => (r === was ? next : r));
  act(() => host().emit({ type: "run_upserted", run: next }));
  await tick();
};
/** A later turn in the same chat. */
const nextTurn = async (id: string, run: Partial<Run>) => {
  const was = runOf(id);
  const next: Run = { ...was, run_id: was.run_id.replace(/.$/, "f"), admitted_at: Date.now(), ended_at: Date.now(), chat_report: false, ...run };
  const task: Task = { ...host().tasks.find((t) => t.task_id === id)!, current_run: next.run_id, state: next.state === "completed" ? "completed" : "working" };
  host().runs.push(next); host().tasks = host().tasks.map((t) => (t.task_id === id ? task : t));
  act(() => { host().emit({ type: "run_upserted", run: next }); host().emit({ type: "task_upserted", task }); });
  await tick();
  return next;
};
const report = (over: Partial<NonNullable<RunOutcome["report"]>>) => ({ status: "done" as const, questions: [], remaining: [], new_work: [], ...over });

/** The same for its record in the list of tasks. */
const setTask = async (id: string, over: Partial<Task>) => {
  const task: Task = { ...host().tasks.find((t) => t.task_id === id)!, ...over };
  host().tasks = host().tasks.map((t) => (t.task_id === id ? task : t));
  act(() => host().emit({ type: "task_upserted", task }));
  await tick();
};
/** The turn Øphio has the agent take to report on the tasks it started. */
const reportTurn = (id: string, at: string, reported: string[] = [], over: Partial<Run> = {}) => nextTurn(id, {
  run_id: runOf(id).run_id.replace(/.$/, at), admitted_at: Date.now(), state: "completed", failure: undefined, chat_report: true,
  reported: reported.map((task_id) => ({ task_id, run_id: runOf(task_id).run_id })), outcome: { ...runOf(flowIds.settled).outcome!, summary: "Here is where it stands.", report: report({}) }, ...over });
/** Something the computer raises about a task. */
const alerted = async (id: string, over: Partial<AttentionItem> = {}) => {
  const item: AttentionItem = { ...host().attention.find((a) => a.approval_id === ids.aTest)!, attention_id: ids.atApproval.replace(/.$/, "9"), kind: "reconciliation_required",
    title: state().tasks[id]!.title, body: null, task_id: id, run_id: runOf(id).run_id, approval_id: null, created_at: Date.now(), resolved_at: null, ...over };
  host().attention = [...host().attention.filter((a) => a.attention_id !== item.attention_id), item];
  act(() => host().emit({ type: "attention_upserted", item }));
  await tick();
  return item;
};

/** A turn at work stops to ask for permission. */
const permission = async (id: string, n: number) => {
  const { run_id } = runOf(id), { project_id } = state().tasks[id]!, approval_id = ids.aTest.replace(/.$/, String(n + 5));
  act(() => host().ask({ ...host().approvals.find((a) => a.approval_id === ids.aTest)!, approval_id, run_id, task_id: id, project_id, requested_at: Date.now() + n }, {
    ...host().attention.find((a) => a.approval_id === ids.aTest)!, attention_id: ids.atApproval.replace(/.$/, String(n + 5)), task_id: id, run_id, approval_id }));
  await tick();
};

async function chat(id: string) {
  app.ui.selectProject(ids.pTide);
  act(() => app.ui.selectTask(ids.pTide, id));
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", route: { screen: "talk" }, depth: 0, active: true }}>
    <Talk route={{ screen: "talk" }} /></RouteProvider><Toasts /></AppProvider>);
  await tick(900);
}
const path = () => within(screen.getByRole("region", { name: "What needs you" }));
const heading = () => path().getAllByRole("heading", { level: 2 })[0]!.textContent;
/** A finger, not a key: what a leftover tap is. */
const tap = (el: HTMLElement) => fireEvent.click(el, { detail: 1 });
const button = (name: string | RegExp) => path().getByRole("button", { name });
const messages = (command: { mock: { calls: unknown[][] } }) => command.mock.calls.map((c) => c[0] as { command: string; text?: string; task_id?: string })
  .filter((c) => ["send_message", "resume_task", "queue_continuation"].includes(c.command));

// ---- what the steps are

it("puts a chat's own questions first, then its tasks' questions, then each suggestion", () => {
  const { steps } = stepsOf(ids.tCards);
  const order = kinds(steps);
  expect(order.filter((k) => k === "task")).toHaveLength(3);
  expect(order.lastIndexOf("questions")).toBeLessThan(order.indexOf("task"));
  expect(kinds(stepsOf(flowIds.asks).steps)).toEqual(["questions"]);
  expect(stepSize(stepsOf(flowIds.asks).steps[0]!)).toBe(2);
});

it("keeps a set of tasks that build on each other together, as one step", () => {
  expect(kinds(stepsOf(ids.tSet).steps)).toEqual(["set"]);
});

it("brings in the question of a task the chat started, and says nothing about its other work", () => {
  const { steps } = stepsOf(flowIds.going);
  expect(kinds(steps)).toEqual(["questions"]);
  expect(steps[0]!.kind === "questions" && steps[0]!.task.task_id).toBe(flowIds.stuck);
});

it("has nothing for a finished chat, one at work, a task, or a phone that may not act", () => {
  for (const id of [flowIds.settled, flowIds.working, flowIds.stuck]) expect(stepsOf(id).steps).toEqual([]);
  const asks = state().tasks[flowIds.asks]!;
  expect(chatPath({ ...state(), grants: { ...state().grants!, tasks: false } }, asks).steps).toEqual([]);
  expect(chatPath(state(), { ...asks, state: "archived" }).steps).toEqual([]);
});

it("keeps a question and suggestions open when Øphio only had the agent report back since", async () => {
  await change(flowIds.asks, {}, { report: report({ status: "needs_you", questions: ["Which day should it go out?"], new_work: host().runs.find((r) => r.run_id === ids.rOneCard)!.outcome!.report!.new_work }) });
  expect(kinds(stepsOf(flowIds.asks).steps)).toEqual(["questions", "task"]);
  await nextTurn(flowIds.asks, { chat_report: true, outcome: { ...runOf(flowIds.asks).outcome!, summary: "The other task is done.", report: report({}) } });
  expect(kinds(stepsOf(flowIds.asks).steps)).toEqual(["questions", "task"]);
  // The person's own next message moves the chat past both.
  await nextTurn(flowIds.asks, { run_id: runOf(flowIds.asks).run_id.replace(/.$/, "e"), admitted_at: Date.now() + 1, outcome: { ...runOf(flowIds.asks).outcome!, report: report({}) } });
  expect(stepsOf(flowIds.asks).steps).toEqual([]);
});

it("keeps failed work of a task until it is tried again, however often the agent reports since", async () => {
  await change(flowIds.stuck, { state: "failed", failure: "The disk was full." }, { report: report({}) });
  await setTask(flowIds.stuck, { state: "failed" });
  await reportTurn(flowIds.going, "a", [flowIds.stuck]);
  const [step] = stepsOf(flowIds.going).steps;
  expect(step).toMatchObject({ kind: "ending", task: { task_id: flowIds.stuck } });
  await reportTurn(flowIds.going, "b");
  expect(stepsOf(flowIds.going).steps.map((x) => x.key)).toEqual([step!.key]);
  await reportTurn(flowIds.going, "c", [flowIds.stuck]);
  // Reported twice, asked once, and the same step throughout.
  expect(stepsOf(flowIds.going).steps.map((x) => x.key)).toEqual([step!.key]);
  // Tried again, it is the new run's to end.
  await nextTurn(flowIds.stuck, { state: "working", ended_at: null });
  expect(stepsOf(flowIds.going).steps).toEqual([]);
});

it("lets failed work go once the person has written since, or it is days old", async () => {
  await change(flowIds.stuck, { state: "failed", failure: "The disk was full." }, { report: report({}) });
  await setTask(flowIds.stuck, { state: "failed" });
  await reportTurn(flowIds.going, "a", [flowIds.stuck]);
  const reported = runOf(flowIds.going);
  await reportTurn(flowIds.going, "b");
  expect(kinds(stepsOf(flowIds.going).steps)).toEqual(["ending"]);
  const old = { ...reported, admitted_at: Date.now() - 4 * 86_400_000, ended_at: Date.now() - 4 * 86_400_000 };
  const s = state(), first = Object.values(s.runs).filter((r) => r.task_id === flowIds.going && !r.chat_report);
  expect(kinds(chatPath({ ...s, runs: { ...s.runs, [old.run_id]: old, ...Object.fromEntries(first.map((r) => [r.run_id, { ...r, admitted_at: old.admitted_at - 1 }])) } }, s.tasks[flowIds.going]!).steps)).toEqual([]);
  await nextTurn(flowIds.going, { run_id: reported.run_id.replace(/.$/, "d") });
  expect(stepsOf(flowIds.going).steps).toEqual([]);
});

it("keeps a chat's own failed turn when only a report came after it, until the person writes", async () => {
  const [step] = stepsOf(flowIds.failed).steps;
  expect(step!.kind).toBe("ending");
  await reportTurn(flowIds.failed, "a");
  expect(stepsOf(flowIds.failed).steps.map((x) => x.key)).toEqual([step!.key]);
  await nextTurn(flowIds.failed, { run_id: runOf(flowIds.failed).run_id.replace(/.$/, "b"), state: "completed", failure: undefined, outcome: { ...runOf(flowIds.settled).outcome! } });
  expect(stepsOf(flowIds.failed).steps).toEqual([]);
});

it("keeps the questions on a page when only a report came after the turn that showed it", async () => {
  const run = runOf(flowIds.settled);
  act(() => host().emit({ type: "timeline_appended", task_id: flowIds.settled, item: { seq: host().seq + 1, at: Date.now(), run_id: run.run_id,
    item: { kind: "shown", shown: { what: "preview", preview_id: "colors", artifact_id: null, port: 4100, path: "/", questions: [{ id: "accent", ask: "Which color?", options: [{ id: "blue", label: "Blue" }], other: false, many: false }], caption: "Two colors to choose from" } as never } } }));
  await tick();
  const [step] = stepsOf(flowIds.settled).steps;
  expect(step!.kind).toBe("page");
  await reportTurn(flowIds.settled, "a");
  expect(stepsOf(flowIds.settled).steps.map((x) => x.key)).toEqual([step!.key]);
});

/** The turn shows a page that asks something; where that is on the timeline. */
const asksOnPage = async (id: string, preview_id: string, ask: string) => {
  const seq = host().seq + 1;
  act(() => host().emit({ type: "timeline_appended", task_id: id, item: { seq, at: Date.now(), run_id: runOf(id).run_id, item: { kind: "shown", shown: {
    what: "preview", preview_id, label: "Colors", url: "http://127.0.0.1:4100", note: null, questions: [{ id: "accent", ask, options: [{ id: "blue", label: "Blue" }], other: false, many: false }] } as never } } }));
  await tick();
  return seq;
};

it("drops a page's questions once the person's message joined the turn, and asks those that come after it", async () => {
  const id = flowIds.settled;
  await asksOnPage(id, "colors", "Which color?");
  expect(kinds(stepsOf(id).steps)).toEqual(["page"]);
  // The agent went on with another agent's reply: it still asks.
  await change(id, { ended_at: Date.now() });
  expect(kinds(stepsOf(id).steps)).toEqual(["page"]);
  await change(id, { answered_by: host().seq });
  expect(stepsOf(id).steps).toEqual([]);
  const seq = await asksOnPage(id, "sizes", "Which size?");
  expect(stepsOf(id).steps).toMatchObject([{ kind: "page", page: { seq, shown: { preview_id: "sizes" } } }]);
  // The same page shown again with a question is asked again.
  await asksOnPage(id, "colors", "Which color now?");
  expect(stepsOf(id).steps.map((x) => x.kind === "page" && x.page.shown.what === "preview" && x.page.shown.preview_id)).toEqual(["sizes", "colors"]);
});

it("asks what a turn asks after the person's message joined it as a step of its own, led by what it said", async () => {
  const id = flowIds.asks;
  await chat(id);
  tap(button("Skip these questions")); await tick();
  expect(stepsOf(id).steps).toEqual([]);
  await change(id, { answered_by: host().seq }, { summary: "The page is live.", report: report({ status: "needs_you", questions: ["Shall I tell the team?"] }) });
  expect(stepsOf(id)).toMatchObject({ steps: [{ kind: "questions", questions: [{ text: "Shall I tell the team?" }] }], skipped: [] });
  expect(path().getByText("The page is live.")).toBeTruthy();
  tap(button("Skip")); await tick();
  expect(stepsOf(id)).toMatchObject({ steps: [], skipped: [`${runOf(id).run_id}@${runOf(id).answered_by}`] });
});

it("keeps a pull request that needs the person through a later report", async () => {
  const github = { ...host().tasks.find((t) => t.github?.pr)!.github!, review: undefined, stage: "ready" };
  await setTask(flowIds.stuck, { github: { ...github, pr: { ...github.pr!, state: "open", conflict: true } } as Task["github"] });
  await change(flowIds.stuck, {}, { report: report({}) });
  await reportTurn(flowIds.going, "a", [flowIds.stuck]);
  expect(stepsOf(flowIds.going).steps).toMatchObject([{ kind: "look", title: "Merge conflict" }]);
  await reportTurn(flowIds.going, "b");
  expect(stepsOf(flowIds.going).steps).toMatchObject([{ kind: "look", title: "Merge conflict" }]);
});

it("gives a task cut off by a restart one step that says what it needs and opens it", async () => {
  await change(flowIds.building, { state: "reconciliation_required" });
  await setTask(flowIds.building, { state: "reconciliation_required" });
  await alerted(flowIds.building);
  await alerted(flowIds.building, { attention_id: ids.atApproval.replace(/.$/, "8"), title: "It may have stopped" });
  await reportTurn(flowIds.going, "a", [flowIds.building]);
  // Two alerts and a report about the same thing are one decision, and the
  // other task's question is still asked.
  expect(kinds(stepsOf(flowIds.going).steps)).toEqual(["questions", "look"]);
  await chat(flowIds.going);
  tap(button("Skip")); await tick();
  expect(path().getByRole("button", { name: `From “${state().tasks[flowIds.building]!.title}”` })).toBeTruthy();
  expect(path().getByText("It stopped without saying whether it finished")).toBeTruthy();
  expect(path().getByText(/^Look it over and say how it went\./)).toBeTruthy();
  const push = vi.spyOn(app.ui, "push");
  tap(button("Open task"));
  expect(push).toHaveBeenCalledWith(expect.objectContaining({ screen: "receipt", taskId: flowIds.building }));
});

it("still asks a task's own question while something else about it is open", async () => {
  await alerted(flowIds.stuck, { child_id: "helper-1", body: "Open this task’s conversation on the computer and check the helper." } as Partial<AttentionItem>);
  expect(kinds(stepsOf(flowIds.going).steps)).toEqual(["questions", "look"]);
});

it("doesn't say nothing else needs the person while a task of the chat does", async () => {
  await change(flowIds.stuck, {}, { report: report({}) });
  expect(stepsOf(flowIds.going).steps).toEqual([]);
  await permission(flowIds.building, 1);
  const s = { ...state(), grants: { ...state().grants!, approvals: false } };
  expect(chatPath(s, s.tasks[flowIds.going]!).steps).toEqual([]);
  expect(nextNeed(s, flowIds.going)).toMatchObject({ taskId: flowIds.building });
});

// ---- working through them

it("stays on the question being answered when something newer needs the person", async () => {
  await chat(flowIds.going);
  tap(button("In your own words"));
  const asks = path().getByRole("textbox") as HTMLTextAreaElement;
  act(() => asks.focus());
  fireEvent.change(asks, { target: { value: "Keep them for a we" } });
  await permission(flowIds.building, 1);
  expect(stepsOf(flowIds.going).steps[0]!.kind).toBe("request");
  expect(heading()).toBe("Question, 1 of 2");
  expect(document.activeElement).toBe(path().getByRole("textbox"));
  expect(path().getByDisplayValue("Keep them for a we")).toBeTruthy();
  // What came up is next, once this one is dealt with.
  tap(button("Skip")); await tick();
  expect(heading()).toBe("Permission needed, 2 of 2");
});

it("stays on a question when another task asks one later", async () => {
  await chat(flowIds.going);
  const before = stepsOf(flowIds.going).steps[0]!.key;
  await change(flowIds.building, { state: "completed", ended_at: Date.now(), outcome: { ...runOf(flowIds.asks).outcome!, report: report({ status: "needs_you", questions: ["Keep the old charts?"] }) } });
  await setTask(flowIds.building, { state: "completed" });
  expect(stepsOf(flowIds.going).steps.map((x) => x.key)).toHaveLength(2);
  expect(stepsOf(flowIds.going).steps[0]!.key).not.toBe(before);
  expect(path().queryByText("Keep the old charts?")).toBeNull();
  expect(heading()).toBe("Question, 1 of 2");
  // The step they are on can still be put last or skipped, and undone.
  tap(button("Skip")); await tick();
  expect(path().getByText("Keep the old charts?")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Undo" })); await tick();
  expect(path().queryByText("Keep the old charts?")).toBeNull();
});

it("shows one question at a time with what was said, and sends the answers together", async () => {
  await chat(flowIds.asks);
  const command = vi.spyOn(app.session, "command");
  expect(heading()).toBe("Question, 1 of 2");
  expect(path().getByText(/Sign-in works with a code sent by email/)).toBeTruthy();
  expect(path().queryByText(/Create the sender address/)).toBeNull();
  // Nothing else competes: no message box, model line, or conversation.
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(document.querySelector(".chat-head__model")).toBeNull();
  expect(screen.queryByRole("list", { name: "Conversation" })).toBeNull();
  tap(button("Do what it suggests"));
  expect(heading()).toBe("Question, 2 of 2");
  expect(messages(command)).toHaveLength(0);
  // The question leads now, with what was said still open under it.
  const said = path().getByText(/Sign-in works with a code/);
  expect(path().getByText(/Create the sender address/).compareDocumentPosition(said)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
  await tick();
  tap(button("I’ve done it"));
  await tick(100);
  const sent = messages(command);
  expect(sent).toHaveLength(1);
  expect(sent[0]!.text).toContain("Should people stay signed in");
  expect(sent[0]!.text).toContain("Create the sender address");
});

/** The turn that needs the person only for the work it suggests. */
const STEPS = ["Copy the old settings", "Read from the new store", "Move the writes over", "Remove the old file"];
const suggesting = () => report({ status: "needs_you", remaining: ["Start the first card to begin."],
  new_work: STEPS.map((title, i) => ({ title, mode: "work" as const, brief: `${title}. ${"Keep the save format readable and test the paths you touch. ".repeat(8)}`, ...(i && { after: i - 1 }) })) });
const REPLY = `The work is four tasks, in order:\n\n${STEPS.map((x, i) => `${i + 1}. ${x}.`).join("\n")}\n\nStart with the first. ${"The rest wait their turn on their own. ".repeat(8)}`;
const shows = (id: string, names: string[]) => act(() => names.forEach((name, i) => host().emit({ type: "timeline_appended", task_id: id,
  item: { seq: host().seq + 1, at: Date.now() + i, run_id: runOf(id).run_id, item: { kind: "shown", shown: { what: "media", artifact_id: `${name}-id`, media_type: "image/png", path: `art/${name}.png`, caption: `The ${name}`, invite: null } } } })));

it("shows every suggested task and picture without a tap, and makes up no question about them", async () => {
  await change(ids.tSet, {}, { summary: REPLY, report: suggesting() });
  shows(ids.tSet, ["list", "editor", "menu"]);
  expect(kinds(stepsOf(ids.tSet).steps)).toEqual(["set"]);
  await chat(ids.tSet);
  expect(heading()).toBe("Suggested tasks");
  expect(path().queryByRole("textbox")).toBeNull();
  expect(path().queryByText(/Start the first card/)).toBeNull();
  const titles = STEPS.map((title) => path().getByRole("heading", { name: title }));
  const pictures = ["The list", "The editor", "The menu"].map((x) => path().getByText(x));
  // None of it is behind anything that opens.
  for (const el of [...titles, ...pictures]) expect(el.closest("details, [hidden]")).toBeNull();
  // The reply, then the tasks, then the pictures, which the reply points to.
  const lead = path().getByText(/The work is four tasks/);
  const order = [lead, button("See the 3 pictures below"), ...titles, ...pictures, button("Skip")];
  order.slice(1).forEach((el, i) => expect(order[i]!.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy());
  for (const [i, x] of STEPS.entries()) expect(path().getByText(`${i + 1}. ${x}.`)).toBeTruthy();
  tap(button("See the 3 pictures below"));
  expect(document.activeElement!.contains(pictures[0]!)).toBe(true);
});

it("doesn't put anything in front of suggested tasks while their turn is still finishing up", async () => {
  await change(ids.tSet, { state: "working", ended_at: null }, { summary: REPLY, report: suggesting() });
  const task = { ...host().tasks.find((t) => t.task_id === ids.tSet)!, state: "working" as const };
  host().tasks = host().tasks.map((t) => (t.task_id === ids.tSet ? task : t));
  act(() => host().emit({ type: "task_upserted", task }));
  await tick();
  expect(isTaskRunning(state(), state().tasks[ids.tSet]!)).toBe(true);
  expect(kinds(stepsOf(ids.tSet).steps)).toEqual(["set"]);
  await change(ids.tSet, { state: "completed", ended_at: Date.now() });
  act(() => host().emit({ type: "task_upserted", task: { ...task, state: "completed" } }));
  await tick();
  expect(kinds(stepsOf(ids.tSet).steps)).toEqual(["set"]);
});

it("puts off the work a chat started from this one suggests, and undoes that", async () => {
  await change(flowIds.asks, {}, { summary: REPLY, report: suggesting() });
  await setTask(flowIds.asks, { from_chat: flowIds.going } as Partial<Task>);
  const look = () => stepsOf(flowIds.going).steps.filter((x) => x.kind === "look");
  expect(look()).toMatchObject([{ task: { task_id: flowIds.asks }, opens: "task" }]);
  await chat(flowIds.going);
  while (path().queryByText("Open the chat to choose what to start.") === null) { tap(button("Skip")); await tick(); }
  const before = needsYou(state()).asks.length;
  tap(button("Skip")); await tick();
  expect(look()).toEqual([]);
  // It no longer counts on Tasks either.
  expect(needsYou(state()).asks).toHaveLength(before - 1);
});

it("leaves nothing to settle once such a chat's tasks are skipped, and offers them back", async () => {
  await change(ids.tSet, {}, { summary: REPLY, report: suggesting() });
  await chat(ids.tSet);
  tap(button("Skip")); await tick();
  expect(stepsOf(ids.tSet).steps).toEqual([]);
  expect(stepsOf(ids.tSet).skipped).not.toEqual([]);
  fireEvent.click(screen.getByRole("button", { name: "Show what you skipped" })); await tick();
  expect(heading()).toBe("Suggested tasks");
});

it("asks for what is left, a line each, when a turn needs the person without a question", async () => {
  await change(ids.tSet, {}, { summary: "The build is uploaded.", report: report({ status: "needs_you", remaining: ["Sign in to the store page.", "Choose the price."] }) });
  shows(ids.tSet, ["list", "editor"]);
  await chat(ids.tSet);
  expect(heading()).toBe("Needs you");
  const [first, second] = ["Sign in to the store page.", "Choose the price."].map((x) => path().getByText(x));
  expect(first).not.toBe(second);
  // What it showed leads to what it needs.
  expect(path().getByText("The list").compareDocumentPosition(first!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(path().queryByRole("button", { name: /below/ })).toBeNull();
  expect(path().getByRole("textbox")).toBeTruthy();
});

it("goes back to the question before, with its answer kept", async () => {
  await chat(flowIds.asks);
  tap(button("Do what it suggests")); await tick();
  tap(button("Back"));
  expect(heading()).toBe("Question, 1 of 2");
  expect(path().getByText(/Should people stay signed in/)).toBeTruthy();
});

it("shows words they were still writing again, instead of sending them unseen with the next answer", async () => {
  const open = async () => { cleanup(); await chat(flowIds.asks); };
  await open();
  tap(button("In your own words"));
  fireEvent.change(path().getByRole("textbox"), { target: { value: "Only on their own" } });
  await open();
  expect(heading()).toBe("Question, 1 of 2");
  expect(path().getByRole<HTMLTextAreaElement>("textbox").value).toBe("Only on their own");
  // Finished with Next, it stays answered.
  tap(button("Next"));
  await tick();
  await open();
  expect(heading()).toBe("Question, 2 of 2");
  // Changed again on the way back, it is unfinished again.
  tap(button("Back")); await tick();
  fireEvent.change(path().getByRole("textbox"), { target: { value: "Only on their own phones" } });
  await open();
  expect(heading()).toBe("Question, 1 of 2");
});

it("never lets the second of two quick taps answer the step that came up under it", async () => {
  await chat(flowIds.asks);
  const command = vi.spyOn(app.session, "command");
  tap(button("Do what it suggests"));
  tap(button("I’ve done it"));
  await tick(100);
  expect(messages(command)).toHaveLength(0);
  expect(heading()).toBe("Question, 2 of 2");
  // A key press or a screen reader is never a leftover tap.
  fireEvent.click(button("Back"), { detail: 0 });
  expect(heading()).toBe("Question, 1 of 2");
});

it("puts permission a reply waits on in front of everything, one request at a time, and clears each at the tap", async () => {
  await chat(flowIds.working);
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  await permission(flowIds.working, 1); await permission(flowIds.working, 2);
  expect(kinds(stepsOf(flowIds.working).steps)).toEqual(["request", "request"]);
  expect(heading()).toMatch(/^Permission needed.*1 of 2$/);
  expect(path().getAllByRole("button", { name: "Allow" })).toHaveLength(1);
  // It can wait behind the other, but is never skipped for good.
  expect(path().queryByRole("button", { name: "Skip" })).toBeNull();
  const command = vi.spyOn(app.session, "command");
  tap(button("Allow"));
  expect(heading()).toMatch(/2 of 2$/);
  await tick(1000);
  tap(button("Reject")); await tick(300);
  expect(command.mock.calls.map(([c]) => c).filter((c) => c.command === "resolve_approval").map((c) => c.decision.decision)).toEqual(["allow", "deny"]);
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  const done = screen.getByRole("region", { name: /^That’s everything/ });
  expect(done.textContent).toContain("The agent is working.");
});

it("brings a request back when the computer didn't take the answer", async () => {
  await chat(flowIds.working);
  await permission(flowIds.working, 1);
  host().failNextApprovalDelivery = true;
  tap(button("Allow")); await tick(1500);
  expect(heading()).toMatch(/^Permission needed/);
  expect(path().getByText(/did not receive this/)).toBeTruthy();
});

it("starts one suggestion, moves on at the tap, and ends on a finished screen", async () => {
  await chat(ids.tOneCard);
  const command = vi.spyOn(app.session, "command");
  tap(button("Start"));
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  expect(screen.getByRole("heading", { name: /^That’s everything/ })).toBeTruthy();
  await tick(3000);
  expect(command.mock.calls.filter(([c]) => c.command === "create_task")).toHaveLength(1);
  expect(screen.getByRole("heading", { name: /^That’s everything/ })).toBeTruthy();
});

it("brings a suggestion back when the computer refuses to start it", async () => {
  await chat(ids.tOneCard);
  vi.spyOn(app.session, "command").mockRejectedValue(new CommandError({ code: "conflict", message: "Tide is busy." }, null));
  tap(button("Start"));
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  await tick(300);
  expect(button("Start")).toBeTruthy();
  expect(screen.getByRole("region", { name: "Notifications" }).textContent).toContain("Tide is busy.");
  // Nothing claims it started.
  expect(screen.getByRole("region", { name: "Notifications" }).textContent).not.toContain("Started");
});

it("counts up through the suggestions as they are started or skipped, and undoes a skip", async () => {
  await chat(ids.tCards);
  const at = () => Number(/(\d+) of (\d+)$/.exec(heading()!)![1]);
  const before = stepsOf(ids.tCards).steps, size = before.reduce((n, x) => n + stepSize(x), 0);
  expect(heading()).toMatch(new RegExp(`1 of ${size}$`));
  while (stepsOf(ids.tCards).steps[0]!.kind !== "suggested") { tap(button(/^Skip/)); await tick(); }
  const n = at(), first = stepsOf(ids.tCards).steps[0]!;
  expect(n).toBe(size - 2);
  tap(button("Skip")); await tick();
  expect(at()).toBe(n + 1);
  expect(stepsOf(ids.tCards).steps[0]!.key).not.toBe(first.key);
  fireEvent.click(screen.getByRole("button", { name: "Undo" })); await tick();
  expect(at()).toBe(n);
  expect(stepsOf(ids.tCards).steps[0]!.key).toBe(first.key);
});

it("offers to see separate suggestions together, counting only those still open", async () => {
  await chat(ids.tCards);
  while (stepsOf(ids.tCards).steps[0]!.kind !== "suggested") { tap(button(/^Skip/)); await tick(); }
  expect(button("See all 3 together")).toBeTruthy();
  tap(button("Skip")); await tick();
  tap(button("See all 2 together")); await tick();
  expect(kinds(stepsOf(ids.tCards).steps)).toEqual(["together"]);
  expect(path().getAllByRole("button", { name: "Start" }).length).toBeGreaterThan(1);
  tap(button("Show one at a time")); await tick();
  expect(kinds(stepsOf(ids.tCards).steps)).toEqual(["task", "task"]);
});

it("leaves out what was skipped or done in the chat when the rest is seen, or started, together", async () => {
  const command = vi.spyOn(app.session, "command");
  await chat(ids.tCards);
  while (stepsOf(ids.tCards).steps[0]!.kind !== "suggested") { tap(button(/^Skip/)); await tick(); }
  const all = stepsOf(ids.tCards).steps.flatMap((x) => (x.kind === "suggested" ? x.indices : []));
  const { run } = stepsOf(ids.tCards).steps[0] as PathStep & { kind: "suggested" };
  const titles = all.map((i) => run.outcome!.report!.new_work[i]!.title);
  tap(button("Skip")); await tick();
  const total = Number(/of (\d+)$/.exec(heading()!)![1]);
  tap(button("See all 2 together")); await tick();
  expect(path().queryByText(titles[0]!)).toBeNull();
  expect(path().getByText(titles[1]!)).toBeTruthy();
  // The same count, and as many left as the card covers.
  expect(heading()).toMatch(new RegExp(`of ${total}$`));
  expect(stepsOf(ids.tCards).steps.reduce((n, x) => n + stepSize(x), 0)).toBe(2);
  expect(stepsOf(ids.tCards).skipped).toContain(suggestionKey(run.run_id, all[0]!));
  tap(button(/in order/)); await tick(3000);
  const made = command.mock.calls.flatMap(([c]) => (c.command === "create_task" ? [c.title] : []));
  expect(made).toEqual(titles.slice(1));
});

it("goes back to one at a time when only one of them is left", async () => {
  await chat(ids.tCards);
  while (stepsOf(ids.tCards).steps[0]!.kind !== "suggested") { tap(button(/^Skip/)); await tick(); }
  const all = stepsOf(ids.tCards).steps.flatMap((x) => (x.kind === "suggested" ? x.indices : []));
  const { run } = stepsOf(ids.tCards).steps[0] as PathStep & { kind: "suggested" };
  tap(button("See all 3 together")); await tick();
  act(() => { markSettled(suggestionKey(run.run_id, all[0]!)); markSettled(suggestionKey(run.run_id, all[1]!)); });
  await tick();
  expect(stepsOf(ids.tCards).steps).toMatchObject([{ form: "task", indices: [all[2]] }]);
});

it("shows what was skipped again from the finished screen", async () => {
  await chat(flowIds.asks);
  tap(button("Skip these questions")); await tick();
  expect(screen.getByRole("heading", { name: /^That’s everything/ })).toBeTruthy();
  expect(Object.keys(setAsideStore().get())).toContain(runOf(flowIds.asks).run_id);
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show what you skipped" })); await tick();
  expect(heading()).toBe("Question, 1 of 2");
});

it("keeps an answer that couldn't be sent, and says so", async () => {
  await change(flowIds.asks, {}, { report: report({ status: "needs_you", questions: ["Which day should it go out?"] }) });
  await chat(flowIds.asks);
  act(() => window.__sim!.offline("Can’t reach studio")); await tick();
  expect(path().getByText(/isn’t connected, so an answer can’t be sent yet/)).toBeTruthy();
});

it("leads with why a turn failed and carries on from there", async () => {
  await chat(flowIds.failed);
  expect(heading()).toBe("Needs a look");
  expect(path().getByText("Didn’t finish")).toBeTruthy();
  expect(path().getByText(/The connection to the model dropped three times/)).toBeTruthy();
  tap(button("Try again")); await tick(100);
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
});

// ---- the conversation behind them

it("gives the conversation back on request, with a way back to what waits", async () => {
  await chat(flowIds.asks);
  seeConversation();
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  expect(screen.getByRole("textbox")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "2 things need you" }));
  expect(heading()).toBe("Question, 1 of 2");
});

it("comes back from a task to the conversation or the step they left, and shows what is new", async () => {
  await chat(flowIds.asks);
  tap(button("Do what it suggests")); await tick();
  const visit = async (id: string) => { act(() => app.ui.selectTask(ids.pTide, id)); await tick(); };
  await visit(flowIds.stuck); await visit(flowIds.asks);
  expect(heading()).toBe("Question, 2 of 2");
  seeConversation();
  await visit(flowIds.stuck); await visit(flowIds.asks);
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  await visit(flowIds.stuck);
  await nextTurn(flowIds.asks, { outcome: { ...runOf(flowIds.asks).outcome!, report: report({ status: "needs_you", questions: ["Which name should it use?"] }) } });
  await visit(flowIds.asks);
  expect(path().getByText("Which name should it use?")).toBeTruthy();
});

it("opens Turn into a task from the menu while a step shows", async () => {
  await chat(ids.tOneCard);
  fireEvent.click(openMore().getByRole("button", { name: /^Turn into a task/ }));
  await tick();
  expect(screen.getByRole("dialog", { name: /Turn into a task/ })).toBeTruthy();
});

it("keeps words already written in reach under a step", async () => {
  app.ui.saveDraft(ids.pTide, flowIds.asks, { text: "One more thing" });
  await chat(flowIds.asks);
  expect(heading()).toBe("Question, 1 of 2");
  expect(screen.getByDisplayValue("One more thing")).toBeTruthy();
});

it("doesn't take the screen from someone reading when a turn ends with a question", async () => {
  await change(flowIds.asks, { state: "working", ended_at: null });
  app.ui.saveDraft(ids.pTide, flowIds.working, { text: "Half a thought" });
  await chat(flowIds.working);
  await change(flowIds.working, { state: "completed", ended_at: Date.now(), outcome: { ...runOf(flowIds.asks).outcome!, report: report({ status: "needs_you", questions: ["Keep the old links?"] }) } });
  host().emit({ type: "task_upserted", task: { ...state().tasks[flowIds.working]!, state: "completed" } }); await tick();
  expect(screen.queryByRole("region", { name: "What needs you" })).toBeNull();
  expect(screen.getByRole("button", { name: "1 thing needs you" })).toBeTruthy();
});

it("leaves the full conversation as it was", async () => {
  await chat(flowIds.asks);
  seeConversation(); showFull(); await tick();
  expect(screen.queryByRole("button", { name: /things need you/ })).toBeNull();
  expect(screen.getByRole("list", { name: "Conversation" })).toBeTruthy();
});

// ---- the app opened again

it("doesn't ask again, once the app is opened again, what has its answer in Next up", async () => {
  const task = host().tasks.find((x) => x.task_id === flowIds.asks)!;
  expect(kinds(stepsOf(flowIds.asks).steps)).toEqual(["questions"]);
  act(() => host().talk.continueLater(task, "Yes, go ahead.", null, "ask_before_start"));
  await tick();
  expect(stepsOf(flowIds.asks).steps).toEqual([]);
  const { profileId } = app.profile;
  app.session.stop();
  app = { ...app, session: new HostSession(profileId, app.platform.control(profileId)) };
  app.ui.selectProject(ids.pTide);
  app.ui.selectTask(ids.pTide, flowIds.asks);
  app.session.start();
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", route: { screen: "talk" }, depth: 0, active: true }}>
    <Talk route={{ screen: "talk" }} /></RouteProvider><Toasts /></AppProvider>);
  // Not even while it finds out.
  for (let i = 0; i < 60; i++) {
    await tick(25);
    expect(state().tasks[flowIds.asks] ? stepsOf(flowIds.asks).steps : []).toEqual([]);
    expect(screen.queryByText("In your own words")).toBeNull();
  }
  expect(state().tasks[flowIds.asks]).toBeTruthy();
  expect(state().queues[ids.pTide]).toBeTruthy();
});
