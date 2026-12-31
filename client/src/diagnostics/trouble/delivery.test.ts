// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ControlLink } from "../../host/link";
import { Delivery, destination, EVERY_MS, type Batch, type Line } from "./delivery";

const key = "diagnostics.trouble.v1";
const a = destination("computer-a", "device-a"), b = destination("computer-b", "device-b");
const queue = () => JSON.parse(localStorage.getItem(key) ?? "[]") as { to: string; line: Line }[];
const send = (d: Delivery, to = a) => d.add(to, "1.2+3", "/work", { kind: "app", state: "visible" });
function sink() {
  const batches: Batch[] = [];
  const link = { send: (frame: Batch) => !!batches.push(frame) } as unknown as ControlLink;
  return { batches, link };
}
beforeEach(() => { localStorage.clear(); vi.useFakeTimers(); });
afterEach(() => { vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); });

it("does no storage work on a tap and restores only the correct pairing after a restart", () => {
  const { link, batches } = sink();
  const first = new Delivery();
  const write = vi.spyOn(Storage.prototype, "setItem");
  send(first); send(first, b);
  expect(write).not.toHaveBeenCalled();
  vi.advanceTimersByTime(1500);
  expect(write).toHaveBeenCalledOnce();
  const next = new Delivery();
  next.start(a, link); next.flush();
  expect(batches[0]?.lines).toEqual([expect.objectContaining({ seq: 1, session: first.session })]);
  send(next);
  next.saved(b, link, batches[0]!.id);
  next.saved(a, sink().link, batches[0]!.id);
  next.saved(a, link, "another-receipt");
  next.flush();
  expect(queue()).toHaveLength(3);
  expect(batches).toHaveLength(1);
  next.saved(a, link, batches[0]!.id);
  next.save();
  expect(queue().map(e => [e.to, e.line.session])).toEqual([[b, first.session], [a, next.session]]);
});

it("retries lost receipts with the same event identity, never trusting an old connection", () => {
  const { link, batches } = sink(), d = new Delivery();
  d.start(a, link); send(d); d.flush();
  vi.advanceTimersByTime(EVERY_MS); d.flush();
  expect(batches[1]?.lines).toEqual(batches[0]?.lines);
  expect(batches[1]?.id).not.toEqual(batches[0]?.id);
  d.saved(a, link, batches[0]!.id);
  d.stop(a, link); d.saved(a, link, batches[1]!.id); d.flush();
  expect(queue()).toHaveLength(1);
  const fresh = sink(); d.start(a, fresh.link); d.flush();
  expect(fresh.batches[0]?.lines).toEqual(batches[0]?.lines);
});

it("bounds queued records, counts losses and drains backlogs in bounded acknowledged batches", () => {
  const { link, batches } = sink(), d = new Delivery();
  for (let i = 0; i < 1700; i++) send(d);
  d.start(a, link); d.flush();
  expect(queue().length).toBeLessThanOrEqual(256);
  expect(batches).toHaveLength(1);
  let total = 0;
  for (const batch of batches) {
    expect(batch.lines.length).toBeLessThanOrEqual(64);
    expect(new TextEncoder().encode(JSON.stringify(batch)).length).toBeLessThanOrEqual(65536);
    for (const line of batch.lines) total += line.kind === "dropped" ? line.count : 1;
    d.saved(a, link, batch.id);
  }
  expect(total).toBe(1700);
  d.save();
  expect(queue()).toEqual([]);
});

it("attributes losses to the right computer even when the queue is shared", () => {
  const d = new Delivery();
  for (let i = 0; i < 256; i++) send(d, i % 2 ? b : a);
  d.add(b, "1.2+3", "/settings", { kind: "app", state: "visible" });
  d.save();
  const entries = queue();
  expect(entries.length).toBeLessThanOrEqual(256);
  for (const [to, count] of [[a, 128], [b, 129]] as const) {
    const lines = entries.filter(e => e.to === to).map(e => e.line);
    expect(lines.reduce((total, line) => total + (line.kind === "dropped" ? line.count : 1), 0)).toBe(count);
    if (to === a) expect(lines.some(line => line.route === "/settings")).toBe(false);
  }
});

