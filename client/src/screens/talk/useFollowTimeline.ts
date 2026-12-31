// SPDX-License-Identifier: Apache-2.0
//
// Reads a task's conversation and keeps following it, for whatever shows it:
// the conversation itself, or Summary mode's steps, which need what the
// latest turn said and showed.

import { useCallback, useEffect, useRef, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { useMay } from "../../shell/NotAllowed";
import { reachesRunStart } from "../work/outcome";

/** `backTo` is a finished turn to read back to the start of. */
export function useFollowTimeline(taskId: string, backTo: string | null) {
  const { session, profile } = useApp();
  const online = useLink().state === "online";
  const allowed = useMay("tasks");
  const [error, setError] = useState<{ text: string; earlier: boolean } | null>(null);
  const [older, setOlder] = useState(false);

  const request = useRef(0);
  const load = useCallback((earlier: boolean) => {
    const id = ++request.current;
    setOlder(earlier);
    return session.loadTimeline(taskId, earlier).then(() => {
      if (id === request.current) setError(null);
    }).catch((e: unknown) => {
      if (id === request.current) setError({ text: describeError(e, profile.name), earlier });
    }).finally(() => {
      if (id === request.current) setOlder(false);
    });
  }, [session, taskId, profile.name]);

  useEffect(() => session.watchTimeline(taskId), [session, taskId]);

  useEffect(() => {
    setError(null);
    // A conversation read before and followed since has nothing to ask for.
    const followed = session.fast && session.state.get().timelines[taskId]?.loaded;
    if (allowed && online && !followed) void load(false);
    return () => { request.current++; };
  }, [load, allowed, online, session, taskId]);

  // An entire page can consist of tool calls after the last file or request.
  // Only page back through this turn, and stop if the cursor stops moving.
  const before = useHost((s) => {
    const timeline = backTo === null ? undefined : s.timelines[taskId];
    return timeline?.loaded && timeline.hasMore && !reachesRunStart(timeline.items, backTo!) ? timeline.items[0]?.seq : undefined;
  });
  useEffect(() => {
    if (allowed && online && before !== undefined) void load(true);
  }, [load, allowed, online, before]);

  return { error, older, load, allowed, online };
}
