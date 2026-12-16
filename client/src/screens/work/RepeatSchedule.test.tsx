// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { SCHEDULES_FEATURE } from "../../app/schedules";
import { UiStore } from "../../app/ui";
import { allGrants } from "../../dev/sim/host";
import { createSimPlatform } from "../../dev/sim/platform";
import { workIds } from "../../dev/sim/work";
import { HostSession } from "../../host/session";
import type { Query, Task, TimelineItem } from "../../protocol/types";
import { RepeatScheduleAction, useRepeatSchedule } from "./RepeatSchedule";

let app: App;
let task: Task;
const first = "first-run";
const later = "later-run";
function wrap({ children }: { children: ReactNode }) {
  return <AppProvider app={app}>{children}</AppProvider>;
}
function row(seq: number, run_id: string | null, item: TimelineItem["item"], at = task.created_at + seq): TimelineItem {
  return { seq, at, run_id, item };
}
function user(seq: number, runId: string | null, text: string, at?: number) {
  return row(seq, runId, { kind: "user_message", text, bundle: null, delivery: "host_accepted" }, at);
}
function start(seq: number, runId: string) {
  return row(seq, runId, { kind: "run_started", run_id: runId });
}
function history(pages: Map<number | null, TimelineItem[]>) {
  return vi.spyOn(app.session, "query").mockImplementation(((query: Query) => {
    if (query.kind === "task") return Promise.resolve({ kind: "task", records: { tasks: [task], runs: [], approvals: [], attention: [] } });
    if (query.kind !== "task_timeline") throw new Error(`Unexpected query: ${query.kind}`);
    const items = pages.get(query.before_seq ?? null);
    if (!items) throw new Error(`Unexpected page: ${query.before_seq}`);
    return Promise.resolve({ kind: "task_timeline", items, has_more: pages.has(items[0]?.seq ?? -1) });
  }) as typeof app.session.query);
}