it("skips corrupt entries rather than sending extra fields or poisoning the next batch", () => {
  const first = new Delivery(); send(first); first.save();
  const entry = queue()[0]!;
  localStorage.setItem(key, JSON.stringify([null, ...[{ content: "private" }, { kind: "future" }, { state: 1 }, { app: null }]
    .map(patch => ({ ...entry, line: { ...entry.line, ...patch } })), entry]));
  const { link, batches } = sink(), next = new Delivery(); next.start(a, link); next.flush();
  expect(batches[0]?.lines).toEqual([entry.line]);
});

it("does not throw when storage or the transport refuses writes", () => {
  const fail = () => { throw new Error("Unavailable"); };
  const d = new Delivery({ getItem: fail, setItem: fail });
  send(d); d.start(a, { send: fail } as unknown as ControlLink);
  expect(() => { d.flush(); vi.advanceTimersByTime(2000); }).not.toThrow();
  const { link, batches } = sink();
  d.start(a, link); d.flush();
  expect(batches[0]?.lines).toHaveLength(1);
});

it("retains early taps, notices and errors through a flood of background connection transitions", () => {
  const d = new Delivery();
  d.add(a, "1.2+3", "/work", { kind: "tap", control: "Open updates", role: "button" });
  d.add(a, "1.2+3", "/work", { kind: "shown", code: "permission_denied", tone: "error", text: "Cannot open this yet." });
  d.add(a, "1.2+3", "/work", { kind: "request", name: "readiness", ms: 50, ok: false, error: "offline" });
  for (let i = 0; i < 800; i++) {
    d.add(a, "1.2+3", "/work", { kind: "connection", state: i % 2 ? "offline" : "reconnecting", ms: i });
  }
  d.save();
  expect(queue().map(({ line }) => line)).toEqual(expect.arrayContaining([
    expect.objectContaining({ kind: "tap", control: "Open updates" }),
    expect.objectContaining({ kind: "shown", code: "permission_denied" }),
    expect.objectContaining({ kind: "request", error: "offline" }),
  ]));
  expect(queue().length).toBeLessThanOrEqual(256);
});


it("delays a background summary without delaying unrelated lines, then retries the sealed value unchanged", () => {
  const d = new Delivery(), { batches, link } = sink();
  d.start(a, link);
  d.background(a, "1.2+3", "offline", 0);
  d.background(a, "1.2+3", "relay", 500);
  send(d);
  d.flush();
  expect(batches[0]?.lines.map(l => l.kind)).toEqual(["app"]);
  d.saved(a, link, batches[0]!.id);
  d.finishBackground(); d.flush();
  const summary = batches[1]?.lines[0];
  expect(summary).toMatchObject({ kind: "shown", tone: "info", code: "connection_background", text: "direct=0 relay=1 reconnecting=0 offline=1 unpaired=0 max_ms=500" });
  d.background(a, "1.2+3", "offline", 100);
  vi.advanceTimersByTime(EVERY_MS); d.flush();
  expect(batches[2]?.lines).toEqual([summary]);
});

it("keeps saved summary counts after restart and strips old wording without provenance", () => {
  const d = new Delivery();
  d.background(a, "1.2+3", "offline", 0);
  d.background(a, "1.2+3", "reconnecting", 500);
  d.add(a, "1.2+3", "/work", { kind: "tap", control: "Send", role: "button" });
  d.save();
  const [summary, tap] = queue();
  const legacy = { to: tap!.to, line: tap!.line };
  localStorage.setItem(key, JSON.stringify([summary, legacy]));
  const next = new Delivery(), { batches, link } = sink(); next.start(a, link); next.flush();
  expect(batches[0]?.lines).toEqual([
    expect.objectContaining({ kind: "shown", code: "connection_background", text: "direct=0 relay=0 reconnecting=1 offline=1 unpaired=0 max_ms=500" }),
    expect.objectContaining({ kind: "tap", control: "" }),
  ]);
});

it("does not evict an action when all the old records have higher priority than a new retry", () => {
  const d = new Delivery();
  for (let i = 0; i < 248; i++) d.add(a, "1.2+3", "/work", { kind: "tap", control: "Next result", role: "button" });
  for (let i = 0; i < 400; i++) d.add(a, "1.2+3", "/work", { kind: "connection", state: "reconnecting", ms: i });
  d.save();
  const retained = queue().map(e => e.line);
  expect(retained.filter(l => l.kind === "tap")).toHaveLength(248);
  expect(retained.filter(l => l.kind === "connection")).toEqual([]);
  expect(retained.filter(l => l.kind === "dropped")).toEqual([expect.objectContaining({ count: 400, route: "/unknown" })]);
});
