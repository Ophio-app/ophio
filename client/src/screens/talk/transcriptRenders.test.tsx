// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const parsed: string[] = [];
vi.mock("react-markdown", async (original) => {
  const actual = await original<typeof import("react-markdown")>();
  const Parse = actual.default;
  return { ...actual, default: (props: Parameters<typeof Parse>[0]) => { parsed.push(String(props.children)); return Parse(props); } };
});

vi.mock("./timeline", async (original) => {
  const actual = await original<typeof import("./timeline")>();
  return { ...actual, rows: vi.fn(actual.rows), stepsSummary: vi.fn(actual.stepsSummary) };
});

vi.mock("./handBackHistory", async (original) => {
  const actual = await original<typeof import("./handBackHistory")>();
  return { ...actual, withHandBacks: vi.fn(actual.withHandBacks) };
});

import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { TimelineItem } from "../../protocol/types";
import { applyEvent, applyLive, applyReplay, applyTimelinePage, interruptLive, taskRuns } from "../../state/projection";
import { withHandBacks } from "./handBackHistory";
import { rows, stepsSummary } from "./timeline";
import { Transcript } from "./Transcript";

let app: App;
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); });

function conversation(runId: string): TimelineItem[] {
  return [1, 2, 3].flatMap((n): TimelineItem[] => [
    { seq: n * 10, at: n * 1000, run_id: runId, item: { kind: "user_message", text: `Question ${n}`, bundle: null, delivery: "native_delivered" } },
    { seq: n * 10 + 1, at: n * 1000 + 1, run_id: runId, item: { kind: "activity", tool: "Bash", summary: `Ran check ${n}`, status: "succeeded", detail: null, key: `k${n}` } },
    { seq: n * 10 + 2, at: n * 1000 + 2, run_id: runId, item: { kind: "agent_message", text: `Answer **${n}**`, partial: false } },
  ]);
}

it("parses each finished reply once while the clock ticks and a reply streams", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  session.state.set((s) => applyTimelinePage(s, task.task_id, conversation(task.current_run!), false));
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(screen.getByText("3")).toBeTruthy();
  parsed.length = 0;

  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  for (const word of ["Checking ", "the ", "chart"]) {
    act(() => session.state.set((s) => applyLive(s, { kind: "agent_text_delta", task_id: task.task_id, run_id: task.current_run!, message_key: "m", text: word }, Date.now())));
  }

  expect(screen.getByText("Checking the chart")).toBeTruthy();
  expect(parsed).toEqual(["Checking ", "Checking the ", "Checking the chart"]);
});

it("builds the conversation's rows again only when its timeline or runs change", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  session.state.set((s) => applyTimelinePage(s, task.task_id, conversation(task.current_run!), false));
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  vi.mocked(rows).mockClear();

  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  act(() => session.state.set((s) => applyLive(s, { kind: "agent_text_delta", task_id: task.task_id, run_id: task.current_run!, message_key: "m", text: "Checking" }, Date.now())));
  expect(screen.getByText("Checking")).toBeTruthy();
  expect(rows).not.toHaveBeenCalled();

  const item: TimelineItem = { seq: 40, at: 4000, run_id: task.current_run!, item: { kind: "agent_message", text: "Checked", partial: false } };
  const seq = session.state.get().journalHead + 1;
  act(() => session.state.set((s) => applyEvent(s, { seq, at: 4000, source: { kind: "companion" }, provenance: "native", event: { type: "timeline_appended", task_id: task.task_id, item } }, Date.now())));
  expect(screen.getByText("Checked")).toBeTruthy();
  expect(rows).toHaveBeenCalledTimes(1);
});

it("leaves the conversation alone while a reply streams, activity changes and the clock ticks", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = { ...session.state.get().tasks[ids.tHeaders]!, state: "working" as const, current_run: "run" };
  session.state.set((s) => applyTimelinePage({ ...s, tasks: { ...s.tasks, [task.task_id]: task } }, task.task_id, conversation("run"), false));
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  // Said to a screen reader; the chat's heading shows it.
  expect(screen.getByText("Working").closest("[role='status'].visually-hidden")).toBeTruthy();
  vi.mocked(withHandBacks).mockClear();

  await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
  act(() => session.state.set((s) => applyLive(s, { kind: "agent_text_delta", task_id: task.task_id, run_id: "run", message_key: "m", text: "Checking" }, Date.now())));
  act(() => session.state.set((s) => applyLive(s, { kind: "activity_status", task_id: task.task_id, run_id: "run", text: "Reading the chart" }, Date.now())));

  expect(screen.getByText("Checking")).toBeTruthy();
  expect(screen.getByText("Reading the chart")).toBeTruthy();
  expect(withHandBacks).not.toHaveBeenCalled();
});

