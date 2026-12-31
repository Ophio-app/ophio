// SPDX-License-Identifier: Apache-2.0
import packageInfo from "../../../package.json";
import type { UiStore } from "../../app/ui";
import type { ControlLink, LinkEvent } from "../../host/link";
import type { HostSession } from "../../host/session";
import type { CommandOutcome, NoticeTone, StackFrame } from "../../protocol/types";
import { routePattern, screenOn } from "../routes";
import { crashClass, safeCode, takeNoticeCopy } from "./copy";
import type { ConnectionState } from "./background";
import { Delivery, destination, EVERY_MS, FEATURE, type Signal } from "./delivery";
import { Draft, Responsiveness } from "./observations";
import { watchTaps } from "./taps";

type View = { session: HostSession; ui: UiStore };
type Connection = {
  to: string; link: ControlLink; state?: ConnectionState; lost?: number; parked?: true;
  reported?: Set<ConnectionState>;
};
const elapsed = (since: number) => Math.max(0, Math.round(Date.now() - since));
const monotonic = () => Math.round(performance.now());

/** No request or crash payloads enter this module. Names are protocol tags,
 * routes are patterns and the only strings preserved are app-authored copy. */
export class Recorder {
  #started = Date.now();
  #app = `${packageInfo.version}+web`;
  #startup?: { at: number; event: Extract<Signal, { kind: "crash" }> }[] = [];
  #installed = false;
  #peers = new WeakMap<HostSession, Connection>();
  #view?: View;
  #opened = new Set<string>();
  #at = this.#started;
  #route = "/startup";
  #via?: { method: "back" | "link"; at: number };
  #draft = new Draft(event => this.#note(event));
  #watch = new Responsiveness(event => this.#note(event));
  #taps?: ReturnType<typeof watchTaps>;
  constructor(readonly delivery = new Delivery()) {}

