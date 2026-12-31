// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { HostProfile } from "../host/link";
import { HostSession } from "../host/session";
import { hostInfo, ids, projects, runs, tasks } from "../dev/sim/scenario";
import type { Task, TimelineItem } from "../protocol/types";
import { applyTimelinePage, emptyHostState, type HostState } from "../state/projection";
import { cacheObservations, cachedHeardAt, forgetCache, SAVE_AFTER_MS, savedView } from "./offline";

const profile = { profileId: "profile", hostId: ids.host } as HostProfile;
const byId = <T,>(list: T[], id: (t: T) => string) => Object.fromEntries(list.map((t) => [id(t), t]));
const note = (seq: number, text = `Step ${seq}`): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "note", text } });
const step = (seq: number, chars: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "activity", tool: "Bash", summary: "Ran a command", status: "succeeded", detail: "x".repeat(chars) } });
const INDEX = "read-cache.v2.profile", part = (name: string) => `${INDEX}/${name}`;

let session: HostSession;
let off: () => void;
const start = (): HostState => ({ ...emptyHostState, hostId: ids.host, host: hostInfo(1000), capabilities: hostInfo(1000).capabilities, bootEpoch: "boot-1", journalHead: 40,
  caughtUp: true, lastHeardAt: 1000, projects: byId(projects(1000), (p) => p.project_id), tasks: byId(tasks(1000), (t) => t.task_id), runs: byId(runs(1000), (r) => r.run_id) });
const settle = () => vi.advanceTimersByTime(SAVE_AFTER_MS);

beforeEach(() => {
  vi.useFakeTimers();
  localStorage.clear();
  session = new HostSession("profile", { connect() {}, disconnect() {}, send: () => true, listen: () => () => {} });
  session.state.set(applyTimelinePage(start(), ids.tDash, [note(1)], false));
  off = cacheObservations(profile, session);
});
afterEach(() => { off(); vi.useRealTimers(); vi.restoreAllMocks(); localStorage.clear(); });
const change = (over: Partial<HostState> | ((s: HostState) => HostState)) => session.state.set(typeof over === "function" ? over : (s) => ({ ...s, ...over }));

it("comes back with the lists, recent conversations and the place in the journal they are from", () => {
  change({ lastHeardAt: 2000, journalHead: 41 });
  settle();
  const { state, position } = savedView(profile)!;
  expect(position).toEqual({ bootEpoch: "boot-1", seq: 41 });
  expect(state.tasks).toEqual(session.state.get().tasks);
  expect(state.runs).toEqual(session.state.get().runs);
  expect(state.lastHeardAt).toBe(2000);
  expect(cachedHeardAt(profile)).toBe(2000);
  // Shown at once, and checked against the computer when it is opened.
  expect(state.timelines[ids.tDash]).toEqual({ items: [note(1)], hasMore: false, loaded: false });
  // Nothing here follows the journal yet.
  expect(state).toMatchObject({ journalHead: 0, caughtUp: false });
});

it("keeps what the computer supports, and nothing it allows, asks or lends", () => {
  change((s) => ({ ...s, lastHeardAt: 2000, grants: { tasks: true } as HostState["grants"], approvals: { secret: {} as never }, control: { screen: {} as never }, attention: { a: {} as never } }));
  settle();
  const { state } = savedView(profile)!;
  expect(state.capabilities?.features).toEqual(session.state.get().capabilities?.features);
  expect(state.capabilities?.terminal.state).toBe("unknown");
  expect(state.capabilities?.app_updates).toBeUndefined();
  expect(state).toMatchObject({ grants: null, approvals: {}, control: {}, attention: {} });
  const all = Object.keys(localStorage).map((k) => localStorage.getItem(k)).join("");
  expect(all).not.toContain("secret");
});

it("never saves a view while it is catching up", () => {
  change({ lastHeardAt: 2000, journalHead: 41 });
  settle();
  change({ caughtUp: false, journalHead: 99, lastHeardAt: 3000 });
  settle();
  window.dispatchEvent(new Event("pagehide"));
  expect(savedView(profile)).toMatchObject({ position: { seq: 41 }, state: { lastHeardAt: 2000 } });
});

it("writes only what changed", () => {
  change({ lastHeardAt: 2000 });
  settle();
  const set = vi.spyOn(Storage.prototype, "setItem");
  const wrote = () => { const keys = set.mock.calls.map(([k]) => k); set.mockClear(); return keys; };
  change({ lastHeardAt: 3000 });
  settle();
  expect(wrote()).toEqual([INDEX]);
  change((s) => applyTimelinePage(s, ids.tDash, [note(2)], false));
  settle();
  expect(wrote()).toEqual([part(`t.${ids.tDash}`), INDEX]);
  change((s) => ({ ...s, tasks: { ...s.tasks, [ids.tDash]: { ...s.tasks[ids.tDash]!, title: "Renamed" } } }));
  settle();
  expect(wrote()).toEqual([part("tasks"), INDEX]);
  expect(savedView(profile)?.state.tasks[ids.tDash]?.title).toBe("Renamed");
  expect(savedView(profile)?.state.timelines[ids.tDash]?.items.map((i) => i.seq)).toEqual([1, 2]);
});

