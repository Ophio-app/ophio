// SPDX-License-Identifier: Apache-2.0
import { beforeEach, expect, it, vi } from "vitest";
import type { HostSession } from "../../host/session";
import { Store } from "../../state/store";
import { KEPT_ENDS, TerminalHistory } from "./terminalHistory";

beforeEach(() => localStorage.clear());

it("forgets the oldest ended terminals the computer no longer lists, and never one it does", () => {
  vi.useFakeTimers();
  try {
    const exited = (n: number) => ({ terminal_id: `t${n}`, created_at: n, state: { state: "exited", code: 0 } });
    const state = new Store({ terminals: [exited(0)], commandStages: {} });
    const session = { profileId: "p", state, commands: new Store({}) } as unknown as HostSession;
    const history = new TerminalHistory(session);
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    // Each new terminal ends while the one before it is gone from the list.
    for (let n = 1; n <= KEPT_ENDS + 1; n++) {
      vi.setSystemTime(1000 + n);
      state.set((s) => ({ ...s, terminals: [exited(0), exited(n)] }));
    }
    expect(Object.keys(history.get())).toHaveLength(KEPT_ENDS);
    // Still listed, so kept even though it ended first.
    expect(history.get().t0).toBeDefined();
    expect(history.get().t2).toBeUndefined();
    expect(history.get().t3).toBeDefined();
    expect(history.get()[`t${KEPT_ENDS + 1}`]?.observedAt).toBe(1001 + KEPT_ENDS);
    expect(Object.keys(JSON.parse(localStorage.getItem("terminal.ends.p")!))).toHaveLength(KEPT_ENDS);
    // A later change records nothing new and rewrites nothing.
    setItem.mockClear();
    state.set((s) => ({ ...s }));
    expect(setItem).not.toHaveBeenCalled();
  } finally {
    vi.restoreAllMocks();
    vi.useRealTimers();
  }
});