  install(): () => void {
    const run = (f: () => void) => { try { f(); } catch { /* Observation is optional. */ } };
    this.#installed = true;
    this.#trackTaps();
    const input = (e: Event) => run(() => { if (this.#active()) this.#draft.changed(e.target); });
    const flush = () => run(() => this.delivery.flush());
    const visibility = () => run(() => {
      this.#taps?.effect();
      if (document.hidden) this.#watch.leave(monotonic());
      else { this.delivery.finishBackground(); this.#watch.reset(); }
      this.#note({ kind: "app", state: document.hidden ? "hidden" : "visible" });
      if (document.hidden) flush();
    });
    const tick = setInterval(() => run(() => {
      if (this.#active() && !document.hidden) this.#watch.tick(monotonic());
    }), 200);
    const timer = setInterval(flush, EVERY_MS);
    document.addEventListener("input", input, { capture: true, passive: true });
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", flush);
    return () => {
      clearInterval(timer); clearInterval(tick);
      document.removeEventListener("input", input, true);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("pagehide", flush);
      this.#installed = false;
      this.#trackTaps();
      this.delivery.save();
    };
  }
  #trackTaps(): void {
    this.#taps?.stop();
    this.#taps = this.#installed && this.#active() ? watchTaps(() => this.#route, event => {
      try { this.#note(event); } catch { /* A broken outbox cannot interrupt a tap. */ }
    }) : undefined;
  }
  build(version: string, build: string): void {
    const value = `${version}+${build}`;
    if (/^[\w.+-]{1,100}$/.test(value)) this.#app = value;
  }
  #active(): Connection | undefined { return this.#view && this.#peers.get(this.#view.session); }
  #note(event: Signal): void {
    const peer = this.#active();
    if (peer) this.delivery.add(peer.to, this.#app, this.#route, event);
  }
  show(view?: View): void {
    if (this.#view?.ui === view?.ui && this.#view?.session === view?.session) return;
    this.#watch.leave(monotonic());
    this.#draft.reset();
    if (this.#view && this.#view.session !== view?.session) this.#startup = undefined;
    this.#view = view;
    this.#trackTaps();
    this.#route = view ? routePattern(screenOn(view.ui.get())) : "/unknown";
    this.#at = Date.now();
    this.#open();
  }
  #open(): void {
    const peer = this.#active();
    if (!peer || this.#opened.has(peer.to)) return;
    this.#opened.add(peer.to);
    this.#at = Date.now();
    this.delivery.add(peer.to, this.#app, "/startup", { kind: "app", state: "opened" }, this.#started);
    for (const { event, at } of this.#startup ?? []) this.delivery.add(peer.to, this.#app, "/startup", event, at);
    this.#startup = undefined;
    this.#note({ kind: "screen", from: "/startup", stayed_ms: elapsed(this.#started), via: "other" });
  }
  via(method: "back" | "link"): void { this.#via = { method, at: Date.now() }; }
  route(ui: UiStore, route: string): void {
    if (this.#view?.ui !== ui || this.#route === route) return;
    const via = this.#via && elapsed(this.#via.at) < 1000 ? this.#via.method : this.#taps?.recent() ? "tap" : "other";
    this.#via = undefined;
    this.#taps?.effect();
    this.#watch.leave(monotonic());
    this.#draft.leave();
    const from = this.#route;
    this.#route = route;
    this.#note({ kind: "screen", from, stayed_ms: elapsed(this.#at), via });
    this.#at = Date.now();
  }
  shown(key: string, tone: NoticeTone, _text: string): void {
    this.#taps?.effect();
    const copy = takeNoticeCopy();
    this.#note({ kind: "shown", code: copy?.code ?? safeCode(key, "notice"), tone, text: copy?.text ?? "" });
  }
  crash(code: string, frame: StackFrame | undefined, _message: string | undefined): void {
    // Exception messages and custom exception names may hold arbitrary data.
    const where = frame && /^[\w-]+\.[\w]+$/.test(frame.file) ? `${frame.file}:${frame.line}:${frame.column ?? 0}` : "unknown";
    const event = { kind: "crash", message: crashClass(code), where: where.slice(0, 200) } as const;
    // Only hold startup errors in memory while the first pairing signs in.
    // Discard them on a computer change or a handshake without support.
    if (this.#startup && this.#startup.length < 8) this.#startup.push({ event, at: Date.now() });
    else this.#note(event);
    this.delivery.save();
  }

  /** The handshake, not a snapshot from an earlier version, authorizes this
   * exact connection. An ordinary computer never sees an extension frame. */
  link(session: HostSession, control: ControlLink, event: LinkEvent): void {
    const peer = this.#peers.get(session);
    if (event.type === "authenticated") {
      if (peer) this.delivery.stop(peer.to, peer.link);
      this.#peers.delete(session);
      if (!event.auth.capabilities.features.includes(FEATURE)) {
        this.#startup = undefined;
        if (this.#view?.session === session) this.#trackTaps();
        return;
      }
      const to = destination(event.auth.host_id, event.auth.device_id);
      this.#peers.set(session, { ...(peer?.to === to ? peer : undefined), to, link: control });
      this.delivery.start(to, control);
      if (this.#view?.session === session) this.#trackTaps();
      this.#open();
    } else if (peer && event.type === "frame") {
      const frame: { type: string; id?: unknown } = event.frame;
      if (frame.type === "trouble_saved" && typeof frame.id === "string") this.delivery.saved(peer.to, control, frame.id);
    } else if (peer && event.type === "state" && event.state.state !== "online") {
      this.delivery.stop(peer.to, control);
    }
  }
  connection(session: HostSession, state: ConnectionState, options?: { intentional?: boolean }): void {
    const peer = this.#peers.get(session);
    if (!peer) return;
    const route = this.#view?.session === session ? this.#route : "/unknown";
    const up = state === "direct" || state === "relay";
    if (options?.intentional && !up) {
      this.delivery.stop(peer.to, peer.link);
      peer.state = state;
      if (!peer.parked) {
        peer.parked = true;
        peer.lost = undefined;
        peer.reported = undefined;
        this.delivery.add(peer.to, this.#app, route, { kind: "shown", code: "connection_parked", tone: "info", text: "Background connection paused" });
      }
      return;
    }
    if (peer.parked) {
      // Waking a deliberately paused link is not a failure. Record it only
      // if a real refusal/offline transition follows the wake attempt.
      peer.state = state;
      if (state === "reconnecting") return;
      peer.parked = undefined;
      if (up) return;
      peer.state = undefined;
    }
    if (peer.state === state) return;
    peer.state = state;
    if (!up) {
      this.delivery.stop(peer.to, peer.link);
      peer.lost ??= Date.now();
    }
    const ms = peer.lost === undefined ? 0 : elapsed(peer.lost);
    if (up) { peer.lost = undefined; peer.reported = undefined; }
    if (document.hidden) {
      this.delivery.background(peer.to, this.#app, state, ms);
    } else {
      // A noisy retry loop is one incident. Keep the visible stages and the
      // real recovery time, not hundreds of repeated state pairs.
      if (!up) {
        peer.reported ??= new Set();
        if (peer.reported.has(state)) return;
        peer.reported.add(state);
      }
      this.delivery.add(peer.to, this.#app, route, { kind: "connection", state, ms });
    }
  }
  request(session: HostSession, name: string, outcome: CommandOutcome, ms = 0, error?: string): void {
    if (this.#view?.session !== session) return;
    if (outcome === "pending") {
      this.#taps?.effect();
      if (name === "send_message" || name === "create_task") this.#draft.reset();
      return;
    }
    const ok = outcome === "accepted";
    if (ok && ms <= 1500) return;
    this.#note({ kind: "request", name, ms: Math.max(0, Math.round(ms)), ok, error: ok ? "" : safeCode(error ?? "", outcome) });
  }
}

let current: Recorder | undefined;
export function startRecorder(): void {
  try { current = new Recorder(); current.install(); } catch { current = undefined; }
}
export function observe(record: (recorder: Recorder) => void): void {
  try { if (current) record(current); } catch { /* Never affect the observed operation. */ }
}