it("does no work while changes stream in, and saves at once when the app is hidden", () => {
  const set = vi.spyOn(Storage.prototype, "setItem");
  for (let i = 0; i < 100; i++) change({ journalHead: 41 + i, lastHeardAt: 2000 + i });
  expect(set).not.toHaveBeenCalled();
  window.dispatchEvent(new Event("pagehide"));
  expect(savedView(profile)?.position?.seq).toBe(140);
});

it("shows a view whose parts are from different moments without claiming a place in the journal", () => {
  change({ lastHeardAt: 2000 });
  settle();
  // The app was closed between writing a part and the index that names it.
  const raw = localStorage.getItem(part("tasks"))!;
  localStorage.setItem(part("tasks"), `later${raw.slice(raw.indexOf("\n"))}`);
  expect(savedView(profile)?.position).toBeNull();
  expect(Object.keys(savedView(profile)!.state.tasks)).toHaveLength(tasks(1000).length);
});

it("keeps unfinished and recent work when there is more than fits, instead of nothing", () => {
  const model = session.state.get().tasks[ids.tDash]!;
  const many: Task[] = Array.from({ length: 1500 }, (_, i) => ({ ...model, task_id: `task-${i}`, title: "x".repeat(1500), state: i === 0 ? "working" : "completed", updated_at: i }));
  change({ tasks: byId(many, (t) => t.task_id), runs: {}, timelines: {}, lastHeardAt: 2000 });
  settle();
  const { state, position } = savedView(profile)!;
  const kept = Object.keys(state.tasks);
  expect(kept.length).toBeGreaterThan(300);
  expect(kept.length).toBeLessThan(1500);
  expect(kept).toContain("task-0");
  expect(kept).toContain("task-1499");
  expect(kept).not.toContain("task-1");
  // "The same as you have" would mean nothing for the rest.
  expect(position).toBeNull();
});

it("keeps the conversations opened last, and a long one without the output of its steps", () => {
  const taskIds = Object.keys(session.state.get().tasks).slice(0, 6);
  change((s) => ({ ...s, lastHeardAt: 2000, timelines: Object.fromEntries(taskIds.map((id) => [id, { items: Array.from({ length: 60 }, (_, i) => note(i, "y".repeat(2200))), hasMore: false, loaded: true }])) }));
  settle();
  expect(Object.keys(savedView(profile)!.state.timelines)).toEqual(taskIds.slice(-4));
  change((s) => ({ ...s, lastHeardAt: 3000, timelines: { [taskIds[0]!]: { items: [step(1, 200_000), step(2, 40)], hasMore: false, loaded: true } } }));
  settle();
  const { items } = savedView(profile)!.state.timelines[taskIds[0]!]!;
  expect(items[0]!.item).toMatchObject({ summary: "Ran a command", detail: null, detail_bytes: 200_000 });
  expect(items[1]).toEqual(step(2, 40));
  // The conversations no longer listed are gone from the phone too.
  expect(Object.keys(localStorage).filter((k) => k.startsWith(part("t.")))).toEqual([part(`t.${taskIds[0]}`)]);
});

it("gives up conversations before the lists when storage is full", () => {
  const set = Storage.prototype.setItem;
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
    if (key.startsWith(part("t."))) throw new DOMException("Full", "QuotaExceededError");
    set.call(this, key, value);
  });
  change({ lastHeardAt: 2000 });
  settle();
  expect(savedView(profile)).toMatchObject({ position: { seq: 40 }, state: { timelines: {} } });
});

it("opens on what the version before this saved, once", () => {
  const { host, projects, tasks, runs, timelines, libraryRoots } = session.state.get();
  localStorage.setItem("read-cache.v1.profile", JSON.stringify({ hostId: ids.host, host, lastHeardAt: 900, projects, tasks, runs, timelines, libraryRoots }));
  expect(savedView(profile)).toMatchObject({ position: null, state: { lastHeardAt: 900 } });
  expect(cachedHeardAt(profile)).toBe(900);
  change({ lastHeardAt: 2000 });
  settle();
  expect(localStorage.getItem("read-cache.v1.profile")).toBeNull();
  expect(savedView(profile)?.state.lastHeardAt).toBe(2000);
});

it("forgets one computer's view and leaves another's", () => {
  change({ lastHeardAt: 2000 });
  settle();
  localStorage.setItem("read-cache.v2.profile-2", "kept");
  forgetCache("profile");
  expect(Object.keys(localStorage)).toEqual(["read-cache.v2.profile-2"]);
});
