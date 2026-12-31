// SPDX-License-Identifier: Apache-2.0
//
// The last view of each computer, kept on this device so the app opens on it
// and only what changed since has to be sent.
//
// It is saved in parts, so a change rewrites what it touched and not the
// whole: the lists that rarely move, tasks, runs and one part per recent
// conversation. The index is written last and names the parts it was written
// with. A part from another write (the app was closed in between, or a second
// window wrote it) is still shown, but then nothing says which place in the
// journal the view describes, so everything is read again.
import { waitsToKeep } from "../host/askedQueues";
import type { HostSession } from "../host/session";
import type { HostProfile } from "../host/link";
import type { ChecklistSummary, HostCapabilities, Run, Task, TimelineItem } from "../protocol/types";
import { emptyHostState, isActiveTask, type HostState, type TimelineState } from "../state/projection";

/** Which state of the computer a saved view is exactly. */
export interface SavedPosition { bootEpoch: string; seq: number }
export interface SavedView { state: HostState; position: SavedPosition | null }

type Core = Pick<HostState, "host" | "projects" | "olderTasks" | "libraryRoots" | "harnesses"> & { features: string[] };
interface Index {
  hostId: string;
  lastHeardAt: number;
  position: SavedPosition | null;
  parts: Record<PartName, string>;
  /** Most recent first, by task and stamp. */
  timelines: [string, string][];
  /** The tasks a message waits for in Next up, by project: a question that
   * has its answer there isn't asked again before Next up is read. */
  waits?: Record<string, string[]>;
}
type PartName = "core" | "tasks" | "runs";
const PARTS: PartName[] = ["core", "tasks", "runs"];

const oldKey = (id: string) => `read-cache.v1.${id}`;
const indexKey = (id: string) => `read-cache.v2.${id}`;
const partKey = (id: string, part: string) => `read-cache.v2.${id}/${part}`;
const timelinePart = (taskId: string) => `t.${taskId}`;

/** Browsers give a site about 5 million characters, for every computer and
 * for drafts, which matter more than this. */
const RECORD_CHARS = 1_200_000;
const TIMELINE_CHARS = 600_000;
/** A conversation this long is saved without the long output of its steps. */
const LONG_TIMELINE_CHARS = 150_000;
const DETAIL_CHARS = 512;
const TIMELINE_ITEMS = 80;
/** While a computer is busy its state changes many times a second. A view
 * saved a few seconds ago costs a resume only those seconds. */
export const SAVE_AFTER_MS = 4_000;

const isRecord = (v: unknown): v is Record<string, never> => typeof v === "object" && v !== null && !Array.isArray(v);

function readIndex(profile: HostProfile): Index | null {
  const raw = localStorage.getItem(indexKey(profile.profileId));
  if (!raw) return null;
  const index = JSON.parse(raw) as Partial<Index>;
  return index.hostId === profile.hostId && typeof index.lastHeardAt === "number" && isRecord(index.parts) && Array.isArray(index.timelines)
    ? index as Index : null;
}

/** A part and the stamp it was written with. */
function readPart(profileId: string, part: string): { stamp: string; value: unknown } | null {
  const raw = localStorage.getItem(partKey(profileId, part));
  const end = raw?.indexOf("\n") ?? -1;
  return raw && end > 0 ? { stamp: raw.slice(0, end), value: JSON.parse(raw.slice(end + 1)) } : null;
}

const restored = (t: Pick<TimelineState, "items" | "hasMore">): TimelineState => ({ items: t.items, hasMore: t.hasMore, loaded: false });

const ASKING = { state: "unknown", reason: "Connecting to the computer" } as const;
/** What the computer supports is remembered, so a screen can be laid out.
 * What it allows right now comes with the sign-in. */
function restoredCapabilities(host: HostState["host"], features: string[]): HostCapabilities | null {
  const caps = host?.capabilities;
  if (!caps) return null;
  const { app_updates: _, unlock_session: __, ...rest } = caps;
  void _; void __;
  return { ...rest, features, capture: ASKING, input: ASKING, terminal: ASKING, lock_session: ASKING, speech: ASKING, library: ASKING,
    transfers: ASKING, computer_use: ASKING, telegram: ASKING, discord: ASKING };
}

