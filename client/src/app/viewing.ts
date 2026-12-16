// SPDX-License-Identifier: Apache-2.0
import { useEffect } from "react";
import { useHandledOnScreen } from "../platform/handled";
import { viewingTask } from "../platform/notifications";
import { useRoute } from "../shell/Screen";
import { shallowEqual, useApp, useHost } from "./context";
import { SCHEDULE_DIGEST_FEATURE } from "../host/requestPolicy";

/** While the task or conversation `taskId` is open on the screen, its alerts
 * leave the phone's shade, answered or not, and count as handled on the
 * person's other devices too. */
export function useViewingTask(taskId: string | null | undefined): void {
  const { profile, platform } = useApp();
  const { active } = useRoute();
  useEffect(
    () => (active && taskId ? viewingTask(profile.profileId, taskId) : undefined),
    [active, taskId, profile.profileId],
  );
  const open = useHost(s => {
    if (!taskId) return NONE;
    const digests = s.capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE);
    // A generic task view must not acknowledge a scheduled result for a
    // different run. The exact Receipt records that separately.
    return Object.values(s.attention).flatMap(a => a.task_id === taskId && a.resolved_at === null
      && !(digests && a.schedule_digest_deferred) ? [a.attention_id] : []).sort();
  }, shallowEqual);
  useHandledOnScreen(platform, profile.profileId, open, active);
}
const NONE: string[] = [];
