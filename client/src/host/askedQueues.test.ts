// SPDX-License-Identifier: Apache-2.0
//
// A question already answered into Next up isn't asked again when the app
// opens: the snapshot doesn't say what waits there, so it is read.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { allGrants } from "../dev/sim/host";
import * as fx from "../dev/sim/scenario";
import { cacheObservations, savedView } from "../platform/offline";
import { snapshot } from "../platform/lifecycle.fixtures";
import type { ClientFrame, Project, ProjectId, Query, QueryData, QueueView, Run, ServerFrame, Snapshot, Task } from "../protocol/types";
import { needsYou } from "../screens/work/needsYou";
import { taskStand } from "../screens/work/stand";
import { emptyHostState, type HostState } from "../state/projection";
import type { ControlLink, HostProfile, LinkEvent } from "./link";
import { HostSession } from "./session";

type Sent = Exclude<ClientFrame, { type: "hello" } | { type: "authenticate" }>;
class Link implements ControlLink {
  sent: Sent[] = [];
  #listener: ((e: LinkEvent) => void) | undefined;
  connect() {}
  disconnect() {}
  send(frame: Sent) { this.sent.push(frame); return true; }
  listen(listener: (e: LinkEvent) => void) { this.#listener = listener; return () => { this.#listener = undefined; }; }
  emit(e: LinkEvent) { this.#listener?.(e); }
  frame(frame: ServerFrame) { this.emit({ type: "frame", frame }); }
  signIn(head = 40) {
    this.emit({ type: "state", state: { state: "connecting", attempt: 1 } });
    this.emit({ type: "authenticated", challenge: { selected: { major: 1, minor: 0 }, host_id: fx.ids.host, boot_epoch: fx.ids.boot, server_nonce: "fixture" }, opened: false,
      auth: { host_id: fx.ids.host, device_id: fx.ids.device, grants: allGrants, capabilities: fx.capabilities(), companion_version: "test", journal_head: head } });
  }
  offline() { this.emit({ type: "state", state: { state: "offline", since: 1, reason: "Connection interrupted", retryAt: null } }); }
  asks(kind: Query["kind"]) { return this.sent.flatMap((f) => (f.type === "query" && f.query.kind === kind ? [{ id: f.query_id, project: (f.query as { project_id?: ProjectId }).project_id }] : [])); }
  answer(kind: Query["kind"], data: QueryData, project?: string) {
    this.frame({ type: "query_result", query_id: this.asks(kind).filter((q) => !project || q.project === project).at(-1)!.id, result: { Ok: data } });
  }
}

const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
const base = snapshot(), now = Date.now();
const project = (n: number): Project => ({ ...base.projects[0]!, project_id: `p${n}`, active_writer: null });
const task = (id: string, project_id: string, over: Partial<Task> = {}): Task => ({ ...base.tasks[0]!, task_id: id, project_id, title: id, state: "completed", current_run: `${id}-run`,
  conversation: false, wake: undefined, github: undefined, origin: undefined, progress: undefined, ...over } as Task);
const run = (t: Task, over: Partial<Run> = {}): Run => ({ ...base.runs[0]!, run_id: t.current_run!, task_id: t.task_id, state: "completed", admitted_at: now - 60_000, ended_at: now - 30_000,
  holds_writer: false, children: [], human_resolution: undefined, reported: undefined, chat_report: false, failure: undefined,
  outcome: { summary: "It is ready.", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null, report: { status: "needs_you", questions: [`Shall I publish ${t.task_id}?`], remaining: [], new_work: [] } }, ...over } as unknown as Run);
const world = (tasks: Task[], runs = tasks.map((t) => run(t)), head = 40): Extract<QueryData, { kind: "snapshot" }> => ({ kind: "snapshot", ...base, journal_head: head, attention: [], approvals: [],
  projects: [...new Set(tasks.map((t) => t.project_id))].map((id) => project(Number(id.slice(1)))), tasks, runs } as Snapshot & { kind: "snapshot" });
const queue = (project_id: string, waits: string[] = [], revision = 3): QueueView => ({ project_id, revision, paused: false, writer: null,
  items: waits.map((task_id, position) => ({ item_id: `i-${task_id}`, task_id, position, depends_on: [], authorization: "ask_before_start", state: { state: "waiting" }, added_by: base.tasks[0]!.created_by, added_at: now })) });
const said = (project_id: string, waits?: string[], revision?: number): QueryData => ({ kind: "queue", queue: queue(project_id, waits, revision) });

let link: Link, session: HostSession;
const state = () => session.state.get();
const asked = () => needsYou(state()).asks.map((a) => a.task.task_id).sort();
beforeEach(() => { localStorage.clear(); link = new Link(); session = new HostSession("asked", link, () => now); });
afterEach(() => { session.stop(); vi.restoreAllMocks(); });

const open = async (snap: ReturnType<typeof world>) => {
  session.start();
  link.signIn(snap.journal_head);
  link.answer("snapshot", snap);
  await flush();
};
const caughtUp = async (head = 40) => { link.frame({ type: "caught_up", head }); await flush(); };

it("holds a question back until its project's Next up is read, and drops it where the answer waits there", async () => {
  await open(world([task("menu", "p1"), task("shop", "p2")]));
  expect(link.asks("queue").map((q) => q.project).sort()).toEqual(["p1", "p2"]);
  expect(asked()).toEqual([]);
  expect(taskStand(state(), state().tasks.menu!)).toBeNull();
  await caughtUp();
  link.answer("queue", said("p1", ["menu"]), "p1");
  link.answer("queue", said("p2"), "p2");
  await flush();
  expect(asked()).toEqual(["shop"]);
  expect(taskStand(state(), state().tasks.menu!)).toMatchObject({ kind: "waits", text: "Your message waits in Next up" });
  // Each once, however often the app catches up.
  await caughtUp();
  expect(link.asks("queue")).toHaveLength(2);
});

it("asks each project once, a few at a time, and only those with something that may be answered", async () => {
  const many = Array.from({ length: 9 }, (_, i) => task(`t${i}`, `p${i + 1}`));
  const quiet = task("quiet", "p20"), failed = task("failed", "p21", { state: "failed" }), old = task("old", "p22", { state: "failed" });
  await open(world([...many, task("twin", "p1"), quiet, failed, old], [...[...many, task("twin", "p1")].map((t) => run(t)),
    run(quiet, { outcome: { ...run(quiet).outcome!, report: { status: "done", questions: [], remaining: [], new_work: [] } } }),
    run(failed, { state: "failed" }), run(old, { state: "failed", ended_at: now - 9 * 86_400_000 })]));
  await caughtUp();
  expect(link.asks("queue").length).toBeLessThanOrEqual(4);
  for (let i = 0; i < 12; i++) { for (const q of link.asks("queue")) link.answer("queue", said(q.project!), q.project); await flush(); }
  expect(link.asks("queue").map((q) => q.project).sort()).toEqual([...many.map((t) => t.project_id), "p21"].sort());
  expect(asked()).toHaveLength(10);
});

it("asks the person after all when Next up can't be read", async () => {
  await open(world([task("menu", "p1"), task("shop", "p2")]));
  link.frame({ type: "query_result", query_id: link.asks("queue").find((q) => q.project === "p1")!.id, result: { Err: { code: "internal", message: "No" } } });
  await flush();
  expect(asked()).toEqual(["menu"]);
  link.offline();
  expect(asked()).toEqual(["menu", "shop"]);
});

it("keeps a newer Next up than the one it asked for", async () => {
  await open(world([task("menu", "p1")]));
  await caughtUp();
  link.frame({ type: "event", seq: 41, at: now, source: { kind: "companion" }, provenance: "native", event: { type: "queue_changed", queue: queue("p1", ["menu"], 5) } });
  link.answer("queue", said("p1", [], 4));
  await flush();
  expect(state().queues.p1!.revision).toBe(5);
  expect(asked()).toEqual([]);
});

it("remembers over a restart which questions had their answer in Next up", async () => {
  const profile = { profileId: "asked", hostId: fx.ids.host } as HostProfile;
  const snap = world([task("menu", "p1"), task("shop", "p2")]);
  await open(snap);
  await caughtUp();
  link.answer("queue", said("p1", ["menu"]), "p1");
  link.answer("queue", said("p2"), "p2");
  await flush();
  const save = cacheObservations(profile, session);
  save();
  session.stop();

  const view = savedView(profile)!;
  link = new Link();
  session = new HostSession("asked", link, () => now);
  session.restore(view.state, null);
  // Before anything is heard, and while it is being read again.
  expect(asked()).toEqual(["shop"]);
  expect(state().queues).toEqual({});
  await open(snap);
  expect(asked()).toEqual(["shop"]);
  // The answer went through or was taken out while the app was closed.
  link.answer("queue", said("p1", [], 4), "p1");
  await flush();
  expect(asked()).toEqual(["menu", "shop"]);
});

it("doesn't take away a question the saved view shows already", async () => {
  const tasks = [task("menu", "p1")], more = task("shop", "p2");
  const byId = <T,>(list: T[], id: (t: T) => string) => Object.fromEntries(list.map((t) => [id(t), t]));
  session.restore({ ...emptyHostState, hostId: fx.ids.host, projects: { p1: project(1) }, tasks: byId(tasks, (t) => t.task_id), runs: byId(tasks.map((t) => run(t)), (r) => r.run_id), lastHeardAt: now } as HostState, null);
  expect(asked()).toEqual(["menu"]);
  await open(world([...tasks, more]));
  expect(asked()).toEqual(["menu"]);
  link.answer("queue", said("p2"), "p2");
  await flush();
  expect(asked()).toEqual(["menu", "shop"]);
});

it("reads every project's Next up again after a whole new snapshot, and only once each", async () => {
  const snap = world([task("menu", "p1"), task("shop", "p2")]);
  await open(snap);
  await caughtUp();
  link.answer("queue", said("p1"), "p1");
  link.answer("queue", said("p2"), "p2");
  await flush();
  expect(asked()).toEqual(["menu", "shop"]);
  // Too far behind to be told what changed, so everything is sent again. The
  // answer to one question went into Next up meanwhile.
  link.frame({ type: "journal_gap", requested_from: 41, oldest_retained: 900 });
  await flush();
  expect(link.asks("snapshot")).toHaveLength(2);
  link.answer("snapshot", { ...snap, journal_head: 900 });
  await flush();
  expect(link.asks("queue").map((q) => q.project).sort()).toEqual(["p1", "p1", "p2", "p2"]);
  link.answer("queue", said("p1", ["menu"], 4), "p1");
  link.answer("queue", said("p2", [], 4), "p2");
  await flush();
  expect(asked()).toEqual(["shop"]);
  await caughtUp(900);
  expect(link.asks("queue")).toHaveLength(4);
});
