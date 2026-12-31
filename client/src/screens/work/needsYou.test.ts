// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { runs as fixtureRuns, tasks as fixtureTasks } from "../../dev/sim/scenario";
import type { AttentionItem, Project, QueueView, Run, RunReport, Task } from "../../protocol/types";
import { emptyHostState, type HostState } from "../../state/projection";
import { answeringStore } from "./answering";
import { asideKeys, isAsking, needsByProject, needsCount, needsYou, needsYouIn, OLD_MS, resultsToSee, waitingFromChat } from "./needsYou";
import { bringBack, resetSetAside, setAside, setAsideStore } from "./setAside";

const now = 2_000_000_000_000;
const task = (id: string, over: Partial<Task> = {}): Task => ({
  ...fixtureTasks(now)[0]!, task_id: id, project_id: "kitchen", title: id, state: "completed", current_run: `${id}-run`, github: undefined, wake: undefined, progress: undefined, target_id: null, ...over,
}) as Task;
const run = (id: string, at: number, report: Partial<RunReport> = {}, over: Partial<Run> = {}): Run => ({
  ...fixtureRuns(now)[0]!, run_id: `${id}-run`, task_id: id, state: "completed", admitted_at: at - 1, ended_at: at, children: [], human_resolution: undefined, reported: undefined,
  outcome: { summary: "The page is ready.", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null, report: { status: "needs_you", questions: ["Shall I publish it?"], remaining: [], new_work: [], ...report } }, ...over,
}) as unknown as Run;
const alert = (id: string, over: Partial<AttentionItem> = {}): AttentionItem => ({
  attention_id: id, kind: "question", title: id, body: null, task_id: null, run_id: null, approval_id: null, created_at: now, resolved_at: null, priority: 10, ...over,
});
const project = (id: string) => ({ project_id: id, name: id }) as Project;
const host = (tasks: Task[], runs: Run[], over: Partial<HostState> = {}): HostState => ({
  ...emptyHostState, projects: { kitchen: project("kitchen"), garden: project("garden") },
  tasks: Object.fromEntries(tasks.map((t) => [t.task_id, t])), runs: Object.fromEntries(runs.map((r) => [r.run_id, r])), ...over,
});
const names = (list: { task: Task }[]) => list.map((a) => a.task.task_id);

beforeEach(() => { localStorage.clear(); resetSetAside(); answeringStore().set(() => ({})); vi.useFakeTimers(); vi.setSystemTime(now); });
afterEach(() => { vi.useRealTimers(); });

it("lists what chats and tasks ended by asking, newest first, and keeps old ones out of the count", () => {
  const s = host(
    [task("a"), task("b", { conversation: true }), task("old"), task("done"), task("kept", { state: "archived" })],
    [run("a", now - 5000), run("b", now - 1000), run("old", now - OLD_MS - 1), run("done", now, { status: "done", questions: [] }), run("kept", now)],
  );
  const n = needsYou(s);
  expect(names(n.asks)).toEqual(["b", "a"]);
  expect(names(n.older)).toEqual(["old"]);
  expect(needsCount(n)).toBe(2);
  expect(isAsking(s, "old")).toBe(true);
  expect(isAsking(s, "done")).toBe(false);
});

it("counts a task with a request open once, and every project's numbers add up to the whole", () => {
  const s = host([task("a"), task("b", { project_id: "garden" }), task("c")], [run("a", now), run("b", now), run("c", now)],
    { attention: { x: alert("x", { task_id: "a" }), y: alert("y", { kind: "completed", task_id: "c", run_id: "c-run" }) } });
  const n = needsYou(s);
  expect(n.requests.map((a) => a.attention_id)).toEqual(["x"]);
  expect(names(n.asks).sort()).toEqual(["b", "c"]);
  expect(needsByProject(s)).toEqual({ kitchen: 2, garden: 1 });
  expect(needsCount(needsYouIn(s, "kitchen")) + needsCount(needsYouIn(s, "garden"))).toBe(needsCount(n));
  // A result that asks is a question to answer, not also a result to look at.
  expect(resultsToSee(s)).toEqual([]);
});

