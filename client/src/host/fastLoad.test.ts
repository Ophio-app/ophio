// SPDX-License-Identifier: Apache-2.0
//
// Opening the app on what it already holds: what it asks for with the
// sign-in, how the answers and the journal come together whichever arrives
// first, and when it falls back to reading everything again.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { allGrants } from "../dev/sim/host";
import * as fx from "../dev/sim/scenario";
import { snapshot } from "../platform/lifecycle.fixtures";
import type { ClientFrame, Query, QueryData, ServerFrame, Snapshot, Task, TimelineItem } from "../protocol/types";
import { emptyHostState, type HostState } from "../state/projection";
import type { ControlLink, LinkEvent, Opening } from "./link";
import { HostSession } from "./session";

type Sent = Exclude<ClientFrame, { type: "hello" } | { type: "authenticate" }>;
type QueryFrame = Extract<Sent, { type: "query" }>;

class Link implements ControlLink {
  sent: Sent[] = [];
  opening: Opening | null = null;
  checks = 0;
  features = fx.capabilities().features;
  #listener: ((e: LinkEvent) => void) | undefined;
  connect() {}
  disconnect() {}
  check() { this.checks++; }
  setParkable = vi.fn<(allowed: boolean) => void>();
  setOpening(opening: Opening | null) { this.opening = opening; }
  send(frame: Sent) { this.sent.push(frame); return true; }
  listen(listener: (e: LinkEvent) => void) { this.#listener = listener; return () => { this.#listener = undefined; }; }
  emit(e: LinkEvent) { this.#listener?.(e); }
  frame(frame: ServerFrame) { this.emit({ type: "frame", frame }); }
  connecting() { this.emit({ type: "state", state: { state: "connecting", attempt: 1 } }); }
  park() { this.emit({ type: "state", state: { state: "parked" } }); }
  offline() { this.emit({ type: "state", state: { state: "offline", since: 1, reason: "Connection interrupted", retryAt: null } }); }
  /** Signed in, with the opening on its way unless the link never sent it. */
  authenticate(head: number, { opened = true, boot = fx.ids.boot, hostId = fx.ids.host, grants = allGrants } = {}) {
    const sent = opened && this.opening?.bootEpoch === boot;
    if (sent) this.sent.push(...this.opening!.frames);
    this.emit({ type: "authenticated", challenge: { selected: { major: 1, minor: 0 }, host_id: hostId, boot_epoch: boot, server_nonce: "fixture" }, opened: sent,
      auth: { host_id: hostId, device_id: fx.ids.device, grants, capabilities: { ...fx.capabilities(), features: this.features }, companion_version: "test", journal_head: head } });
  }
  queries<K extends Query["kind"]>(kind: K) {
    return this.sent.filter((f): f is QueryFrame & { query: Extract<Query, { kind: K }> } => f.type === "query" && f.query.kind === kind);
  }
  subscribes() { return this.sent.flatMap((f) => (f.type === "subscribe" ? [f] : [])); }
  reply(query_id: string, data: QueryData) { this.frame({ type: "query_result", query_id, result: { Ok: data } }); }
  answer(data: QueryData) { this.reply(this.queries(data.kind as Query["kind"]).at(-1)!.query_id, data); }
}

const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const base = snapshot();
const [one, two] = base.tasks as [Task, Task];
const titled = (task: Task, title: string): Task => ({ ...task, title });
const note = (seq: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "note", text: `Step ${seq}` } });
const seqs = (taskId: string) => session.state.get().timelines[taskId]?.items.map((i) => i.seq);
const title = (taskId: string) => session.state.get().tasks[taskId]?.title;
const taskEvent = (seq: number, task: Task): ServerFrame => ({ type: "event", seq, at: seq, source: { kind: "companion" }, provenance: "native", event: { type: "task_upserted", task } });
const said = (seq: number, taskId: string): ServerFrame => ({ type: "event", seq, at: seq, source: { kind: "companion" }, provenance: "native", event: { type: "timeline_appended", task_id: taskId, item: note(seq) } });
/** The computer at `head`, sending these tasks and naming the rest as kept. */
const resumed = (head: number, tasks: Task[], over: Partial<Extract<QueryData, { kind: "resume" }>> = {}): Extract<QueryData, { kind: "resume" }> => ({
  kind: "resume", snapshot: { ...base, journal_head: head, tasks, runs: [] } as Snapshot,
  same_tasks: base.tasks.map((t) => t.task_id).filter((id) => !tasks.some((t) => t.task_id === id)), same_runs: base.runs.map((r) => r.run_id), ...over });
