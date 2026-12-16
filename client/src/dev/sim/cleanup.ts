// SPDX-License-Identifier: Apache-2.0
import type { Command, Grants, ProtocolError, Run, RunReport, ScheduledRunSummary } from "../../protocol/types";
import { bytes } from "../../screens/control/systemFormat";
import type { SimHost } from "./host";

export const CLEANUP_ACTIONS_FEATURE = "cleanup_actions_v1";
const PROJECT = "/home/sam/Projects/tidewater-api";
const SCRATCH_ID = "cleanup-scratch";
const BUILD_ID = "cleanup-build";
const SKIP_ID = "cleanup-old-build";
const SCRATCH_BYTES = 12 * 1024 ** 2;
const fail = (code: ProtocolError["code"], message: string): ProtocolError => ({ code, message });

export function cleanupReport(): RunReport & { scheduled: ScheduledRunSummary } {
  return { status: "done", remaining: [], questions: [], new_work: [], scheduled: {
    headline: "Clean-up checked the computer",
    findings: ["Found two build folders that could free about 864 MB together.", "One worktree has uncommitted changes. Save them before cleaning up that worktree."],
    actions: ["Removed the temporary folder from a finished task."],
    nothing_new: false,
    cleanup: {
      candidates: [
        { id: SCRATCH_ID, kind: "task_scratch", class: "ophio_leftover", bytes: SCRATCH_BYTES,
          location: "/home/sam/.local/share/ophio/scratch/finished-checks", reason: "The task finished and no longer uses this folder." },
        { id: BUILD_ID, kind: "build_folder", class: "project_approval", bytes: 768 * 1024 ** 2,
          location: `${PROJECT}/.worktrees/retry-fix/target`, reason: "The work is merged and this build folder can be recreated." },
        { id: SKIP_ID, kind: "build_folder", class: "project_approval", bytes: 96 * 1024 ** 2,
          location: `${PROJECT}/.worktrees/old-checks/target`, reason: "The work is merged and this build folder looked unused when checked." },
        { id: null, kind: "git_worktree", class: "project_approval", bytes: null,
          location: `${PROJECT}/.worktrees/active-review`, reason: "Ophio does not remove whole worktrees." },
        { id: null, kind: "uncommitted_work", class: "warn_only", bytes: null,
          location: `${PROJECT}/.worktrees/payment-notes`, reason: "This worktree has uncommitted changes. Ophio will not remove it." },
      ],
      results: [{ id: SCRATCH_ID, status: "removed", bytes: SCRATCH_BYTES, reason: null }],
    },
  } };
}

export function readableCleanupRun(run: Run, grants: Grants): Run {
  if (grants.admin) return run;
  const outcome = run.outcome;
  const report = outcome?.report;
  const scheduled = report?.scheduled;
  if (!outcome || !report || !scheduled?.cleanup) return run;
  return { ...run, outcome: { ...outcome, report: { ...report, scheduled: { ...scheduled, cleanup: undefined } } } };
}

export function approveCleanup(host: SimHost, { run_id, candidate_ids }: Extract<Command, { command: "approve_cleanup" }>, grants: Grants): null {
  if (!host.host.capabilities.features.includes(CLEANUP_ACTIONS_FEATURE)) {
    throw fail("unsupported", "This computer doesn't support Clean-up removals.");
  }
  if (!grants.admin || !grants.approvals) {
    throw fail("permission_denied", "This device wasn’t given permission to approve Clean-up removals.");
  }
  const run = host.runs.find(r => r.run_id === run_id);
  const outcome = run?.outcome;
  const report = outcome?.report;
  const scheduled = report?.scheduled;
  const cleanup = scheduled?.cleanup;
  if (!run || !outcome || !report || !scheduled || !cleanup || !host.schedules.hasRun(run.task_id, run_id)) {
    throw fail("not_found", "This run has no Clean-up review.");
  }
  const ids = new Set(candidate_ids);
  if (ids.size === 0 || ids.size !== candidate_ids.length) {
    throw fail("invalid_request", "Choose one or more different Clean-up items.");
  }
  const results = [...ids].map(id => {
    const candidate = cleanup.candidates.find(item => item.id === id && item.class === "project_approval");
    if (!candidate || cleanup.results.some(result => result.id === id)) {
      throw fail("invalid_request", "One of the chosen items is not available for removal.");
    }
    return id === SKIP_ID
      ? { id, status: "skipped" as const, bytes: null, reason: "This build folder is now in use." }
      : { id, status: "removed" as const, bytes: candidate.bytes, reason: null };
  });
  const allResults = [...cleanup.results, ...results];
  const projectResults = allResults.filter(result => result.id !== SCRATCH_ID);
  const removed = projectResults.filter(result => result.status === "removed");
  const skipped = projectResults.length - removed.length;
  const saved = removed.reduce((sum, result) => sum + (result.bytes ?? 0), 0);
  const actions = scheduled.actions.slice(0, 1);
  if (removed.length) actions.push(`Removed ${removed.length} project ${removed.length === 1 ? "item" : "items"} after approval${saved ? `, freeing about ${bytes(saved)}` : ""}.`);
  if (skipped) actions.push(`Skipped ${skipped} project ${skipped === 1 ? "item" : "items"} after checking again.`);
  const next = { ...run, outcome: { ...outcome, report: {
    ...report, scheduled: { ...scheduled, actions, cleanup: { ...cleanup, results: allResults } },
  } } };
  host.runs = host.runs.map(r => r.run_id === run_id ? next : r);
  host.emit({ type: "run_upserted", run: next });
  return null;
}
