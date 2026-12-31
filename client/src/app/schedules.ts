// SPDX-License-Identifier: Apache-2.0
import { useCallback, useEffect, useSyncExternalStore } from "react";
import { PRODUCT_NAME } from "../brand";
import { commandResult } from "../host/commandResult";
import type { HostSession } from "../host/session";
import type { Schedule, ScheduleAction, ScheduleDetail, ScheduleOutcome, ScheduleRun, SchedulesView } from "../protocol/types";
import { describeError, useApp, useHost, useLink } from "./context";

export const SCHEDULES_FEATURE = "schedules_v1";
export const SCHEDULE_UPDATE = `Update ${PRODUCT_NAME} on this computer to use scheduled tasks.`;

export function useSchedulesSupported() {
  return useHost((s) => !!s.capabilities?.features.includes(SCHEDULES_FEATURE));
}

export function useSchedulePermissions() {
  const supported = useSchedulesSupported();
  const online = useLink().state === "online";
  const allowed = useHost((s) => s.grants?.tasks === true);
  const approvals = useHost((s) => s.grants?.approvals === true);
  return { supported, online, allowed, canChange: supported && online && allowed && approvals };
}

type Change = Exclude<ScheduleAction, { action: "save" }>;
type Pending = { change: Change; run?: ScheduleRun };
type Read<T> = {
  value?: T;
  error: string | null;
  key?: string;
  serial: number;
  accepted: Map<string, Pending>;
};
const unread = <T,>(): Read<T> => ({ error: null, serial: 0, accepted: new Map() });
type Cache = {
  view: Read<SchedulesView>;
  details: Map<string, Read<ScheduleDetail | null>>;
  pending: Map<string, Pending>;
  version: number;
  listeners: Set<() => void>;
};
const caches = new WeakMap<HostSession, Cache>();

function cacheFor(session: HostSession): Cache {
  let cache = caches.get(session);
  if (!cache) caches.set(session, cache = { view: unread(), details: new Map(), pending: new Map(), version: 0, listeners: new Set() });
  return cache;
}

function detailFor(cache: Cache, id: string) {
  let detail = cache.details.get(id);
  if (!detail) cache.details.set(id, detail = unread());
  return detail;
}

function changed(cache: Cache) {
  cache.version++;
  for (const listener of cache.listeners) listener();
}

function refresh<T>(cache: Cache, slot: Read<T>, key: string, name: string, query: () => Promise<T>, force: boolean) {
  if (!force && slot.key === key) return;
  slot.key = key;
  const serial = ++slot.serial;
  // Only a read begun after acceptance can remove that accepted change.
  const settling = new Map(slot.accepted);
  void query().then((value) => {
    if (serial !== slot.serial) return;
    slot.value = value;
    slot.error = null;
    for (const [id, pending] of settling) if (slot.accepted.get(id) === pending) slot.accepted.delete(id);
    changed(cache);
  }, (error: unknown) => {
    if (serial !== slot.serial) return;
    slot.key = undefined;
    slot.error = describeError(error, name);
    changed(cache);
  });
}

function withChange(schedule: Schedule, pending: Pending | undefined): Schedule | null {
  if (!pending) return schedule;
  switch (pending.change.action) {
    case "delete": return null;
    case "set_paused": return { ...schedule, paused: pending.change.paused, pause_reason: undefined,
      next_run_at: pending.change.paused ? undefined : schedule.next_run_at };
    case "run_now": return { ...schedule, last_run: optimisticRun(schedule, pending) ?? schedule.last_run };
  }
}

function optimisticRun(schedule: Schedule, pending: Pending) {
  // An event-triggered read can arrive before the command receipt. Do not
  // replace or duplicate the linked run once the computer has reported it.
  const last = schedule.last_run;
  if (last?.outcome === "running" || last?.outcome === "waiting") return undefined;
  return pending.run;
}

function useScheduleCache() {
  const { session, profile } = useApp();
  const permissions = useSchedulePermissions();
  const revision = useHost((s) => s.schedulesRevision);
  const boot = useHost((s) => s.bootEpoch);
  const cache = cacheFor(session);
  const name = profile.name;
  const subscribe = useCallback((f: () => void) => {
    cache.listeners.add(f);
    return () => { cache.listeners.delete(f); };
  }, [cache]);
  useSyncExternalStore(subscribe, () => cache.version);
  const key = `${boot}/${revision}`;
  useEffect(() => {
    if (permissions.online) return;
    // A reconnect reads again even when it didn't replay changes.
    cache.view.key = undefined;
    for (const slot of cache.details.values()) slot.key = undefined;
  }, [cache, permissions.online]);
  return { ...permissions, session, name, cache, key };
}

function refreshView(session: HostSession, cache: Cache, key: string, name: string, force = false) {
  refresh(cache, cache.view, key, name, async () => (await session.query({ kind: "schedules" })).view, force);
}

function refreshDetail(session: HostSession, cache: Cache, key: string, name: string, id: string, force = false) {
  refresh(cache, detailFor(cache, id), key, name,
    async () => (await session.query({ kind: "schedule", schedule_id: id })).detail, force);
}