const byId = <T,>(list: T[], id: (t: T) => string) => Object.fromEntries(list.map((t) => [id(t), t]));
const kept = (): HostState => ({ ...emptyHostState, hostId: fx.ids.host, host: base.host, capabilities: fx.capabilities(), lastHeardAt: 1000,
  projects: byId(base.projects, (p) => p.project_id), tasks: byId(base.tasks, (t) => t.task_id), runs: byId(base.runs, (r) => r.run_id),
  timelines: { [one.task_id]: { items: [note(1), note(2)], hasMore: false, loaded: false }, [two.task_id]: { items: [note(3)], hasMore: false, loaded: false } } });

let link: Link;
let session: HostSession;
let now: number;
const make = (id = "fast") => new HostSession(id, link, () => now);
beforeEach(() => {
  localStorage.clear();
  now = Date.now();
  link = new Link();
  session = make();
  session.onScreen = () => [one.task_id];
});
afterEach(() => { session.stop(); vi.useRealTimers(); vi.restoreAllMocks(); });

/** Opened on the saved view, up to the sign-in. */
function openCold(head = 60, auth: Parameters<Link["authenticate"]>[1] = {}) {
  session.restore(kept(), { bootEpoch: fx.ids.boot, seq: 40 });
  session.start();
  link.connecting();
  link.authenticate(head, auth);
}
/** Connected, whole and caught up at `head`. */
async function live(head = 40) {
  session.start();
  link.connecting();
  link.authenticate(head);
  link.answer({ kind: "snapshot", ...base, journal_head: head });
  await flush();
  void session.loadTimeline(one.task_id);
  link.answer({ kind: "timeline_brief", items: [note(1), note(2)], has_more: false });
  for (const f of link.queries("harnesses")) link.reply(f.query_id, { kind: "harnesses", harnesses: [] } as unknown as QueryData);
  await flush();
  link.frame({ type: "caught_up", head });
  // Next up, for the projects with something that may be answered there.
  const read = new Set<string>();
  for (let left = link.queries("queue"); left.length; left = link.queries("queue").filter((f) => !read.has(f.query_id))) {
    for (const f of left) { read.add(f.query_id); link.reply(f.query_id, { kind: "queue", queue: { project_id: f.query.project_id, revision: 1, paused: false, writer: null, items: [] } }); }
    await flush();
  }
  link.sent = [];
}

it("keeps the screen and resumes the journal without rereading cached details after a long park", async () => {
  await live();
  const off = session.watchTimeline(one.task_id);
  link.park();
  expect(session.state.get()).toMatchObject({ caughtUp: false, journalHead: 40 });
  expect(title(one.task_id)).toBe(one.title);
  expect(seqs(one.task_id)).toEqual([1, 2]);
  now += 60_000;
  link.connecting();
  expect(link.opening).toBeNull();
  link.authenticate(42);
  expect(link.sent.map((f) => f.type)).toEqual(["subscribe"]);
  expect(link.subscribes()).toMatchObject([{ after_seq: 40 }]);
  link.frame(taskEvent(41, titled(one, "Renamed while away")));
  link.frame(said(42, one.task_id));
  expect(title(one.task_id)).toBe(one.title);
  link.frame({ type: "caught_up", head: 42 });
  expect(title(one.task_id)).toBe("Renamed while away");
  expect(seqs(one.task_id)).toEqual([1, 2, 42]);
  expect(session.state.get()).toMatchObject({ caughtUp: true, journalHead: 42 });
  expect(link.queries("timeline_brief")).toHaveLength(0);
  off();
});

it.each(["another boot", "new grants", "the journal rolled back", "a gap"])("reads again rather than trusting the parked view after %s", async (reason) => {
  await live();
  link.park();
  now += 60_000;
  link.connecting();
  if (reason === "another boot") link.authenticate(50, { boot: "another-boot" });
  else if (reason === "new grants") link.authenticate(50, { grants: { ...allGrants, approvals: false } });
  else if (reason === "the journal rolled back") link.authenticate(20);
  else {
    link.authenticate(50);
    expect(link.subscribes()).toMatchObject([{ after_seq: 40 }]);
    link.frame({ type: "journal_gap", requested_from: 40, oldest_retained: 45 });
  }
  expect(link.queries("snapshot")).toHaveLength(1);
  link.answer({ kind: "snapshot", ...base, journal_head: 50 });
  await flush();
  expect(link.subscribes().at(-1)).toMatchObject({ after_seq: 50 });
  expect(link.queries("harnesses")).toHaveLength(1);
});

