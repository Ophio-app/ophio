// SPDX-License-Identifier: Apache-2.0
import { CircleX, Clock } from "lucide-react";
import { useEffect, useState } from "react";
import { describeError, shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { helpersFinishing, leftRunning, stillFinishing } from "../../state/projection";
import { Button } from "../../design/Button";
import { commandResult } from "../../host/commandResult";
import { settle } from "../../host/expected";
import type { HostState } from "../../state/projection";
import { PutBack } from "../work/RetryRequest";
import type { ReceiptRequest } from "../work/receiptRequests";
import { StillRunning } from "../work/StillRunning";
import { useUnconfirmedCommand } from "../work/shared";
import { StateLine } from "../../design/StateLine";
import { CHAT_REPLY_BESIDE_FEATURE, leftWords, repliesBeside } from "./intent";

const HELD = {
  turn: "Held until this turn ends",
  helpers: "Held until helpers finish",
  leftovers: "Held until what the last reply started ends",
} as const;

/** How long a message the agent takes at once may still be on its way to it.
 * One it hasn't taken by then really waits. */
const ON_ITS_WAY_MS = 4000;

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
  const left = useHost((s) => {
    const run = s.runs[s.tasks[taskId]?.current_run ?? ""];
    return run && stillFinishing(run) ? { runId: run.run_id, ...leftRunning(run) } : null;
  }, shallowEqual);
  const at = useHost((s) => heldItem(s, taskId, messageSeq)?.at ?? 0);
  const [onItsWay, setOnItsWay] = useState(() => Date.now() - at < ON_ITS_WAY_MS);
  useEffect(() => {
    if (!onItsWay) return;
    const timer = setTimeout(() => setOnItsWay(false), ON_ITS_WAY_MS);
    return () => clearTimeout(timer);
  }, [onItsWay]);
  const beside = useHost((s) => !!s.capabilities?.features.includes(CHAT_REPLY_BESIDE_FEATURE)
    && !!s.tasks[taskId] && repliesBeside(s.tasks[taskId], s.runs[s.tasks[taskId].current_run ?? ""] ?? null) === "now");
  const agent = useHost((s) => s.harnesses.find((h) => h.kind === s.tasks[taskId]?.harness)?.display_name) ?? "The agent";
  const [stillRunning, setStillRunning] = useState<string | null>(null);
  const canCancel = useHost((s) => s.grants?.tasks === true && s.caughtUp && s.harnesses.find((h) => h.kind === s.tasks[taskId]?.harness)?.capabilities.cancel_queued_message?.state === "available");
  const uncertain = useUnconfirmedCommand((c) => c.command === "cancel_message" && c.task_id === taskId && c.message_seq === messageSeq);
  const [error, setError] = useState<string | null>(null);
  // The message leaves its hold at the tap, as Stop does, and reads as
  // cancelling until the computer has done it: until then it may still be
  // delivered. If the computer refuses, or this phone can't learn the outcome,
  // it goes back to held with the reason beside it.
  const [cancelling, setCancelling] = useState(false);
  const cancel = async () => {
    const state = session.state;
    if (!stillHeld(state.get(), taskId, messageSeq)) return;
    setError(null);
    setCancelling(true);
    const drop = state.expect((s) => asCancelled(s, taskId, messageSeq));
    try {
      const receipt = await session.command({ command: "cancel_message", task_id: taskId, message_seq: messageSeq }, { label: "Cancel held message" });
      await commandResult(session, receipt);
      settle(state, drop, (s) => !stillHeld(s, taskId, messageSeq));
    } catch (e) { drop(); setError(describeError(e, profile.name)); }
    finally { setCancelling(false); }
  };
  const pending = cancelling && delivery === "cancelled";
  if (delivery === "queued_for_boundary" && beside && onItsWay && !error) return <StateLine phase="sending" className="talk-user__state" />;
  return <div className="talk-held">
    <p className="stateline talk-user__state" role="status">
      {delivery === "cancelled" && !pending ? <CircleX aria-hidden /> : <Clock aria-hidden />}
      <span>{delivery === "queued_for_boundary" ? left?.left ? `Held until ${leftWords(left, null).until}` : HELD[waitsFor] : pending ? "Cancelling…" : withdrawn ? "Withdrawn by Stop · not sent" : revoked ? "Withdrawn when its chat lost access · not sent" : "Cancelled before delivery"}</span>
    </p>
    {delivery === "queued_for_boundary" && !!left?.left && <Button size="sm" variant="quiet" aria-label="Show what is still running" onClick={() => setStillRunning(left.runId)}>Show</Button>}
    {task && stillRunning && <StillRunning open onClose={() => setStillRunning(null)} task={task} runId={stillRunning} agent={agent} sent />}
    {delivery === "queued_for_boundary" && canCancel && <Button size="sm" variant="quiet" disabled={!online || uncertain} onClick={() => void cancel()}>Cancel</Button>}
    {delivery === "cancelled" && withdrawn && task && <PutBack task={task} request={request} noteClassName="talk-held__note" size="sm" variant="quiet" />}
    {error && <p className="talk-held__error" role="alert">{error}</p>}
  </div>;
}
