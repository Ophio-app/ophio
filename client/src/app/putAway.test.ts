// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it, vi } from "vitest";
import type { HostSession } from "../host/session";
import type { AttentionItem, CommandReceipt } from "../protocol/types";
import { emptyHostState } from "../state/projection";
import { markSeen, putAway } from "./putAway";
import { HostStateStore } from "./screenNames";

const item = (id: string): AttentionItem => ({ attention_id: id, kind: "completed", title: "Done", body: null, task_id: null, run_id: null, approval_id: null, created_at: 1, resolved_at: null }) as AttentionItem;
const receipt = { outcome: { type: "accepted" } } as unknown as CommandReceipt;

function made() {
  const state = new HostStateStore({ ...emptyHostState, attention: { a: item("a"), b: item("b") } }, () => "p");
  let answer!: (r: CommandReceipt) => void, refuse!: (e: Error) => void;
  const command = vi.fn(() => new Promise<CommandReceipt>((ok, no) => { answer = ok; refuse = no; }));
  const open = () => Object.values(state.get().attention).filter((a) => a.resolved_at === null).map((a) => a.attention_id);
  return { state, command, open, session: { state, command } as unknown as HostSession, answer: () => answer(receipt), refuse: () => refuse(new Error("no")) };
}

describe("an item put away", () => {
  it("leaves the list at once, and stays away until the computer's own word is in", async () => {
    const t = made();
    const sent = markSeen(t.session, "a", "Mark reply read");
    expect(t.open()).toEqual(["b"]);
    expect(t.state.base().attention.a!.resolved_at).toBeNull();
    t.answer();
    await sent;
    expect(t.open()).toEqual(["b"]);
    t.state.set((s) => ({ ...s, attention: { ...s.attention, a: { ...item("a"), resolved_at: 9 } } }));
    expect(t.state.get().attention.a!.resolved_at).toBe(9);
  });

  it("comes back when the computer refuses it", async () => {
    const t = made();
    const sent = markSeen(t.session, "a", "Mark reply read");
    t.refuse();
    await expect(sent).rejects.toThrow("no");
    expect(t.open()).toEqual(["a", "b"]);
  });

  it("comes back when it was refused in a toast instead", async () => {
    const t = made();
    expect(await putAway(t.session, "a", async () => null)).toBeNull();
    expect(t.open()).toEqual(["a", "b"]);
  });
});