/** Observations only: never grants, leases, pending actions or approvals. */
export function savedView(profile: HostProfile): SavedView | null {
  try {
    const index = readIndex(profile);
    if (!index) return oldView(profile);
    const [core, tasks, runs] = PARTS.map((name) => readPart(profile.profileId, name));
    const kept = core?.value as Core | undefined;
    if (!kept || kept.host?.host_id !== profile.hostId || !isRecord(kept.projects) || !Array.isArray(kept.libraryRoots) || !Array.isArray(kept.features)
      || !isRecord(tasks?.value) || !isRecord(runs?.value)) return null;
    const timelines: HostState["timelines"] = {};
    // Oldest first, the order the state keeps them in.
    for (const [taskId] of [...index.timelines].reverse()) {
      const timeline = readPart(profile.profileId, timelinePart(taskId))?.value as TimelineState | undefined;
      if (Array.isArray(timeline?.items)) timelines[taskId] = restored(timeline);
    }
    const whole = core!.stamp === index.parts.core && tasks!.stamp === index.parts.tasks && runs!.stamp === index.parts.runs;
    return {
      position: whole && index.position && typeof index.position.bootEpoch === "string" && Number.isSafeInteger(index.position.seq) ? index.position : null,
      state: { ...emptyHostState, hostId: profile.hostId, lastHeardAt: index.lastHeardAt,
        host: kept.host, capabilities: restoredCapabilities(kept.host, kept.features), projects: kept.projects,
        olderTasks: kept.olderTasks ?? {}, libraryRoots: kept.libraryRoots, harnesses: kept.harnesses ?? [],
        tasks: tasks!.value, runs: runs!.value, timelines, ...(isRecord(index.waits) && { waitsInNextUp: index.waits }) },
    };
  } catch { return null; }
}
export const cachedState = (profile: HostProfile): HostState | null => savedView(profile)?.state ?? null;

/** What an app from before this wrote: shown once, then replaced. */
function oldView(profile: HostProfile): SavedView | null {
  const raw = localStorage.getItem(oldKey(profile.profileId));
  if (!raw || raw.length > 2_000_000) return null;
  const value = JSON.parse(raw) as Partial<HostState>;
  if (value.hostId !== profile.hostId || value.host?.host_id !== profile.hostId || typeof value.lastHeardAt !== "number"
    || !value.projects || !value.tasks || !value.runs || !value.timelines || !Array.isArray(value.libraryRoots)) return null;
  return { position: null, state: { ...emptyHostState, hostId: value.hostId, host: value.host, lastHeardAt: value.lastHeardAt,
    capabilities: restoredCapabilities(value.host, value.host.capabilities?.features ?? []),
    projects: value.projects, tasks: value.tasks, runs: value.runs, libraryRoots: value.libraryRoots,
    timelines: Object.fromEntries(Object.entries(value.timelines).map(([id, t]) => [id, restored(t)])) } };
}

/** When a computer was last heard, without reading the rest of its view. */
export function cachedHeardAt(profile: HostProfile): number | null {
  try { return readIndex(profile)?.lastHeardAt ?? oldView(profile)?.state.lastHeardAt ?? null; } catch { return null; }
}

// Records are never edited, only replaced, so each is turned into text once.
const written = new WeakMap<object, string>();
function json(record: object): string {
  let text = written.get(record);
  if (text === undefined) written.set(record, (text = JSON.stringify(record)));
  return text;
}
const entries = (records: [string, object][]): string => `{${records.map(([id, r]) => `${JSON.stringify(id)}:${json(r)}`).join(",")}}`;

const shortened = new WeakMap<TimelineItem, TimelineItem>();
/** A step without its long output, as a brief timeline carries it. */
function shorten(item: TimelineItem): TimelineItem {
  const step = item.item;
  if (step.kind !== "activity" || step.tool === "ExitPlanMode" || !step.detail || step.detail.length <= DETAIL_CHARS) return item;
  let short = shortened.get(item);
  if (!short) shortened.set(item, (short = { ...item, item: { ...step, detail: null, detail_bytes: new TextEncoder().encode(step.detail).length } }));
  return short;
}

