// SPDX-License-Identifier: Apache-2.0
// Chats at each point a person has to find their way from: asked something,
// still at work, finished with tasks going, done, failed, and passing on a
// task's question. ?flow=1 adds them to Tide. All of it is made up.

import type { Run, RunOutcome, Task, TaskProgress, TimelineItem } from "../../protocol/types";
import type { SimHost } from "./host";
import { ids } from "./scenario";

const id = (n: number) => `0192f7a1-0000-7000-8000-0000000009${String(n).padStart(2, "0")}`;
export const flowIds = { asks: id(1), working: id(2), going: id(3), settled: id(4), failed: id(5), passes: id(6), building: id(7), stuck: id(8), asked: id(9) };
const MIN = 60_000;

interface Chat {
  id: string; title: string; ago: number; took: number; say: string; reply?: string; report?: Partial<NonNullable<RunOutcome["report"]>>;
  outcome?: Partial<RunOutcome>; run?: Partial<Run>; task?: Partial<Task>; steps?: string[];
}

export function seedFlow(host: SimHost, now = Date.now()): void {
  const like = host.runs.find((r) => r.harness === "claude_code")!;
  const add = (c: Chat): Run => {
    const run_id = c.id.replace("0000000009", "0000000008"), started = now - c.ago * MIN;
    const ended = c.reply === undefined && c.run?.state !== "failed" ? null : started + c.took * MIN;
    const run: Run = {
      run_id, task_id: c.id, harness: "claude_code", requested_model: like.requested_model, actual_model: like.actual_model,
      requested_effort: "high", actual_effort: "high", account_label: "Personal", native_session: `sim-${run_id}`, mode: "work",
      state: ended ? "completed" : "working", admitted_at: started, dispatched_at: started + 400, acknowledged_at: started + 1000, ended_at: ended,
      children: [], holds_writer: false,
      outcome: ended ? { summary: c.reply ?? "", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null,
        report: { status: "done", questions: [], remaining: [], new_work: [], ...c.report }, ...c.outcome } : null,
      ...c.run,
    };
    const task: Task = {
      task_id: c.id, project_id: ids.pTide, kind: "coding", conversation: true, mode: "ask", title: c.title,
      state: run.state === "failed" ? "failed" : ended ? "completed" : "working", revision: 1, harness: "claude_code", model: like.requested_model, effort: "high",
      created_by: host.tasks[0]!.created_by, created_at: started, updated_at: ended ?? now - MIN, current_run: run_id,
      target_id: null, mission: null, attention_count: 0, status_line: null, ...c.task,
    };
    host.tasks.unshift(task);
    host.runs.push(run);
    host.emit({ type: "task_upserted", task });
    host.emit({ type: "run_upserted", run });
    const item = (at: number, body: TimelineItem["item"]) =>
      host.emit({ type: "timeline_appended", task_id: c.id, item: { seq: host.seq + 1, at, run_id, item: body } });
    item(started - 500, { kind: "user_message", text: c.say, bundle: null, delivery: "native_delivered" });
    item(started, { kind: "run_started", run_id });
    (c.steps ?? ["Read src/settings/page.tsx", "Edited src/settings/page.tsx"]).forEach((summary, n) =>
      item(started + 2000 + n * 1000, { kind: "activity", tool: "Edit", summary, status: "succeeded", detail: null }));
    if (c.reply) item((ended ?? now) - 1000, { kind: "agent_message", text: c.reply, partial: false });
    if (ended) item(ended, { kind: "run_ended", run_id, state: run.state });
    return run;
  };

  add({ id: flowIds.failed, title: "Update the receipts page", ago: 190, took: 4, say: "Update the receipts page to the new layout.",
    run: { state: "failed" }, outcome: { summary: "", report: undefined, unknowns: ["The connection to the model dropped three times in a row."] } });
  add({ id: flowIds.settled, title: "Tidy the export screen", ago: 130, took: 6, say: "Tidy up the export screen, it’s cluttered.",
    reply: "The export screen shows the file type and one button now. The date range moved behind “More options”, where it keeps what was picked last.",
    outcome: { changed_files: [{ path: "src/export/screen.tsx", change: "modified", provenance: "native", added: 42, removed: 18 }] },
    report: { remaining: ["The empty state still uses the old picture.", "Nobody has tried it with a year of data."] } });
  add({ id: flowIds.going, title: "Speed up the dashboard", ago: 55, took: 2, say: "The dashboard is slow. Get it fixed, split it up however you like.",
    reply: "I split it in two. One task loads the charts after the numbers, the other keeps yesterday’s totals ready.", report: { status: "done" } });
  add({ id: flowIds.building, title: "Load the charts after the numbers", ago: 52, took: 0, say: "Load the numbers first, then the charts.",
    task: { conversation: false, from_chat: flowIds.going, progress: progress(flowIds.building, now, "The numbers show in under a second now. I’m moving the charts after them.", 3) } });
  add({ id: flowIds.stuck, title: "Keep yesterday’s totals ready", ago: 50, took: 20, say: "Work out yesterday’s totals once and keep them.",
    reply: "The totals are worked out once a night now.", task: { conversation: false, from_chat: flowIds.going },
    report: { status: "needs_you", questions: ["Should old totals be kept for 30 days or forever? I’d keep 30 days."] } });
  const asked = add({ id: flowIds.asked, title: "Send the weekly summary", ago: 36, took: 9, say: "Send the summary every Monday.",
    reply: "The summary is written and tested. It isn’t switched on yet.", task: { conversation: false, from_chat: flowIds.passes },
    report: { status: "needs_you", questions: ["Should it go to everyone on the team, or only to people who opened the app that week?"] } });
  add({ id: flowIds.passes, title: "Weekly summary emails", ago: 27, took: 1, say: "How is the weekly summary coming along?",
    reply: "The weekly summary is ready to switch on. One decision is left before it can go out: should it go to everyone on the team, or only to people who opened the app that week?",
    run: { reported: [{ task_id: asked.task_id, run_id: asked.run_id }] },
    report: { status: "needs_you", questions: ["Should the summary go to everyone on the team, or only to people who opened the app that week?"] } });
  add({ id: flowIds.asks, title: "Add sign-in to the app", ago: 18, took: 7, say: "Add sign-in to the app.",
    reply: "Sign-in works with a code sent by email, and the code lasts ten minutes. Two choices are left before I finish it.",
    outcome: { changed_files: [{ path: "src/sign-in/page.tsx", change: "added", provenance: "native", added: 42, removed: 18 }] },
    report: { status: "needs_you", questions: [
      "Should people stay signed in for a week or until they sign out? I’d keep them signed in until they sign out.",
      "Create the sender address in the mail account, so codes come from your own domain.",
    ] } });
  add({ id: flowIds.working, title: "Move the settings to one page", ago: 12, took: 0, say: "Put all the settings on one page.",
    task: { progress: progress(flowIds.working, now, "The account and alert settings are on the new page. Next I’m moving the billing ones, which need their own check before anything is saved.", 4) } });
}

function progress(task: string, now: number, saying: string, done: number): TaskProgress {
  const steps = ["Find every settings screen", "Build the new page", "Move the account settings", "Move the alert settings", "Move the billing settings", "Send old links to the new page", "Try it on a small phone"];
  return { run_id: task.replace("0000000009", "0000000008"), at: now - MIN, saying,
    steps: steps.map((text, i) => ({ text, state: i < done ? "done" : i === done ? "working" : "pending" })) };
}