it("holds the page until all overlapping operations and the command receipt finish", async () => {
  await live();
  expect(link.setParkable).toHaveBeenLastCalledWith(true);
  const endPreparation = session.holdOpen();
  const endTransfer = session.holdOpen();
  const receipt = session.command({ command: "rename_task", task_id: one.task_id, title: "Renamed" }, { label: "Rename", expectedRevision: one.revision });
  const sent = link.sent.findLast((f) => f.type === "command")!;
  expect(link.setParkable).toHaveBeenLastCalledWith(false);
  endPreparation();
  endTransfer();
  endTransfer();
  expect(link.setParkable).toHaveBeenLastCalledWith(false);
  link.frame({ type: "receipt", command_id: sent.command_id, status: "accepted", seq: null, result: null, error: null });
  await receipt;
  expect(link.setParkable).toHaveBeenLastCalledWith(true);
});

it("asks with the sign-in for what changed since the saved view, and the conversation on screen", async () => {
  openCold();
  expect(link.opening?.bootEpoch).toBe(fx.ids.boot);
  expect(link.opening?.frames.map((f) => (f.type === "query" ? f.query : f))).toMatchObject([
    { kind: "resume", boot_epoch: fx.ids.boot, seq: 40, account_items: true },
    { kind: "timeline_brief", task_id: one.task_id, before_seq: null }, { kind: "harnesses" }]);
  // Nothing is asked twice.
  expect(link.sent.filter((f) => f.type !== "ping")).toHaveLength(3);
  // The saved view stays on screen until the answer.
  expect(title(one.task_id)).toBe(one.title);
  expect(seqs(one.task_id)).toEqual([1, 2]);

  link.answer(resumed(60, [titled(one, "Renamed meanwhile")]));
  await flush();
  expect(title(one.task_id)).toBe("Renamed meanwhile");
  expect(session.state.get().tasks[two.task_id]).toEqual(two);
  expect(Object.keys(session.state.get().runs)).toHaveLength(base.runs.length);
  expect(link.subscribes()).toMatchObject([{ after_seq: 60, brief: true }]);
  link.answer({ kind: "timeline_brief", items: [note(2), note(55)], has_more: false });
  await flush();
  link.frame({ type: "caught_up", head: 60 });
  expect(seqs(one.task_id)).toEqual([2, 55]);
  expect(session.state.get()).toMatchObject({ caughtUp: true, journalHead: 60 });
  expect(session.state.get().timelines[one.task_id]!.loaded).toBe(true);
  // The other conversation is shown as kept, and read when it is opened.
  expect(session.state.get().timelines[two.task_id]).toMatchObject({ loaded: false });
  expect(link.queries("timeline_brief")).toHaveLength(1);
  expect(link.queries("snapshot")).toHaveLength(0);
});

it("asks the same once signed in when the link did not send it first", async () => {
  openCold(60, { opened: false });
  expect(link.sent.map((f) => (f.type === "query" ? f.query.kind : f.type)).filter((k) => k !== "ping")).toEqual(["resume", "timeline_brief", "harnesses"]);
  link.answer(resumed(60, []));
  await flush();
  expect(link.subscribes()).toMatchObject([{ after_seq: 60 }]);
  expect(Object.keys(session.state.get().tasks)).toHaveLength(base.tasks.length);
});

it("drops what the computer no longer has", async () => {
  openCold();
  link.answer(resumed(60, [], { same_tasks: [one.task_id] }));
  await flush();
  expect(Object.keys(session.state.get().tasks)).toEqual([one.task_id]);
});

