// SPDX-License-Identifier: Apache-2.0
import { ChevronRight, Square, Target, X } from "lucide-react";
import { useState } from "react";
import { describeError, useApp, useCommand, useLink, useUi } from "../../app/context";
import { IconButton } from "../../design/Button";
import type { Tone } from "../../design/Chip";
import { Sheet } from "../../design/Sheet";
import { StatusMark } from "../../design/StatusMark";
import { toast } from "../../design/Toast";
import { commandResult } from "../../host/commandResult";
import { settle } from "../../host/expected";
import type { ChatGoal, GoalState, Task } from "../../protocol/types";
import { useMay } from "../../shell/NotAllowed";
import { goalMayStop } from "./goal";
import { Judges } from "./Judges";
import { updateAction } from "../../app/updates";

const STATUS: Record<GoalState, string> = {
  working: "Working on the goal",
  checking: "Checking whether it’s done",
  done: "Goal done",
  unable: "On hold",
  stopped: "Goal stopped",
};

export const goalResultId = (taskId: string, goal: ChatGoal) => `${taskId}/${goal.started_at}/${goal.state}`;

export function GoalDetails({ taskId, goal, onClose }: { taskId: string; goal: ChatGoal; onClose: () => void }) {
  return (
    <Sheet open title={STATUS[goal.state]} className="goal-details" onClose={onClose}>
      {goal.note && <p dir="auto">{goal.note}</p>}
      {goal.state === "unable" && <p>The goal carries on when you reply.</p>}
      {!!goal.judged?.judges.length && <Judges round={goal.judged} taskId={taskId} full />}
      <h3>Original goal</h3>
      <p dir="auto">{goal.text}</p>
    </Sheet>
  );
}

/** The state under a chat's name while its goal can still be worked on: one
 * mark for the goal and its reply together. */
export function goalBadge(goal: ChatGoal): { label: string; tone: Tone } {
  return { label: STATUS[goal.state], tone: "accent" };
}

/** Whether the goal's turn ended in a way Ophio couldn't confirm: it isn't
 * being worked on until the person checks it in What happened. */
const unchecked = (task: Task, goal: ChatGoal) => task.state === "reconciliation_required" && task.attention_count > 0
  && (goal.state === "working" || goal.state === "checking");

/** Whether an agent is on the goal now, as far as the computer knows. */
export const goalActive = (task: Task, goal: ChatGoal) => (goal.state === "working" || goal.state === "checking") && !unchecked(task, goal);

/** Stops the goal and the reply it is on, where a chat's Stop is. It shows
 * as asked for on the tap, and as stopped once the computer agrees. */
export function StopGoal({ task, goal, className = "" }: { task: Task; goal: ChatGoal; className?: string }) {
  const { session, profile, ui } = useApp();
  const execute = useCommand();
  const online = useLink().state === "online";
  const allowed = useMay("tasks");
  const id = task.task_id;
  const state = session.state;
  const stopping = goal.state === "stopped" && goalMayStop(state.base().tasks[id]?.goal);

  const stop = async () => {
    // A concurrent finish wins over this overlay.
    if (!goalMayStop(state.get().tasks[id]?.goal)) return;
    const pending = (g: ChatGoal | undefined): g is ChatGoal => g?.started_at === goal.started_at && goalMayStop(g);
    const drop = state.expect((s) => {
      const current = s.tasks[id];
      if (!current || !pending(current.goal)) return s;
      return { ...s, tasks: { ...s.tasks, [id]: { ...current, goal: { ...current.goal, state: "stopped" } } } };
    });
    try {
      const receipt = await execute({ command: "stop_task", task_id: id }, { label: "Stop goal" });
      if (!receipt) { drop(); return; }
      if (pending(state.base().tasks[id]?.goal)) await commandResult(session, receipt);
      settle(state, drop, (s) => !pending(s.tasks[id]?.goal));
    } catch (e) {
      drop();
      toast(describeError(e, profile.name), { tone: "stop", action: updateAction(e, ui) });
    }
  };

  return (
    <div className={`named-stop named-stop--icon ${className}`}>
      <IconButton icon={Square} variant="stop" size="lg" className="intervention named-stop__icon"
        label={stopping ? "Stopping goal…" : "Stop goal"} aria-busy={stopping || undefined}
        disabled={stopping || !online || !allowed} onClick={() => void stop()} />
    </div>
  );
}

/**
 * The goal under the chat's name, only once it needs a look: done, on hold
 * until the person replies, or waiting for them to check what happened. While
 * it is worked on, the header's mark and Stop say so, and ⋯ has the goal; one
 * the person stopped needs no row to tell them.
 */
export function GoalLine({ task, goal }: { task: Task; goal: ChatGoal }) {
  const { ui } = useApp();
  const resultId = goalResultId(task.task_id, goal);
  const dismissed = useUi(s => s.dismissedGoals.includes(resultId));
  const [open, setOpen] = useState(false);
  if (unchecked(task, goal)) return (
    <div className="chat-goal" role="group" aria-label="Goal">
      <Target className="chat-goal__icon" aria-hidden strokeWidth={2.1} />
      <p className="chat-goal__status" role="status">Waiting for you to check what happened</p>
    </div>
  );
  const held = goal.state === "unable";
  if (!held && (goal.state !== "done" || dismissed)) return null;
  const dismiss = () => ui.set(s => ({ ...s, dismissedGoals: [...s.dismissedGoals, resultId].slice(-100) }));
  return (
    <div className="chat-goal chat-goal--summary" role="group" aria-label="Goal">
      <button type="button" className="chat-goal__open" aria-haspopup="dialog" onClick={() => setOpen(true)}>
        <span aria-live="polite" className="chat-goal__result">
          <StatusMark kind={held ? "paused" : "done"} label={STATUS[goal.state]} showLabel />
        </span>
        {held && <span className="chat-goal__carry">Reply to continue</span>}
        <ChevronRight aria-hidden />
      </button>
      {open && <GoalDetails taskId={task.task_id} goal={goal} onClose={() => setOpen(false)} />}
      {!held && <IconButton icon={X} label="Dismiss goal summary" onClick={dismiss} />}
    </div>
  );
}
