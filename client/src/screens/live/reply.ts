// SPDX-License-Identifier: Apache-2.0
import type { CommandResult, TimelineItem } from "../../protocol/types";

export type Sent = Extract<CommandResult, { kind: "live_turn" }>;
export type Reply = { text: string } | { notice: string };

/** Only a completed run ends a reply: a complete prose message can precede
 * a tool call. For steering we also need the actual delivery boundary, not
 * just the updated status on the question, to exclude an earlier answer. */
export function replyTo(sent: Sent, items: TimelineItem[], steering: boolean): Reply | undefined {
  const { run_id, message_seq } = sent;
  const start = items.findLastIndex(i => i.seq === message_seq && i.run_id === run_id);
  const original = items[start]?.item;
  if (original?.kind !== "user_message") return;
  let delivery = original.delivery, after = steering ? -1 : start, end = -1;
  const check = { notice: "Check the conversation for the result or a decision." };
  for (let i = start + 1; i < items.length; i++) {
    const { run_id: run, item } = items[i]!;
    if (item.kind === "user_message" || item.kind === "run_started" && item.run_id !== run_id)
      return { notice: "Another message took over. See the conversation for replies." };
    if (run !== run_id) continue;
    if (item.kind === "delivery" && item.message_seq === message_seq) {
      delivery = item.state;
      if (delivery === "native_delivered") after = i;
    }
    if (item.kind === "approval") return check;
    if (item.kind === "run_ended" && item.run_id === run_id) {
      if (item.state !== "completed") return check;
      end = i;
    }
  }
  if (["failed", "cancelled", "unknown"].includes(delivery)) return { notice: "Delivery wasn’t confirmed. Check the conversation before asking again." };
  if (end < 0) return;
  if (delivery !== "native_delivered" || after < 0) return check;
  for (let i = end - 1; i > after; i--) {
    const { run_id: run, item } = items[i]!;
    if (run !== run_id) continue;
    if (item.kind === "activity") return check; // No answer after the last tool call.
    if (item.kind !== "agent_message" || item.partial) continue;
    const text = completeText(items, i, after);
    return text?.trim() ? { text } : check;
  }
  return check;
}

/** The last chunk can be empty. Accept only contiguous UTF-8 offsets in the
 * same message, and never read a continuation of a pre-delivery message. */
function completeText(items: TimelineItem[], index: number, after: number): string | undefined {
  const { item, run_id } = items[index]!;
  if (item.kind !== "agent_message") return;
  let offset = item.text_offset ?? 0;
  if (!item.message_key) return offset === 0 ? item.text : undefined;
  const parts = [item.text];
  const encoder = new TextEncoder();
  for (let i = index - 1; i >= 0; i--) {
    const { item: part, run_id: run } = items[i]!;
    if (run !== run_id || part.kind !== "agent_message" || part.message_key !== item.message_key) continue;
    if (i <= after) return;
    if (offset === 0) continue; // A final correction may replace a streamed prefix.
    if (!part.partial || part.text_offset === undefined || part.text_offset + encoder.encode(part.text).length !== offset) return;
    parts.push(part.text);
    offset = part.text_offset;
  }
  return offset === 0 ? parts.reverse().join("") : undefined;
}

/** Speak a short answer, not a code dump, link target or long opaque value. */
export function spoken(text: string): string {
  const plain = text.slice(0, 8192)
    .replace(/```[\s\S]*?(?:```|$)/g, " Code is in the conversation. ")
    .replace(/!?(?:\[([^\]\n]*)\])\([^)]*\)/g, "$1")
    .replace(/https?:\/\/\S+|\b[\w-]{32,}\b/gi, "")
    .replace(/^\s*[#>*+-]+\s+/gm, "").replace(/[*_`~]/g, "").replace(/\s+/g, " ").trim();
  if (plain.length <= 500) return plain;
  const short = plain.slice(0, 470).replace(/\s+\S*$/, "");
  const end = Math.max(short.lastIndexOf(". "), short.lastIndexOf("? "), short.lastIndexOf("! "));
  return `${end > 160 ? short.slice(0, end + 1) : short + "…"} More in the conversation.`;
}
