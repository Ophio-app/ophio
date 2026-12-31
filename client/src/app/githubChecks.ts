// SPDX-License-Identifier: Apache-2.0

import type { PrSummary } from "../protocol/types";

export const NO_HOSTED_MACHINE = "GitHub had no hosted machine available to run these checks.";

export function checksNotRun(count: number): string {
  return `${count} ${count === 1 ? "check" : "checks"} didn’t run`;
}

/** The computer also counts checks that could not start as pending for older phones. */
export function runningChecks(summary: Pick<PrSummary, "pending" | "runner_unavailable">): number {
  return Math.max(0, summary.pending - (summary.runner_unavailable ?? 0));
}
