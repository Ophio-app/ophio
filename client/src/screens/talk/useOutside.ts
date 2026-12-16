// SPDX-License-Identifier: Apache-2.0
import { useCallback, useEffect, useMemo, useState, type RefObject } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { OUTSIDE_CONVERSATIONS_FEATURE } from "../../host/requestPolicy";
import { CommandError } from "../../host/session";
import type { HarnessKind, OutsideConversations, OutsidePreview } from "../../protocol/types";
import { useOnScreen } from "../../shell/Screen";

export function useOutsideSupported(): boolean {
  return useHost(s => !!s.capabilities?.features.includes(OUTSIDE_CONVERSATIONS_FEATURE));
}

export function useOutsideList(projectId: string | null) {
  const { session, profile } = useApp();
  const supported = useOutsideSupported();
  const active = useOnScreen();
  const online = useLink().state === "online";
  const [refreshes, setRefreshes] = useState(0);
  const refresh = useCallback(() => setRefreshes(n => n + 1), []);
  const [result, setResult] = useState<{ projectId: string | null; view?: OutsideConversations; error?: string }>();
  useEffect(() => {
    if (!supported || !active || !online) return;
    let current = true;
    void session.query({ kind: "outside_conversations", ...(projectId ? { project_id: projectId } : {}) }).then(
      ({ view }) => { if (current) setResult({ projectId, view }); },
      (error: unknown) => { if (current) setResult({ projectId, error: describeError(error, profile.name) }); },
    );
    return () => { current = false; };
  }, [session, profile.name, projectId, supported, active, online, refreshes]);
  const shown = supported && result?.projectId === projectId ? result : undefined;
  return { supported, online, refresh, view: shown?.view, error: shown?.error };
}

type PreviewResult = { preview: OutsidePreview } | { missing: true } | { error: string };

export function useOutsidePreview(harness: HarnessKind, nativeSession: string, { enabled = true, before }: { enabled?: boolean; before?: number } = {}) {
  const { session, profile } = useApp();
  const supported = useOutsideSupported();
  const active = useOnScreen();
  const online = useLink().state === "online";
  const query = useMemo(() => ({ kind: "outside_conversation" as const, harness, native_session: nativeSession, ...(before === undefined ? {} : { before }) }), [harness, nativeSession, before]);
  const [result, setResult] = useState<{ query: typeof query; data: PreviewResult }>();
  useEffect(() => {
    if (!enabled || !supported || !active || !online) return;
    let current = true;
    const show = (data: PreviewResult) => { if (current) setResult({ query, data }); };
    void session.query(query).then(({ preview }) => show({ preview }), (error: unknown) => {
      if (error instanceof CommandError && error.error.code === "not_found") show({ missing: true });
      else show({ error: describeError(error, profile.name) });
    });
    return () => { current = false; };
  }, [session, profile.name, query, enabled, supported, active, online]);
  return { supported, online, result: supported && enabled && result?.query === query ? result.data : undefined };
}

/** The list owns the scroll region. Refresh only on a downward, single-finger
 * pull that starts at the top, never on a sideways swipe or regular scroll. */
export function useOutsidePull(body: RefObject<HTMLDivElement | null>, enabled: boolean, refresh: () => void) {
  useEffect(() => {
    const el = body.current;
    if (!el || !enabled) return;
    let start: Touch | undefined;
    const begin = (event: TouchEvent) => {
      start = el.scrollTop <= 0 && event.touches.length === 1 ? event.touches[0] : undefined;
    };
    const cancel = () => { start = undefined; };
    const end = (event: TouchEvent) => {
      const touch = event.changedTouches[0];
      if (start && touch && start.identifier === touch.identifier && el.scrollTop <= 0) {
        const down = touch.clientY - start.clientY;
        if (down >= 72 && down >= 2 * Math.abs(touch.clientX - start.clientX)) refresh();
      }
      cancel();
    };
    el.addEventListener("touchstart", begin, { passive: true });
    el.addEventListener("touchend", end, { passive: true });
    el.addEventListener("touchcancel", cancel, { passive: true });
    return () => {
      el.removeEventListener("touchstart", begin);
      el.removeEventListener("touchend", end);
      el.removeEventListener("touchcancel", cancel);
    };
  }, [body, enabled, refresh]);
}
