// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, useHost, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { appLock } from "../../platform/lock";
import type { AttentionItem, Run, Task, TimelineItem } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { applyTimelinePage } from "../../state/projection";
import { TRY_AGAIN } from "../work/outcome";
import { Transcript } from "./Transcript";

vi.mock("../work/pictures", () => ({
  acquirePicture: vi.fn(),
  usePicture: () => ({ picture: { url: "blob:task-picture" } }),
}));

const subjects = [
  { key: "picture", title: "Draw the new layout", state: "completed" },
  { key: "stopped", title: "Label the samples", state: "interrupted" },
  { key: "failed", title: "Check the export", state: "failed" },
  { key: "followed", title: "Proofread the notes", state: "completed" },
  { key: "approval", title: "Check the page", state: "awaiting_decision" },
] as const;
const chat = "test-chat";
const chatRun = "test-chat-turn";
let app: App;
let stopLock: () => void;
let observers: Map<Element, (visible: boolean) => void>;
const advance = (ms = 300) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(async () => {
  localStorage.clear();
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  observers = new Map();
  vi.stubGlobal("IntersectionObserver", class {
    private target?: Element;
    constructor(readonly callback: IntersectionObserverCallback) {}
    observe(target: Element) {
      this.target = target;
      observers.set(target, visible => this.callback([{ target, isIntersecting: visible } as IntersectionObserverEntry], this as unknown as IntersectionObserver));
    }
    disconnect() { if (this.target) observers.delete(this.target); }
  });
  const platform = createSimPlatform();
  stopLock = appLock(platform).start();
  const host = window.__sim!.host;
  const template = host.tasks.find(t => t.task_id === ids.tHeaders)!;
  const oldRun = host.runs.find(r => r.run_id === ids.rHeaders)!;
  const at = Date.now();
  const append = (taskId: string, runId: string, item: TimelineItem["item"]) => {
    host.emit({ type: "timeline_appended", task_id: taskId, item: { seq: host.seq + 1, at, run_id: runId, item } });
  };
  const run = (taskId: string, runId: string, state: Run["state"]): Run => ({
    ...oldRun, task_id: taskId, run_id: runId, state, outcome: null, admitted_at: at,
    ended_at: state === "awaiting_approval" ? null : at, mode: "ask", holds_writer: false,
  });
  for (const row of subjects) {
    const runId = `${row.key}-run`;
    const task: Task = { ...template, task_id: row.key, current_run: runId, title: row.title, state: row.state, mode: row.key === "approval" ? "work" : "ask", github: undefined };
    const result = run(row.key, runId, row.state === "awaiting_decision" ? "awaiting_approval" : row.state);
    result.mode = task.mode;
    host.tasks.push(task);
    host.runs.push(result);
    append(row.key, runId, { kind: "run_started", run_id: runId });
    if (row.key === "picture" || row.key === "followed") {
      result.outcome = { summary: null, changed_files: [{ path: "layout.md", change: "modified", added: 1, removed: 0 }], checks: [], still_active: [], unknowns: [], usage: null };
      append(row.key, runId, { kind: "shown", shown: { what: "media", artifact_id: `image-${row.key}`, path: "layout.png", media_type: "image/png", caption: row.key === "picture" ? "New layout" : "Old layout", invite: null } });
    }
    if (row.key === "picture") {
      const preview = { preview_id: "design-preview", project_id: task.project_id, label: "Layout preview", url: "https://example.com/preview", reachable: true, checked_at: at };
      host.previews.push(preview);
      append(row.key, runId, { kind: "shown", shown: { what: "preview", preview_id: preview.preview_id, label: preview.label, url: preview.url, note: null } });
    }
    if (row.key === "approval") host.approvals.push({ ...host.approvals[0]!, approval_id: "report-approval", task_id: row.key, run_id: runId, title: "Open a test page", headline: undefined });
    else append(row.key, runId, { kind: "run_ended", run_id: runId, state: result.state });
  }
  host.tasks.push({ ...template, task_id: chat, title: "Planning chat", current_run: chatRun, conversation: true, mode: "ask", github: undefined });
  host.runs.push({ ...run(chat, chatRun, "completed"), chat_report: true, reported: subjects.map(row => ({ task_id: row.key, run_id: `${row.key}-run`, ...(row.key === "followed" ? { followed: true } : {}) })) });
  append(chat, chatRun, { kind: "run_started", run_id: chatRun });
  append(chat, chatRun, { kind: "note", text: "Ophio asked the agent to report back on the finished work." });
  append(chat, chatRun, { kind: "agent_message", text: "The layout is ready, but the export check failed.", partial: false });
  append(chat, chatRun, { kind: "run_ended", run_id: chatRun, state: "completed" });
  const attention = (id: string, kind: AttentionItem["kind"], key: string, runId = `${key}-run`): AttentionItem => ({
    attention_id: id, kind, title: "Task alert", body: null, task_id: key, run_id: runId, approval_id: null, created_at: at, resolved_at: null, priority: 1,
  });
  host.attention.push(attention("picture-done", "completed", "picture"), attention("export-failed", "failure", "failed"),
    attention("question", "question", "approval"), attention("approval-alert", "approval", "approval"),
    attention("another-run", "failure", "failed", "older-run"));
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, session, profile, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start();
  await vi.advanceTimersByTimeAsync(900);
});

