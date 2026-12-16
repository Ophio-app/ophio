// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Command, ContinueOutside } from "../../protocol/types";
import { SimHost } from "./host";
import { ids } from "./scenario";

let host: SimHost;
let sequence = 0;
beforeEach(() => { host = new SimHost(); });
afterEach(() => { host.dispose(); vi.useRealTimers(); });

const send = (body: Command) => host.command({ command_id: `outside-${++sequence}`, issued_at: Date.now(), expires_at: null, expected_revision: null, body });
const list = async (project_id?: string) => {
  const response = await host.query({ kind: "outside_conversations", project_id });
  if (response.kind !== "outside_conversations") throw new Error("Expected an outside conversation list");
  return response.view;
};
const preview = async ({ harness, native_session }: ContinueOutside, before?: number) => {
  const response = await host.query({ kind: "outside_conversation", harness, native_session, before });
  if (response.kind !== "outside_conversation") throw new Error("Expected an outside conversation preview");
  return response.preview;
};
const carry = ({ harness, native_session }: ContinueOutside, project_id = ids.pNotes): Extract<Command, { command: "create_task" }> => ({
  command: "create_task", project_id, kind: "coding", mode: "ask", title: null, prompt: "", bundle: null, harness,
  model: null, effort: null, mission: null, target_id: null, placement: { mode: "start_now" }, conversation: true,
  continue_outside: { harness, native_session },
});

it("advertises and lists recent outside conversations by exact project or repository", async () => {
  expect(host.host.capabilities.features).toContain("outside_conversations_v1");
  const all = await list();
  expect(all.conversations.map((entry) => entry.last_activity)).toEqual([...all.conversations.map((entry) => entry.last_activity)].sort((a, b) => b - a));
  expect(all.checked_at! - all.conversations[0]!.last_activity).toBeLessThan(3 * 60_000);
  expect(all.other_projects?.map((project) => project.name)).toEqual(["trail-maps", "seed-library"]);
  const notes = await list(ids.pNotes);
  expect(notes.other_projects).toBeUndefined();
  expect(notes.conversations).toMatchObject([
    { harness: "claude_code", source: "t3_code", project_id: ids.pNotes, busy: true, status: "working" },
    { harness: "codex", source: "terminal", project_id: ids.pNotes, busy: false },
    { source: "t3_code", project_id: null, repository_project_id: ids.pNotes, status: "finished" },
  ]);
  expect(notes.conversations[1]!.status).toBeUndefined();
  expect((await list(ids.pTide)).conversations).toMatchObject([{ project_id: ids.pTide, busy: true, status: "waiting_for_you" }]);
});

it("shows outside text oldest first, with an exclusive time cutoff", async () => {
  const conversation = (await list(ids.pNotes)).conversations[0]!;
  const full = await preview(conversation);
  expect(full.conversation).toEqual(conversation);
  expect(full.messages.map((message) => message.role)).toEqual(["person", "agent", "person", "agent"]);
  expect((await preview(conversation, full.messages[2]!.at!)).messages).toEqual(full.messages.slice(0, 2));
  await expect(preview({ ...conversation, harness: "codex" })).rejects.toMatchObject({ code: "not_found" });
});

it("creates a chat with copy provenance and no turn when no prompt was sent", async () => {
  const conversation = (await list(ids.pNotes)).conversations[0]!;
  const original = await preview(conversation);
  const runs = host.runs.length;
  const receipt = await send(carry(conversation));
  if (receipt.result?.kind !== "task_created") throw new Error(JSON.stringify(receipt.error));
  const task_id = receipt.result.task_id;
  expect(await host.query({ kind: "task", task_id })).toMatchObject({ records: { tasks: [{
    task_id, conversation: true, current_run: null, project_id: ids.pNotes, title: conversation.title,
    continued_from: { harness: conversation.harness, native_session: conversation.native_session, source: "t3_code", title: conversation.title, at: expect.any(Number) },
  }] } });
  expect(host.runs).toHaveLength(runs);
  expect(await preview(conversation)).toEqual(original);
});

it("requires the original agent and exact folder, even for a related worktree", async () => {
  const [busy, , worktree] = (await list(ids.pNotes)).conversations;
  for (const command of [carry(worktree!), carry(busy!, ids.pTide), { ...carry(busy!), harness: "codex" } as const, { ...carry(busy!), conversation: false }]) {
    expect((await send(command)).error).toMatchObject({ code: "invalid_request" });
  }
});

it("links an outside conversation to the exact folder once the person adds it", async () => {
  const { conversations, other_projects } = await list();
  const folder = other_projects![0]!;
  const maps = conversations.find((entry) => entry.cwd === folder.host_path)!;
  expect(maps.project_id).toBeNull();
  const added = await send({ command: "add_project", host_path: folder.host_path, name: folder.name });
  if (added.result?.kind !== "project_added") throw new Error(JSON.stringify(added.error));
  const project = added.result.project_id;
  expect((await list()).other_projects?.map(({ name }) => name)).toEqual(["seed-library"]);
  expect((await list(project)).conversations).toEqual([{ ...maps, project_id: project }]);
  expect((await send(carry(maps, project))).status).toBe("accepted");
});
