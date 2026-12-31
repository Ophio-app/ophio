// SPDX-License-Identifier: Apache-2.0
import type { ControlLink } from "../../host/link";
import type { NoticeTone } from "../../protocol/types";
import { uuidv7, uuidv7Time } from "../../protocol/ids";
import type { StorageLike } from "../../state/savedJson";
import { routePattern } from "../routes";
import { localStorageOrNull } from "../storage";
import type { TapEvent } from "./taps";
import { crashClass } from "./copy";
import { BACKGROUND_CODE, BACKGROUND_WINDOW_MS, backgroundSummary, backgroundWeight, validBackground, type ConnectionState } from "./background";

export type Signal = TapEvent
  | { kind: "app"; state: "opened" | "hidden" | "visible" }
  | { kind: "screen"; from: string; stayed_ms: number; via: "tap" | "back" | "link" | "other" }
  | { kind: "shown"; code: string; tone: NoticeTone; text: string }
  | { kind: "request"; name: string; ms: number; ok: boolean; error: string }
  | { kind: "wait"; what: "loading" | "busy" | "progress"; ms: number }
  | { kind: "frozen"; ms: number }
  | { kind: "crash"; message: string; where: string }
  | { kind: "connection"; state: ConnectionState; ms: number }
  | { kind: "draft_dropped"; length: number }
  | { kind: "dropped"; count: number };

export type Line = Signal & { v: 1; at: number; route: string; app: string; session: string; seq: number };
export type Batch = { type: "trouble_batch"; id: string; lines: Line[] };
interface Entry { to: string; line: Line; format?: 2; sent?: true; holdUntil?: number }
interface Connection {
  link: ControlLink;
  flight?: { id: string; at: number; sent: Set<Entry> };
}
const KEY = "diagnostics.trouble.v1";
const LIMIT = 256, LOSS_SLOTS = 8;
// Even the largest legal line (2 KiB including the computer's fields) fits
// 30 times in a 64 KiB message. Keep the native send queue out of retries.
const BATCH = 30;
export const EVERY_MS = 30_000;
export const FEATURE = "trouble_log_v1";
export const destination = (host: string, device: string) => JSON.stringify([host, device]);

// Errors and an actual interaction survive old housekeeping, not just new
// housekeeping. Preserve the order of the lines we do keep for the reader.
function priority(line: Signal): number {
  switch (line.kind) {
    case "tap_nothing": case "tap_repeated": case "crash": case "draft_dropped": case "frozen": return 3;
    case "request": return line.ok ? 1 : 3;
    case "shown": return line.tone === "error" ? 3 : line.code.startsWith("connection_") ? 0 : 2;
    case "tap": case "app": return 2;
    case "connection": return line.state === "unpaired" || line.ms >= 10_000 ? 1 : 0;
    default: return 1;
  }
}