it("reads everything when something it should still have is missing, in the same boot", async () => {
  openCold();
  link.answer({ kind: "timeline_brief", items: [note(50)], has_more: false });
  link.answer(resumed(60, [], { same_tasks: [one.task_id, "gone-from-this-phone"] }));
  await flush();
  expect(link.queries("snapshot")).toHaveLength(1);
  expect(link.subscribes()).toHaveLength(0);
  link.answer({ kind: "snapshot", ...base, journal_head: 70 });
  await flush();
  expect(link.subscribes()).toMatchObject([{ after_seq: 70 }]);
  // The page was read before that snapshot; 51 to 70 may be missing from it.
  expect(session.state.get().timelines[one.task_id]!.loaded).toBe(false);
  expect(link.queries("timeline_brief")).toHaveLength(1);
  const release = session.watchTimeline(one.task_id);
  void session.loadTimeline(one.task_id);
  link.answer({ kind: "timeline_brief", items: [note(50), note(65)], has_more: false });
  await flush();
  expect(session.state.get().timelines[one.task_id]).toMatchObject({ loaded: true });
  expect(seqs(one.task_id)).toEqual([50, 65]);
  release();
});

it("asks again for a page that was asked for before the snapshot and came after it", async () => {
  openCold();
  link.answer(resumed(60, [], { same_tasks: ["gone-from-this-phone"] }));
  await flush();
  link.answer({ kind: "snapshot", ...base, journal_head: 70 });
  await flush();
  link.reply(link.queries("timeline_brief")[0]!.query_id, { kind: "timeline_brief", items: [note(50)], has_more: false });
  await flush();
  expect(seqs(one.task_id)).toEqual([50]);
  expect(session.state.get().timelines[one.task_id]!.loaded).toBe(false);
  expect(link.queries("timeline_brief")).toHaveLength(2);
  link.answer({ kind: "timeline_brief", items: [note(50), note(65)], has_more: false });
  await flush();
  expect(session.state.get().timelines[one.task_id]).toMatchObject({ loaded: true });
});

it("reads everything when the computer refuses the resume", async () => {
  openCold();
  link.frame({ type: "query_result", query_id: link.queries("resume")[0]!.query_id, result: { Err: { code: "internal", message: "No" } } });
  await flush();
  link.answer({ kind: "snapshot", ...base, journal_head: 61 });
  await flush();
  expect(session.link.get().state).toBe("online");
  expect(link.subscribes()).toMatchObject([{ after_seq: 61 }]);
});

it("reads everything from a computer that started again since", async () => {
  openCold(3, { boot: "another-boot" });
  expect(link.queries("resume")).toHaveLength(0);
  expect(link.queries("snapshot")).toHaveLength(1);
  link.answer({ kind: "snapshot", ...base, journal_head: 3 });
  await flush();
  expect(link.subscribes()).toMatchObject([{ after_seq: 3 }]);
  // The next opening is for the boot it is in now.
  link.frame({ type: "caught_up", head: 3 });
  link.offline();
  link.connecting();
  expect(link.opening).toMatchObject({ bootEpoch: "another-boot" });
  expect(link.opening!.frames[0]).toMatchObject({ type: "subscribe", after_seq: 3 });
});

it("follows the journal from where it was after a short gap, without reading the lists", async () => {
  await live();
  link.offline();
  now += 5_000;
  link.connecting();
  expect(link.opening!.frames.map((f) => (f.type === "query" ? f.query.kind : f))).toMatchObject([{ type: "subscribe", after_seq: 40, brief: true }, "harnesses"]);
  link.authenticate(42);
  link.frame(taskEvent(41, titled(one, "First")));
  expect(title(one.task_id)).toBe(one.title);
  link.frame(said(42, one.task_id));
  link.frame({ type: "caught_up", head: 42 });
  await flush();
  expect(title(one.task_id)).toBe("First");
  expect(seqs(one.task_id)).toEqual([1, 2, 42]);
  expect(session.state.get()).toMatchObject({ journalHead: 42, caughtUp: true });
  expect(link.subscribes()).toHaveLength(1);
});

/** Back after a minute; the computer went from 40 to 80 meanwhile. */
async function backAfterAMinute() {
  await live();
  link.offline();
  now += 60_000;
  link.connecting();
  expect(link.opening!.frames.map((f) => (f.type === "query" ? f.query.kind : f.type))).toEqual(["resume", "subscribe", "harnesses"]);
  link.authenticate(80);
}

