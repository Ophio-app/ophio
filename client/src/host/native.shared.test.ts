// SPDX-License-Identifier: Apache-2.0
import { beforeEach, expect, it, vi } from "vitest";
import { createNativePlatform } from "./native";
import type { SharedItem } from "./link";
const native = vi.hoisted(() => ({ invoke: vi.fn(), events: undefined as undefined | { onmessage(value: unknown): void } }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class { onmessage = (_value: unknown) => {}; }, invoke: native.invoke,
}));
const tick = async () => { for (let i = 0; i < 20; i++) await Promise.resolve(); };
const text = (id: string) => ({ id, name: `${id}.txt`, mime: "text/plain", size: 0, text: id });
beforeEach(() => {
  native.events = undefined;
  native.invoke.mockReset();
  native.invoke.mockImplementation(async (command: string, args?: { events: typeof native.events }) => {
    if (command === "device_events") native.events = args?.events;
    return undefined;
  });
});
const acked = () => native.invoke.mock.calls.filter(([command]) => command === "shared_ack").map(([, args]) => (args as { id: string }).id);

it("a shared item the app could not keep stays unacknowledged without holding up later shares", async () => {
  const platform = createNativePlatform();
  let full = true;
  const kept: string[] = [];
  platform.onShared?.(async ([item]: SharedItem[]) => {
    if (!item) return;
    if (item.id === "big" && full) throw new Error("Phone storage is full.");
    kept.push(item.id ?? "");
  });
  native.events?.onmessage({ type: "shared", items: [text("big")] });
  await tick();
  expect(acked()).toEqual([]);

  native.events?.onmessage({ type: "shared", items: [text("small")] });
  await tick();
  expect(kept).toEqual(["small"]);
  expect(acked()).toEqual(["small"]);

  // Room again: the held item is tried at the next share and kept.
  full = false;
  native.events?.onmessage({ type: "shared", items: [text("later")] });
  await tick();
  expect(kept).toEqual(["small", "big", "later"]);
  expect(acked()).toEqual(["small", "big", "later"]);
});
