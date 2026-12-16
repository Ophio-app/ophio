// SPDX-License-Identifier: Apache-2.0
import type { HarnessInfo } from "../protocol/types";
import type { HostState } from "../state/projection";

export const MODEL_TOOL_RULES_FEATURE = "model_tool_rules";
export const MAX_ALLOWED_HELPERS = 12;

export function showsModelRoute(tool: HarnessInfo, id: string): boolean {
  const identity = tool.model_identities?.[id];
  return identity?.show_route ?? !identity?.hidden_by_default;
}

export function supportsModelTools(state: HostState): boolean {
  return state.capabilities?.features.includes(MODEL_TOOL_RULES_FEATURE) === true;
}

export function canManageModelTools(state: HostState): boolean {
  return supportsModelTools(state) && state.grants?.admin === true;
}
