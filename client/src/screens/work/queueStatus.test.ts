// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { buildBrief, digestSentences } from "./brief";
import { queue, runs, tasks } from "../../dev/sim/scenario";

it("counts waiting tasks separately from runs in progress", () => {
  const queued = { ...tasks(Date.now())[0]!, state: "accepted" as const, current_run: null };
  const waiting = { ...queue(Date.now()), items: [{ ...queue(Date.now()).items[0]!, task_id: queued.task_id, state: { state: "waiting" as const } }] };
  const result = buildBrief(queued.project_id, 0, [queued], [], waiting);
  expect(result).toMatchObject({ remaining: [], queued: [queued.task_id] });
  expect(digestSentences(result).lead).toBe(`“${queued.title}” is waiting in Next up.`);
  const running = { ...queued, task_id: "running", title: "Tide tables", state: "working" as const, current_run: "running-run" };
  const run = { ...runs(Date.now())[0]!, run_id: "running-run", task_id: "running", state: "working" as const, ended_at: null };
  const mixed = buildBrief(queued.project_id, 0, [queued, running], [run], waiting);
  expect(mixed).toMatchObject({ remaining: ["running"], queued: [queued.task_id] });
  expect(digestSentences(mixed)).toMatchObject({ lead: "“Tide tables” is still going.", details: [`“${queued.title}” is waiting in Next up.`] });
  const both = { ...running, task_id: "both", current_run: "both-run" };
  expect(digestSentences(buildBrief(queued.project_id, 0, [running, both], [run, { ...run, run_id: "both-run", task_id: "both" }])).lead).toBe("2 tasks are still going.");
});

it("does not count an accepted task without queue evidence as in progress or queued", () => {
  const task = { ...tasks(Date.now())[0]!, state: "accepted" as const, current_run: null };
  expect(buildBrief(task.project_id, 0, [task], [])).toMatchObject({ remaining: [], queued: [] });
});
