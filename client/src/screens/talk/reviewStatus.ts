// SPDX-License-Identifier: Apache-2.0
//
// What a task's pull request waits for, in a few words. Priority 0 is
// something only the person can settle; 1 goes on by itself.

import type { Task } from "../../protocol/types";
import { CHECKS_NOT_RUNNING } from "../../app/githubBilling";
import { checksNotRun } from "../../app/githubChecks";
import { readOnlyLink } from "../../app/github";

export function reviewStatus(task: Task) {
  const g = task.github;
  if (!g?.pr || g.pr.state !== "open" || readOnlyLink(g.link)) return null;
  if (g.pr.conflict) return { title: "Merge conflict", priority: 0 };
  if (g.pr.failed) return { title: g.pr.billing_blocked ? `${CHECKS_NOT_RUNNING} · ${g.pr.failed} failed` : "GitHub checks failed", priority: 0 };
  if (g.review?.escalated) return { title: "Review needs you", priority: 0 };
  // The account-wide notice asks once; don’t add a decision for each task.
  if (g.pr.billing_blocked) return { title: CHECKS_NOT_RUNNING, priority: 1 };
  if (g.pr.runner_unavailable) return { title: checksNotRun(g.pr.runner_unavailable), priority: 1 };
  switch (g.stage) {
    case "not_reproduced": return { title: "Couldn’t reproduce the issue", priority: 0 };
    case "checking": case "babysitting": return { title: "Still being checked", priority: 1 };
    case "merging": return { title: "Waiting to merge", priority: 1 };
    case "capped": return { title: "Review needs you", priority: 0 };
    case "ready": return g.approval ? { title: "Approval needed to merge", priority: 0 } : null;
    default: return null;
  }
}
