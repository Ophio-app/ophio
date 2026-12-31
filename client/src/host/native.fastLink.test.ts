// SPDX-License-Identifier: Apache-2.0
import { beforeEach, expect, it, vi } from "vitest";
import type { LinkEvent, Opening } from "./link";
import { createNativePlatform } from "./native";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage = (_value: unknown) => {};
  },
  invoke: native.invoke,
}));
const tick = async () => {
  for (let i = 0; i < 12; i++) await Promise.resolve();
};
type Events = { onmessage: (value: unknown) => void };
let opens: Events[] = [];
let refuse = false;
const calls = (command: string) =>
  native.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args as unknown);
beforeEach(() => {
  opens = [];
  refuse = false;
  native.invoke.mockReset();
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command !== "link_open") return undefined;
    if (refuse) throw new Error("Closed");
    return opens.push(args?.events as Events);
  });
});
const opening: Opening = {
  bootEpoch: "boot",
  frames: [{ type: "subscribe", after_seq: 4 } as Opening["frames"][number]],
};
function control(profile: string) {
  const link = createNativePlatform().control(profile);
  const events: LinkEvent[] = [];
  link.listen((e) => events.push(e));
  return { link, events, opened: () => events.map((e) => (e.type === "authenticated" ? e.opened : null)).at(-1) };
}
const authenticated = (opened?: number) => ({
  type: "authenticated",
  challenge: {},
  auth: {},
  ...(opened === undefined ? {} : { opened }),
});

it("says a connection opened with the page's reads only when it sent the last ones set", async () => {
  const { link, opened } = control("opening");
  link.setOpening!(opening);
  link.connect();
  await tick();
  expect(calls("link_opening")).toEqual([{ linkId: 1, number: 1, opening }]);
  opens[0]!.onmessage(authenticated(1));
  expect(opened()).toBe(true);
  // Without one, as from another boot of the computer.
  opens[0]!.onmessage(authenticated());
  expect(opened()).toBe(false);
  // The connection had left with the first when the page replaced it.
  link.setOpening!(opening);
  opens[0]!.onmessage(authenticated(1));
  expect(opened()).toBe(false);
  opens[0]!.onmessage(authenticated(2));
  expect(opened()).toBe(true);
  link.setOpening!(null);
  await tick();
  expect(calls("link_opening").at(-1)).toEqual({ linkId: 1, number: 3, opening: null });
  link.disconnect();
});

it("asks the native link to check itself, or opens one where there is none", async () => {
  refuse = true;
  const { link, events } = control("check");
  link.connect();
  await tick();
  expect(events.at(-1)).toMatchObject({ type: "state", state: { state: "offline" } });
  refuse = false;
  link.check!();
  await tick();
  expect(calls("link_check")).toEqual([]);
  expect(calls("link_connect")).toEqual([{ linkId: 1, ask: "event" }]);
  link.check!();
  await tick();
  expect(calls("link_check")).toEqual([{ linkId: 1 }]);
  // A check that fails changes nothing the page is shown.
  const told = events.length;
  native.invoke.mockRejectedValueOnce(new Error("Closed"));
  link.check!();
  await tick();
  expect(events).toHaveLength(told);
  link.disconnect();
  link.check!();
  await tick();
  expect(calls("link_check")).toHaveLength(2);
});


it.skipIf(!__PERSONAL_BUILD__)("leaves the connection alone if a best-effort batch is refused", async () => {
  const { link, events } = control("silent-refusal");
  link.connect();
  await tick();
  opens[0]!.onmessage(authenticated());
  const count = events.length;
  native.invoke.mockResolvedValueOnce(false);
  expect(link.send({ type: "trouble_batch", lines: [] } as unknown as Parameters<typeof link.send>[0])).toBe(true);
  await tick();
  expect(calls("link_send")).toHaveLength(1);
  expect(events).toHaveLength(count);
  link.disconnect();
});
