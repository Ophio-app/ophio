// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { UiStore } from "../../app/ui";
import type { ControlLink, LinkEvent } from "../../host/link";
import { HostSession } from "../../host/session";
import { Recorder } from "./index";
import { Delivery, EVERY_MS, FEATURE, type Batch, type Line, type Signal } from "./delivery";
import { Responsiveness } from "./observations";

const auth = (features: string[], host = "first") => ({ type: "authenticated", auth: {
  host_id: host, device_id: "phone", capabilities: { features },
} }) as LinkEvent;
function setup() {
  const batches: Batch[] = [];
  const link = { send: (frame: Batch) => !!batches.push(frame) } as unknown as ControlLink;
  const session = new HostSession("test", link);
  const ui = new UiStore("test");
  const recorder = new Recorder(new Delivery());
  recorder.build("1.2", "3");
  recorder.show({ session, ui });
  const connect = (features = [FEATURE]) => recorder.link(session, link, auth(features));
  const lines = () => {
    recorder.delivery.save();
    return (JSON.parse(localStorage.getItem("diagnostics.trouble.v1") ?? "[]") as { line: Line }[]).map(e => e.line);
  };
  return { session, ui, recorder, batches, link, connect, lines };
}
let stop: (() => void) | undefined;
beforeEach(() => { localStorage.clear(); vi.useFakeTimers(); });
afterEach(() => {
  stop?.(); stop = undefined; document.body.replaceChildren();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

it("trusts only this connection's feature, not a past snapshot or the previous authentication", () => {
  const { session, recorder, connect, lines, batches, link } = setup();
  session.state.set(s => ({ ...s, capabilities: { ...s.capabilities!, features: [FEATURE] } }));
  connect([]); recorder.shown("toast", "info", "Done"); recorder.delivery.flush();
  expect(lines()).toEqual([]); expect(batches).toEqual([]);
  connect(); recorder.connection(session, "direct");
  recorder.connection(session, "offline");
  vi.advanceTimersByTime(1200);
  recorder.delivery.flush(); expect(batches).toEqual([]);
  connect([]); recorder.delivery.flush(); expect(batches).toEqual([]);
  connect(); recorder.delivery.flush();
  expect(batches).toHaveLength(1);
  const id = batches[0]!.id;
  recorder.link(session, link, { type: "frame", frame: { type: "trouble_saved", id } } as unknown as LinkEvent);
  expect(lines()).toEqual([]);
});

it("records timed requests without their bodies, routes without parameters and only static message text", () => {
  const { session, recorder, connect, ui, lines } = setup();
  vi.advanceTimersByTime(900); connect();
  vi.advanceTimersByTime(75);
  recorder.via("link"); recorder.route(ui, "/folder");
  recorder.shown("private-code", "error", "private-unquoted-token");
  recorder.shown("inline_notice", "info", "Copy is unavailable. Select the text to copy it.\nprivate-file");
  recorder.request(session, "readiness", "accepted", 1500);
  recorder.request(session, "readiness", "accepted", 1501);
  recorder.request(session, "rename_task", "refused", 52, "permission_denied");
  recorder.crash("js:TypeError@private", { file: "entry.js", line: 32, column: 2, function: "private" }, "private-unquoted-token");
  const records = lines();
  expect(records.every(l => l.app === "1.2+3")).toBe(true);
  expect(records).toEqual(expect.arrayContaining([
    expect.objectContaining({ kind: "screen", route: "/folder", via: "link", stayed_ms: 75 }),
    expect.objectContaining({ kind: "shown", text: "", code: "notice" }),
    expect.objectContaining({ kind: "shown", code: "inline_notice", text: "" }),
    expect.objectContaining({ kind: "request", name: "readiness", ok: true, ms: 1501 }),
    expect.objectContaining({ kind: "request", name: "rename_task", ok: false, error: "permission_denied" }),
    expect.objectContaining({ kind: "crash", message: "js:TypeError", where: "entry.js:32:2" }),
  ]));
  expect(records.filter(l => l.kind === "request")).toHaveLength(2);
  expect(JSON.stringify(records)).not.toContain("private");
});

it("cancels false alarms on requests, measures disconnection, and flushes periodically and on hide", () => {
  const { recorder, connect, session, batches, link } = setup();
  stop = recorder.install(); connect(); recorder.connection(session, "offline");
  vi.advanceTimersByTime(750); connect(); recorder.connection(session, "relay");
  const button = document.createElement("button"); document.body.append(button); button.click();
  recorder.request(session, "readiness", "pending");
  vi.advanceTimersByTime(EVERY_MS - 751); expect(batches).toHaveLength(0);
  vi.advanceTimersByTime(1);
  expect(batches[0]!.lines).toContainEqual(expect.objectContaining({ kind: "connection", state: "relay", ms: 750 }));
  expect(batches[0]!.lines.some(l => l.kind === "tap_nothing")).toBe(false);
  recorder.link(session, link, { type: "frame", frame: { type: "trouble_saved", id: batches[0]!.id } } as unknown as LinkEvent);
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  document.dispatchEvent(new Event("visibilitychange"));
  expect(batches[1]?.lines).toEqual([expect.objectContaining({ kind: "app", state: "hidden" })]);
  vi.advanceTimersByTime(4500); hidden.mockReturnValue(false); document.dispatchEvent(new Event("visibilitychange"));
  vi.advanceTimersByTime(500);
  expect(localStorage.getItem("diagnostics.trouble.v1")).not.toContain("frozen");
});

it("only counts unsent composer lengths when cleared or left", () => {
  const { recorder, connect, ui, session, lines } = setup();
  stop = recorder.install(); connect();
  const field = document.createElement("textarea"); document.body.append(field);
  const change = (value: string) => { field.value = value; field.dispatchEvent(new Event("input", { bubbles: true })); };
  change("private other field"); change("");
  field.className = "composer__field";
  change("secret"); change(""); change("unsent draft"); recorder.route(ui, "/work");
  change("sent draft"); recorder.request(session, "send_message", "pending"); recorder.route(ui, "/talk");
  expect(lines().filter(l => l.kind === "draft_dropped").map(l => l.length)).toEqual([6, 12]);
  expect(JSON.stringify(lines())).not.toMatch(/private|secret|unsent/);
});

it("observes long visible waits and real timer gaps, never background time or hidden spinners", () => {
  const records: Signal[] = [];
  const watch = new Responsiveness(event => records.push(event));
  document.body.innerHTML = '<button aria-busy="true"></button><div hidden><progress></progress></div>';
  for (const now of [400, 800, 1200, 1600]) watch.tick(now);
  document.body.firstElementChild!.remove(); watch.tick(2000);
  watch.tick(2580); watch.leave(2580); watch.tick(20_000);
  expect(records).toEqual([{ kind: "wait", what: "busy", ms: 1600 }, { kind: "frozen", ms: 580 }]);
});

it("keeps a crash during startup only for the first selected personal pairing", () => {
  const { recorder, connect, lines } = setup();
  recorder.crash("js:Error@unknown", undefined, "private startup value");
  connect();
  expect(lines()).toContainEqual(expect.objectContaining({ kind: "crash", route: "/startup", message: "js:Error" }));
  localStorage.clear();
  const mixed = setup();
  mixed.recorder.crash("js:Error@unknown", undefined, "private startup value");
  mixed.connect([]); mixed.connect();
  expect(mixed.lines().some(l => l.kind === "crash")).toBe(false);
});

it("does not identify supplied text or crash messages just because their first line equals app copy", () => {
  const { recorder, connect, lines } = setup();
  connect();
  const fromHost = "Copy is unavailable. Select the text to copy it.";
  recorder.shown("toast", "info", `${fromHost}\nprivate-file`);
  recorder.crash("js:TypeError", undefined, fromHost);
  expect(lines()).toEqual(expect.arrayContaining([
    expect.objectContaining({ kind: "shown", text: "" }),
    expect.objectContaining({ kind: "crash", message: "js:TypeError" }),
  ]));
});

it("keeps a meaningful foreground outage without writing every retry during it", () => {
  const { recorder, connect, session, lines } = setup();
  connect(); recorder.connection(session, "direct");
  for (let i = 0; i < 200; i++) {
    recorder.connection(session, "reconnecting");
    recorder.connection(session, "offline");
    vi.advanceTimersByTime(100);
  }
  connect(); recorder.connection(session, "relay");
  expect(lines().filter(l => l.kind === "connection")).toEqual([
    expect.objectContaining({ state: "direct", ms: 0 }),
    expect.objectContaining({ state: "reconnecting", ms: 0 }),
    expect.objectContaining({ state: "offline", ms: 0 }),
    expect.objectContaining({ state: "relay", ms: 20_000 }),
  ]);
});

it("counts background transitions in a single bounded record without calling a parked link broken", () => {
  const { recorder, connect, session, lines } = setup();
  connect(); recorder.connection(session, "direct");
  vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  recorder.connection(session, "offline", { intentional: true });
  recorder.connection(session, "offline", { intentional: true });
  vi.advanceTimersByTime(20_000);
  recorder.connection(session, "reconnecting");
  connect(); recorder.connection(session, "direct");
  for (let i = 0; i < 100; i++) {
    recorder.connection(session, "reconnecting");
    recorder.connection(session, "offline");
    vi.advanceTimersByTime(100);
  }
  connect(); recorder.connection(session, "relay");
  expect(lines().filter(l => l.kind === "connection").map(l => l.state)).toEqual(["direct"]);
  expect(lines().filter(l => l.kind === "shown")).toEqual([
    expect.objectContaining({ code: "connection_parked", tone: "info", text: "Background connection paused" }),
    expect.objectContaining({ code: "connection_background", tone: "info", route: "/unknown",
      text: "direct=0 relay=1 reconnecting=100 offline=100 unpaired=0 max_ms=10000" }),
  ]);
});

it("records an actual failure if an intentional wake cannot reconnect", () => {
  const { recorder, connect, session, lines } = setup();
  connect(); recorder.connection(session, "direct");
  recorder.connection(session, "offline", { intentional: true });
  vi.advanceTimersByTime(300_000);
  recorder.connection(session, "reconnecting");
  recorder.connection(session, "offline");
  vi.advanceTimersByTime(900);
  connect(); recorder.connection(session, "direct");
  expect(lines().filter(l => l.kind === "connection").map(l => [l.state, l.ms])).toEqual([
    ["direct", 0], ["offline", 0], ["direct", 900],
  ]);
});
