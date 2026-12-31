// SPDX-License-Identifier: Apache-2.0
// A goal chat that worked for two days: long stretches of steps between the
// agent's messages, with pictures and a file sent along the way. ?history=1
// adds it to Tide. All of it is made up.

import type { Run, Task, TimelineItem } from "../../protocol/types";
import type { SimHost } from "./host";
import { screensRound } from "./judging";
import { ids } from "./scenario";

export const goalHistoryIds = {
  chat: "0192f7a1-0000-7000-8000-000000000231",
  run: "0192f7a1-0000-7000-8000-000000000331",
};

const MIN = 60_000;
const ROUNDS = 24;
/** Steps between two messages, now and then more than one answer looks through. */
const steps = (round: number) => round === 9 ? 260 : 18;

const FOUND = [
  "The welcome screen asked for three things before showing anything. It asks for one now, and the rest wait until they’re needed.",
  "Two of the old screens said the same thing in different words. I kept the shorter one.",
  "The progress dots counted a step that people skip, so the last dot never filled. They count what’s left now.",
  "On a small phone the Continue button sat under the keyboard. It stays above it now.",
  "Going back lost what was typed. Each answer is kept until setup is finished.",
  "The permission request came up before saying why. The reason comes first now, in one sentence.",
];

export async function seedGoalHistory(host: SimHost, pictures: { blob: Blob; name: string; caption: string }[] = [], now = Date.now()): Promise<Task> {
  const { chat: task_id, run: run_id } = goalHistoryIds;
  const model = host.runs.find(r => r.harness === "claude_code")!;
  const started = now - 2 * 24 * 60 * MIN;
  const task: Task = {
    task_id, project_id: ids.pTide, kind: "coding", conversation: true, mode: "work",
    title: "Rebuild the first-run screens", state: "working", revision: 1, harness: "claude_code",
    model: model.requested_model, effort: "high", created_by: host.tasks[0]!.created_by, created_at: started,
    updated_at: now - 4 * MIN, current_run: run_id, target_id: null, mission: null, attention_count: 0, status_line: null,
    goal: { text: "Rebuild the first-run screens so someone new is set up in under a minute.", state: "working", checks: 0, started_at: started,
      judged: screensRound(now - 9 * MIN) },
  };
  const run: Run = {
    run_id, task_id, harness: "claude_code", requested_model: model.requested_model, actual_model: model.actual_model,
    requested_effort: "high", actual_effort: "high", account_label: "Personal", native_session: "sim-goal-history", mode: "work",
    state: "working", admitted_at: started, dispatched_at: started + 400, acknowledged_at: started + 1000, ended_at: null,
    children: [], holds_writer: false, outcome: null,
  };
  host.tasks.unshift(task);
  host.runs.push(run);
  host.emit({ type: "task_upserted", task });
  host.emit({ type: "run_upserted", run });
  const add = (at: number, item: TimelineItem["item"]) =>
    host.emit({ type: "timeline_appended", task_id, item: { seq: host.seq + 1, at, run_id, item } });

  add(started - 500, { kind: "user_message", text: task.goal!.text, bundle: null, delivery: "native_delivered" });
  add(started, { kind: "run_started", run_id });
  const every = (now - 6 * MIN - started) / ROUNDS;
  for (let round = 0; round < ROUNDS; round++) {
    const at = started + round * every;
    const count = steps(round);
    for (let n = 0; n < count; n++)
      add(at + n * 1000, { kind: "activity", tool: n % 3 ? "Edit" : "Bash", summary: n % 3 ? `Edited src/welcome/step-${n}.tsx` : "Ran the setup tests", status: "succeeded", detail: null });
    if (round === 12) add(at + every - 3000, { kind: "user_message", text: "Keep the illustration on the first screen.", bundle: null, delivery: "native_delivered" });
    add(at + every - 2000, { kind: "agent_message", text: `**Part ${round + 1}.** ${FOUND[round % FOUND.length]}`, partial: false });
    const picture = round % 5 === 3 ? pictures[Math.floor(round / 5) % pictures.length] : undefined;
    if (!picture) continue;
    const bytes = new Uint8Array(await picture.blob.arrayBuffer());
    const sha = [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(b => b.toString(16).padStart(2, "0")).join("");
    const a = host.addArtifact(bytes, picture.blob.type, sha, picture.name, task_id, undefined, [{ task_id, run_id, annotation: null, role: "shown" }]);
    add(at + every - 1000, { kind: "shown", shown: { what: "media", artifact_id: a.artifact_id, media_type: a.media_type, path: `screenshots/${picture.name}`, caption: picture.caption, invite: null } });
  }
  for (let n = 0; n < 90; n++) add(now - 5 * MIN + n * 1000, { kind: "activity", tool: "Edit", summary: `Edited src/welcome/copy-${n}.ts`, status: "succeeded", detail: null });
  return task;
}
