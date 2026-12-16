// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it } from "vitest";
import type { Command } from "../../protocol/types";
import { allGrants, SimHost } from "./host";
import { ids } from "./scenario";
import { workIds } from "./work";

let host: SimHost | undefined;
afterEach(() => { host?.dispose(); });

it("toggles repeat offers, sharing a revision with whether agents can ask questions", async () => {
  const sim = (host = new SimHost({ pace: 0 }));
  let id = 0;
  const send = (body: Command, expected_revision: number, admin = true) => sim.command({
    command_id: `preferences-test-${++id}`, issued_at: Date.now(), expires_at: null, expected_revision, body,
  }, () => ({ ...allGrants, admin }));
  expect(sim.host.capabilities.features).toContain("repeat_offers_v1");
  const read = () => sim.query({ kind: "agent_preferences" });
  await expect(read()).resolves.toMatchObject({ view: { revision: 0, questions: true, repeat_offers: true } });
  const off = { command: "set_repeat_offers", on: false } as const;
  await expect(send(off, 0, false)).resolves.toMatchObject({ status: "rejected", error: { code: "permission_denied" } });
  await expect(send(off, 0)).resolves.toMatchObject({ status: "accepted" });
  const quiet = { command: "set_agent_preferences", questions: false } as const;
  await expect(send(quiet, 0)).resolves.toMatchObject({ status: "rejected", error: { code: "stale_revision" } });
  await expect(send(quiet, 1)).resolves.toMatchObject({ status: "accepted" });
  await expect(send({ ...off, on: true }, 1)).resolves.toMatchObject({ status: "rejected", error: { code: "stale_revision" } });
  await expect(read()).resolves.toMatchObject({ view: { revision: 2, questions: false, repeat_offers: false } });
  await expect(send({ ...off, on: true }, 2)).resolves.toMatchObject({ status: "accepted" });
  await expect(read()).resolves.toMatchObject({ view: { revision: 3, questions: false, repeat_offers: true } });
});

it("toggles chat reports with the shared revision and requires support and Manage access", async () => {
  const sim = (host = new SimHost({ pace: 0 }));
  let id = 0;
  const send = (body: Command, expected_revision: number, admin = true) => sim.command({
    command_id: `chat-reports-test-${++id}`, issued_at: Date.now(), expires_at: null, expected_revision, body,
  }, () => ({ ...allGrants, admin }));
  const features = sim.host.capabilities.features;
  const read = () => sim.query({ kind: "agent_preferences" });
  const off = { command: "set_chat_reports", on: false } as const;
  expect(features).toContain("chat_reports_v1");
  await expect(read()).resolves.toMatchObject({ view: { revision: 0, chat_reports: true } });
  sim.host.capabilities.features = features.filter((feature) => feature !== "chat_reports_v1");
  await expect(send(off, 0)).resolves.toMatchObject({ status: "rejected", error: { code: "unsupported" } });
  sim.host.capabilities.features = features;
  await expect(send(off, 0, false)).resolves.toMatchObject({ status: "rejected", error: { code: "permission_denied" } });
  await expect(send(off, 0)).resolves.toMatchObject({ status: "accepted" });
  await expect(send({ command: "set_repeat_offers", on: false }, 0)).resolves.toMatchObject({ status: "rejected", error: { code: "stale_revision" } });
  await expect(send({ command: "set_repeat_offers", on: false }, 1)).resolves.toMatchObject({ status: "accepted" });
  await expect(send({ ...off, on: true }, 1)).resolves.toMatchObject({ status: "rejected", error: { code: "stale_revision" } });
  await expect(read()).resolves.toMatchObject({ view: { revision: 2, questions: true, repeat_offers: false, chat_reports: false } });
  await expect(send({ ...off, on: true }, 2)).resolves.toMatchObject({ status: "accepted" });
  await expect(read()).resolves.toMatchObject({ view: { revision: 3, questions: true, repeat_offers: false, chat_reports: true } });
});

it("seeds a report-only reply to the release chat about a completed task started there", async () => {
  const sim = (host = new SimHost({ pace: 0, cards: true }));
  const fixture = await sim.query({ kind: "task", task_id: ids.tCards });
  if (fixture.kind !== "task") throw new Error("Missing release chat");
  const chat = fixture.records.tasks[0]!;
  const report = fixture.records.runs.find((run) => run.run_id === chat.current_run)!;
  expect(report).toMatchObject({ state: "completed", mode: "ask", chat_report: true,
    reported: [{ task_id: workIds.receipt, run_id: workIds.run }] });
  await expect(sim.query({ kind: "task", task_id: workIds.receipt })).resolves.toMatchObject({ records: {
    tasks: [{ from_chat: chat.task_id, project_id: chat.project_id, current_run: workIds.run }],
    runs: [{ run_id: workIds.run, state: "completed" }],
  } });
  const timeline = await sim.query({ kind: "task_timeline", task_id: chat.task_id, before_seq: null, limit: 100 });
  if (timeline.kind !== "task_timeline") throw new Error("Missing release chat history");
  const items = timeline.items.filter((item) => item.run_id === report.run_id);
  expect(items.map(({ item }) => item.kind)).toEqual(["run_started", "note", "agent_message", "run_ended"]);
  expect(items[1]?.item).toMatchObject({ text: expect.stringContaining("report back on the work") });
  expect(items[2]?.item).toMatchObject({ text: expect.stringContaining("focus skips the coupon field") });
});
