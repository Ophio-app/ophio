// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Command } from "../../protocol/types";
import { SimHost } from "./host";

const prompt = "Verify the release checklist.";
const checkNote = "Goal check: Ophio asked the agent whether the goal is done.";
const stopNote = "You stopped the goal.";
let host: SimHost;
let commandId = 0;
beforeEach(() => { vi.useFakeTimers(); host = new SimHost(); });
afterEach(() => { host.dispose(); vi.useRealTimers(); });

const send = (body: Command) => host.command({
  command_id: `chat-goal-${++commandId}`, issued_at: Date.now(), expires_at: null, expected_revision: null, body,
});
const task = (id: string) => host.tasks.find((t) => t.task_id === id)!;
const timeline = (id: string) => host.journal.flatMap(({ event }) =>
  event.type === "timeline_appended" && event.task_id === id ? [event.item.item] : [],
);
const repliesAndNotes = (id: string) => timeline(id).filter((item) => item.kind === "agent_message" || item.kind === "note");
const waitForCheck = (id: string) => vi.waitFor(() => expect(task(id).goal?.state).toBe("checking"), { timeout: 5_000 });

async function start(goal?: true) {
  const receipt = await send({
    command: "create_task", kind: "coding", project_id: host.projects.find((p) => !p.one_off)!.project_id,
    conversation: true, mode: "ask", prompt, title: null, bundle: null, harness: "claude_code",
    model: null, effort: null, mission: null, target_id: null, placement: { mode: "start_now" },
    ...(goal ? { goal } : {}),
  });
  expect(receipt.status).toBe("accepted");
  if (receipt.result?.kind !== "task_created") throw new Error("Expected a chat to be created");
  return receipt.result.task_id;
}

it("advertises goals and completes a chat after checking its first reply", async () => {
  expect(host.host.capabilities.features).toContain("chat_goal_v1");
  const now = Date.now();
  const id = await start(true);
  expect(task(id).goal).toEqual({ text: prompt, state: "working", checks: 0, started_at: now });

  await waitForCheck(id);
  expect(task(id).goal).toMatchObject({ state: "checking", checks: 1 });
  expect(task(id).goal!.judged).toMatchObject({ round: 1, judges: [{ satisfied: false }, { satisfied: true }] });
  expect(repliesAndNotes(id)).toEqual([
    expect.objectContaining({ kind: "agent_message", partial: false }),
    { kind: "note", text: checkNote },
  ]);

  await vi.advanceTimersByTimeAsync(500);
  expect(task(id).goal!.judged).toMatchObject({ round: 1 });
  expect(task(id).goal!.judged!.judges).toHaveLength(3); // The last judge joined the same round.
  await vi.advanceTimersByTimeAsync(4_500);
  expect(task(id).state).toBe("completed");
  expect(task(id).goal!.judged).toMatchObject({ round: 2 });
  expect(task(id).goal).toMatchObject({ state: "done", checks: 1, note: expect.stringMatching(/\S/) });
  expect(repliesAndNotes(id).map(({ kind }) => kind)).toEqual(["agent_message", "note", "agent_message"]);
  expect(timeline(id).filter(({ kind }) => kind === "user_message")).toHaveLength(1);
});

it.each(["working", "checking"] as const)("stops a %s goal without another reply or check", async (state) => {
  const id = await start(true);
  if (state === "checking") await waitForCheck(id);
  else await vi.advanceTimersByTimeAsync(800); // The first reply has started streaming.
  expect(task(id).goal?.state).toBe(state);
  const before = repliesAndNotes(id);

  expect((await send({ command: "stop_task", task_id: id })).status).toBe("accepted");
  expect(task(id).goal).toMatchObject({ state: "stopped", note: stopNote });
  await vi.advanceTimersByTimeAsync(5_000);
  expect(task(id).state).toBe("interrupted");
  expect(task(id).goal).toMatchObject({ state: "stopped", note: stopNote, checks: state === "checking" ? 1 : 0 });
  expect(repliesAndNotes(id)).toEqual([...before, { kind: "note", text: stopNote }]);
});

it("stops an unable goal even after its run has ended", async () => {
  const id = await start(true);
  await vi.advanceTimersByTimeAsync(5_000);
  const chat = task(id);
  host.tasks = host.tasks.map((t) => t === chat ? { ...t, goal: { ...chat.goal!, state: "unable" } } : t);

  expect((await send({ command: "stop_task", task_id: id })).status).toBe("accepted");
  expect(task(id).goal).toMatchObject({ state: "stopped", note: stopNote });
  expect(repliesAndNotes(id).at(-1)).toEqual({ kind: "note", text: stopNote });
});

it("leaves ordinary chat with a single reply and no goal", async () => {
  const id = await start();
  await vi.advanceTimersByTimeAsync(5_000);
  expect(task(id).state).toBe("completed");
  expect(task(id).goal).toBeUndefined();
  expect(repliesAndNotes(id)).toEqual([expect.objectContaining({ kind: "agent_message" })]);
});