it("after a longer gap shows the lists as they are now while the journal comes in", async () => {
  vi.useFakeTimers();
  await backAfterAMinute();
  link.answer(resumed(80, [titled(one, "Now")]));
  await flush();
  expect(title(one.task_id)).toBe("Now");
  // The journal has not reached there, so neither has this phone's place in it.
  expect(session.state.get()).toMatchObject({ journalHead: 40, caughtUp: false });
  link.frame(taskEvent(50, titled(one, "On the way")));
  // The replay is slow, but showing part of it would take the lists back.
  await vi.advanceTimersByTimeAsync(4_000);
  expect(title(one.task_id)).toBe("Now");
  link.frame(said(79, one.task_id));
  link.frame(taskEvent(80, titled(one, "Now")));
  link.frame({ type: "caught_up", head: 80 });
  expect(title(one.task_id)).toBe("Now");
  expect(seqs(one.task_id)).toEqual([1, 2, 79]);
  expect(session.state.get()).toMatchObject({ journalHead: 80, caughtUp: true });
});

it("keeps the lists as they are now when the link drops while the journal comes in", async () => {
  await backAfterAMinute();
  link.answer(resumed(80, [titled(one, "Now")]));
  await flush();
  link.frame(taskEvent(50, titled(one, "On the way")));
  link.offline();
  await flush();
  expect(title(one.task_id)).toBe("Now");
  expect(session.state.get().journalHead).toBe(40);
  // The next attempt starts from the same place, and shows no part of the way there either.
  now += 1_000;
  link.connecting();
  expect(link.opening!.frames.find((f) => f.type === "subscribe")).toMatchObject({ after_seq: 40 });
  link.authenticate(80);
  link.frame(taskEvent(50, titled(one, "On the way")));
  link.offline();
  await flush();
  expect(title(one.task_id)).toBe("Now");
  now += 1_000;
  link.connecting();
  link.authenticate(81);
  link.frame(taskEvent(50, titled(one, "On the way")));
  link.frame(taskEvent(80, titled(one, "Now")));
  link.frame(taskEvent(81, titled(one, "Newer")));
  link.frame({ type: "caught_up", head: 81 });
  await flush();
  expect(title(one.task_id)).toBe("Newer");
  expect(session.state.get()).toMatchObject({ journalHead: 81, caughtUp: true });
});

it("keeps the lists as they are now when the computer ends the subscription on the way", async () => {
  await backAfterAMinute();
  link.answer(resumed(80, [titled(one, "Now")]));
  await flush();
  link.frame(taskEvent(50, titled(one, "On the way")));
  link.frame({ type: "subscription_closed", after_seq: 50, reason: { code: "limit_exceeded", message: "Too far behind", detail: null } });
  await flush();
  expect(title(one.task_id)).toBe("Now");
  expect(session.state.get().journalHead).toBe(40);
  // It follows again from where this phone really is.
  expect(link.subscribes().at(-1)).toMatchObject({ after_seq: 40 });
});

it("leaves the lists alone when the journal and newer events arrive before the resume answer", async () => {
  await backAfterAMinute();
  link.frame(taskEvent(80, titled(one, "Now")));
  link.frame({ type: "caught_up", head: 80 });
  link.frame(taskEvent(81, titled(one, "Newer")));
  link.answer(resumed(80, [titled(one, "Now")]));
  await flush();
  expect(title(one.task_id)).toBe("Newer");
  expect(session.state.get().journalHead).toBe(81);
});

it("starts from a whole snapshot when the journal no longer reaches back that far", async () => {
  await backAfterAMinute();
  link.frame({ type: "journal_gap", requested_from: 41, oldest_retained: 70 });
  link.answer(resumed(80, [titled(one, "Now")]));
  await flush();
  link.answer({ kind: "snapshot", ...base, tasks: [titled(one, "Whole"), ...base.tasks.slice(1)], journal_head: 82 });
  await flush();
  expect(title(one.task_id)).toBe("Whole");
  expect(link.subscribes().at(-1)).toMatchObject({ after_seq: 82, brief: true });
  link.frame({ type: "caught_up", head: 82 });
  expect(session.state.get()).toMatchObject({ journalHead: 82, caughtUp: true });
});

it("drops the opening when the computer lost its records in the same boot", async () => {
  await live();
  link.offline();
  link.connecting();
  link.authenticate(5);
  await flush();
  expect(link.queries("snapshot")).toHaveLength(1);
  link.answer({ kind: "snapshot", ...base, journal_head: 5 });
  await flush();
  expect(link.subscribes().at(-1)).toMatchObject({ after_seq: 5 });
});