// A damaged or obsolete record must never block a whole batch forever.
// Check only on restore, not while handling a tap. Reject unknown fields.
function restorable(e: Entry): boolean {
  const line = e?.line;
  const number = (n: number) => Number.isSafeInteger(n) && n >= 0;
  const string = (s: string, max: number) => typeof s === "string" && s.length <= max && !/\p{Cc}/u.test(s);
  const code = (s: string) => typeof s === "string" && /^[\w.:-]{1,100}$/.test(s);
  const route = (s: string) => typeof s === "string" && /^\/[a-z_]+$/.test(s) && routePattern(s) === s;
  if (!string(e?.to, 128) || (e.format !== undefined && e.format !== 2) || (e.sent !== undefined && e.sent !== true) || line?.v !== 1 || !number(line.at) || !number(line.seq) || !line.seq ||
      !string(line.session, 36) || uuidv7Time(line.session) === null || !string(line.app, 100) || !line.app || !route(line.route)) return false;
  if (e.holdUntil !== undefined && (!number(e.holdUntil) || e.holdUntil !== line.at + BACKGROUND_WINDOW_MS
      || line.kind !== "shown" || line.code !== BACKGROUND_CODE || line.tone !== "info" || !validBackground(line.text))) return false;
  const fields = Object.keys(line).length - 7;
  switch (line.kind) {
    case "app": return fields === 1 && ["opened", "hidden", "visible"].includes(line.state);
    case "screen": return fields === 3 && route(line.from) && number(line.stayed_ms) && ["tap", "back", "link", "other"].includes(line.via);
    case "tap": return fields === 2 && string(line.control, 80) && string(line.role, 32);
    case "tap_nothing": return fields === 3 && string(line.control, 80) && string(line.role, 32) && ["no_change", "disabled"].includes(line.why);
    case "tap_repeated": return fields === 3 && string(line.control, 80) && number(line.count) && line.count >= 3 && number(line.within_ms);
    case "shown": return fields === 3 && code(line.code) && ["error", "info"].includes(line.tone) && string(line.text, 240);
    case "request": return fields === 4 && code(line.name) && number(line.ms) && (line.ok === true ? line.error === "" : line.ok === false && code(line.error));
    case "wait": return fields === 2 && ["loading", "busy", "progress"].includes(line.what) && number(line.ms);
    case "frozen": return fields === 1 && number(line.ms);
    case "connection": return fields === 2 && ["direct", "relay", "reconnecting", "offline", "unpaired"].includes(line.state) && number(line.ms);
    case "crash": return fields === 2 && string(line.message, 240) && string(line.where, 200) && !/[\\/?#]/.test(line.where);
    case "draft_dropped": return fields === 1 && number(line.length);
    case "dropped": return fields === 1 && number(line.count) && line.count > 0;
    default: return false;
  }
}

/** One bounded phone outbox, partitioned by the two ends of the pairing.
 * Only the live handshake can open a destination. Never use a cached feature
 * list, or let one computer acknowledge another's pending lines. */
export class Delivery {
  #entries: Entry[] = [];
  #online = new Map<string, Connection>();
  #dirty = false;
  #scheduled = false;
  #seq = 0;
  readonly session = uuidv7();
  constructor(private storage: StorageLike | null = localStorageOrNull()) {
    try {
      const raw = storage?.getItem(KEY);
      if (raw && raw.length < 600_000) {
        const items: unknown = JSON.parse(raw);
        if (Array.isArray(items)) {
          this.#entries = items.slice(-LIMIT).filter(restorable);
          for (const e of this.#entries) {
            if (e.format === 2) continue;
            // The old recorder matched arbitrary runtime wording. Preserve
            // the facts in those lines without claiming provenance for text.
            const line = e.line;
            if (line.kind === "tap" || line.kind === "tap_nothing" || line.kind === "tap_repeated") line.control = "";
            if (line.kind === "shown") line.text = "";
            if (line.kind === "crash") line.message = crashClass(line.message);
            this.#dirty = true;
          }
        }
      }
    } catch { /* Storage is optional. */ }
  }

  start(to: string, link: ControlLink): void { this.#online.set(to, { link }); }
  stop(to: string, link: ControlLink): void {
    if (this.#online.get(to)?.link === link) this.#online.delete(to);
  }

  #append(to: string, app: string, route: string, event: Signal, at: number): Entry {
    const entry: Entry = { to, format: 2, line: {
      v: 1, at, app, session: this.session, seq: ++this.#seq, route, ...event,
    } };
    this.#entries.push(entry);
    return entry;
  }

  #loss(to: string, app: string, at: number, count: number): void {
    let markers = 0, oldest = -1;
    for (const [i, entry] of this.#entries.entries()) {
      if (entry.line.kind !== "dropped") continue;
      if (!entry.sent && entry.to === to && entry.line.session === this.session) {
        entry.line.count = Math.min(Number.MAX_SAFE_INTEGER, entry.line.count + count);
        return;
      }
      markers++;
      if (oldest === -1) oldest = i;
    }
    if (this.#entries.length >= LIMIT || markers >= LOSS_SLOTS) {
      if (oldest === -1) return; // A legacy outbox can contain 256 unacknowledged actions.
      this.#entries.splice(oldest, 1);
    }
    this.#append(to, app, "/unknown", { kind: "dropped", count }, at);
  }

  add(to: string, app: string, route: string, signal: Signal, at = Date.now()): void {
    if (signal.kind === "dropped") return;
    this.#record(to, app, route, signal, at);
  }

  #record(to: string, app: string, route: string, signal: Signal, at: number): Entry | undefined {
    const incoming = priority(signal);
    while (this.#entries.length >= LIMIT - LOSS_SLOTS) {
      let lowest = incoming, total = 0, drop = -1;
      for (const [i, entry] of this.#entries.entries()) {
        if (entry.line.kind === "dropped") continue;
        total++;
        // An acknowledgement might be on its way. Don't report queued
        // records as lost while their current batch is still outstanding.
        if (this.#online.get(entry.to)?.flight?.sent.has(entry)) continue;
        const rank = priority(entry.line);
        if (rank < lowest || (rank === lowest && drop === -1)) { drop = i; lowest = rank; }
      }
      if (total < LIMIT - LOSS_SLOTS && this.#entries.length < LIMIT) break;
      const lost = drop === -1 ? undefined : this.#entries.splice(drop, 1)[0];
      const weight = lost?.line.kind === "shown" && lost.line.code === BACKGROUND_CODE ? backgroundWeight(lost.line.text) : 1;
      this.#loss(lost?.to ?? to, lost?.line.app ?? app, at, weight);
      if (!lost) { this.#changed(); return; }
    }
    const entry = this.#append(to, app, route, signal, at);
    this.#changed();
    return entry;
  }

  background(to: string, app: string, state: ConnectionState, ms: number, at = Date.now()): void {
    const entry = this.#entries.findLast(e => e.to === to && !e.sent && e.line.session === this.session
      && e.line.at <= at && e.holdUntil !== undefined && at < e.holdUntil);
    if (entry?.line.kind === "shown") {
      entry.line.text = backgroundSummary(entry.line.text, state, ms);
      this.#changed();
    } else {
      const text = backgroundSummary("", state, ms);
      const next = this.#record(to, app, "/unknown", { kind: "shown", code: BACKGROUND_CODE, tone: "info", text }, at);
      if (next) next.holdUntil = at + BACKGROUND_WINDOW_MS;
    }
  }

  finishBackground(): void {
    for (const entry of this.#entries) {
      if (entry.holdUntil === undefined) continue;
      entry.holdUntil = undefined;
      this.#changed();
    }
  }

  #changed(): void {
    this.#dirty = true;
    if (this.#scheduled) return;
    this.#scheduled = true;
    // Combine bursts. No serialization, storage access or network on a tap.
    setTimeout(() => {
      const save = () => { this.#scheduled = false; this.save(); };
      if (window.requestIdleCallback) window.requestIdleCallback(save, { timeout: 1000 });
      else save();
    }, 300);
  }
  save(): void {
    if (!this.#dirty) return;
    try { this.storage?.setItem(KEY, JSON.stringify(this.#entries)); this.#dirty = false; }
    catch { /* Quota, privacy mode, or an unavailable data store. */ }
  }

  flush(): void {
    this.save();
    for (const [to, connection] of this.#online) this.#send(to, connection);
  }
  #send(to: string, connection: Connection): void {
    try {
      if (connection.flight && Date.now() - connection.flight.at < EVERY_MS - 1000) return;
      const now = Date.now();
      const entries = this.#entries.filter(e => e.to === to && (e.holdUntil === undefined || now >= e.holdUntil || e.line.session !== this.session)).slice(0, BATCH);
      if (!entries.length) return;
      const batch: Batch = { type: "trouble_batch", id: uuidv7(), lines: entries.map(e => e.line) };
      connection.flight = { id: batch.id, at: Date.now(), sent: new Set(entries) };
      // A retried line must keep the exact value previously sent, even after
      // a restart. The same identity must never represent different counts.
      for (const entry of entries) if (!entry.sent) { entry.sent = true; this.#dirty = true; }
      this.save();
      // Private extension of this authenticated socket only. Neither the
      // generated public protocol nor its version/compatibility tables change.
      if (!connection.link.send(batch as unknown as Parameters<ControlLink["send"]>[0])) connection.flight = undefined;
    } catch { connection.flight = undefined; }
  }
  saved(to: string, link: ControlLink, id: string): void {
    const connection = this.#online.get(to), flight = connection?.flight;
    if (!connection || connection.link !== link || !flight || id !== flight.id) return;
    connection.flight = undefined;
    this.#entries = this.#entries.filter(e => !flight.sent.has(e));
    this.#changed();
    if (document.hidden) this.save();
    if (flight.sent.size === BATCH) this.#send(to, connection);
  }
}
