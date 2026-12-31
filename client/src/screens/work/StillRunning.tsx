// SPDX-License-Identifier: Apache-2.0
//
// What a finished turn left running, opened from the line that says a message
// waits for it. The person sees what that is and can end it from here, rather
// than being sent to the task they are already reading.

import { useState } from "react";
import { shallowEqual, useHost, useLink } from "../../app/context";
import { Button } from "../../design/Button";
import { Sheet } from "../../design/Sheet";
import type { Task } from "../../protocol/types";
import { writerHold } from "../talk/intent";
import { ChildRow, liveChild } from "./AgentChildren";

/** @param sent the message is already on its way and waits by itself. */
export function StillRunning({ open, onClose, task, runId, agent, sent = false }: {
  open: boolean;
  onClose: () => void;
  task: Task;
  runId: string;
  agent: string;
  sent?: boolean;
}) {
  return (
    <Sheet open={open} onClose={onClose} title="Still running">
      {open && <Running task={task} runId={runId} agent={agent} sent={sent} onClose={onClose} />}
    </Sheet>
  );
}

function Running({ task, runId, agent, sent, onClose }: { task: Task; runId: string; agent: string; sent: boolean; onClose: () => void }) {
  const run = useHost((s) => s.runs[runId]);
  const held = useHost((s) => !!s.runs[runId] && (s.runs[runId]!.holds_writer || !!s.runs[runId]!.cleanup_pending));
  // Stopping the last of it can let the next task in Next up go first.
  const overtaken = useHost((s) => { const next = writerHold(s.projects[task.project_id]?.active_writer, s, task.task_id); return !!next?.task && next.task.task_id !== task.task_id; });
  const online = useLink().state === "online";
  // What was running when this opened stays listed once it ends, so a Stop
  // shows what came of it instead of its row disappearing.
  const [first] = useState(() => new Set(run?.children.filter(liveChild).map((c) => c.child_id)));
  const children = useHost((s) => s.runs[runId]?.children.filter((c) => liveChild(c) || first.has(c.child_id)) ?? [], shallowEqual);
  const live = children.filter(liveChild).length;
  const it = live === 1 ? "it" : "they";
  const Agent = agent[0]!.toUpperCase() + agent.slice(1);
  return (
    <div className="work-stack">
      <p role="status">{!held && overtaken
        ? `Everything has ended. Another task has started since, so ${sent ? "your message waits" : "a message you send will wait"} for that to finish.`
        : !held
        ? sent ? `Everything has ended, so your message is on its way to ${agent}.` : `Everything has ended. ${Agent} can take your message now.`
        : !live ? `${sent ? "Your message is waiting" : "Your message will wait"} until the computer confirms that everything has ended.`
        : `${Agent} started ${live === 1 ? "this" : "these"} and has finished its turn. ${sent ? "Your message waits" : "A message you send waits"} until ${it} ${live === 1 ? "ends" : "end"}. ${live === 1 ? "Stop it if you don’t need it." : "Stop any you don’t need."}`}</p>
      {!online && live > 0 && <p className="work-caption">You’re offline, so this may be out of date.</p>}
      {run && children.length > 0 && <ul className="agent-children__list">
        {children.map((child) => <ChildRow key={child.child_id} child={child} run={run} task={task} />)}
      </ul>}
      {!held && <Button variant="primary" onClick={onClose}>{sent ? "Done" : "Write your message"}</Button>}
    </div>
  );
}
