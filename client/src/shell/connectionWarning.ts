// SPDX-License-Identifier: Apache-2.0
import { useEffect, useState, useSyncExternalStore } from "react";
import type { LinkState } from "../host/link";

const subscribe = (listener: () => void) => {
  document.addEventListener("visibilitychange", listener);
  return () => document.removeEventListener("visibilitychange", listener);
};
const foreground = () => document.visibilityState !== "hidden";

/** Let a routine reconnect finish before taking up space with a warning.
 * One wait covers the whole visible interruption, even as the link starts
 * new tries. Failures that cannot retry on their own still show right away. */
export function useConnectionWarning(link: LinkState, canShow = link.state !== "online", delay = 1500): boolean {
  const visible = useSyncExternalStore(subscribe, foreground);
  const waiting = canShow && visible;
  const [elapsed, setElapsed] = useState(false);
  if (!waiting && elapsed) setElapsed(false);
  useEffect(() => {
    if (!waiting) return;
    const timer = setTimeout(() => setElapsed(true), delay);
    return () => clearTimeout(timer);
  }, [waiting, delay]);
  return waiting && (elapsed || link.state === "failed");
}
