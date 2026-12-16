// SPDX-License-Identifier: Apache-2.0
import type { ChatGoal } from "../../protocol/types";

export const CHAT_GOAL_FEATURE = "chat_goal_v1";
/** Neither the new conversation nor the new task shares this draft. */
export const NEW_GOAL = "goal";

export const goalMayStop = (goal: ChatGoal | undefined): boolean =>
  goal?.state === "working" || goal?.state === "checking" || goal?.state === "unable";
