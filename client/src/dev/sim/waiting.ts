// SPDX-License-Identifier: Apache-2.0
// Several pull requests the computer can't take further, in two projects, and
// new problem reports. ?waiting adds them. All of it is made up.

import { REPORT_INBOX_FEATURE } from "../../diagnostics/constants";
import type { AttentionItem, Task } from "../../protocol/types";
import type { SimHost } from "./host";
import { ids } from "./scenario";

const id = (n: number) => `0192f7a1-0000-7000-8000-0000000007${String(n).padStart(2, "0")}`;
const MIN = 60_000;
/** As `crates/services` words them. */
const READ = "It read something a bot or an outsider wrote, so";
const FOUND = `The check before merging says it found 2 problems. ${READ} the agent wasn't told. Read its report, then decide.`;
const CLEAR = `The check before merging says it found nothing to fix. ${READ} it can't let this merge by itself. Read its report, then decide.`;
const RED = "Nothing has changed on it for six hours. It isn't green yet.";
export const waitingPulls = [
  { project: ids.pTide, number: 221, title: "Show refunds in the monthly export", ago: 35, why: FOUND },
  { project: ids.pTide, number: 219, title: "Retry failed webhooks for a day", ago: 95, why: RED },
  { project: ids.pTide, number: 216, title: "Round order totals the same way everywhere", ago: 210, why: CLEAR },
  { project: ids.pNotes, number: 48, title: "Keep the cursor when a note syncs", ago: 140, why: CLEAR },
];
const REPORTS = [{ code: "7K2M4Q", ago: 22 }, { code: "P9D3XA", ago: 180 }, { code: "4TN8WE", ago: 1500 }];

export function seedWaiting(host: SimHost, now = Date.now()): void {
  const like = host.tasks[0]!, ran = host.runs.find((r) => r.outcome)!;
  const waiting = (over: Pick<AttentionItem, "attention_id" | "title" | "body" | "created_at"> & Partial<AttentionItem>): AttentionItem => ({
    kind: "waiting_for_you", task_id: null, run_id: null, approval_id: null, priority: 60, resolved_at: null, ...over,
  });
  // Reports go to whoever keeps the intake: this one does.
  host.host.capabilities.features = [...host.host.capabilities.features, REPORT_INBOX_FEATURE];
  waitingPulls.forEach((p, n) => {
    const at = now - p.ago * MIN;
    const check = p.why === RED ? null : id(n + 11), run = id(n + 21);
    const task: Task = {
      task_id: id(n + 1), project_id: p.project, kind: "coding", title: p.title, state: "completed", revision: 1,
      harness: "claude_code", model: like.model, effort: "high", created_by: like.created_by, created_at: at - 60 * MIN, updated_at: at,
      current_run: id(n + 41), target_id: null, mission: null, attention_count: 0, status_line: null,
      github: {
        link: { type: "new_pr" }, stage: "capped", rounds: 1, ...(check ? { review: { round: 1, task: check } } : {}),
        pr: {
          number: p.number, url: `https://github.com/samrivera/tidewater-api/pull/${p.number}`, state: "open", draft: false,
          head: "5b7e2c9d41aa0f3e8b1c2d4e5f60718293a4b5c6", passed: p.why === RED ? 2 : 3, failed: p.why === RED ? 1 : 0, pending: 0, unresolved: 0, conflict: false,
        },
      },
    };
    host.tasks.push(task);
    const ended = (task_id: string, run_id: string, summary: string, mode: "work" | "ask") => host.runs.push({
      ...ran, run_id, task_id, mode, state: "completed", admitted_at: at - 20 * MIN, ended_at: at, children: [], holds_writer: false,
      outcome: { summary, changed_files: [], checks: [], still_active: [], unknowns: [], usage: null, report: { status: "done", questions: [], remaining: [], new_work: [] } },
    });
    ended(task.task_id, id(n + 41), "The change is in the pull request.", "work");
    if (check) {
      const reply = p.why === FOUND ? "I found two problems. The total leaves out a refund made the same day, and the export has no test for an empty month." : "I read the whole change and found nothing to fix.";
      host.tasks.push({ ...task, task_id: check, title: `Check #${p.number} before it merges`, github: undefined, current_run: run, created_at: at - 20 * MIN });
      ended(check, run, reply, "ask");
    }
    host.attention.push(waiting({
      attention_id: id(n + 31), title: `PR #${p.number} needs you`, body: p.why, task_id: task.task_id, topic: "pr_needs_you", created_at: at,
    }));
  });
  REPORTS.forEach((r, n) => host.attention.push(waiting({
    attention_id: id(n + 61), title: `New problem report ${r.code}`, body: "Reported once · status: received",
    report_id: id(n + 81), topic: "reports", priority: 50, created_at: now - r.ago * MIN,
  })));
}
