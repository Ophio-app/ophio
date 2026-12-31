// SPDX-License-Identifier: Apache-2.0
//
// Items that ask for nothing but to have been seen: a reply read, a result
// looked at, a report put away. Each leaves its list, and its count, as soon
// as this device has dealt with it; one the computer refuses comes back.

import type { HostSession } from "../host/session";
import { settle } from "../host/expected";
import type { CommandReceipt } from "../protocol/types";

/**
 * Shows the item as dealt with while `send` tells the computer. `send` either
 * throws or returns null when it didn't go through, as `useCommand` does.
 */
export async function putAway(session: HostSession, attentionId: string, send: () => Promise<CommandReceipt | null>): Promise<CommandReceipt | null> {
  const at = Date.now();
  const drop = session.state.expect((s) => {
    const item = s.attention[attentionId];
    return item && item.resolved_at === null
      ? { ...s, attention: { ...s.attention, [attentionId]: { ...item, resolved_at: at } } } : s;
  });
  try {
    const receipt = await send();
    if (receipt) settle(session.state, drop, (s) => s.attention[attentionId]?.resolved_at !== null);
    else drop();
    return receipt;
  } catch (error) {
    drop();
    throw error;
  }
}

/** Marks an item seen, which isn't a tap: no haptic and no toast. */
export const markSeen = (session: HostSession, attentionId: string, label: string): Promise<CommandReceipt | null> =>
  putAway(session, attentionId, () => session.command({ command: "acknowledge_attention", attention_id: attentionId }, { label }));
