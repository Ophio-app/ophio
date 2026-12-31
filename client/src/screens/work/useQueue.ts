// SPDX-License-Identifier: Apache-2.0
import { useEffect, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { useNowWords } from "../../design/time";
import { useRoute } from "../../shell/Screen";
import { useMay } from "../../shell/NotAllowed";
import { cutOffTask, type WriterHold, writerHold, writerHoldState } from "../talk/intent";
import { sideRun } from "./logic";
import type { HostStateStore } from "../../app/screenNames";
import { settle } from "../../host/expected";
import type { Command, QueueItem, QueueView, RunId } from "../../protocol/types";
import type { HostState } from "../../state/projection";

export function useQueue(projectId: string | null) {
  const { session, profile } = useApp();
  const link = useLink();
  const { active } = useRoute();
  const queue = useHost((s) => (projectId ? s.queues[projectId] : undefined));
  const [error, setError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const allowed = useMay("tasks");
  useEffect(() => {
    if (!projectId || !active || !allowed || link.state !== "online") return;
    let alive = true;
    setError(null);
    void session
      .query({ kind: "queue", project_id: projectId })
      .then((r) => {
        if (!alive) return;
        session.state.set((s) =>
          (s.queues[projectId]?.revision ?? -1) > r.queue.revision
            ? s
            : { ...s, queues: { ...s.queues, [projectId]: r.queue } },
        );
      })
      .catch((e) => {
        if (alive) setError(describeError(e, profile.name));
      });
    return () => {
      alive = false;
    };
  }, [projectId, active, allowed, link.state, session, profile.name, retry]);
  return { queue, error, allowed, reload: () => setRetry((n) => n + 1) };
}

/** The same ordered pending items on Work and Next up; history is separate. */
export function pendingQueueItems(queue: QueueView | undefined) {
  return (queue?.items ?? []).filter((item) => item.state.state !== "started").sort((a, b) => a.position - b.position);
}

/** Whether it starts without asking: its go-ahead lasts a week, then it asks. */
export const startsItself = (item: QueueItem, now: number) =>
  item.authorization === "auto_start" && (!item.authorization_expires_at || item.authorization_expires_at > now);

/** The time, to the minute: enough for a go-ahead that lasts a week, without drawing the screen every second. */
export const useMinute = () => Number(useNowWords((now) => String(Math.floor(now / 60_000)))) * 60_000;

/** The run that keeps a project's other work from starting: what the queue
 * names, or, as the queue is only sent when it changes, the project itself. */
export function projectWriter(s: HostState, projectId: string): RunId | null {
  // One named may have let go since, unless its work is being checked. The
  // id may also be a check's own, which is no run.
  const holds = (id: RunId | null | undefined) => {
    const run = id ? s.runs[id] : undefined;
    return !!id && (!run || run.holds_writer || !!s.tasks[run.task_id]?.checking);
  };
  return [s.queues[projectId]?.writer, s.projects[projectId]?.active_writer].find(holds) ?? null;
}

/** What keeps Work task `taskId` from starting, though the queue may say it
 * only waits for the go-ahead. A task that only reads starts beside it. */
export function queueHold(s: HostState, projectId: string, taskId: string): WriterHold | null {
  return (s.tasks[taskId]?.mode ?? "work") === "work" ? writerHold(projectWriter(s, projectId), s) : null;
}

/** What keeps Next up in `projectId` from starting work by itself while the
 * project is free: work there was cut off, and what waits was approved to
 * follow it, not to build on it half done (`holds_queue` in
 * crates/services/src/cut_off.rs). The person can still start any of it. */
export function cutOffHold(s: HostState, projectId: string): WriterHold | null {
  const task = Object.values(s.tasks).find((t) => {
    const run = s.runs[t.current_run ?? ""];
    return t.project_id === projectId && (t.mode ?? "work") === "work" && cutOffTask(t, run) && !sideRun(t, run);
  });
  return task ? { task, unresolved: false, waiting: null, helpers: false, cutOff: true } : null;
}

/** What the front of Next up waits for beside its turn: the project's
 * writer, or for one that starts by itself, work that was cut off. */
export const frontHeld = (item: QueueItem | undefined, reads: boolean, writer: WriterHold | null, cut: WriterHold | null): WriterHold | null =>
  !item || reads ? null : writer ?? (item.state.state === "awaiting_start" || item.state.state === "blocked" ? null : cut);

const TURN = "Waiting for a prerequisite";
/** Whether a held item only waits for a task ahead of it to finish, so
 * nothing went wrong and nobody has to do anything. */
export const waitsItsTurn = (reason: string): boolean => reason === TURN;
/** Why the computer holds an item (`dependency_block` in
 * crates/domain/src/queue.rs), in words that say what to do about it.
 * `after` is the title of the one task it waits for, where that is known. */
export function heldSaid(reason: string, after?: string | null): string {
  const it = after ? `“${after}”` : "the task it waits for";
  switch (reason) {
    case TURN: return `Starts after ${it}`;
    case "A prerequisite did not succeed": return `Can’t start: ${it} didn’t succeed`;
    case "A prerequisite requires reconciliation": return `Can’t start yet: check how ${it} ended`;
    case "A prerequisite was removed": return "Can’t start: the task it waited for was removed";
    default: return reason;
  }
}

/** An item's state in Next up. Only the front item can start, so only it is
 * ever ready; the rest say how many tasks are ahead of them.
 * @param hold what keeps a Work item from starting though the queue says
 * it may: the computer asks for the go-ahead whatever the writer is doing. */
export function queueItemState(item: QueueItem, index: number, hold?: WriterHold | null, after?: string | null): string {
  if (item.state.state === "blocked") return heldSaid(item.state.reason, after);
  if (index > 0) return `After ${index} earlier ${index === 1 ? "task" : "tasks"}`;
  if (hold) return writerHoldState(hold);
  return item.state.state === "awaiting_start" ? "Ready — needs your go-ahead" : "Waiting";
}

export const GO_AHEAD = "Needs your go-ahead";
/** Next up's state on its header and Work's row: it runs only while nothing
 * at its front waits on the person or an earlier task. `hold` is what else
 * is changing the project's files: a task still going lets the next one that
 * starts by itself follow, but nothing follows one whose outcome is unknown,
 * and the person can't give a go-ahead until the files are free. */
export function queueState(queue: QueueView, pending = pendingQueueItems(queue), hold?: WriterHold | null) {
  const first = pending[0]?.state, front = first?.state;
  return queue.paused ? "Paused" : first?.state === "blocked" ? waitsItsTurn(first.reason) ? "Waiting" : "Blocked" : hold && (hold.unresolved || hold.cutOff || front === "awaiting_start") ? "Waiting" : front === "awaiting_start" ? GO_AHEAD : "Running";
}

/** Index once for the whole list, rather than copying and checking the queue
 * for each Move button. Only links touching the moving item can change order.
 * Its bounds are insertion positions AFTER it has been lifted out. */
export function queueOrder(items: readonly QueueItem[]) {
  const byId = new Map(items.map((item, index) => [item.item_id, { item, index, first: 0, last: items.length - 1, broken: 0 }]));
  let broken = 0;
  for (const entry of byId.values()) {
    if (entry.item.state.state === "started") continue;
    for (const id of entry.item.depends_on) {
      const before = byId.get(id);
      if (!before) continue; // A dependency in another queue doesn't limit a move here.
      if (before.index < entry.index) {
        entry.first = Math.max(entry.first, before.index + 1);
        before.last = Math.min(before.last, entry.index - 1);
      } else {
        // An already invalid order must be repaired by this move. A self-link
        // can't be repaired by moving either end.
        broken++;
        if (before === entry) continue;
        entry.broken++;
        before.broken++;
        entry.first = Math.max(entry.first, before.index);
        before.last = Math.min(before.last, entry.index);
      }
    }
  }
  function moveError(itemId: string, position: number): string | null {
    const entry = byId.get(itemId);
    if (!entry || !items[position] || entry.item.state.state === "started" || items[position]?.state.state === "started") return "Choose a waiting position.";
    if (entry.broken !== broken || position < entry.first || position > entry.last) return "Move refused: each task must stay after the tasks it waits for.";
    return null;
  }
  return { byId, moveError };
}

export function queueMoveError(queue: QueueView, itemId: string, position: number): string | null {
  return queueOrder(queue.items).moveError(itemId, position);
}

/**
 * The ids of `changed` and of everything in `items` that waits on them,
 * directly or through others: what asks again before it starts once they
 * are edited or taken out of Next up (`withdraw` in crates/domain/src/queue.rs).
 */
export function waitingOn(items: readonly QueueItem[], changed: readonly string[]): Set<string> {
  const affected = new Set(changed);
  for (let size = -1; size !== affected.size;) {
    size = affected.size;
    for (const i of items) if (i.depends_on.some((dep) => affected.has(dep))) affected.add(i.item_id);
  }
  return affected;
}

/** Preview the new order or resume. Every screen must keep the computer's
 * last start permissions and expiry times until it reports the new queue. */
export function queueAfter(queue: QueueView, body: Command): QueueView | null {
  if (body.command === "queue_resume") {
    const { pause_reason: _, ...rest } = queue;
    return { ...rest, paused: false };
  }
  if (body.command !== "queue_move" && body.command !== "queue_remove") return null;
  const index = queue.items.findIndex((i) => i.item_id === body.item_id);
  if (index < 0 || (body.command === "queue_move" && body.position >= queue.items.length)) return null;
  const items = [...queue.items];
  const [item] = items.splice(index, 1);
  if (body.command === "queue_move") items.splice(body.position, 0, item!);
  return {
    ...queue,
    items: items.map((i, position) => i.position === position ? i : { ...i, position }),
  };
}

/** A move, removal or resume shown in Next up before the computer has it. */
interface ExpectedQueueChange {
  /** It goes to the computer against this revision of the queue. */
  sending(revision: number): void;
  /** True once the computer has taken it: it stays until the queue the
   * computer sends shows it. False puts the queue back. */
  settled(ok: boolean): void;
}

/**
 * Shows a move, removal or resume in Next up at once, over the queue it was made
 * on. One made while another change is on its way (`waiting`) goes once
 * that one is answered, so until it is sent it also shows over the queue
 * that one leaves.
 */
export function expectQueue(state: HostStateStore, projectId: string, body: Command, revision: number, waiting = false): ExpectedQueueChange {
  let sent = waiting ? Infinity : revision;
  // A stream of unrelated events must not rebuild the whole list between
  // a tap and its answer. Reapply the change only to a new queue.
  let previous: QueueView | undefined;
  let after: QueueView | null = null;
  const drop = state.expect((s) => {
    const queue = s.queues[projectId];
    if (!queue || queue.revision < revision || queue.revision > sent) return s;
    if (queue !== previous) {
      previous = queue;
      after = queueAfter(queue, body);
    }
    return after ? { ...s, queues: { ...s.queues, [projectId]: after } } : s;
  });
  return {
    sending(at) { sent = at; },
    settled: (ok) => (ok ? settle(state, drop, (s) => (s.queues[projectId]?.revision ?? sent) > sent) : drop()),
  };
}
