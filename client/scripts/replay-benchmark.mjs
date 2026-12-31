// SPDX-License-Identifier: Apache-2.0
// Node 24, as used by CI. Event construction and UI rendering are excluded.
import { registerHooks } from "node:module";

// The client uses extensionless TypeScript imports for its bundler.
registerHooks({ resolve(specifier, context, next) {
  try { return next(specifier, context); }
  catch (error) {
    if (error.code === "ERR_MODULE_NOT_FOUND" && specifier.startsWith(".") && !specifier.endsWith(".ts"))
      return next(`${specifier}.ts`, context);
    throw error;
  }
} });
const { applyLive, applyReplay, applyTimelinePage, emptyHostState, openAttention, projectTasks, retainTimeline, runningTasks } = await import("../src/state/projection.ts");

function measure(workload, run) {
  const samples = [];
  let retained;
  for (let repeat = 0; repeat < 12; repeat++) {
    const start = performance.now();
    retained = run();
    if (repeat >= 3) samples.push(performance.now() - start);
  }
  samples.sort((a, b) => a - b);
  console.log(JSON.stringify({ ...workload, median_ms: +samples[4].toFixed(3), retained }));
}

for (const open of [false, true]) {
  for (const count of [1_000, 5_000, 10_000]) {
    const frames = Array.from({ length: count }, (_, n) => ({
      env: { seq: n + 1, at: n, source: { kind: "companion" }, provenance: "native",
        event: { type: "timeline_appended", task_id: "task", item: { seq: n + 1, at: n, run_id: null,
          item: { kind: "activity", tool: "test", summary: "Working", status: "succeeded", detail: "x".repeat(2048) } } } }, now: n,
    }));
    const initial = open ? retainTimeline(applyTimelinePage(emptyHostState, "task", [], false), "task") : emptyHostState;
    measure({ open, events: count }, () => applyReplay(initial, frames).timelines.task.items.length);
  }
}

// A reconnect is not just scrollback. Include record updates, progress for
// the same commands, and the selectors that stay mounted while text streams.
for (const count of [250, 2_000]) {
  const tasks = Array.from({ length: count }, (_, n) => ({ task_id: `task-${n}`, project_id: `project-${n % 20}`,
    current_run: `run-${n}`, updated_at: n, state: n % 10 ? "completed" : "working" }));
  const state = { ...emptyHostState, tasks: Object.fromEntries(tasks.map(t => [t.task_id, t])) };
  const frames = Array.from({ length: 1_000 }, (_, n) => {
    const task = tasks[n % count];
    const event = n % 3 === 0 ? { type: "task_upserted", task: { ...task, updated_at: n + count } }
      : n % 3 === 1 ? { type: "command_progress", command_id: `command-${n % 200}`, stage: "observed", detail: null }
      : { type: "run_upserted", run: { run_id: task.current_run, task_id: task.task_id, state: "working", ended_at: null } };
    return { env: { seq: n + 1, at: n, source: { kind: "companion" }, provenance: "native", event }, now: n };
  });
  measure({ tasks: count, updates: frames.length }, () => {
    const result = applyReplay(state, frames);
    return [result.journalHead, Object.keys(result.tasks).length, Object.keys(result.runs).length, Object.keys(result.commandStages).length];
  });
  const delta = { kind: "agent_text_delta", task_id: "task-0", run_id: "run-0", message_key: "m", text: " next" };
  measure({ tasks: count, text_updates: 100 }, () => {
    let current = state, rows = 0;
    for (let n = 0; n < 100; n++) {
      current = applyLive(current, delta, n);
      rows += projectTasks(current, "project-0").length + runningTasks(current).length + openAttention(current).length;
    }
    return rows;
  });
}
