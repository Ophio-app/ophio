// SPDX-License-Identifier: Apache-2.0
import { Target } from "lucide-react";
import { describeError, useApp, useCommand, useLink } from "../../app/context";
import { Button } from "../../design/Button";
import { toast } from "../../design/Toast";
import { commandResult } from "../../host/commandResult";
import { settle } from "../../host/expected";
import type { ChatGoal, GoalState, Task } from "../../protocol/types";
import { useMay } from "../../shell/NotAllowed";
import { goalMayStop } from "./goal";
import { updateAction } from "../../app/updates";

const STATUS: Record<GoalState, string> = {
  working: "Working on the goal",
  checking: "Checking whether it’s done",
  done: "Goal done",
  unable: "On hold",
  stopped: "Stopped",
};

export function GoalLine({ task, goal }: { task: Task; goal: ChatGoal }) {
  const { session, profile, ui } = useApp();
  const execute = useCommand();
  const online = useLink().state === "online";
  const allowed = useMay("tasks");
  const id = task.task_id;
  const state = session.state;
  const stopping = goal.state === "stopped" && goalMayStop(state.base().tasks[id]?.goal);

  const stop = async () => {
    // Switch the line to “Stopping” immediately but only show “Stopped”
    // when the computer agrees. A concurrent finish wins over this overlay.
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

  // A turn whose end Ophio couldn't confirm waits for the person to check
  // it in What happened: the goal isn't being worked on meanwhile.
  const unchecked = task.state === "reconciliation_required" && task.attention_count > 0
    && (goal.state === "working" || goal.state === "checking");
  const label = stopping ? "Stopping goal…" : unchecked ? "Waiting for you to check what happened" : STATUS[goal.state];
  const note = !stopping && (goal.state === "done" || goal.state === "unable" || goal.state === "stopped") ? goal.note : undefined;
  return (
    <div className="chat-goal" role="group" aria-label="Goal">
      <Target className="chat-goal__icon" aria-hidden strokeWidth={2.1} />
      <div className="chat-goal__text">
        <p className="chat-goal__title">{goal.text.split(/\r?\n/, 1)[0]}</p>
        <p className="chat-goal__status" role="status">{label}{note && <>: {note}</>}
          {goal.state === "unable" && <span className="chat-goal__carry">The goal carries on when you reply.</span>}
        </p>
      </div>
      {goalMayStop(goal) && <Button size="sm" variant="quiet" disabled={!online || !allowed} onClick={() => void stop()}>Stop goal</Button>}
    </div>
  );
}