it("makes a new opening for every attempt", async () => {
  session.restore(kept(), { bootEpoch: fx.ids.boot, seq: 40 });
  session.start();
  link.connecting();
  const first = link.opening!;
  link.offline();
  link.connecting();
  expect(link.opening).not.toBe(first);
  link.authenticate(60);
  // An answer to the attempt that failed belongs to nobody.
  link.reply((first.frames[0] as QueryFrame).query_id, resumed(50, [titled(one, "Stale")]));
  await flush();
  expect(title(one.task_id)).toBe(one.title);
  link.answer(resumed(60, [titled(one, "Now")]));
  await flush();
  expect(title(one.task_id)).toBe("Now");
});

it("asks for the conversation on screen when that changed while connecting", async () => {
  session.restore(kept(), { bootEpoch: fx.ids.boot, seq: 40 });
  session.start();
  link.connecting();
  session.onScreen = () => [two.task_id];
  const release = session.watchTimeline(two.task_id);
  link.authenticate(60);
  link.answer(resumed(60, []));
  await flush();
  expect(link.queries("timeline_brief").map((f) => f.query.task_id)).toEqual([one.task_id, two.task_id]);
  release();
});

it("keeps two computers' openings and answers apart", async () => {
  openCold();
  const otherLink = new Link();
  const other = new HostSession("other", otherLink, () => now);
  try {
    other.restore({ ...kept(), hostId: "other-host" }, { bootEpoch: "other-boot", seq: 7 });
    other.start();
    otherLink.connecting();
    expect(otherLink.opening).toMatchObject({ bootEpoch: "other-boot", frames: [{ query: { kind: "resume", boot_epoch: "other-boot", seq: 7 } }, {}] });
    otherLink.authenticate(9, { boot: "other-boot", hostId: "other-host" });
    link.answer(resumed(60, [titled(one, "Here")]));
    otherLink.answer(resumed(9, [titled(one, "There")], { snapshot: { ...base, host: { ...base.host, host_id: "other-host" }, journal_head: 9, tasks: [titled(one, "There")], runs: [] } }));
    await flush();
    expect(title(one.task_id)).toBe("Here");
    expect(other.state.get().tasks[one.task_id]?.title).toBe("There");
    expect(link.subscribes()).toMatchObject([{ after_seq: 60 }]);
    expect(otherLink.subscribes()).toMatchObject([{ after_seq: 9 }]);
  } finally { other.stop(); }
});

it("asks an older computer exactly as before", async () => {
  link.features = link.features.filter((f) => f !== "fast_load_v1");
  session.restore({ ...kept(), capabilities: { ...fx.capabilities(), features: link.features } }, { bootEpoch: fx.ids.boot, seq: 40 });
  session.start();
  link.connecting();
  expect(link.opening).toBeNull();
  link.authenticate(60);
  link.answer({ kind: "snapshot", ...base, journal_head: 60 });
  await flush();
  expect(link.subscribes()).toHaveLength(1);
  expect(link.subscribes()[0]).not.toHaveProperty("brief");
  void session.loadTimeline(one.task_id).catch(() => {});
  expect(link.queries("task_timeline")).toHaveLength(1);
  expect(link.queries("timeline_brief")).toHaveLength(0);
});

it("goes back to asking as before when the computer was replaced by an older version", async () => {
  link.features = link.features.filter((f) => f !== "fast_load_v1");
  openCold(60, { boot: "older" });
  expect(link.queries("snapshot")).toHaveLength(1);
  link.answer({ kind: "snapshot", ...base, journal_head: 60 });
  await flush();
  expect(link.subscribes()[0]).not.toHaveProperty("brief");
});

it("fetches step output in one go, in as many parts as the computer needs, and keeps it", async () => {
  await live();
  const brief = (seq: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "activity", tool: "Bash", summary: `Ran ${seq}`, status: "succeeded", detail: null, detail_bytes: 900 } });
  const full = (seq: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "activity", tool: "Bash", summary: `Ran ${seq}`, status: "succeeded", detail: `Output ${seq}` } });
  const all = Array.from({ length: 250 }, (_, i) => i + 100);
  const release = session.watchTimeline(two.task_id);
  void session.loadTimeline(two.task_id);
  link.answer({ kind: "timeline_brief", items: all.map(brief), has_more: false });
  await flush();
  const done = session.loadStepDetails(two.task_id, all);
  expect(link.queries("timeline_details").map((f) => f.query.seqs.length)).toEqual([200]);
  link.answer({ kind: "timeline_details", items: all.slice(0, 120).map(full), more: true });
  await flush();
  expect(link.queries("timeline_details").at(-1)!.query.seqs).toEqual(all.slice(120));
  link.answer({ kind: "timeline_details", items: all.slice(120).map(full), more: false });
  await done;
  expect(session.state.get().timelines[two.task_id]!.items.map((i) => (i.item.kind === "activity" ? i.item.detail : null))).toEqual(all.map((n) => `Output ${n}`));
  // A later brief copy of the page doesn't take it away again.
  void session.loadTimeline(two.task_id);
  link.answer({ kind: "timeline_brief", items: all.map(brief), has_more: false });
  await flush();
  expect(session.state.get().timelines[two.task_id]!.items[0]!.item).toMatchObject({ detail: "Output 100" });
  release();
});