it("says on a chat what the tasks it started wait for, a request first, and leaves old questions with their task", () => {
  const from = { from_chat: "chat" };
  const s = host(
    [task("chat", { conversation: true }), task("a", from), task("b", from), task("old", from), task("other")],
    [run("chat", now, { status: "done", questions: [] }), run("a", now - 5000), run("b", now), run("old", now - OLD_MS - 1), run("other", now)],
    { attention: { x: alert("x", { task_id: "a", kind: "approval" }) } },
  );
  expect(waitingFromChat(s, "chat")).toMatchObject({ task: { task_id: "a" }, asks: null, more: 1 });
  expect(waitingFromChat(s, "other")).toBeUndefined();
  setAside(["b-run"]);
  expect(waitingFromChat(s, "chat")).toMatchObject({ task: { task_id: "a" }, more: 0 });
});

it("asks in the words it ended with when it needs the person without saying what for", () => {
  const n = needsYou(host([task("a")], [run("a", now, { questions: [] })]));
  expect(n.asks[0]!.questions.map((q) => [q.kind, q.ask])).toEqual([["open", "The page is ready."]]);
});

it("asks for what the turn said is left, together, when it asked no question", () => {
  const n = needsYou(host([task("a")], [run("a", now, { questions: [], remaining: ["Sign in to the store.", " ", "Choose the price."] })]));
  expect(n.asks[0]!.questions.map((q) => [q.kind, q.ask])).toEqual([["do", "Sign in to the store.\nChoose the price."]]);
});

it("brings a chat's suggested work up as that, not as a question, until each task is started, skipped or old", () => {
  const work = ["Copy the settings", "Remove the old store"].map((title) => ({ title, mode: "work" as const, brief: title }));
  const chat = task("a", { conversation: true }), turn = (at: number) => run("a", at, { questions: [], remaining: ["Start the first card."], new_work: work });
  const s = host([chat], [turn(now)]);
  expect(needsYou(s).asks).toMatchObject([{ suggests: true, questions: [{ ask: "Suggests 2 tasks: “Copy the settings” and 1 more" }] }]);
  const from = (index: number) => task(`from${index}`, { current_run: null, origin: { chat: "a", run: "a-run", index } as Task["origin"] });
  expect(needsYou(host([chat, from(0)], [turn(now)])).asks).toMatchObject([{ questions: [{ ask: "Suggests a task: “Remove the old store”" }] }]);
  expect(needsYou(host([chat, from(0), from(1)], [turn(now)])).asks).toEqual([]);
  const old = needsYou(host([chat], [turn(now - OLD_MS - 1)]));
  expect([...old.asks, ...old.older]).toEqual([]);
  setAside(asideKeys(s, needsYou(s).asks[0]!));
  expect(needsYou(s).asks).toEqual([]);
});

it("leaves out one that has gone on, waits in Next up, was answered or was skipped", () => {
  const tasks = [task("a"), task("b"), task("c"), task("d", { current_run: "next", state: "working" })];
  const queue = { project_id: "kitchen", revision: 1, paused: false, writer: null, items: [{ item_id: "q", task_id: "b", position: 0, state: { state: "waiting" } }] } as unknown as QueueView;
  const s = host(tasks, tasks.map((t) => run(t.task_id, now)), { queues: { kitchen: queue } });
  expect(names(needsYou(s).asks)).toEqual(["a", "c"]);
  answeringStore().set((x) => ({ ...x, "a-run": { drafts: {}, sent: "Yes" } }) as unknown as typeof x);
  expect(names(needsYou(s).asks)).toEqual(["c"]);
  setAside(["c-run"]);
  expect(needsCount(needsYou(s))).toBe(0);
  expect(isAsking(s, "c")).toBe(false);
  // Kept on this device through a restart, and undone.
  resetSetAside();
  expect(Object.keys(setAsideStore().get())).toEqual(["c-run"]);
  bringBack(["c-run"]);
  expect(names(needsYou(s).asks)).toEqual(["c"]);
});

it("keeps the same answer until something it reads changes", () => {
  const s = host([task("a")], [run("a", now)]);
  const n = needsYou(s);
  expect(needsYou({ ...s, activity: {} })).toBe(n);
  expect(needsYou({ ...s, runs: { ...s.runs } }).asks[0]).toBe(n.asks[0]);
});

it("folds a question away once it is three days old, though nothing else changed", () => {
  const s = host([task("a")], [run("a", now - OLD_MS + 60_000)]);
  expect(names(needsYou(s).asks)).toEqual(["a"]);
  vi.setSystemTime(now + 2 * 60 * 60 * 1000);
  expect(names(needsYou(s).asks)).toEqual([]);
  expect(names(needsYou(s).older)).toEqual(["a"]);
});

