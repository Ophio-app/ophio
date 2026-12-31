// SPDX-License-Identifier: Apache-2.0
//
// What View previous messages reads: which of a conversation's rows are
// messages worth going back to, and the stretch of it held while it is open.

import type { Run, TimelineItem } from "../../protocol/types";
import { isMessage } from "../../host/session";
import { mergeTimeline, type TimelineState } from "../../state/projection";
import { endNeeded, saidInReplies, unfinishedRun } from "./summaryRows";
import type { Row } from "./timeline";

/** What was said and shown, without the steps between. With `every`, all the
 * agent wrote on the way too: a goal works for hours, and says what it found
 * and what it made as it goes. Otherwise a turn keeps its reply, as the chat
 * itself does. */
export function messageRows(all: Row[], runs: Run[], every: boolean): Row[] {
  const byId = new Map(runs.map(r => [r.run_id, r]));
  const replies = new Map<string, Row>();
  if (!every) for (const { row, reply, ended } of saidInReplies(all)) {
    const run = row.runId ? byId.get(row.runId) : undefined;
    if (!run || ended || !unfinishedRun(run)) replies.set(reply, row);
  }
  const kept = new Set(replies.values());
  return all.filter(row => {
    switch (row.kind) {
      case "user": case "shown": case "results": return true;
      case "agent": return every ? !!row.text.trim() : kept.has(row);
      case "run_ended": return endNeeded(row, byId.get(row.runId));
      default: return false;
    }
  });
}

/** The things a row puts on screen, by the item each came from. The same
 * pictures can be grouped differently once the steps between them are gone. */
export const rowKeys = (row: Row): string[] => row.kind === "results" ? row.items.map(i => i.key) : [row.key];

/** `rows` up to where the chat carries on: not its last ones again. */
export function beforeThose(rows: Row[], onScreen: ReadonlySet<string>): Row[] {
  return rows.slice(0, rows.findLastIndex(r => !rowKeys(r).every(k => onScreen.has(k))) + 1);
}

/** Every message from `from` up to `to`. */
export interface Held {
  items: TimelineItem[];
  /** Where to read on from; absent once the start is held. */
  from?: number;
  to: number;
  /** The conversation as it was when last taken from. */
  seen: TimelineState;
}

/** `held` with what the conversation on screen has gained since. After a gap
 * the phone holds only the newest page, so what is between the two is read
 * first (`missing`), and nothing is shown as if it followed on. */
export function follow(held: Held | null, timeline: TimelineState): Held {
  if (held?.seen === timeline) return held;
  const first = timeline.items[0]?.seq ?? 0;
  // Until its page is read there may be a gap inside what the phone holds, so
  // that is shown but not built on.
  const whole = held?.seen.loaded ? held : null;
  if (whole && (!timeline.loaded || first > whole.to)) return whole;
  const items = timeline.items.filter(isMessage);
  const to = (timeline.items.at(-1)?.seq ?? 0) + 1;
  const from = timeline.hasMore ? first : undefined;
  if (!whole) return { items, from, to, seen: timeline };
  return { items: mergeTimeline(whole.items, items), from: earliest(whole.from, from), to: Math.max(whole.to, to), seen: timeline };
}

/** Where the newest page starts when it doesn't reach what is held. */
export function missing(held: Held, timeline: TimelineState): number | undefined {
  const first = timeline.items[0]?.seq;
  return held.seen.loaded && timeline.loaded && first !== undefined && first > held.to ? first : undefined;
}

export type Page = { items: TimelineItem[]; next?: number };

export const older = (held: Held, page: Page): Held =>
  ({ ...held, items: mergeTimeline(held.items, page.items), from: earliest(held.from, page.next) });

/** `page` runs from `to`, or before it, up to where the newest page starts. */
export const filled = (held: Held, page: Page, start: number): Held =>
  ({ ...held, items: mergeTimeline(held.items, page.items), to: Math.max(held.to, start), ...(page.next === undefined && { from: undefined }) });

const earliest = (a: number | undefined, b: number | undefined) => a === undefined || b === undefined ? undefined : Math.min(a, b);