it("asks once for a page two parts of the screen want", async () => {
  await live();
  const both = Promise.all([session.loadTimeline(two.task_id), session.loadTimeline(two.task_id)]);
  expect(link.queries("timeline_brief")).toHaveLength(1);
  link.answer({ kind: "timeline_brief", items: [note(3)], has_more: false });
  await both;
});

it("has the link prove itself whenever the app or the network comes back", async () => {
  const connection = new EventTarget();
  Object.defineProperty(navigator, "connection", { configurable: true, value: connection });
  try {
    await live();
    const before = link.checks;
    window.dispatchEvent(new Event("online"));
    connection.dispatchEvent(new Event("change"));
    document.dispatchEvent(new Event("visibilitychange"));
    expect(link.checks).toBe(before + 3);
    session.stop();
    connection.dispatchEvent(new Event("change"));
    expect(link.checks).toBe(before + 3);
  } finally { Reflect.deleteProperty(navigator, "connection"); }
});

it("reads the conversations likely to be opened next, one at a time, and only while nothing else is asked for", async () => {
  vi.useFakeTimers();
  await live();
  session.readAhead([one.task_id, two.task_id, "gone"]);
  const asked = session.query({ kind: "harnesses" });
  await vi.advanceTimersByTimeAsync(2_000);
  expect(link.queries("timeline_brief")).toHaveLength(0);
  link.answer({ kind: "harnesses", harnesses: [] } as unknown as QueryData);
  await asked;
  await vi.advanceTimersByTimeAsync(400);
  // The one already here isn't read again, and the next waits its turn.
  expect(link.queries("timeline_brief").map((f) => f.query.task_id)).toEqual([two.task_id]);
  await vi.advanceTimersByTimeAsync(2_000);
  expect(link.queries("timeline_brief")).toHaveLength(1);
  // Opened meanwhile, it uses the page already on its way.
  void session.loadTimeline(two.task_id);
  expect(link.queries("timeline_brief")).toHaveLength(1);
  link.answer({ kind: "timeline_brief", items: [note(30)], has_more: false });
  await vi.advanceTimersByTimeAsync(400);
  expect(session.state.get().timelines[two.task_id]).toMatchObject({ loaded: true });
  // One the computer refuses is asked for once.
  const last = link.queries("timeline_brief").at(-1)!;
  expect(last.query.task_id).toBe("gone");
  link.frame({ type: "query_result", query_id: last.query_id, result: { Err: { code: "not_found", message: "Gone", retryable: false } } } as unknown as ServerFrame);
  await vi.advanceTimersByTimeAsync(3_000);
  expect(link.queries("timeline_brief")).toHaveLength(2);
});

it("stops reading ahead when the list is left, and never does it for a computer that sends whole pages", async () => {
  vi.useFakeTimers();
  await live();
  session.readAhead([two.task_id])();
  await vi.advanceTimersByTimeAsync(2_000);
  session.state.set((s) => ({ ...s, capabilities: { ...s.capabilities!, features: [] } }));
  session.readAhead([two.task_id]);
  session.touched(two.task_id);
  await vi.advanceTimersByTimeAsync(2_000);
  expect(link.sent.filter((f) => f.type === "query")).toHaveLength(0);
});

it("asks for a conversation as the finger lands on it, once", async () => {
  await live();
  session.touched(two.task_id);
  session.touched(two.task_id);
  session.touched(one.task_id);
  void session.loadTimeline(two.task_id);
  expect(link.queries("timeline_brief").map((f) => f.query.task_id)).toEqual([two.task_id]);
});
