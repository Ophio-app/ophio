// SPDX-License-Identifier: Apache-2.0
//
// Continue for a task a restart cut off, wherever a list names it: one tap
// has the same agent check what is done and carry on.

import { Play } from "lucide-react";
import { useApp, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { cutOffTask, writerHoldState } from "../talk/intent";
import type { Task } from "../../protocol/types";
import { useCarryOn } from "./carryOn";
import { CARRY_ON } from "./outcome";
import { useCanWork } from "./shared";

export function ContinueCutOff({ task }: { task: Task }) {
  const { profile } = useApp();
  const can = useCanWork();
  const cut = useHost((s) => cutOffTask(s.tasks[task.task_id] ?? task, s.runs[task.current_run ?? ""]));
  const { hold, inDoubt, carrying, carry } = useCarryOn(task);
  if (!cut) return null;
  return <div className="work-continue">
    <Button variant="primary" icon={Play} pending={carrying} disabled={!can || inDoubt} onClick={() => void carry(CARRY_ON)}>Continue</Button>
    {inDoubt ? <p className="fine">Open the task to check the message first: it may already have reached {profile.name}.</p>
      : hold && <p className="fine">Continue waits in Next up. {writerHoldState(hold)}.</p>}
  </div>;
}