function timelineText(t: TimelineState): string {
  const items = t.items.slice(-TIMELINE_ITEMS);
  const text = (from: TimelineItem[]) => `{"items":[${from.map(json).join(",")}],"hasMore":${t.hasMore || t.items.length > TIMELINE_ITEMS}}`;
  const whole = text(items);
  return whole.length <= LONG_TIMELINE_CHARS ? whole : text(items.map(shorten));
}

/** Unfinished work first, then the newest, as much as fits, with its runs. */
function recordsToKeep(s: HostState): { tasks: [string, Task][]; runs: [string, Run][]; all: boolean } {
  const byTask = new Map<string, [string, Run][]>();
  for (const entry of Object.entries(s.runs)) {
    const runs = byTask.get(entry[1].task_id);
    if (runs) runs.push(entry); else byTask.set(entry[1].task_id, [entry]);
  }
  const newest = Object.entries(s.tasks).sort(([, a], [, b]) => Number(isActiveTask(b)) - Number(isActiveTask(a)) || b.updated_at - a.updated_at);
  const tasks: [string, Task][] = [], runs: [string, Run][] = [];
  let room = RECORD_CHARS;
  let all = true;
  for (const entry of newest) {
    const own = byTask.get(entry[0]) ?? [];
    const size = own.reduce((n, [id, r]) => n + id.length + json(r).length + 4, entry[0].length + json(entry[1]).length + 4);
    if (size > room) { all = false; continue; }
    room -= size;
    tasks.push(entry);
    runs.push(...own);
  }
  return { tasks, runs, all };
}

let stamps = 0;
const nextStamp = () => `${Date.now().toString(36)}-${(++stamps).toString(36)}-${Math.random().toString(36).slice(2, 8)}`;

