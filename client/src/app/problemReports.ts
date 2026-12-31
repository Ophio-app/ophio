// SPDX-License-Identifier: Apache-2.0
//
// Problem reports the owner's intake received. They are in no project, so
// they show as one line, and their notifications as one note.

import type { AttentionItem } from "../protocol/types";
import type { HostState } from "../state/projection";

/** A problem report someone sent to the owner's intake, for the owner to read. */
export const isInboxReport = (item: AttentionItem): boolean =>
  !!item.report_id && !item.task_id && item.kind === "waiting_for_you";

/** What stands in for a project where their note and its list need one, as
 * the computer's alerts name it: no project has this id. */
export const REPORTS_PROJECT = { project_id: "00000000-0000-0000-0000-000000000000", name: "Problem reports" };

/** The ones not yet settled or put away, newest first. */
export const newReports = (s: Pick<HostState, "attention" | "resolvedAttention">): AttentionItem[] =>
  Object.values(s.attention)
    .filter((a) => isInboxReport(a) && a.resolved_at === null && !s.resolvedAttention[a.attention_id])
    .sort((a, b) => b.created_at - a.created_at);

export const reportsTitle = (n: number): string => `${n} new problem ${n === 1 ? "report" : "reports"}`;
