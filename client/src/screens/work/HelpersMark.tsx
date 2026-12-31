// SPDX-License-Identifier: Apache-2.0
import { StatusBadge } from "../../design/StatusMark";
import type { Run, Task } from "../../protocol/types";
import { helpersLabel, helpersWorking } from "./logic";

/** How many helpers a task's agent has working, after the state `beside` it.
 * Nothing, not even the space before it, when there are none or when that
 * state already says so. */
export function HelpersMark({ task, run, beside, muted }: { task: Task; run: Run | undefined; beside?: string; muted?: boolean }) {
  const n = helpersWorking(task, run);
  const label = helpersLabel(n);
  return n > 0 && label !== beside ? <>{" "}<StatusBadge label={label} muted={muted} /></> : null;
}
