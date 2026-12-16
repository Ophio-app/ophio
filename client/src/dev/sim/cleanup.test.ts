// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it } from "vitest";
import type { Command } from "../../protocol/types";
import { CLEANUP_ACTIONS_FEATURE } from "./cleanup";
import { allGrants, SimHost } from "./host";

let host: SimHost;
let seq = 0;
afterEach(() => host.dispose());

async function fixture() {
  host = new SimHost({ pace: 0 });
  const list = await host.query({ kind: "schedules" });
  if (list.kind !== "schedules") throw new Error("Expected a schedule list");
  const schedule = list.view.schedules.find(s => s.name === "Nightly Clean-up")!;
  const history = await host.query({ kind: "schedule", schedule_id: schedule.schedule_id });
  if (history.kind !== "schedule") throw new Error("Expected schedule history");
  const run_id = history.detail?.runs[0]?.run_id;
  if (!run_id) throw new Error("Expected a Clean-up run to open from schedule history");
  return run_id;
}

async function runReview(run_id: string) {
  const data = await host.query({ kind: "run", run_id });
  if (data.kind !== "run") throw new Error("Expected a run record");
  const cleanup = data.run.outcome?.report?.scheduled?.cleanup;
  if (!cleanup) throw new Error("Expected a Clean-up review");
  return cleanup;
}

function send(run_id: string, candidate_ids: string[], grants = allGrants) {
  const body: Command = { command: "approve_cleanup", run_id, candidate_ids };
  return host.command({ command_id: `cleanup-test-${++seq}`, issued_at: Date.now(), expires_at: null,
    expected_revision: null, body }, () => grants);
}

it("opens a scheduled Clean-up review with automatic, blocked, warning and actionable entries", async () => {
  const run_id = await fixture();
  expect(host.host.capabilities.features).toContain(CLEANUP_ACTIONS_FEATURE);
  const { candidates, results } = await runReview(run_id);
  expect(candidates).toEqual(expect.arrayContaining([
    expect.objectContaining({ id: "cleanup-scratch", class: "ophio_leftover" }),
    expect.objectContaining({ id: null, class: "project_approval", reason: expect.stringContaining("does not remove whole worktrees") }),
    expect.objectContaining({ id: null, class: "warn_only", kind: "uncommitted_work" }),
  ]));
  expect(candidates.filter(item => item.id && item.class === "project_approval").map(item => item.id))
    .toEqual(["cleanup-build", "cleanup-old-build"]);
  expect(results).toEqual([{ id: "cleanup-scratch", status: "removed", bytes: 12 * 1024 ** 2, reason: null }]);
});

it("acknowledges approved items and publishes the mixed results in the persisted run", async () => {
  const run_id = await fixture();
  const before = await runReview(run_id);
  expect(await send(run_id, ["cleanup-build", "cleanup-old-build"])).toMatchObject({ status: "accepted", result: null });
  const review = await runReview(run_id);
  expect(review.candidates).toEqual(before.candidates);
  expect(review.results).toEqual([
    ...before.results,
    { id: "cleanup-build", status: "removed", bytes: 768 * 1024 ** 2, reason: null },
    { id: "cleanup-old-build", status: "skipped", bytes: null, reason: "This build folder is now in use." },
  ]);
  const events = host.journal.flatMap(({ event }) => event.type === "run_upserted" && event.run.run_id === run_id ? [event.run] : []);
  expect(events).toHaveLength(1);
  expect(events[0]?.outcome?.report?.scheduled?.cleanup).toEqual(review);
  expect((await send(run_id, ["cleanup-old-build"])).status).toBe("rejected");
  expect(await runReview(run_id)).toEqual(review);
});

it("records a result only for the item the person chose", async () => {
  const run_id = await fixture();
  expect((await send(run_id, ["cleanup-old-build"])).status).toBe("accepted");
  expect((await runReview(run_id)).results.map(result => result.id)).toEqual(["cleanup-scratch", "cleanup-old-build"]);
  expect((await send(run_id, ["cleanup-build"])).status).toBe("accepted");
  expect((await runReview(run_id)).results.map(result => result.id)).toEqual(["cleanup-scratch", "cleanup-old-build", "cleanup-build"]);
});

it("refuses commands without permission or with an unavailable choice without changing the run", async () => {
  const run_id = await fixture();
  const before = await runReview(run_id);
  for (const grants of [{ ...allGrants, admin: false }, { ...allGrants, approvals: false }]) {
    expect((await send(run_id, ["cleanup-build"], grants)).error?.code).toBe("permission_denied");
  }
  await expect(host.inside({ command: "approve_cleanup", run_id, candidate_ids: ["cleanup-build"] }))
    .rejects.toMatchObject({ code: "permission_denied" });
  for (const ids of [[], ["cleanup-build", "cleanup-build"], ["cleanup-build", "unknown"], ["cleanup-scratch"]]) {
    expect((await send(run_id, ids)).status).toBe("rejected");
  }
  host.host.capabilities.features = host.host.capabilities.features.filter(f => f !== CLEANUP_ACTIONS_FEATURE);
  expect((await send(run_id, ["cleanup-build"])).error?.code).toBe("unsupported");
  expect(await runReview(run_id)).toEqual(before);
  expect(host.journal.some(({ event }) => event.type === "run_upserted" && event.run.run_id === run_id)).toBe(false);
});

it("omits names, paths, and item sizes from run reads without Manage", async () => {
  const run_id = await fixture();
  await send(run_id, ["cleanup-build", "cleanup-old-build"]);
  const grants = { ...allGrants, admin: false };
  const data = await host.query({ kind: "run", run_id }, grants);
  if (data.kind !== "run") throw new Error("Expected a run record");
  const summary = data.run.outcome?.report?.scheduled;
  expect(summary?.cleanup).toBeUndefined();
  expect(summary?.actions.join(" ")).toContain("Removed 1 project item after approval");
  expect(summary?.actions.join(" ")).toContain("Skipped 1 project item");
  expect(JSON.stringify(summary)).not.toContain("/home/sam/");
  const snapshot = await host.query({ kind: "snapshot" }, grants);
  if (snapshot.kind !== "snapshot") throw new Error("Expected a snapshot");
  expect(snapshot.runs.find(run => run.run_id === run_id)?.outcome?.report?.scheduled).toEqual(summary);
  const task = await host.query({ kind: "task", task_id: data.run.task_id }, grants);
  if (task.kind !== "task") throw new Error("Expected a task record");
  expect(task.records.runs[0]?.outcome?.report?.scheduled).toEqual(summary);
});
