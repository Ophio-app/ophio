// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it, vi } from "vitest";
import type { LinkEvent } from "../../host/link";
import type { Query, QueryData } from "../../protocol/types";
import { SimHost } from "./host";
import * as fx from "./scenario";
import { createSimPlatform } from "./platform";

const hosts: SimHost[] = [];
const host = (bootEpoch?: string) => { const h = new SimHost({ pace: 0, bootEpoch }); hosts.push(h); return h; };
afterEach(() => { hosts.splice(0).forEach((h) => h.dispose()); vi.useRealTimers(); });
async function resume(h: SimHost, seq: number, boot_epoch = h.bootEpoch) {
  const data = await h.query({ kind: "resume", boot_epoch, seq } as Query);
  if (data.kind !== "resume") throw new Error("No resume answer");
  return data satisfies QueryData;
}

it("sends only what changed since a position in this boot, and names the rest", async () => {
  const h = host(), all = h.tasks.length, seq = h.seq;
  const same = await resume(h, seq);
  expect(same.snapshot.tasks).toEqual([]);
  expect(same.same_tasks).toHaveLength(all);
  const [task] = h.tasks;
  h.emit({ type: "task_upserted", task: { ...task!, title: "Renamed" } });
  const answer = await resume(h, seq);
  expect(answer.snapshot.journal_head).toBe(h.seq);
  expect(answer.snapshot.tasks.map((t) => t.task_id)).toEqual([task!.task_id]);
  expect(answer.same_tasks).not.toContain(task!.task_id);
  expect(answer.same_tasks).toHaveLength(all - 1);
});

it("sends everything for another boot, a position it never had, or after access changed", async () => {
  const h = host("second-boot");
  h.accessChangedAt = h.seq;
  for (const answer of [await resume(h, h.seq, fx.ids.boot), await resume(h, h.seq + 1), await resume(h, h.seq - 1)]) {
    expect(answer.same_tasks).toEqual([]);
    expect(answer.snapshot.tasks).toHaveLength(h.tasks.length);
  }
});

it("answers what was sent with the sign-in, only for the boot it was meant for", async () => {
  vi.useFakeTimers();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  for (const [bootEpoch, opened] of [[fx.ids.boot, true], ["another-boot", false]] as const) {
    const link = platform.control(profile.profileId), events: LinkEvent[] = [];
    link.listen((e) => events.push(e));
    link.setOpening!({ bootEpoch, frames: [{ type: "query", query_id: "first", query: { kind: "harnesses" } }] });
    link.connect();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(events.find((e) => e.type === "authenticated")).toMatchObject({ opened });
    expect(events.filter((e) => e.type === "frame" && e.frame.type === "query_result")).toHaveLength(opened ? 1 : 0);
    link.disconnect();
  }
});