it("still asks a task's own question beside something else raised about it, and says it on its chat", () => {
  const s = host([task("chat", { conversation: true }), task("a", { from_chat: "chat" }), task("b")], [run("chat", now, { status: "done", questions: [] }), run("a", now), run("b", now)],
    { attention: { x: alert("x", { task_id: "a", run_id: "a-run", kind: "reconciliation_required", child_id: "helper" }) } });
  const n = needsYou(s);
  expect(n.requests).toHaveLength(1);
  expect(names(n.asks).sort()).toEqual(["a", "b"]);
  expect(waitingFromChat(s, "chat")).toMatchObject({ asks: { ask: "Shall I publish it?" }, more: 0 });
});

it("counts only the suggestions a chat still shows", () => {
  const work = ["Copy the settings", "Remove the old store", "Check the tablet"].map((title) => ({ title, brief: title, mode: "work" as const }));
  const s = host([task("chat", { conversation: true })], [run("chat", now, { questions: [], new_work: work })]);
  setAside(["chat-run:0"]);
  expect(needsYou(s).asks).toMatchObject([{ questions: [{ ask: "Suggests 2 tasks: “Remove the old store” and 1 more" }] }]);
});

// ---- a turn the agent went on with after the person's message (`answered_by`)

const answered = (runKey: string) => answeringStore().set((x) => ({ ...x, [runKey]: { at: now, drafts: {}, sent: "Yes" } }));

it("goes by the run alone while no message joined it, so what was skipped before stays skipped", () => {
  localStorage.setItem("work.setAside", JSON.stringify({ "a-run": now - 1000 }));
  resetSetAside();
  const s = host([task("a"), task("b")], [run("a", now), run("b", now)]);
  expect(names(needsYou(s).asks)).toEqual(["b"]);
  expect(asideKeys(s, needsYou(s).asks[0]!)).toEqual(["b-run"]);
});

it("asks again on an older computer only once the message started a run of its own", () => {
  answered("a-run"); setAside(["b-run"]);
  const chats = [task("a", { conversation: true }), task("b", { conversation: true })];
  // The same turns, told again later.
  expect(needsYou(host(chats, [run("a", now + 5000), run("b", now + 5000)])).asks).toEqual([]);
  const later = [run("a", now + 9000, {}, { run_id: "a-2" }), run("b", now + 9000, {}, { run_id: "b-2" })];
  const s = host(chats.map((t) => ({ ...t, current_run: `${t.task_id}-2` })), later);
  expect(names(needsYou(s).asks).sort()).toEqual(["a", "b"]);
  expect(needsYou(s).asks.flatMap((a) => asideKeys(s, a)).sort()).toEqual(["a-2", "b-2"]);
});

it("shows what a turn asks after the person's message joined it, whatever they did with what it asked before", () => {
  const chats = [task("a", { conversation: true }), task("b", { conversation: true })];
  answered("a-run"); setAside(["b-run"]);
  expect(needsYou(host(chats, [run("a", now), run("b", now)])).asks).toEqual([]);
  const joined = (id: string, answered_by: number) => run(id, now, { questions: ["Which color?"] }, { answered_by });
  const s = host(chats, [joined("a", 12), joined("b", 14)]);
  expect(names(needsYou(s).asks).sort()).toEqual(["a", "b"]);
  // Those are answered and skipped by themselves.
  answered("a-run@12"); setAside(["b-run@14"]);
  expect(needsYou(s).asks).toEqual([]);
  // Another agent's reply goes on with the turn too, and moves nothing.
  expect(needsYou(host(chats, [{ ...joined("a", 12), ended_at: now + 1 }, { ...joined("b", 14), ended_at: now + 1 }])).asks).toEqual([]);
});

it("doesn't bring a skipped suggestion back, nor hide an open one, because the person wrote", () => {
  const work = ["Copy the settings", "Remove the old store"].map((title) => ({ title, brief: title, mode: "work" as const }));
  const turn = (over: Partial<Run>) => host([task("chat", { conversation: true })], [run("chat", now, { questions: [], new_work: work }, over)]);
  setAside(["chat-run:0"]);
  const s = turn({ answered_by: 12 });
  expect(needsYou(s).asks).toMatchObject([{ suggests: true, questions: [{ ask: "Suggests a task: “Remove the old store”" }] }]);
  expect(asideKeys(s, needsYou(s).asks[0]!)).toEqual(["chat-run:0", "chat-run:1"]);
  setAside(["chat-run:1"]);
  expect(needsYou(turn({ answered_by: 20 })).asks).toEqual([]);
});