beforeEach(async () => {
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const host = window.__sim!.host;
  const source = host.tasks.find(task => task.task_id === workIds.receipt)!;
  task = { ...source, conversation: false, current_run: later, kind: "coding", state: "completed",
    harness: "codex", model: "selected-model", effort: "high", mode: "ask", launch_policy: "sandboxed", browser: false,
    access: { read: [source.project_id], write: [], whole_read: false, whole_write: false, internet: false, local_network: false } };
  session.state.set(s => ({ ...s, grants: allGrants,
    capabilities: { ...host.host.capabilities, features: [SCHEDULES_FEATURE] }, tasks: { [task.task_id]: task } }));
  session.link.set({ state: "online", since: Date.now() });
  app = { platform, profile, session, ui: new UiStore(profile.profileId), profiles: [profile], computerServices: false,
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
});
afterEach(() => { cleanup(); window.__sim?.host.dispose(); vi.restoreAllMocks(); });

it("loads an older task and pages to the exact queued request delivered to its first run", async () => {
  app.session.state.set(s => ({ ...s, tasks: {} }));
  const original = "Review the current changes.\n\nLeave the project untouched.";
  const read = history(new Map([
    [null, [user(100, later, "This is a continuation"), start(101, later)]],
    [100, [start(40, first), row(41, first, { kind: "delivery", message_seq: 21, state: "native_delivered" }), user(50, first, "An extra instruction this run")]],
    [40, [user(11, null, "Replaced before launch", task.created_at), row(20, null, { kind: "note", text: "Queued prompt updated" }), user(21, null, original)]],
  ]));
  const { result } = renderHook(() => useRepeatSchedule(task.task_id), { wrapper: wrap });
  expect(result.current).toEqual({ draft: undefined, error: null });
  await waitFor(() => expect(result.current.draft).toBeDefined());
  expect(result.current).toEqual({ error: null, draft: {
    name: task.title, from_task: task.task_id, target: { kind: "project", project_id: task.project_id }, cron: "0 8 * * *",
    work: { title: task.title, prompt: original, harness: task.harness, model: task.model, effort: task.effort, mode: task.mode,
      launch_policy: task.launch_policy, access: task.access, browser: false },
  } });
  expect(read.mock.calls.map(([query]) => query)).toEqual([
    { kind: "task", task_id: task.task_id },
    ...[null, 100, 40].map(before_seq => ({ kind: "task_timeline", task_id: task.task_id, before_seq, limit: expect.any(Number) })),
  ]);
});

it("keeps the original direct request instead of steering or a later turn", async () => {
  history(new Map([[null, [user(1, first, "The first request", task.created_at), start(2, first),
    user(3, first, "Steering"), user(4, later, "A second run")]]]));
  const { result } = renderHook(() => useRepeatSchedule(task.task_id), { wrapper: wrap });
  await waitFor(() => expect(result.current.draft?.work.prompt).toBe("The first request"));
});

it.each([
  () => [start(1, first), user(10, first, "Steering only"), user(20, later, "A continuation")],
  () => [user(20, later, "Only a later run survived"), start(21, later)],
  () => [user(20, null, "A queued continuation"), start(21, later), row(22, later, { kind: "delivery", message_seq: 20, state: "native_delivered" })],
  () => [user(1, first, "  ", task.created_at), start(2, first), user(20, later, "A continuation")],
])("explains missing original text without substituting a later message or the task title", async (items) => {
  history(new Map([[null, items()]]));
  const { result } = renderHook(() => useRepeatSchedule(task.task_id), { wrapper: wrap });
  await waitFor(() => expect(result.current).toEqual({ draft: undefined, error: "No original text prompt was recorded for this task." }));
});

it.each([
  [{ created_by: { kind: "system" } }, "Ophio started this task, so write the instructions you want repeated."],
  [{ origin: { chat: workIds.receipt, run: first, index: 0 } }, "Ophio started this task, so write the instructions you want repeated."],
  [{}, "Ophio can’t tell whether you wrote this task’s instructions, so write the ones you want repeated."],
] as [Partial<Task>, string][])("leaves the instructions empty when the person didn’t write them, whatever the first message says", async (change, note) => {
  task = { ...task, ...change, instructions_from_person: undefined };
  app.session.state.set(s => ({ ...s, tasks: { [task.task_id]: task } }));
  const read = history(new Map([[null, [user(1, first, "Text Ophio wrote", task.created_at), start(2, first)]]]));
  const { result } = renderHook(() => useRepeatSchedule(task.task_id), { wrapper: wrap });
  await waitFor(() => expect(result.current.draft).toBeDefined());
  expect(result.current).toEqual({ error: null, note, draft: expect.objectContaining({
    from_task: task.task_id, target: { kind: "project", project_id: task.project_id },
    work: expect.objectContaining({ prompt: "", harness: task.harness, model: task.model, mode: task.mode, access: task.access }),
  }) });
  expect(read).not.toHaveBeenCalled();
});

it("offers Repeat only with a finished coding task and schedule permissions, and navigates by ID only", () => {
  const push = vi.spyOn(app.ui, "push");
  const action = (source = task) => <RepeatScheduleAction task={source} />;
  const { rerender } = render(action(), { wrapper: wrap });
  fireEvent.click(screen.getByRole("button", { name: "Repeat this…" }));
  expect(push).toHaveBeenCalledExactlyOnceWith({ screen: "schedule_editor", fromTaskId: task.task_id });
  for (const change of [{ conversation: true }, { kind: "computer_use" }, { state: "working" }, { state: "reconciliation_required" } ] as const) {
    rerender(action({ ...task, ...change }));
    expect(screen.queryByRole("button", { name: "Repeat this…" })).toBeNull();
  }
  for (const grants of [{ ...allGrants, tasks: false }, { ...allGrants, approvals: false }]) {
    app.session.state.set(s => ({ ...s, grants }));
    rerender(action());
    expect(screen.queryByRole("button", { name: "Repeat this…" })).toBeNull();
  }
  app.session.state.set(s => ({ ...s, grants: allGrants, capabilities: { ...s.capabilities!, features: [] } }));
  rerender(action());
  expect(screen.queryByRole("button", { name: "Repeat this…" })).toBeNull();
});


const offer = (dates: number[]) => ({ asked: dates, rhythm: "on Mondays", cron: "0 8 * * 1", when: "Every Monday at 8:00" });
const november = (day: number) => new Date(2026, 10, day, 12).getTime();

it.each([
  [[november(9), november(16), november(23)], "9, 16 and 23 November", "November 9, 16 and 23"],
  [[new Date(2028, 9, 30, 12).getTime(), new Date(2028, 10, 6, 12).getTime(), new Date(2028, 10, 13, 12).getTime()],
    "30 October, 6 and 13 November", "October 30, November 6 and 13"],
] as const)("groups the asked dates by month on the line immediately before Repeat", (dates, dayFirst, monthFirst) => {
  const firstPart = new Intl.DateTimeFormat(undefined, { month: "long", day: "numeric" }).formatToParts(november(9))[0]?.type;
  const words = `You’ve asked for this on Mondays: ${firstPart === "day" ? dayFirst : monthFirst}.`;
  const source = { ...task, repeat_offer: offer([...dates]) };
  const { rerender } = render(<RepeatScheduleAction task={source} />, { wrapper: wrap });
  const button = screen.getByRole("button", { name: "Repeat this…" });
  expect(button.previousElementSibling?.textContent).toBe(words);
  rerender(<RepeatScheduleAction task={task} />);
  expect(screen.queryByText(words)).toBeNull();
  rerender(<RepeatScheduleAction task={{ ...source, state: "working" }} />);
  expect(screen.queryByText(words)).toBeNull();
  expect(screen.queryByRole("button", { name: "Repeat this…" })).toBeNull();
});

it("prefills the offered timing and retains the person’s original request", async () => {
  task = { ...task, repeat_offer: offer([november(9), november(16), november(23)]) };
  app.session.state.set(s => ({ ...s, tasks: { [task.task_id]: task } }));
  history(new Map([[null, [user(1, first, "The first request", task.created_at), start(2, first)]]]));
  const { result } = renderHook(() => useRepeatSchedule(task.task_id), { wrapper: wrap });
  await waitFor(() => expect(result.current.draft).toMatchObject({ cron: "0 8 * * 1", work: { prompt: "The first request" } }));
});