it("keeps ordinary messages and specific progress visible even when they resemble a status", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = { ...session.state.get().tasks[ids.tHeaders]!, state: "working" as const, current_run: "run" };
  const items: TimelineItem[] = [
    { seq: 1, at: 10, run_id: "run", item: { kind: "user_message", text: "Starting", bundle: null, delivery: "native_delivered" } },
    { seq: 2, at: 11, run_id: "run", item: { kind: "agent_message", text: "Working", partial: false } },
    { seq: 3, at: 12, run_id: "run", item: { kind: "note", text: "Working" } },
    { seq: 4, at: 13, run_id: "run", item: { kind: "note", text: "Working on the next chapter" } },
  ];
  session.state.set(s => applyTimelinePage({ ...s, tasks: { ...s.tasks, [task.task_id]: task } }, task.task_id, items, false));
  const { container } = render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(container.querySelector(".talk-user__text")?.textContent).toBe("Starting");
  expect(container.querySelector(".talk-agent")?.textContent).toBe("Working");
  expect(container.querySelector(".talk-user__text .status-mark, .talk-agent .status-mark")).toBeNull();
  expect(container.querySelector(".talk-note [data-status='working']")).toBeTruthy();
  expect(screen.getByText("Working on the next chapter").matches(".talk-note")).toBe(true);
});

it("renders only the row a new timeline item adds", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  session.state.set((s) => applyTimelinePage(s, task.task_id, conversation(task.current_run!), false));
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(screen.getAllByText(/^Ran check/)).toHaveLength(3);
  vi.mocked(stepsSummary).mockClear();
  parsed.length = 0;

  const item: TimelineItem = { seq: 40, at: 4000, run_id: task.current_run!, item: { kind: "agent_message", text: "Checked", partial: false } };
  const seq = session.state.get().journalHead + 1;
  act(() => session.state.set((s) => applyEvent(s, { seq, at: 4000, source: { kind: "companion" }, provenance: "native", event: { type: "timeline_appended", task_id: task.task_id, item } }, Date.now())));

  expect(screen.getByText("Checked")).toBeTruthy();
  expect(parsed).toEqual(["Checked"]);
  expect(stepsSummary).not.toHaveBeenCalled();
});

it("shows the newer exact cached tail once, in its original partial reply after reconnect", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = { ...session.state.get().tasks[ids.tHeaders]!, state: "working" as const, current_run: "cut-off-run" };
  const text = "Sentence 41 finishes. Sentence 42 keeps its newest exact tail.";
  const live = { kind: "agent_text_delta" as const, task_id: task.task_id, run_id: task.current_run, message_key: "generation", text_offset: 0, text };
  session.state.set(s => applyLive(applyTimelinePage({ ...s, tasks: { ...s.tasks, [task.task_id]: task } }, task.task_id, [], false), live, 100));
  const view = render(<AppProvider app={app}><Transcript task={task} agent="Codex" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(screen.getAllByText(text)).toHaveLength(1);
  const body = { kind: "agent_message" as const, partial: true, message_key: "generation", text_offset: 0, text: "Sentence 41 finishes. Sentence 42 keeps" };
  const partial: TimelineItem = { seq: 100_002, at: 102, run_id: task.current_run, item: body };
  act(() => session.state.set(s => applyReplay(interruptLive(s), [
    { now: 101, env: { seq: 100_001, at: 101, source: { kind: "companion" }, provenance: "native", event: { type: "boot_epoch_changed", boot_epoch: "next" } } },
    { now: 102, env: { seq: 100_002, at: 102, source: { kind: "companion" }, provenance: "native", event: { type: "timeline_appended", task_id: task.task_id, item: partial } } },
    { now: 103, env: { seq: 100_003, at: 103, source: { kind: "companion" }, provenance: "native", event: { type: "timeline_appended", task_id: task.task_id, item: { seq: 100_003, at: 103, run_id: task.current_run, item: { kind: "run_ended", run_id: task.current_run, state: "reconciliation_required" } } } } },
  ])));
  expect(screen.getAllByText(text)).toHaveLength(1);
  expect(view.container.querySelectorAll(".talk-log__item--agent")).toHaveLength(1);
  act(() => session.state.set(s => applyTimelinePage(s, task.task_id, [partial], false)));
  expect(screen.getAllByText(text)).toHaveLength(1);
  expect(view.container.querySelectorAll(".talk-agent--live")).toHaveLength(0);
});

