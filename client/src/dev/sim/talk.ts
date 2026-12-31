// SPDX-License-Identifier: Apache-2.0
// Simulated queue admission uses the same review, ordering and expiry guards.
import type { AnnotationBundle, Command, CommandResult, QueueAuthorization, QueueItem, QueueView, Run, Task, TaskPlacement } from "../../protocol/types";
import { blockingAttentionCount } from "./attention";
import { stillFinishing } from "../../state/projection";
import { uuidv7 } from "../../protocol/ids";
import { queueMoveError, waitingOn } from "../../screens/work/useQueue";
import type { SimHost } from "./host";

const fail = (code: string, message: string): never => { throw { code, message }; };
const PERMIT_MS = 7 * 24 * 3_600_000;
// As on the host: Next up runs until someone pauses it.
const emptyQueue = (project_id: string): QueueView => ({ project_id, revision: 1, paused: false, writer: null, items: [] });
const prerequisiteMet = (run: Run | undefined) => run?.state === "completed" && !stillFinishing(run)
  && !run.outcome?.unknowns.length && !run.outcome?.still_active.length
  && !run.children.some((c) => c.state === "active" || c.state === "unknown");

export class TalkSim {
  #attention = new Map<string, string>();
  #queues = new Map<string, QueueView>();
  #permits = new Map<string, { task: number; queue: number; expires: number }>();
  /** Items that continue a task which stopped, rather than start a new one. */
  #continuations = new Set<string>();
  constructor(private host: SimHost, private start: (task: Task, prompt: string) => void) {
    for (const task of host.tasks.filter((t) => t.state === "accepted")) {
      const queue = this.queue(task.project_id);
      if (!queue.items.some((i) => i.task_id === task.task_id)) queue.items.push({
        item_id: uuidv7(Date.now()), task_id: task.task_id, position: queue.items.length,
        depends_on: [], authorization: "ask_before_start", state: { state: "waiting" },
        added_by: task.created_by, added_at: task.created_at,
      });
      this.put(queue, false);
    }
    for (const queue of [host.queue, ...this.#queues.values()]) {
      for (const item of queue.items) {
        const task = host.tasks.find((t) => t.task_id === item.task_id);
        const message = host.journal.find(({ event }) => event.type === "timeline_appended" && event.task_id === item.task_id && event.item.item.kind === "user_message")?.event;
        const body = message?.type === "timeline_appended" && message.item.item.kind === "user_message" ? message.item.item : null;
        item.request = { prompt: body?.text ?? task?.title ?? "Review this task", bundle: body?.bundle ?? null };
        if (body && message?.type === "timeline_appended" && item.state.state !== "started") host.trackStartMessage(item.task_id, message.item.seq);
        if (!body) this.recordPrompt(item.task_id, item.request.prompt, item.request.bundle);
        if (item.authorization === "auto_start" && task) this.authorize(queue, item, task);
      }
      this.refresh(queue); this.put(queue, false);
    }
  }
  recordPrompt(taskId: string, text: string, bundle: AnnotationBundle | null) {
    const seq = this.host.seq + 1;
    this.host.trackStartMessage(taskId, seq);
    this.host.emit({ type: "timeline_appended", task_id: taskId, item: { seq, at: Date.now(), run_id: null, item: { kind: "user_message", text, bundle, delivery: "host_accepted" } } });
  }
  queue(projectId: string): QueueView {
    if (this.host.queue.project_id === projectId) return structuredClone(this.host.queue);
    return structuredClone(this.#queues.get(projectId) ?? emptyQueue(projectId));
  }
  /** A reviewed step started immediately can still hold a queued follower. */
  retainStarted(task: Task, runId: string): string {
    const queue = this.queue(task.project_id);
    const itemId = uuidv7(Date.now());
    queue.items.unshift({ item_id: itemId, task_id: task.task_id, position: 0, depends_on: [],
      authorization: "ask_before_start", state: { state: "started", run_id: runId },
      added_by: task.created_by, added_at: task.created_at });
    queue.items.forEach((item, position) => { item.position = position; });
    this.bump(queue);
    this.put(queue);
    return itemId;
  }
  #otherQueues(projectId: string): QueueView[] {
    return [this.host.queue, ...this.#queues.values()].filter((q) => q.project_id !== projectId);
  }
  #dependency(queue: QueueView, id: string): QueueItem | undefined {
    for (const q of [queue, ...this.#otherQueues(queue.project_id)]) {
      const item = q.items.find((i) => i.item_id === id);
      if (item) return item;
    }
    return undefined;
  }
  #startedRun(item: QueueItem | undefined) {
    const runId = item?.state.state === "started" ? item.state.run_id : undefined;
    return runId === undefined ? undefined : this.host.runs.find((r) => r.run_id === runId);
  }
  /** Check the edited queue together with all the queues it may wait on. */
  #checkOrder(queue: QueueView) {
    const indegree = new Map<string, number>();
    const followers = new Map<string, string[]>();
    const queues = [queue, ...this.#otherQueues(queue.project_id)];
    for (const q of queues) for (const i of q.items) indegree.set(i.item_id, 0);
    for (const q of queues) {
      let previous: string | undefined;
      for (const item of q.items) {
        if (item.state.state === "started") continue;
        const waitsOn = new Set(item.depends_on);
        if (previous) waitsOn.add(previous);
        for (const id of waitsOn) {
          if (!indegree.has(id)) continue;
          if (!followers.has(id)) followers.set(id, []);
          followers.get(id)!.push(item.item_id);
          indegree.set(item.item_id, indegree.get(item.item_id)! + 1);
        }
        previous = item.item_id;
      }
    }
    const ready = [...indegree.keys()].filter((id) => indegree.get(id) === 0);
    for (let at = 0; at < ready.length; at++) {
      for (const id of followers.get(ready[at]!) ?? []) {
        const left = indegree.get(id)! - 1;
        indegree.set(id, left);
        if (!left) ready.push(id);
      }
    }
    if (ready.length !== indegree.size) fail("conflict", "Queue order and dependencies form a cycle.");
  }
  put(queue: QueueView, emit = true) {
    if (queue.project_id === this.host.queue.project_id) this.host.queue = queue;
    else this.#queues.set(queue.project_id, queue);
    this.attention(queue);
    if (emit) this.host.emit({ type: "queue_changed", queue });
  }
  attention(queue: QueueView) {
    const front = queue.items.find(item => item.state.state !== "started");
    // As on the host: raised once the go-ahead alone holds the front back, so its age is the wait on the person.
    const task = !queue.paused && front?.state.state === "awaiting_start"
      ? this.host.tasks.find(t => t.task_id === front.task_id && t.state === "accepted" && ((t.mode ?? "work") !== "work" || !queue.writer)) : undefined;
    const previous = this.host.attention.find(a => a.attention_id === this.#attention.get(queue.project_id));
    if (previous && previous.resolved_at === null && previous.task_id === task?.task_id) return;
    const recount = (taskId: string) => {
      const current = this.host.tasks.find(t => t.task_id === taskId);
      if (current) { current.attention_count = blockingAttentionCount(this.host.attention, taskId); this.host.emit({ type: "task_upserted", task: current }); }
    };
    if (previous && previous.resolved_at === null) {
      previous.resolved_at = Date.now(); this.host.emit({ type: "attention_resolved", attention_id: previous.attention_id });
      if (previous.task_id) recount(previous.task_id);
    }
    this.#attention.delete(queue.project_id);
    if (task) {
      const item = { attention_id: uuidv7(Date.now()), task_id: task.task_id, run_id: null, approval_id: null,
        kind: "waiting_for_you" as const, title: task.title, body: "Next up needs your go-ahead · Review and start",
        created_at: Date.now(), resolved_at: null, priority: 70 };
      this.host.attention.push(item); this.#attention.set(queue.project_id, item.attention_id);
      this.host.emit({ type: "attention_upserted", item }); recount(task.task_id);
    }
  }
  refresh(queue: QueueView) {
    // As on the host: Run all keeps the go-ahead of each fix it waits to start.
    const running = this.host.github?.running(queue.project_id);
    for (const item of queue.items) {
      if (item.state.state === "started" || !running?.has(item.task_id)) continue;
      const task = this.host.tasks.find((t) => t.task_id === item.task_id);
      const p = this.#permits.get(item.item_id);
      if (!task || (item.authorization === "auto_start" && p && p.task === task.revision && p.queue === queue.revision
        && p.expires === item.authorization_expires_at && p.expires - Date.now() > PERMIT_MS / 2)) continue;
      item.authorization = "auto_start"; this.authorize(queue, item, task);
    }
    for (const item of queue.items) {
      if (item.state.state === "started") continue;
      if (item.authorization === "auto_start" && (!item.authorization_expires_at || item.authorization_expires_at <= Date.now())) {
        item.authorization = "ask_before_start"; item.authorization_expires_at = undefined;
      }
      let reason: string | null = null;
      for (const id of item.depends_on) {
        const parent = this.#dependency(queue, id);
        const run = this.#startedRun(parent);
        if (!parent) reason = "A prerequisite was removed";
        else if (!run || !["completed", "failed", "interrupted", "reconciliation_required"].includes(run.state)) reason = "Waiting for a prerequisite";
        else if (!prerequisiteMet(run)) reason = "A prerequisite did not succeed";
      }
      item.state = reason ? { state: "blocked", reason } : { state: item.authorization === "ask_before_start" ? "awaiting_start" : "waiting" };
    }
  }
  bump(queue: QueueView) {
    const before = queue.revision++;
    for (const item of queue.items) { const p = this.#permits.get(item.item_id); if (p?.queue === before) p.queue = queue.revision; }
  }
  /** As on the host: a record of `task` that moved on by itself keeps the
   * go-ahead of its place in Next up. */
  carry(task: Task) {
    const item = this.queue(task.project_id).items.find((i) => i.task_id === task.task_id && i.state.state !== "started");
    const p = item && this.#permits.get(item.item_id);
    if (p?.task === task.revision - 1) p.task = task.revision;
  }
  invalidate(queue: QueueView) {
    queue.revision++;
    queue.items = queue.items.map((i, position) => i.state.state === "started" ? { ...i, position } : { ...i, position, authorization: "ask_before_start", authorization_expires_at: undefined });
  }
  /** As on the host: only `changed`, and what waits on them, ask again. */
  withdrawAndPut(queue: QueueView, changed: string[]) {
    const others = this.#otherQueues(queue.project_id);
    const asks = waitingOn([queue, ...others].flatMap((q) => q.items), changed);
    for (const id of asks) this.#permits.delete(id);
    // Publish the source change first so a foreign lookup sees it.
    const affected = others.filter((q) => q.items.some((i) => i.state.state !== "started" && asks.has(i.item_id)));
    for (const q of [queue, ...affected.map((q) => this.queue(q.project_id))]) {
      this.bump(q);
      q.items = q.items.map((i, position) => i.state.state === "started" || !asks.has(i.item_id) ? { ...i, position } : { ...i, position, authorization: "ask_before_start", authorization_expires_at: undefined });
      this.refresh(q); this.put(q);
    }
  }
  /** Forget the queue without treating an unfinished prerequisite as a success. */
  forgetProjectQueue(projectId: string) {
    const removed = this.queue(projectId);
    const others = this.#otherQueues(projectId);
    const items = others.flatMap((q) => q.items);
    const followed = new Set(items.filter((i) => i.state.state !== "started").flatMap((i) => i.depends_on));
    const deleted = new Set(removed.items.map((i) => i.item_id));
    const lost = removed.items.filter((i) => followed.has(i.item_id) && !prerequisiteMet(this.#startedRun(i)));
    // Follow the original links before removing any of them.
    const asks = waitingOn(items, lost.map((i) => i.item_id));
    for (const id of deleted) {
      this.#permits.delete(id);
      this.#continuations.delete(id);
    }
    const empty = emptyQueue(projectId);
    if (projectId === this.host.queue.project_id) this.host.queue = empty;
    else this.#queues.delete(projectId);
    this.attention(empty);
    for (const { project_id } of others) {
      const q = this.queue(project_id);
      const withdrawn = new Set<string>();
      let changed = false;
      for (const i of q.items) {
        if (i.state.state === "started") continue;
        const deps = i.depends_on.filter((id) => !deleted.has(id));
        if (deps.length !== i.depends_on.length) { i.depends_on = deps; changed = true; }
        if (!asks.has(i.item_id)) continue;
        i.authorization = "ask_before_start";
        i.authorization_expires_at = undefined;
        this.#permits.delete(i.item_id);
        withdrawn.add(i.task_id);
        changed = true;
      }
      if (!changed) continue;
      const run = this.host.github.runs.get(project_id);
      if (run && run.view.ended_at == null) {
        const fixes = run.view.fixes.filter((fix) => !withdrawn.has(fix.task_id));
        if (fixes.length !== run.view.fixes.length) {
          run.view.fixes = fixes;
          this.host.emit({ type: "github_changed", project_id }, { kind: "companion" }, "observed");
        }
      }
      this.bump(q);
      this.refresh(q);
      this.put(q);
    }
  }
  authorize(queue: QueueView, item: QueueItem, task: Task) {
    item.authorization_expires_at = Date.now() + PERMIT_MS;
    this.#permits.set(item.item_id, { task: task.revision, queue: queue.revision, expires: item.authorization_expires_at });
  }
  enqueue(task: Task, prompt: string, bundle: AnnotationBundle | null, placement: Extract<TaskPlacement, { mode: "queue" }>, dependsOn: string[] = []): string {
    const queue = this.queue(task.project_id);
    // As on the host: adding keeps what may start by itself, and one to start
    // by itself resumes Next up, except a new task from a chat's card.
    this.bump(queue);
    if (placement.authorization === "auto_start" && !(task.origin && !task.current_run)) { queue.paused = false; queue.pause_reason = undefined; }
    const item: QueueItem = { item_id: uuidv7(Date.now()), task_id: task.task_id, position: placement.position ?? queue.items.length,
      authorization: placement.authorization, state: { state: "waiting" }, depends_on: [...dependsOn], added_by: task.created_by, added_at: Date.now(), request: { prompt, bundle } };
    queue.items.splice(item.position, 0, item); queue.items.forEach((i, p) => i.position = p);
    if (item.authorization === "auto_start") this.authorize(queue, item, task);
    this.refresh(queue); this.put(queue);
    return item.item_id;
  }
  /** As on the host: a stopped task's next message waits its turn in Next up,
   * ahead of the rest for one that was cut off. */
  continueLater(task: Task, prompt: string, bundle: AnnotationBundle | null, authorization: QueueAuthorization, first = false) {
    const queue = this.queue(task.project_id);
    if (queue.items.some((i) => i.task_id === task.task_id && i.state.state !== "started"))
      fail("conflict", "This task is already waiting in Next up. Edit its message there.");
    this.#continuations.add(this.enqueue(task, prompt, bundle, { mode: "queue", position: first ? queue.items.filter((i) => i.state.state === "started").length : null, authorization }));
  }
  started(task: Task, runId: string) {
    const queue = this.queue(task.project_id); this.bump(queue);
    const item = queue.items.find((i) => i.task_id === task.task_id && i.state.state !== "started");
    if (item) { item.state = { state: "started", run_id: runId }; item.authorization = "ask_before_start"; item.authorization_expires_at = undefined; }
    if ((task.mode ?? "work") === "work") queue.writer = runId;
    this.refresh(queue); this.put(queue);
  }
  released(projectId: string, runId: string) {
    const queue = this.queue(projectId);
    if (queue.writer === runId) { this.bump(queue); queue.writer = null; }
    const endedItems = new Set(queue.items.flatMap((i) => i.state.state === "started" && i.state.run_id === runId ? [i.item_id] : []));
    const affected = this.#otherQueues(projectId).filter((q) => q.items.some((i) => i.state.state !== "started" && i.depends_on.some((id) => endedItems.has(id))));
    this.refresh(queue); this.put(queue);
    // As on the host, only the agent's own completion starts what waits next;
    // a failure, a Stop or a person's reconciliation starts nothing more.
    const run = this.host.runs.find((r) => r.run_id === runId);
    const completed = run?.state === "completed" && !run.human_resolution;
    if (completed) this.advance(projectId);
    for (const { project_id } of affected) {
      if (completed) this.advance(project_id);
      else { const waiting = this.queue(project_id); this.refresh(waiting); this.put(waiting); }
    }
    const task = run && this.host.tasks.find((t) => t.task_id === run.task_id);
    if (task) void this.host.github.ended(task);
  }
  canStart(queue: QueueView, item: QueueItem, task: Task, explicitStart = false) {
    if (queue.paused && !explicitStart) fail("conflict", "Next up is paused. Resume it before starting.");
    if (queue.items.find((i) => i.state.state !== "started")?.item_id !== item.item_id) fail("conflict", "An earlier task is still waiting.");
    if (item.state.state === "blocked") fail("conflict", item.state.reason);
    if (task.state !== "accepted" && !this.#continuations.has(item.item_id)) fail("conflict", "This task is no longer waiting.");
    if ((task.mode ?? "work") === "work" && this.host.projects.find((p) => p.project_id === task.project_id)?.active_writer) fail("conflict", "Another task is changing files.");
  }
  advanceAfterRemoval(removedProjectId: string) {
    for (const q of this.#otherQueues(removedProjectId)) if (q.items.length) this.advance(q.project_id);
  }
  advance(projectId: string) {
    const queue = this.queue(projectId); this.refresh(queue); this.put(queue);
    const item = queue.items.find((i) => i.state.state !== "started");
    if (!item || item.authorization !== "auto_start") return;
    const task = this.host.tasks.find((t) => t.task_id === item.task_id);
    const permit = this.#permits.get(item.item_id);
    if (!task || !permit || permit.queue !== queue.revision || permit.task !== task.revision || permit.expires <= Date.now() || task.kind === "computer_use") return;
    try { this.canStart(queue, item, task); } catch { return; }
    this.#permits.delete(item.item_id); this.start(task, item.request?.prompt ?? "");
  }
  handle(command: Command, expected: number | null): { result: CommandResult | null } | null {
    if (!command.command.startsWith("queue_") || command.command === "queue_continuation") return null;
    const projectId = "project_id" in command ? command.project_id : [this.host.queue, ...this.#queues.values()].find((q) => q.items.some((i) => "item_id" in command && i.item_id === command.item_id))?.project_id;
    if (!projectId) return fail("not_found", "This queue item no longer exists.");
    let queue = this.queue(projectId);
    if (expected !== queue.revision) return fail("stale_revision", "The queue changed. Review it again.");
    if (command.command === "queue_pause" || command.command === "queue_resume") {
      if (projectId === this.host.queue.project_id) {
        this.host.work.handle(command, expected); queue = this.queue(projectId);
        // Existing race fixture can advance work before the pause wins.
        for (const p of this.#permits.values()) if (p.queue === expected) p.queue = queue.revision;
      } else { this.bump(queue); queue.paused = command.command === "queue_pause"; queue.pause_reason = queue.paused ? "Next up is paused. Resume it to let tasks start." : undefined; }
      this.refresh(queue); this.put(queue);
      if (!queue.paused) this.advance(projectId);
      return { result: null };
    }
    if (!("item_id" in command)) return null;
    const item = queue.items.find((i) => i.item_id === command.item_id);
    if (!item) return fail("not_found", "This item has left Next up.");
    if (item.state.state === "started") return fail("conflict", "This task already started.");
    const task = this.host.tasks.find((t) => t.task_id === item.task_id);
    if (!task) return fail("not_found", "This task no longer exists.");
    switch (command.command) {
      case "queue_start":
        if (command.task_revision !== task.revision) return fail("stale_revision", "The task changed. Review it again.");
        this.refresh(queue); this.canStart(queue, item, task, true); this.start(task, item.request?.prompt ?? ""); return { result: null };
      case "queue_edit_prompt": {
        if (!command.prompt.trim()) return fail("invalid_request", "Write the request first.");
        item.request = { prompt: command.prompt, bundle: item.request?.bundle ?? null };
        this.host.emit({ type: "timeline_appended", task_id: task.task_id, item: { seq: this.host.seq + 1, at: Date.now(), run_id: null, item: { kind: "note", text: "Queued prompt updated" } } });
        this.recordPrompt(task.task_id, command.prompt, item.request.bundle);
        const next = { ...task, revision: task.revision + 1, updated_at: Date.now(), mission: task.mission ? { ...task.mission, goal: command.prompt } : null };
        this.host.tasks = this.host.tasks.map((t) => t.task_id === task.task_id ? next : t); this.host.emit({ type: "task_upserted", task: next }); this.withdrawAndPut(queue, [item.item_id]); return { result: null };
      }
      case "queue_move": {
        const error = queueMoveError(queue, item.item_id, command.position); if (error) return fail("conflict", error);
        queue.items.splice(queue.items.indexOf(item), 1); queue.items.splice(command.position, 0, item);
        this.#checkOrder(queue); this.invalidate(queue); break;
      }
      case "queue_remove": {
        if (task.state !== "accepted" || task.current_run !== null) return fail("conflict", "This task already started.");
        const removed: Task = { ...task, state: "archived", revision: task.revision + 1, updated_at: Date.now(), status_line: "Removed from Next up before starting" };
        this.host.tasks = this.host.tasks.map((t) => t.task_id === task.task_id ? removed : t);
        this.host.emit({ type: "task_upserted", task: removed });
        this.#permits.delete(item.item_id);
        queue.items = queue.items.filter((i) => i.item_id !== item.item_id); this.withdrawAndPut(queue, [item.item_id]); return { result: null };
      }
      case "queue_set_dependencies": {
        if (command.depends_on.includes(item.item_id)) return fail("conflict", "These dependencies form a cycle.");
        if (command.depends_on.some((id) => !this.#dependency(queue, id))) return fail("not_found", "Queue dependency not found.");
        item.depends_on = command.depends_on;
        this.#checkOrder(queue);
        if (command.depends_on.some((id) => queue.items.some((i) => i.item_id === id && i.position >= item.position))) return fail("conflict", "Choose tasks earlier in Next up.");
        this.withdrawAndPut(queue, [item.item_id]); return { result: null };
      }
      case "queue_set_authorization":
        this.bump(queue); item.authorization = command.authorization;
        if (item.authorization === "auto_start") this.authorize(queue, item, task); else { item.authorization_expires_at = undefined; this.#permits.delete(item.item_id); } break;
      default: return null;
    }
    this.refresh(queue); this.put(queue);
    if (command.command === "queue_set_authorization") this.advance(projectId);
    return { result: null };
  }
}