/** The tab entry and full list share one read and show the same local changes. */
export function useSchedules() {
  const { cache, session, name, key, supported, online, allowed, canChange } = useScheduleCache();
  useEffect(() => {
    if (supported && online && allowed) refreshView(session, cache, key, name);
  }, [cache, session, name, key, supported, online, allowed]);
  const base = supported && allowed ? cache.view.value : undefined;
  const hasChanges = cache.pending.size || cache.view.accepted.size;
  const view = base && hasChanges ? {
    ...base,
    schedules: base.schedules.flatMap((s) => {
      const next = withChange(s, cache.pending.get(s.schedule_id) ?? cache.view.accepted.get(s.schedule_id));
      return next ? [next] : [];
    }).sort((a, b) => Number(a.paused) - Number(b.paused) || (a.next_run_at ?? Infinity) - (b.next_run_at ?? Infinity)),
  } : base;
  const reload = () => { if (supported && online && allowed) refreshView(session, cache, key, name, true); };

  const send = async (action: ScheduleAction, label: string, expectedRevision?: number) => {
    if (!canChange) throw new Error(`This phone can’t change schedules on ${name} right now.`);
    const id = action.action === "save" ? action.schedule.schedule_id : action.schedule_id;
    let pending: Pending | undefined;
    if (action.action !== "save") {
      if (cache.pending.has(action.schedule_id) || cache.view.accepted.has(action.schedule_id)
          || cache.details.get(action.schedule_id)?.accepted.has(action.schedule_id)) {
        throw new Error("Wait for the computer to finish the last schedule change.");
      }
      const at = Date.now();
      pending = { change: action, ...(action.action === "run_now" ? { run: { due_at: at, fired_at: at, manual: true, outcome: "running" } } : {}) };
      cache.pending.set(action.schedule_id, pending);
      changed(cache);
    }
    let result;
    try {
      const receipt = await session.command({ command: "schedule", action }, { label, expectedRevision });
      result = await commandResult(session, receipt);
    } catch (error) {
      if (pending && id) cache.pending.delete(id);
      changed(cache);
      throw new Error(describeError(error, name));
    }
    if (pending && id) {
      cache.pending.delete(id);
      if (result?.kind !== "schedule_start_waiting") {
        cache.view.accepted.set(id, pending);
        cache.details.get(id)?.accepted.set(id, pending);
      }
      changed(cache);
    }
    const latest = session.state.base();
    const readKey = `${latest.bootEpoch}/${latest.schedulesRevision}`;
    refreshView(session, cache, readKey, name, true);
    if (id && cache.details.has(id)) refreshDetail(session, cache, readKey, name, id, true);
    return result;
  };

  return { view, error: cache.view.error, reload, supported, online, allowed, canChange, send };
}

export function useSchedule(id: string | undefined) {
  const { cache, session, name, key, supported, online, allowed } = useScheduleCache();
  useEffect(() => {
    if (id && supported && online && allowed) refreshDetail(session, cache, key, name, id);
  }, [id, cache, session, name, key, supported, online, allowed]);
  const slot = id ? detailFor(cache, id) : undefined;
  const unconfirmed = id ? cache.pending.get(id) : undefined;
  const pending = unconfirmed ?? (id && slot?.accepted.get(id) || undefined);
  const base = supported && allowed ? slot?.value : undefined;
  let detail = base;
  if (base && pending) {
    const schedule = withChange(base.schedule, pending);
    const run = optimisticRun(base.schedule, pending);
    detail = schedule ? { schedule, runs: run ? [run, ...base.runs] : base.runs } : null;
  }
  const reload = () => { if (id && supported && online && allowed) refreshDetail(session, cache, key, name, id, true); };
  return { detail, error: slot?.error ?? null, reload, pending: pending?.change.action, sending: !!unconfirmed };
}

export const SCHEDULE_OUTCOME: Record<ScheduleOutcome, string> = {
  running: "Running", waiting: "Waiting for you", succeeded: "Done", failed: "Failed", stopped: "Stopped",
  unanswered: "Stopped because nobody answered within 4 hours", not_started: "Didn’t start in time",
  skipped: "Skipped", refused: "Didn’t run",
};

function timeZone(zone: string) {
  try {
    new Intl.DateTimeFormat("en", { timeZone: zone });
    return zone;
  } catch {
    return "UTC";
  }
}

/** This phone's own zone, for a time that isn't a schedule's. */
export const deviceTimeZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone;

/** Use calendar days in the computer's zone, not the phone's or a 24-hour difference. */
export function scheduleTime(at: number, zone: string, now = Date.now()): string {
  const timeZoneValue = timeZone(zone);
  const calendar = new Intl.DateTimeFormat("en", { timeZone: timeZoneValue, year: "numeric", month: "numeric", day: "numeric" });
  const day = (ms: number) => {
    const parts = calendar.formatToParts(ms);
    const part = (type: Intl.DateTimeFormatPartTypes) => Number(parts.find((p) => p.type === type)?.value);
    return Date.UTC(part("year"), part("month") - 1, part("day"));
  };
  const days = (day(at) - day(now)) / 86_400_000;
  const label = days === 0 ? "today" : days === 1 ? "tomorrow" : days === -1 ? "yesterday"
    : new Intl.DateTimeFormat("en", { timeZone: timeZoneValue, ...(days > 1 && days < 7
      ? { weekday: "long" } : { month: "short", day: "numeric", ...(Math.abs(days) >= 365 ? { year: "numeric" } : {}) }) }).format(at);
  const time = new Intl.DateTimeFormat(undefined, { timeZone: timeZoneValue, hour: "numeric", minute: "2-digit" }).format(at);
  return `${label} at ${time}`;
}
