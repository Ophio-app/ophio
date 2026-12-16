// SPDX-License-Identifier: Apache-2.0
import { useEffect } from "react";
import { commandResult } from "../host/commandResult";
import type { HostSession } from "../host/session";
import { useScreenSeen } from "../platform/handled";
import { useOnScreen } from "../shell/Screen";
import { useApp, useHost, useLink } from "./context";

import { SCHEDULE_DIGEST_FEATURE } from "../host/requestPolicy";

export function useScheduleDigestSupported() {
  return useHost(s => !!s.capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE));
}

/** Mark the exact launch turn only after the Receipt can show it.
 * A task's generic "viewed" signal does not identify the run, and an opened
 * task or a run still loading should not remove a result from the digest. */
const opened = new WeakMap<HostSession, Set<string>>();
export function useMarkScheduleRunOpened(taskId: string, runId: string | undefined): void {
  const { platform, session } = useApp();
  const supported = useScheduleDigestSupported();
  const allowed = useHost(s => s.grants?.tasks === true);
  const online = useLink().state === "online";
  const active = useOnScreen();
  const seen = useScreenSeen(platform);
  useEffect(() => {
    if (!runId || !active || !seen || !supported || !allowed || !online) return;
    const sent = opened.get(session) ?? new Set<string>();
    opened.set(session, sent);
    if (sent.has(runId)) return;
    sent.add(runId);
    void session.command({ command: "mark_schedule_run_opened", task_id: taskId, run_id: runId }, { label: "Mark scheduled run as seen" })
      .then(receipt => commandResult(session, receipt)).catch(() => { sent.delete(runId); });
  }, [active, seen, supported, allowed, online, session, taskId, runId]);
}
