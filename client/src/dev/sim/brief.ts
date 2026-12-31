// SPDX-License-Identifier: Apache-2.0
import type { TimelineItem } from "../../protocol/types";

const BRIEF_DETAIL_BYTES = 512;

/** What a brief timeline carries of an item, as `fast_load.rs` decides it. */
export function briefItem(item: TimelineItem): TimelineItem {
  const step = item.item;
  if (step.kind !== "activity" || step.tool === "ExitPlanMode" || !step.detail) return item;
  const bytes = new TextEncoder().encode(step.detail).length;
  return bytes > BRIEF_DETAIL_BYTES ? { ...item, item: { ...step, detail: null, detail_bytes: bytes } } : item;
}
