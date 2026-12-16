// SPDX-License-Identifier: Apache-2.0
import { useRef, useState, type RefObject } from "react";
import { ArrowUp, X } from "lucide-react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { Button, IconButton } from "../../design/Button";
import { TextArea } from "../../design/Field";
import { commandResult } from "../../host/commandResult";
import { CommandError, NotConnectedError, OutcomeUnknownError, type PendingCommand } from "../../host/session";
import { uuidv7 } from "../../protocol/ids";
import type { Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { useStore } from "../../state/store";
import { frameFresh } from "./lease";
import { inputBlocker } from "./readiness";
import { stopStore } from "./stops";
import { appendDictation, useDictation } from "./useDictation";
import type { Picture } from "./useMedia";
import "./liveCorrection.css";

const UPDATE = "Update the computer to correct the agent here. You can still pause or take over.";
const UNSUPPORTED = "This agent can’t take live corrections. Pause or take over instead.";
const UNKNOWN = "No confirmation yet. Check before sending again.";
const SENT = "Correction sent to the computer.";

/** Bound to what the person is watching. Never fall through to Talk’s
 * default delivery, which may send for the next turn or start another. */
function blocker(s: HostState, seen: Task, picture: Picture, watching: boolean, pending: PendingCommand[]) {
  const task = s.tasks[seen.task_id];
  const run = task?.current_run && s.runs[task.current_run];
  if (!watching || !s.caughtUp || !s.bootEpoch) return "Waiting for the live picture.";
  if (!task || !run || task.kind !== "computer_use" || task.conversation || task.target_id !== seen.target_id ||
    task.harness !== seen.harness || run.harness !== task.harness || run.task_id !== seen.task_id ||
    run.run_id !== seen.current_run || task.current_run !== run.run_id || run.chat_report || run.ended_at !== null ||
    task.state !== "working" || run.state !== "working") return "The agent isn’t working on this task now.";
  if (!s.grants?.tasks || !s.grants.computer_use || !s.grants.view || !s.grants.control_input)
    return "This phone doesn’t have permission to correct the agent.";
  const target = s.targets.find(t => t.target_id === task.target_id);
  const view = target && s.control[target.target_id];
  const lease = view?.lease, observation = view?.model_observation;
  if (!target || !view || view.target_id !== target.target_id || view.private_step ||
    view.input_state !== "agent" || lease?.state !== "active" || lease.boot_epoch !== s.bootEpoch ||
    lease.target_id !== target.target_id || lease.owner.kind !== "agent" || lease.owner.run_id !== run.run_id ||
    observation?.state !== "allowed" || observation.run_id !== run.run_id || observation.target_id !== target.target_id ||
    s.capabilities?.computer_use.state !== "available" || inputBlocker(s.capabilities, target, view, s.grants))
    return "The agent needs control of this display for live corrections.";
  if (pending.some(c => {
    const stage = s.commandStages[c.id]?.stage;
    if (stage === "failed" || stage === "observed" || c.phase === "rejected" || c.phase === "not_delivered") return false;
    const body = c.body;
    return body.command === "lock_desktop" ||
      (body.command === "stop_task" && body.task_id === task.task_id) ||
      ((body.command === "start_private_step" || body.command === "withdraw_observation" ||
        body.command === "pause_input" || body.command === "take_over") && body.target_id === target.target_id);
  })) return "Waiting for the computer to confirm control.";
  if (!picture.connected || !frameFresh(picture.at, Date.now()) || picture.revision !== target.geometry.revision)
    return "Waiting for the live picture.";
  if (!s.capabilities.features.includes("computer_correction_v1")) return UPDATE;
  const agent = s.harnesses.find(h => h.kind === run.harness);
  if (!agent || agent.integration !== "managed" || agent.capabilities.steer_running.state !== "available" ||
    agent.capabilities.computer_use_delegation.state !== "available") return UNSUPPORTED;
  return null;
}

export function LiveCorrection({ task, picture, watching }: {
  task: Task;
  picture: RefObject<Picture>;
  watching: boolean;
}) {
  const { session, profile } = useApp();
  const online = useLink().state === "online";
  const commands = useStore(session.commands, s => s);
  const stops = stopStore(session);
  const stopping = useStore(stops, s => s[task.task_id]);
  const check = (s: HostState, connected: boolean, pending: typeof commands, stop: typeof stopping) =>
    !connected ? "Reconnect to send a correction."
      : stop && stop.runId === task.current_run && stop.phase !== "refused" ? "Stop requested."
      : blocker(s, task, picture.current, watching && !document.hidden, Object.values(pending));
  const reason = useHost(s => check(s, online, commands, stopping));
  // Neither a stale frame nor a change between render and tap authorizes a
  // correction. The computer also checks this exact task revision at admission.
  const canSend = () => !check(session.state.get(), session.online, session.commands.get(), stops.get()[task.task_id]);
  const [text, setText] = useState("");
  const [feedback, setFeedback] = useState("");
  const [unknown, setUnknown] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const inFlight = useRef(false);
  const dictate = useDictation({
    label: "Dictate correction",
    disabled: !!reason || busy || !!unknown,
    canRecord: canSend,
    onText: words => { setText(before => appendDictation(before, words)); setFeedback(""); },
  });
  const send = async () => {
    if (inFlight.current || dictate.active() || !online || !text.trim()) return;
    if (!unknown && !canSend()) { setFeedback("The live picture or task changed. Review it before sending."); return; }
    inFlight.current = true;
    setBusy(true);
    const id = unknown ?? uuidv7();
    setFeedback(unknown ? "Checking delivery…" : "Sending correction…");
    let timeout: ReturnType<typeof setTimeout> | undefined;
    try {
      if (unknown) {
        // A check is only a read. A missing receipt is not a safe retry.
        const result = await session.query({ kind: "command_status", command_id: id }).catch(() => null);
        if (result?.receipt?.command_id !== id) throw new OutcomeUnknownError(id);
        const refusal = result.receipt.error ?? result.error;
        if (refusal && (result.receipt.status === "rejected" || result.stage === "failed"))
          throw new CommandError(refusal, null);
        if (refusal || result.stage !== "observed" || result.receipt.status === "rejected") throw new OutcomeUnknownError(id);
      } else {
        const late = new Promise<never>((_, reject) => { timeout = setTimeout(() => reject(new OutcomeUnknownError(id)), 8_000); });
        const receipt = await Promise.race([late, session.command({
          command: "send_message", task_id: task.task_id, delivery: "steer", text: text.trim(), bundle: null,
        }, { commandId: id, label: "Correct the agent", expectedRevision: task.revision })]);
        if (receipt.command_id !== id) throw new OutcomeUnknownError(id);
        await commandResult(session, receipt, { waitMs: 8_000 }).catch(error => {
          // An error can also accompany an uncertain execution. After
          // admission only a confirmed failure makes another send safe.
          if (session.state.get().commandStages[id]?.stage === "failed") throw error;
          throw new OutcomeUnknownError(id);
        });
      }
      setFeedback(SENT);
      setText("");
      setUnknown(null);
    } catch (error) {
      if ((!unknown && error instanceof NotConnectedError) || (error instanceof CommandError && error.error.code !== "outcome_unknown")) {
        setUnknown(null);
        setFeedback(describeError(error, profile.name));
      } else {
        setUnknown(id);
        setFeedback(UNKNOWN);
      }
    } finally {
      clearTimeout(timeout);
      inFlight.current = false;
      setBusy(false);
    }
  };

  if (reason && !text && !feedback) return reason === UNSUPPORTED || reason === UPDATE ? <p className="fine">{reason}</p> : null;
  const locked = busy || !!unknown || !!reason || dictate.busy;
  return <div className="live-correction">
    <div className="live-correction__row">
      <TextArea hideLabel label="Correction for the agent" placeholder="Correct the agent…" maxRows={3}
        value={appendDictation(text, dictate.preview)} readOnly={locked} autoComplete="off"
        onChange={value => { if (!locked) { setText(value); setFeedback(""); } }} />
      {unknown ? <>
        <Button size="sm" disabled={busy || !online} onClick={() => void send()}>Check</Button>
        <IconButton icon={X} label="Clear correction without sending again" disabled={busy}
          onClick={() => { setUnknown(null); setFeedback(""); setText(""); }} />
      </> : <>
        {dictate.button}
        <IconButton icon={ArrowUp} variant="primary" label="Send correction" disabled={locked || !text.trim()}
          onClick={() => void send()} />
      </>}
    </div>
    {dictate.status}
    <p className="fine" role="status">{feedback || (text && reason)}</p>
  </div>;
}
