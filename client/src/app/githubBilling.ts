// SPDX-License-Identifier: Apache-2.0
import type { AttentionItem } from "../protocol/types";

export const CHECKS_NOT_RUNNING = "Checks not running";
export const BILLING_REASON = "GitHub billing: a payment failed or the spending limit was reached.";

/** A single notice for the repository owner, not a decision on one task. */
export const isGithubBilling = (item: AttentionItem): boolean =>
  !item.task_id && item.kind === "waiting_for_you" && item.alert === "pr_needs_you";