it("keeps earlier pages while reading and releases them when the transcript closes", () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  const items: TimelineItem[] = Array.from({ length: 160 }, (_, seq) => ({ seq, at: seq, run_id: null, item: { kind: "note", text: `Step ${seq}` } }));
  session.state.set((s) => applyTimelinePage(s, task.task_id, items, false));
  const view = render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  const seq = session.state.get().journalHead + 1;
  act(() => session.state.set((s) => applyEvent(s, { seq, at: 4000, source: { kind: "companion" }, provenance: "native",
    event: { type: "timeline_appended", task_id: task.task_id, item: { ...items[0]!, seq: 160 } } }, 4000)));
  expect(session.state.get().timelines[task.task_id]!.items).toHaveLength(161);
  view.unmount();
  expect(session.state.get().timelineReaders).toEqual({});
  expect(session.state.get().timelines[task.task_id]!.items).toHaveLength(80);
  expect(session.state.get().timelines[task.task_id]!.hasMore).toBe(true);
});

it("keeps the conversation on screen while a reconnect reloads its newest page", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  session.state.set((s) => applyTimelinePage(s, task.task_id, conversation(task.current_run!), false));
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(screen.getByText("Question 3")).toBeTruthy();

  // As a reconnect's snapshot does: every timeline is to be reloaded, its items kept.
  act(() => session.state.set((s) => ({ ...s, timelines: Object.fromEntries(Object.entries(s.timelines).map(([id, tl]) => [id, { ...tl, loaded: false }])) })));
  expect(screen.queryByLabelText("Loading the conversation")).toBeNull();
  expect(screen.getByText("Question 3")).toBeTruthy();

  // A journal reset leaves nothing to show, so it loads again.
  act(() => session.state.set((s) => ({ ...s, timelines: { ...s.timelines, [task.task_id]: { items: [], hasMore: true, loaded: false } } })));
  expect(screen.getByLabelText("Loading the conversation")).toBeTruthy();
});

it("shows the loading dots only for a conversation it holds nothing of", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  const hold = (items: TimelineItem[]) => session.state.set((s) => ({ ...s, timelines: { ...s.timelines, [task.task_id]: { items, hasMore: true, loaded: false } } }));
  hold([]);
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  expect(screen.getByLabelText("Loading the conversation")).toBeTruthy();
  // What arrived for it meanwhile is shown while its page is on the way.
  // What comes before that isn't known yet, so it isn't offered.
  act(() => hold(conversation(task.current_run!)));
  expect(screen.queryByLabelText("Loading the conversation")).toBeNull();
  expect(screen.getByLabelText("Conversation").children.length).toBeGreaterThan(0);
  expect(screen.queryByRole("button", { name: "Show earlier messages" })).toBeNull();
});

it("says offline that a conversation it holds only the end of has more", async () => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  const hold = (items: TimelineItem[], hasMore: boolean) => session.state.set((s) => ({ ...s, timelines: { ...s.timelines, [task.task_id]: { items, hasMore, loaded: false } } }));
  hold(conversation(task.current_run!), true);
  render(<AppProvider app={app}><Transcript task={task} agent="Claude Code" /></AppProvider>);
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
  const more = () => screen.queryByText(`Earlier messages load once ${app.profile.name} is connected.`);
  // Connected, its page is already on the way.
  expect(more()).toBeNull();
  await act(async () => { window.__sim!.offline(); await vi.advanceTimersByTimeAsync(100); });
  expect(more()).toBeTruthy();
  expect(screen.getByText("Question 1")).toBeTruthy();
  // One held from its first run, or in full, has nothing earlier to load.
  const first = taskRuns(session.state.get(), task.task_id).reduce((a, b) => a.admitted_at <= b.admitted_at ? a : b).run_id;
  const start: TimelineItem = { seq: 1, at: 1, run_id: first, item: { kind: "run_started", run_id: first } };
  act(() => hold([start, ...conversation(task.current_run!)], true));
  expect(more()).toBeNull();
  act(() => hold(conversation(task.current_run!), false));
  expect(more()).toBeNull();
});
