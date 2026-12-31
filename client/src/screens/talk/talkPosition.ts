// SPDX-License-Identifier: Apache-2.0
import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

/** Unlike the other tabs, Chat reuses one screen for every thread. Keep the
 * reading positions in that mounted view only, never across computers or panes. */
export interface Position {
  expanded: Set<string>;
  scroll?: { key: string; top: number };
  /** How far they got through what the chat needs. */
  visit?: PathVisit;
  /** The steps that were open while they read the conversation instead. */
  leftWith?: Set<string>;
}
export interface PathVisit {
  sizes: Map<string, number>; finished: boolean;
  /** The step in front of them, by its decisions: it stays first while open. */
  hold?: readonly string[] | null;
}
export const TalkPosition = createContext<Position | null>(null);

export function useTalkPosition(taskId: string | null | undefined): Position | null {
  const positions = useRef(new Map<string, Position>()).current;
  const position = useMemo(() => taskId ? positions.get(taskId) ?? { expanded: new Set<string>() } : null, [taskId, positions]);
  useLayoutEffect(() => {
    if (taskId === undefined) positions.clear();
    if (!taskId || !position) return;
    positions.delete(taskId);
    positions.set(taskId, position);
    if (positions.size > 12) positions.delete(positions.keys().next().value!);
  }, [taskId, position, positions]);
  return position;
}

export function useSuggestionOpen(runId: string, first: number) {
  const position = useContext(TalkPosition);
  const key = `${runId}/${first}`;
  const [open, setOpen] = useState(() => position?.expanded.has(key) ?? false);
  useEffect(() => {
    if (open) position?.expanded.add(key);
    else position?.expanded.delete(key);
  }, [position, key, open]);
  return [open, setOpen] as const;
}
