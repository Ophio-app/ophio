// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it } from "vitest";
import type { Command, Run, Task } from "../../protocol/types";
import { SimHost } from "./host";
import { ids } from "./scenario";

const hosts: SimHost[] = [];
afterEach(() => { for (const host of hosts.splice(0)) host.dispose(); });
function fixture() {
  const host = new SimHost({ pace: 0 });
  hosts.push(host);
  return host;
}
let seq = 0;
const send = (host: SimHost, body: Command, projectId?: string) => host.command({
  command_id: `queue-graph-${++seq}`, issued_at: Date.now(), expires_at: null,
  expected_revision: projectId ? host.talk.queue(projectId).revision : null, body,
});
function add(host: SimHost, projectId: string, dependsOn: string[] = []) {
  const task: Task = { ...host.tasks[0]!, task_id: `queue-task-${++seq}`, project_id: projectId, state: "accepted", current_run: null };
  host.tasks.push(task);
  const itemId = host.talk.enqueue(task, "Test task", null, { mode: "queue", position: null, authorization: "auto_start" }, dependsOn);
  return { itemId, taskId: task.task_id };
}
function markStarted(host: SimHost, projectId: string, itemId: string, patch: Partial<Run> = {}) {
  const queue = host.talk.queue(projectId);
  const item = queue.items.find(i => i.item_id === itemId)!;
  const run: Run = { ...host.runs[0]!, run_id: `queue-run-${++seq}`, task_id: item.task_id,
    state: "completed", ended_at: Date.now(), holds_writer: false, children: [], outcome: null, ...patch };
  host.runs.push(run);
  item.state = { state: "started", run_id: run.run_id };
  host.talk.put(queue);
}

it.each([
  ["remove_project", ids.pTide],
  ["delete_one_off", ids.pZine],
] as const)("%s detaches deleted links and withdraws only affected go-aheads", async (command, removed) => {
  const host = fixture();
  const unfinished = add(host, removed);
  const completed = add(host, removed);
  const uncertain = add(host, removed);
  markStarted(host, removed, completed.itemId);
  markStarted(host, removed, uncertain.itemId, { outcome: {
    summary: null, changed_files: [], checks: [], still_active: [], unknowns: ["Unconfirmed changes"], usage: null,
  } });
  const approved = add(host, ids.pNotes, [completed.itemId]);
  const direct = add(host, ids.pNotes, [unfinished.itemId, approved.itemId]);
  const transitive = add(host, ids.pGarden, [direct.itemId]);
  const needsReview = add(host, ids.pGarden, [uncertain.itemId]);
  host.github.runs.set(ids.pNotes, { view: { fixes: [
    { number: 1, task_id: approved.taskId }, { number: 2, task_id: direct.taskId },
  ], started_at: Date.now(), paused: false, stopped: false }, pausedTasks: [] });
  const paused = host.talk.queue(ids.pNotes);
  paused.paused = true;
  host.talk.put(paused);
  const approvedBefore = paused.items.find(i => i.item_id === approved.itemId)!;

  expect((await send(host, { command, project_id: removed })).status).toBe("accepted");
  const notes = host.talk.queue(ids.pNotes).items;
  const garden = host.talk.queue(ids.pGarden).items;
  expect(host.talk.queue(removed).items).toEqual([]);
  expect(notes.find(i => i.item_id === approved.itemId)).toMatchObject({
    authorization: "auto_start", authorization_expires_at: approvedBefore.authorization_expires_at, depends_on: [],
  });
  expect(notes.find(i => i.item_id === direct.itemId)).toMatchObject({
    authorization: "ask_before_start", state: { state: "blocked" }, depends_on: [approved.itemId],
  });
  expect(garden.find(i => i.item_id === transitive.itemId)).toMatchObject({
    authorization: "ask_before_start", depends_on: [direct.itemId],
  });
  expect(garden.find(i => i.item_id === needsReview.itemId)).toMatchObject({
    authorization: "ask_before_start", state: { state: "awaiting_start" }, depends_on: [],
  });
  expect(host.github.running(ids.pNotes)).toEqual(new Set([approved.taskId]));
});

it.each(["remove_project", "delete_one_off"] as const)("%s starts a follower whose completed prerequisite is detached", async (command) => {
  const host = fixture();
  const source = add(host, ids.pZine);
  const follower = add(host, ids.pGarden, [source.itemId]);
  markStarted(host, ids.pZine, source.itemId);
  expect(host.talk.queue(ids.pGarden).items.find(i => i.item_id === follower.itemId)?.state.state).toBe("blocked");
  expect((await send(host, { command, project_id: ids.pZine })).status).toBe("accepted");
  expect(host.talk.queue(ids.pGarden).items.find(i => i.item_id === follower.itemId)?.state.state).toBe("started");
});

it("rejects a dependency edit that closes a cycle through another queue's order", async () => {
  const host = fixture();
  const cross = add(host, ids.pGarden);
  const first = add(host, ids.pZine, [cross.itemId]);
  const second = add(host, ids.pZine);
  const edit = (dependsOn: string) => send(host, { command: "queue_set_dependencies", item_id: cross.itemId,
    depends_on: [dependsOn] }, ids.pGarden);
  const before = host.talk.queue(ids.pGarden);
  expect((await edit(second.itemId)).error?.code).toBe("conflict");
  expect(host.talk.queue(ids.pGarden)).toEqual(before);
  markStarted(host, ids.pZine, first.itemId);
  expect((await edit(second.itemId)).status).toBe("accepted");
  // Its stored link points back here, but a started item is not waiting.
  expect((await edit(first.itemId)).status).toBe("accepted");
});

it("rejects a move that would create a cross-project cycle without changing the queue", async () => {
  const host = fixture();
  const head = add(host, ids.pZine);
  const cross = add(host, ids.pGarden, [head.itemId]);
  const tail = add(host, ids.pZine, [cross.itemId]);
  const before = host.talk.queue(ids.pZine);
  expect((await send(host, { command: "queue_move", item_id: tail.itemId, position: 0 }, ids.pZine)).error?.code).toBe("conflict");
  expect(host.talk.queue(ids.pZine)).toEqual(before);
});