export function cacheObservations(profile: HostProfile, session: HostSession): () => void {
  const id = profile.profileId;
  /** What each part was last written from, and its stamp then. */
  const saved = new Map<string, { from: unknown[]; stamp: string; size: number }>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let idle: number | undefined;
  let last: HostState | null = null;

  const unchanged = (part: string, from: unknown[]) => {
    const was = saved.get(part);
    return was && from.length === was.from.length && from.every((x, i) => x === was.from[i]) ? was : null;
  };
  const save = (part: string, from: unknown[], text: string): string => {
    const stamp = nextStamp();
    localStorage.setItem(partKey(id, part), `${stamp}\n${text}`);
    saved.set(part, { from, stamp, size: text.length });
    return stamp;
  };
  let kept: { from: unknown[]; records: ReturnType<typeof recordsToKeep> } | null = null;
  const records = (s: HostState) => {
    if (kept?.from[0] !== s.tasks || kept.from[1] !== s.runs) kept = { from: [s.tasks, s.runs], records: recordsToKeep(s) };
    return kept!.records;
  };

  const write = (s: HostState, timelineChars: number) => {
    const features = s.capabilities?.features ?? [];
    const coreFrom = [s.host, s.projects, s.olderTasks, s.libraryRoots, s.harnesses, s.capabilities];
    const core = unchanged("core", coreFrom)?.stamp ?? save("core", coreFrom, JSON.stringify({
      host: s.host, projects: s.projects, olderTasks: s.olderTasks, libraryRoots: s.libraryRoots, harnesses: s.harnesses, features } satisfies Core));
    const { tasks, runs, all } = records(s);
    const taskStamp = unchanged("tasks", [s.tasks, all || s.runs])?.stamp ?? save("tasks", [s.tasks, all || s.runs], entries(tasks));
    const runStamp = unchanged("runs", [s.runs, all || s.tasks, runs.length])?.stamp ?? save("runs", [s.runs, all || s.tasks, runs.length], entries(runs));

    const timelines: [string, string][] = [];
    const held = new Set(tasks.map(([taskId]) => taskId));
    let room = timelineChars;
    // The state keeps the most recently touched last.
    for (const [taskId, timeline] of Object.entries(s.timelines).reverse()) {
      if (!held.has(taskId) || !timeline.items.length) continue;
      const part = timelinePart(taskId);
      const from = [timeline.items, timeline.hasMore];
      const was = unchanged(part, from);
      const text = was ? null : timelineText(timeline);
      const size = was?.size ?? text!.length;
      if (size > room) continue;
      room -= size;
      timelines.push([taskId, was?.stamp ?? save(part, from, text!)]);
    }
    localStorage.setItem(indexKey(id), JSON.stringify({
      hostId: profile.hostId, lastHeardAt: s.lastHeardAt!, timelines, waits: waitsToKeep(s), parts: { core, tasks: taskStamp, runs: runStamp },
      // Without every task there is nothing for "the same as you have" to mean.
      position: all && s.bootEpoch ? { bootEpoch: s.bootEpoch, seq: s.journalHead } : null,
    } satisfies Index));
    const listed = new Set(timelines.map(([taskId]) => partKey(id, timelinePart(taskId))));
    for (const key of keysOf(id)) if (key.startsWith(partKey(id, "t.")) && !listed.has(key)) {
      localStorage.removeItem(key);
      saved.delete(key.slice(partKey(id, "").length));
    }
    localStorage.removeItem(oldKey(id));
  };

  const flush = () => {
    clearTimeout(timer);
    timer = undefined;
    if (idle !== undefined) { cancelIdleCallback(idle); idle = undefined; }
    // What the computer said, not what this device expects of it, and only
    // once everything up to its place in the journal is in it.
    const s = session.state.base();
    if (s === last || !s.caughtUp || s.hostId !== profile.hostId || !s.host || s.lastHeardAt === null) return;
    last = s;
    try { write(s, TIMELINE_CHARS); } catch {
      // Storage is full. Conversations can be read again; the lists are what
      // the app opens on.
      try { forgetTimelines(id); saved.clear(); write(s, 0); } catch { /* No cache is claimed on storage failure. */ }
    }
  };
  const soon = () => {
    if (timer !== undefined || idle !== undefined) return;
    timer = setTimeout(() => {
      timer = undefined;
      if (typeof requestIdleCallback === "undefined") flush();
      else idle = requestIdleCallback(() => { idle = undefined; flush(); }, { timeout: SAVE_AFTER_MS });
    }, SAVE_AFTER_MS);
  };
  // The system may end a hidden app without another word.
  const hidden = () => { if (document.visibilityState === "hidden") flush(); };
  document.addEventListener("visibilitychange", hidden);
  window.addEventListener("pagehide", flush);
  const off = session.state.subscribe(soon);
  return () => {
    off();
    document.removeEventListener("visibilitychange", hidden);
    window.removeEventListener("pagehide", flush);
    flush();
  };
}

/** How each project's checklist stood, for the row above its conversations:
 * a row that arrives later moves the list under the finger. */
export function keepChecklists(profile: HostProfile, checklists: ChecklistSummary[]): void {
  try { localStorage.setItem(partKey(profile.profileId, "checklists"), JSON.stringify({ hostId: profile.hostId, checklists })); } catch { /* Asked for again. */ }
}
export function keptChecklists(profile: HostProfile): ChecklistSummary[] | undefined {
  try {
    const kept = JSON.parse(localStorage.getItem(partKey(profile.profileId, "checklists")) ?? "null") as { hostId?: string; checklists?: ChecklistSummary[] } | null;
    return kept?.hostId === profile.hostId && Array.isArray(kept.checklists) ? kept.checklists : undefined;
  } catch { return undefined; }
}

function keysOf(profileId: string): string[] {
  const all: string[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i)!;
    if (key === indexKey(profileId) || key.startsWith(partKey(profileId, ""))) all.push(key);
  }
  return all;
}
function forgetTimelines(profileId: string): void {
  for (const key of keysOf(profileId)) if (key.startsWith(partKey(profileId, "t."))) localStorage.removeItem(key);
}
export function forgetCache(profileId: string): void {
  for (const key of keysOf(profileId)) localStorage.removeItem(key);
  localStorage.removeItem(oldKey(profileId));
  localStorage.removeItem(`last-reached.${profileId}`);
}
