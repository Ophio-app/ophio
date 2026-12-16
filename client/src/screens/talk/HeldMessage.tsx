// SPDX-License-Identifier: Apache-2.0
import { CircleX, Clock } from "lucide-react";
import { useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { helpersFinishing, stillFinishing } from "../../state/projection";
import { Button } from "../../design/Button";
import { commandResult } from "../../host/commandResult";
import { settle } from "../../host/expected";
import type { HostState } from "../../state/projection";
import { PutBack } from "../work/RetryRequest";
import type { ReceiptRequest } from "../work/receiptRequests";
import { useUnconfirmedCommand } from "../work/shared";

const HELD = {
  turn: "Held until this turn ends",
  helpers: "Held until helpers finish",
  leftovers: "Held until what the last reply started ends",
} as const;

const heldItem = (s: HostState, taskId: string, seq: number) => s.timelines[taskId]?.items.find((i) => i.seq === seq);

/** Whether the computer, or what this phone expects of it, still holds the message. */
function stillHeld(s: HostState, taskId: string, seq: number): boolean {
  const it = heldItem(s, taskId, seq)?.item;
  return it?.kind === "user_message" && it.delivery === "queued_for_boundary";
}

function asCancelled(s: HostState, taskId: string, seq: number): HostState {
  const timeline = s.timelines[taskId];
  if (!timeline || !stillHeld(s, taskId, seq)) return s;
  const items = timeline.items.map((i) => i.seq === seq && i.item.kind === "user_message" ? { ...i, item: { ...i.item, delivery: "cancelled" as const } } : i);
  return { ...s, timelines: { ...s.timelines, [taskId]: { ...timeline, items } } };
}

/** `withdrawn`: Stop withdrew the message while it was held; it can go back to the composer.
 * `revoked`: it was withdrawn because the chat that sent it lost access. */
export function HeldMessage({ taskId, messageSeq, delivery, withdrawn, revoked, request }: { taskId: string; messageSeq: number; delivery: "queued_for_boundary" | "cancelled"; withdrawn: boolean; revoked: boolean; request: Pick<ReceiptRequest, "item"> }) {
  const { session, profile } = useApp();
  const task = useHost((s) => s.tasks[taskId]);
  const online = useLink().state === "online";
  // Sent after the reply ended: it waits for what that reply left running.
  const waitsFor = useHost((s) => {
    const run = s.runs[s.tasks[taskId]?.current_run ?? ""];
    return !run || !stillFinishing(run) ? "turn" : helpersFinishing(run) ? "helpers" : "leftovers";
  });
  const canCancel = useHost((s) => s.grants?.tasks === true && s.caughtUp && s.harnesses.find((h) => h.kind === s.tasks[taskId]?.harness)?.capabilities.cancel_queued_message?.state === "available");
  const uncertain = useUnconfirmedCommand((c) => c.command === "cancel_message" && c.task_id === taskId && c.message_seq === messageSeq);
  const [error, setError] = useState<string | null>(null);
  // The message shows as cancelled at the tap, as Stop does; if the computer
  // refuses, or this phone can't learn the outcome, it goes back to held with
  // the reason beside it.
  const cancel = async () => {
    const state = session.state;
    if (!stillHeld(state.get(), taskId, messageSeq)) return;
    setError(null);
    const drop = state.expect((s) => asCancelled(s, taskId, messageSeq));
    try {
      const receipt = await session.command({ command: "cancel_message", task_id: taskId, message_seq: messageSeq }, { label: "Cancel held message" });
      await commandResult(session, receipt);
      settle(state, drop, (s) => !stillHeld(s, taskId, messageSeq));
    } catch (e) { drop(); setError(describeError(e, profile.name)); }
  };
  return <div className="talk-held">
    <p className="stateline talk-user__state" role="status">
      {delivery === "cancelled" ? <CircleX aria-hidden /> : <Clock aria-hidden />}
      <span>{delivery === "queued_for_boundary" ? HELD[waitsFor] : withdrawn ? "Withdrawn by Stop · not sent" : revoked ? "Withdrawn when its chat lost access · not sent" : "Cancelled before delivery"}</span>
    </p>
    {delivery === "queued_for_boundary" && canCancel && <Button size="sm" variant="quiet" disabled={!online || uncertain} onClick={() => void cancel()}>Cancel</Button>}
    {delivery === "cancelled" && withdrawn && task && <PutBack task={task} request={request} noteClassName="talk-held__note" size="sm" variant="quiet" />}
    {error && <p className="talk-held__error" role="alert">{error}</p>}
  </div>;
}
