// SPDX-License-Identifier: Apache-2.0
//
// Renaming a task or a conversation: its title, saved on this device until
// the computer has it, and sent against the title it replaces.

import { useEffect, useState } from "react";
import { useApp, useCommand, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { settle } from "../../host/expected";
import type { Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { useLocalText } from "./local";
import { CommandFeedback, useCanWork, useUnconfirmedCommand } from "./shared";

/** Keep agent steps and other edits as they arrive. A different title from
 * the computer always wins, even if the command hasn't answered yet. */
function asRenamed(task: Task, title: string) {
  let previous: HostState["tasks"] | undefined;
  let tasks: HostState["tasks"];
  return (s: HostState): HostState => {
    const current = s.tasks[task.task_id];
    if (current?.title !== task.title || current.title === title) return s;
    if (previous !== s.tasks) {
      previous = s.tasks;
      tasks = { ...s.tasks, [task.task_id]: { ...current, title } };
    }
    return { ...s, tasks };
  };
}

/** Rename, on its own, for the task or conversation open in Talk. */
export function RenameSheet({ task: opened, onClose }: { task: Task; onClose: () => void }) {
  // The title as it was when the sheet opened, which the rename replaces.
  const [task] = useState(opened);
  const { profile, session } = useApp();
  const send = useCommand();
  const can = useCanWork();
  const uncertain = useUnconfirmedCommand((c) => "task_id" in c && c.task_id === task.task_id);
  const current = useHost(() => session.state.base().tasks[task.task_id]?.title);
  const [title, setTitle, saved] = useLocalText(`${profile.profileId}.rename.${task.task_id}`, task.title);
  const [phase, setPhase] = useState<"editing" | "sending" | "done">("editing");
  const pending = phase === "sending";
  const noun = task.conversation ? "conversation" : "task";
  // Close only this rename, not a different sheet opened while it was away.
  useEffect(() => { if (phase === "done" || opened.task_id !== task.task_id) onClose(); }, [phase, opened.task_id, task.task_id, onClose]);
  const save = async () => {
    setPhase("sending");
    const next = title.trim();
    const drop = session.state.expect(asRenamed(task, next));
    const r = await send(
      { command: "rename_task", task_id: task.task_id, title: next, expected_title: task.title },
      {
        label: `Rename ${noun}`,
        // A computer that predates expected_title fences by this.
        expectedRevision: task.revision,
      },
    );
    if (r) settle(session.state, drop, (s) => next === task.title || s.tasks[task.task_id]?.title !== task.title);
    else drop();
    setPhase(r ? "done" : "editing");
  };
  // Step aside immediately. On refusal the same draft comes back, unless the
  // person has moved on. Don't hide the only copy of an unsaved draft.
  return (
    <Sheet open={phase === "editing" || (pending && !saved)} onClose={onClose} className="work-sheet" title={task.conversation ? "Rename conversation" : "Rename task"} subtitle={task.title}>
      <div className="work-stack">
        {current && current !== task.title && !pending && (
          <Notice tone="unknown">
            This {noun} is now called “{current}” on the computer. Close this sheet and rename it again if you still want to.
          </Notice>
        )}
        <TextField label={task.conversation ? "Conversation title" : "Task title"} value={title} onChange={setTitle} maxLength={240} disabled={pending} />
        {!saved && <Notice tone="stop">Not saved on this device. Keep this sheet open.</Notice>}
        <Button variant="primary" pending={pending} disabled={!can || uncertain || !title.trim() || current !== task.title} onClick={() => void save()}>
          Save title
        </Button>
        <CommandFeedback match={(c) => "task_id" in c && c.task_id === task.task_id && c.command === "rename_task"} />
      </div>
    </Sheet>
  );
}
