// SPDX-License-Identifier: Apache-2.0
//
// Whether a question was answered already can hang on a message that waits in
// its project's Next up, and no snapshot carries those. So the phone reads Next
// up for each project with something the person may have answered, right after
// it learns of it, and until then doesn't ask what it hasn't asked before.

import type { ProjectId, QueueView, Run, Task, TaskId } from "../protocol/types";
import { isTaskRunning, isTerminalRunState, type HostState } from "../state/projection";

/** How long a turn that fell short is brought up, as in `needsYou`. */
const RECENT_MS = 3 * 24 * 60 * 60 * 1000;
const AT_ONCE = 4;

/** Whether `task`'s last turn left something a message would settle. */
function wantsWord(task: Task, run: Run | undefined, now: number): boolean {
  if (!run || run.human_resolution || task.state === "archived" || !isTerminalRunState(run.state)) return false;
  const status = run.outcome?.report?.status;
  if (run.state === "completed" && status === "needs_you") return true;
  return (run.ended_at ?? run.admitted_at) >= now - RECENT_MS
    // A chat's report says nothing of its own turn before it.
    && (run.state !== "completed" || status === "unfinished" || !!run.chat_report || !!run.outcome?.unknowns.length || !!run.outcome?.still_active.length);
}

const lastRun = (s: HostState, task: Task): Run | undefined => (task.current_run ? s.runs[task.current_run] : undefined);

/** The projects whose Next up says whether something is still to be answered.
 * One at work counts: a message may wait there for its turn to end. */
export function askedProjects(s: HostState, now: number): ProjectId[] {
  if (s.grants?.tasks === false) return [];
  const out = new Set<ProjectId>();
  for (const task of Object.values(s.tasks))
    if (s.projects[task.project_id] && (isTaskRunning(s, task) || wantsWord(task, lastRun(s, task), now))) out.add(task.project_id);
  return [...out];
}

/** `next` with what this phone hasn't shown yet held back while its project's
 * Next up is unknown. What it already shows stays: taking a question away and
 * putting it back is worse than one that turns out to be answered. */
export function holdUnread(before: HostState, next: HostState, now: number): HostState {
  if (next.grants?.tasks === false) return next;
  const unread: Record<TaskId, ProjectId> = {};
  for (const task of Object.values(next.tasks)) {
    const run = lastRun(next, task), had = run && before.runs[run.run_id];
    if (!next.queues[task.project_id] && next.projects[task.project_id] && wantsWord(task, run, now) && !(had && isTerminalRunState(had.state))) unread[task.task_id] = task.project_id;
  }
  return Object.keys(unread).length ? { ...next, unreadAnswers: unread } : next;
}

/** Nothing more is held back: in one project, or in all of them. */
export function releaseUnread(s: HostState, projectId?: ProjectId): HostState {
  if (!s.unreadAnswers) return s;
  const { unreadAnswers: _, ...rest } = s;
  void _;
  const left = projectId === undefined ? [] : Object.entries(s.unreadAnswers).filter(([, p]) => p !== projectId);
  return left.length ? { ...rest, unreadAnswers: Object.fromEntries(left) } : rest;
}

/** The tasks a message waits for, by project, to keep with a saved view. */
export function waitsToKeep(s: HostState): Record<ProjectId, TaskId[]> {
  const out: Record<ProjectId, TaskId[]> = {};
  for (const [id, waits] of Object.entries(s.waitsInNextUp ?? {})) if (!s.queues[id]) out[id] = waits;
  for (const [id, queue] of Object.entries(s.queues)) {
    const waits = queue.items.filter((i) => i.state.state !== "started").map((i) => i.task_id);
    if (waits.length) out[id] = waits;
  }
  return out;
}

export interface QueueReader {
  state: () => HostState;
  set: (change: (s: HostState) => HostState) => void;
  read: (projectId: ProjectId) => Promise<QueueView>;
  now: () => number;
}

/** Reads those projects' Next up, each once a snapshot, a few at a time. */
export class AskedQueues {
  #asked = new Set<ProjectId>();
  #due: ProjectId[] = [];
  #reading = 0;
  /** Those held from before a new snapshot: what changed since is unknown. */
  #old = new Set<ProjectId>();
  /** Goes up when the connection does, so its answers say nothing more. */
  #turn = 0;

  constructor(private readonly host: QueueReader) {}

  /** A whole snapshot was applied, over these queues. One read before it, or
   * being read, may have changed since, so only those still to be read count
   * as asked. */
  replaced(queues: HostState["queues"]): void {
    this.#old = new Set(Object.keys(queues));
    this.#asked = new Set(this.#due);
  }

  look(): void {
    const s = this.host.state();
    for (const id of askedProjects(s, this.host.now())) {
      if (this.#asked.has(id) || (s.queues[id] && !this.#old.has(id))) continue;
      this.#asked.add(id);
      this.#due.push(id);
    }
    this.#next();
  }

  /** The connection is gone. Nothing stays held back for an answer that
   * isn't coming. */
  stop(): void {
    this.#turn++;
    this.#asked.clear();
    this.#due = [];
    this.#reading = 0;
    this.host.set((s) => releaseUnread(s));
  }

  #next(): void {
    while (this.#reading < AT_ONCE && this.#due.length) void this.#read(this.#due.shift()!);
  }

  async #read(id: ProjectId): Promise<void> {
    const turn = this.#turn;
    this.#reading++;
    const queue = await this.host.read(id).catch(() => null);
    if (turn !== this.#turn) return;
    this.#reading--;
    this.#old.delete(id);
    this.host.set((s) => {
      const free = releaseUnread(s, id);
      if (queue) return (s.queues[id]?.revision ?? -1) > queue.revision ? free : { ...free, queues: { ...free.queues, [id]: queue } };
      // It can't say, so the person is asked: once too often beats never.
      if (!free.waitsInNextUp?.[id]) return free;
      const { [id]: _, ...waits } = free.waitsInNextUp;
      void _;
      return { ...free, waitsInNextUp: waits };
    });
    this.#next();
  }
}