afterEach(() => {
  cleanup(); stopLock(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

function Chat() {
  const task = useHost(s => s.tasks[chat]!);
  return <Transcript task={task} agent="The agent" />;
}
function view(active = true) {
  return <AppProvider app={app}><RouteProvider value={{ tab: "talk", route: { screen: "talk" }, depth: 0, active }}><Chat /></RouteProvider></AppProvider>;
}
const report = () => screen.getByRole("region", { name: "Results from Tasks" });
function intersect(element: Element, visible = true) {
  const show = observers.get(element);
  if (!show) throw new Error("Element is not observed");
  act(() => show(visible));
}
const result = (title: string) => within(report()).getByRole("heading", { name: title }).closest("li")!;

it("puts tasks that need help first, with pictures, previews, real actions and a quiet line for followed work", async () => {
  render(view()); await advance();
  expect(screen.getByText("The layout is ready, but the export check failed.").compareDocumentPosition(report()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(within(report()).getAllByRole("listitem").map(li => within(li).getAllByRole("heading", { level: 3 })[0]!.textContent)).toEqual([
    "Check the export", "Check the page", "Draw the new layout", "Proofread the notes", "Label the samples",
  ]);
  const row = result("Draw the new layout");
  intersect(report()); intersect(row);
  await advance(900);
  expect(within(row).getByRole("img", { name: "New layout" })).toBeTruthy();
  expect(within(row).getByRole("button", { name: /Open Layout preview in browser/ })).toBeTruthy();
  expect(within(row).getByRole("button", { name: "Draw on it" })).toBeTruthy();
  fireEvent.click(within(row).getByRole("button", { name: /See changes/ }));
  expect(app.ui.route()).toEqual({ screen: "receipt", taskId: "picture", runId: "picture-run", section: "changes" });
  expect(within(result("Check the export")).getByText("Didn’t finish")).toBeTruthy();
  expect(within(result("Label the samples")).getByRole("button", { name: "Carry on" })).toBeTruthy();
  const followed = result("Proofread the notes");
  expect(within(followed).getByText(/You followed this in Tasks/)).toBeTruthy();
  expect(within(followed).getAllByRole("button").map(b => b.textContent)).toEqual(["Open task"]);
  expect(within(followed).queryByRole("img")).toBeNull();
});

it("shows a mirrored batch exactly once, leaving the task's receipt actions under the report", async () => {
  const host = window.__sim!.host;
  for (const { event } of [...host.journal]) {
    if (event.type !== "timeline_appended" || event.task_id !== "picture") continue;
    const item = event.item;
    if (item.item.kind !== "shown") continue;
    host.emit({ type: "timeline_appended", task_id: chat, item: {
      seq: host.seq + 1, at: item.at, run_id: null, item: { ...item.item, from_task: "picture" },
    } });
  }
  render(view()); await advance();
  const row = result("Draw the new layout");
  intersect(report()); intersect(row); await advance(900);
  expect(screen.getAllByRole("img", { name: "New layout" })).toHaveLength(1);
  expect(screen.getAllByRole("button", { name: /Open Layout preview in browser/ })).toHaveLength(1);
  expect(within(row).queryByRole("img")).toBeNull();
  expect(within(row).getByRole("button", { name: /See changes/ })).toBeTruthy();
  expect(within(row).getByRole("button", { name: /Open task/ })).toBeTruthy();
});

it("fills in a missing delivery until the earlier Chat page arrives, retaining a different share of the same page", async () => {
  render(view()); await advance();
  const row = result("Draw the new layout");
  intersect(report()); intersect(row); await advance(900);
  expect(within(row).getByRole("img", { name: "New layout" })).toBeTruthy();
  const earlier: TimelineItem[] = [];
  const child = app.session.state.get().timelines.picture!;
  const items: TimelineItem[] = [];
  for (const original of child.items) {
    const { item, at, seq } = original;
    if (item.kind === "shown") {
      earlier.push({ seq, at, run_id: null, item: { ...item, from_task: "picture" } });
      if (item.shown.what === "preview") {
        const other = { ...item.shown, note: "Try the first version." };
        items.push({ ...original, at: at - 1, item: { kind: "shown", shown: other } });
      }
    }
    items.push(original);
  }
  act(() => app.session.state.set(s => applyTimelinePage({ ...s, timelines: { ...s.timelines, picture: {
    ...child, items: items.map((item, seq) => ({ ...item, seq })),
  } } }, chat, earlier, false, true)));
  expect(within(row).queryByRole("img")).toBeNull();
  expect(screen.getAllByRole("img", { name: "New layout" })).toHaveLength(1);
  expect(within(row).getByRole("button", { name: /See changes/ })).toBeTruthy();
  expect(within(row).getByText("Try the first version.")).toBeTruthy();
  expect(within(row).queryByRole("combobox")).toBeNull();
});

it("finds an earlier batch behind a long final check but not a later edit or an earlier report's pictures", async () => {
  const host = window.__sim!.host;
  const check = "check-only";
  const at = Date.now();
  const append = (runId: string, when: number, item: TimelineItem["item"]) => host.emit({ type: "timeline_appended", task_id: "picture",
    item: { seq: host.seq + 1, at: when, run_id: runId, item } });
  const picture = (caption: string): TimelineItem["item"] => ({ kind: "shown", shown: {
    what: "media", media_type: "image/png", caption, invite: null, artifact_id: caption, path: "layout.png",
  } });
  append("edit", at, picture("Updated colors"));
  append(check, at + 1, { kind: "run_started", run_id: check });
  for (let i = 0; i < 90; i++) append(check, at + 2, { kind: "note", text: "Waiting for checks" });
  append(check, at + 3, { kind: "run_ended", run_id: check, state: "completed" });
  append(check, at + 5, picture("After the report"));
  append("future", at + 6, picture("Later edit"));
  await advance();
  app.session.state.set(s => ({ ...s,
    tasks: { ...s.tasks, picture: { ...s.tasks.picture!, from_chat: chat } },
    runs: { ...s.runs,
      previous: { ...s.runs[chatRun]!, run_id: "previous", admitted_at: at - 1, reported: [{ task_id: "picture", run_id: "picture-run" }] },
      [chatRun]: { ...s.runs[chatRun]!, admitted_at: at + 4, reported: [{ task_id: "picture", run_id: check }] },
      [check]: { ...s.runs["picture-run"]!, run_id: check, admitted_at: at + 1, ended_at: at + 3 },
    },
  }));
  render(view()); await advance();
  const row = result("Draw the new layout");
  intersect(report()); intersect(row); await advance(1_200);
  expect(within(row).queryAllByRole("img").map(i => i.getAttribute("alt"))).toEqual(["Updated colors"]);
  expect(within(row).queryByRole("combobox")).toBeNull();
  expect(within(row).queryByRole("button", { name: /Open Layout preview/ })).toBeNull();
});

it("keeps each share with the right report when a waiting turn is reported again after completion", async () => {
  const host = window.__sim!.host;
  const at = Date.now();
  const later = "report-after-wait";
  const append = (taskId: string, runId: string, item: TimelineItem["item"]) => host.emit({ type: "timeline_appended", task_id: taskId,
    item: { seq: host.seq + 1, at, run_id: runId, item } });
  append("picture", "picture-run", { kind: "shown", shown: {
    what: "media", media_type: "image/png", caption: "Edited after answering", invite: null, artifact_id: "edited", path: "edit.png",
  } });
  append(chat, later, { kind: "run_started", run_id: later });
  append(chat, later, { kind: "run_ended", run_id: later, state: "completed" });
  await advance();
  app.session.state.set(s => ({ ...s, runs: { ...s.runs,
    [later]: { ...s.runs[chatRun]!, run_id: later, admitted_at: at, ended_at: at, reported: [{ task_id: "picture", run_id: "picture-run" }] },
  } }));
  render(view()); await advance();
  const [first, second] = screen.getAllByRole("region", { name: "Results from Tasks" });
  const row = (region: HTMLElement) => within(region).getByRole("heading", { name: "Draw the new layout" }).closest("li")!;
  intersect(first!); intersect(row(first!)); await advance(900);
  expect(within(first!).getByRole("img", { name: "New layout" })).toBeTruthy();
  expect(within(first!).queryByRole("combobox")).toBeNull();
  expect(within(second!).getByRole("img", { name: "Edited after answering" })).toBeTruthy();
  expect(within(second!).queryByRole("combobox")).toBeNull();
  expect(within(second!).queryByRole("button", { name: /Open Layout preview/ })).toBeNull();
});

it("stops automatically reading after six pages even if a report points into a much longer task", async () => {
  const host = window.__sim!.host;
  for (let i = 0; i < 700; i++) {
    host.emit({ type: "timeline_appended", task_id: "picture", item: {
      seq: host.seq + 1, at: Date.now(), run_id: "later", item: { kind: "note", text: "Checking another change" },
    } });
  }
  await advance(900);
  const load = vi.spyOn(app.session, "loadTimeline");
  render(view()); await advance();
  const row = result("Draw the new layout");
  intersect(report()); intersect(row);
  for (let i = 0; i < 10; i++) await advance();
  expect(load.mock.calls.filter(([id]) => id === "picture")).toHaveLength(6);
  expect(app.session.state.get().timelines.picture?.hasMore).toBe(true);
  expect(within(row).getByRole("button", { name: "Open task" })).toBeTruthy();
});

it("keeps the result visible without calling an active review done", async () => {
  app.session.state.set(s => ({ ...s, tasks: { ...s.tasks, picture: { ...s.tasks.picture!, github: {
    link: { type: "new_pr" }, stage: "checking", rounds: 1,
    approval: { areas: [{ area: "release_or_build" }], head: "revision" },
    pr: { number: 3, url: "", state: "open", draft: true, head: "revision", passed: 3, failed: 0, pending: 0, unresolved: 0, conflict: false },
  } } } }));
  render(view()); await advance();
  const row = result("Draw the new layout");
  intersect(report()); intersect(row); await advance(900);
  expect(within(row).getByText("Still being checked")).toBeTruthy();
  expect(within(row).queryByText("Done")).toBeNull();
  expect(within(row).getByRole("img", { name: "New layout" })).toBeTruthy();
  expect(result("Check the page").querySelector(".task-report__status")?.textContent).toBe("Approval needed");
  const task = app.session.state.get().tasks.picture!;
  const update = (github: Task["github"]) => act(() => app.session.state.set(s => ({ ...s,
    tasks: { ...s.tasks, picture: { ...task, github } },
  })));
  const paused = { ...task.github!.pr!, pending: 1, passed: 2, billing_blocked: true };
  update({ ...task.github!, pr: paused });
  expect(within(row).getByText("Checks not running")).toBeTruthy();
  expect(within(row).queryByText("Still being checked")).toBeNull();
  update({ ...task.github!, pr: { ...paused, failed: 1 } });
  expect(within(row).getByText("Checks not running · 1 failed")).toBeTruthy();
  update({ ...task.github!, stage: "ready" });
  expect(within(row).getByText("Approval needed to merge")).toBeTruthy();
  // A separate, read-only review can be done even though the change is not.
  update({ ...task.github!, link: { type: "check", number: 3 } });
  expect(within(row).getByText("Done")).toBeTruthy();
});

it("retries the right task at once and leaves the person in the chat", async () => {
  const command = vi.spyOn(app.session, "command");
  render(view()); await advance();
  window.__sim!.latency(800);
  const row = result("Check the export");
  const retry = within(row).getByRole<HTMLButtonElement>("button", { name: "Try again" });
  const revision = app.session.state.get().tasks.failed?.revision;
  fireEvent.click(retry);
  expect(retry.disabled).toBe(true);
  expect(retry.getAttribute("aria-busy")).toBe("true");
  await advance(50);
  expect(command).toHaveBeenCalledWith(expect.objectContaining({ command: "resume_task", task_id: "failed", text: TRY_AGAIN }), expect.objectContaining({ expectedRevision: revision }));
  await advance(2_500);
  expect(app.session.state.get().tasks.failed?.current_run).not.toBe("failed-run");
  expect(within(row).queryByRole("button", { name: "Try again" })).toBeNull();
  expect(app.ui.route().screen).toBe("talk");
});

it("takes a live approval with the same pending controls as its task", async () => {
  const send = app.session.command.bind(app.session);
  const command = vi.spyOn(app.session, "command").mockImplementation(async (...args) => {
    await new Promise(resolve => setTimeout(resolve, 700));
    return send(...args);
  });
  render(view()); await advance();
  const row = result("Check the page");
  const allow = within(row).getByRole<HTMLButtonElement>("button", { name: /Allow/ });
  fireEvent.click(allow);
  expect(allow.disabled).toBe(true);
  expect(allow.getAttribute("aria-busy")).toBe("true");
  expect(command).toHaveBeenCalledWith({ command: "resolve_approval", approval_id: "report-approval", decision: { decision: "allow" } }, expect.objectContaining({ expectedRevision: 1 }));
  await advance(2_600);
  expect(app.session.state.get().approvals["report-approval"]!.state, row.textContent ?? "").toBe("allowed");
  expect(within(row).queryByRole("button", { name: /Allow/ })).toBeNull();
});

it("acknowledges only exact result alerts that enter the active chat's viewport", async () => {
  const command = vi.spyOn(app.session, "command");
  const mounted = render(view(false)); await advance();
  intersect(result("Check the export")); intersect(result("Check the page"));
  await advance();
  expect(command).not.toHaveBeenCalled();
  mounted.rerender(view()); await advance();
  const acknowledged = () => command.mock.calls.flatMap(([c]) => c.command === "acknowledge_attention" ? [c.attention_id] : []);
  expect(acknowledged()).toEqual(["export-failed"]);
  intersect(result("Draw the new layout")); await advance();
  expect(acknowledged()).toEqual(["export-failed", "picture-done"]);
  expect(app.session.state.get().attention["picture-done"]!.resolved_at).not.toBeNull();
  expect(app.session.state.get().attention.question!.resolved_at).toBeNull();
  expect(app.session.state.get().attention["approval-alert"]!.resolved_at).toBeNull();
});

it("loads an older task and run on demand and leaves an open-task button for a missing run", async () => {
  const taskLoad = vi.spyOn(app.session, "loadTask");
  const runLoad = vi.spyOn(app.session, "loadRun");
  const host = window.__sim!.host;
  host.runs = host.runs.filter(r => r.run_id !== "stopped-run");
  app.session.state.set(s => {
    const tasks = { ...s.tasks }, runs = { ...s.runs };
    delete tasks.picture;
    delete runs["picture-run"];
    delete runs["followed-run"];
    delete runs["stopped-run"];
    return { ...s, tasks, runs };
  });
  render(view()); await advance();
  intersect(report()); await advance(1_200);
  expect(taskLoad).toHaveBeenCalledWith("picture");
  expect(runLoad).toHaveBeenCalledWith("followed-run");
  expect(runLoad).toHaveBeenCalledWith("stopped-run");
  expect(app.session.state.get().runs["picture-run"]).toBeTruthy();
  const missing = result("Label the samples");
  expect(within(missing).getByText("Stopped before it finished")).toBeTruthy();
  fireEvent.click(within(missing).getByRole("button", { name: "Open task" }));
  expect(app.ui.route()).toEqual({ screen: "receipt", taskId: "stopped", runId: "stopped-run" });
});
