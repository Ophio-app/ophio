// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Store } from "../../state/store";
import { answeringStore, answerSent, reopenIfTakenBack, resetAnswering } from "./answering";

type Queue = { waits: boolean | null };
const sent = () => answeringStore().get().run?.sent;

beforeEach(() => { localStorage.clear(); resetAnswering(); vi.useFakeTimers(); });
afterEach(() => { vi.useRealTimers(); });

it("opens a question again when its answer is taken out of Next up", () => {
  const queue = new Store<Queue>({ waits: false });
  answerSent("run", "Yes");
  reopenIfTakenBack("run", queue, (q) => q.waits);
  // The computer has yet to say that it waits.
  vi.advanceTimersByTime(1000);
  queue.set(() => ({ waits: true }));
  vi.advanceTimersByTime(60_000);
  expect(sent()).toBe("Yes");
  queue.set(() => ({ waits: false }));
  vi.advanceTimersByTime(2000);
  expect(sent()).toBe("Yes");
  vi.advanceTimersByTime(2000);
  expect(sent()).toBeUndefined();
});

it("leaves it answered once the agent's next turn has it", () => {
  const queue = new Store<Queue>({ waits: true });
  answerSent("run", "Yes");
  reopenIfTakenBack("run", queue, (q) => q.waits);
  // It leaves Next up a moment before the turn it starts is known.
  queue.set(() => ({ waits: false }));
  vi.advanceTimersByTime(1000);
  queue.set(() => ({ waits: null }));
  vi.advanceTimersByTime(60_000);
  queue.set(() => ({ waits: false }));
  vi.advanceTimersByTime(60_000);
  expect(sent()).toBe("Yes");
});
