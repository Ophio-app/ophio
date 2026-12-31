// SPDX-License-Identifier: Apache-2.0
//
// The tasks a chat started that aren't finished with, under its latest reply:
// what each is doing or asks, a tap from the task, and that its result comes
// back here. Those that ended are reported by the chat itself, and those its
// latest reply started are on that reply's own card.

import { ChevronRight } from "lucide-react";
import { useId, useState } from "react";
import { shallowEqual, useHost } from "../../app/context";
import { StatusBadge } from "../../design/StatusMark";
import type { Run, Task } from "../../protocol/types";
import { isActiveTask, type HostState } from "../../state/projection";
import { latestRun } from "../work/logic";
import { needsYouIn, useNeeds } from "../work/needsYou";
import { taskStand } from "../work/stand";
import { StandingLine, useStanding } from "../work/Standing";
import { useOpenTask } from "../work/shared";
import { taskRowBadge } from "./TaskBar";
import "./turnNow.css";

const SHOWN = 3;

const NONE: Task[] = [];

/** The chat's own tasks still under way, and those that ended by asking
 * something its latest reply didn't pass on. What waits for the person is
 * first. */
export function goingFrom(s: HostState, chat: Task, latest: Run | undefined): Task[] {
  const passedOn = new Set(latest?.reported?.map((r) => r.run_id));
  const asks = new Set(needsYouIn(s, chat.project_id).asks.map((a) => a.run.run_id).filter((id) => !passedOn.has(id)));
  const mine = Object.values(s.tasks).filter((t) => (t.from_chat === chat.task_id || t.origin?.chat === chat.task_id)
    && !(latest && t.origin?.run === latest.run_id) && (isActiveTask(t) || asks.has(t.current_run ?? "")));
  if (!mine.length) return NONE;
  return mine.sort((a, b) => Number(waits(s, b)) - Number(waits(s, a)) || b.updated_at - a.updated_at);
}
const waits = (s: HostState, t: Task) => !isActiveTask(t) || taskStand(s, t)?.kind === "blocked";

function heading(all: number, waiting: number): string {
  if (!waiting) return all === 1 ? "A task from this chat is still going" : `${all} tasks from this chat are still going`;
  if (waiting === all) return all === 1 ? "A task from this chat needs you" : `${all} tasks from this chat need you`;
  return `${waiting} of ${all} tasks from this chat ${waiting === 1 ? "needs" : "need"} you`;
}

export function ChatTasks({ chat, latest }: { chat: Task; latest: Run | undefined }) {
  const tasks = useNeeds((s) => goingFrom(s, chat, latest), shallowEqual);
  const waiting = useNeeds((s) => goingFrom(s, chat, latest).filter((t) => waits(s, t)).length);
  const [all, setAll] = useState(false);
  const id = useId();
  if (!tasks.length) return null;
  const shown = all ? tasks : tasks.slice(0, SHOWN);
  const going = tasks.length - waiting;
  return (
    <section className="chat-tasks" aria-labelledby={id}>
      <h2 id={id}>{heading(tasks.length, waiting)}</h2>
      <ul>{shown.map((t) => <li key={t.task_id}><GoingTask task={t} /></li>)}</ul>
      {tasks.length > shown.length && <button type="button" className="linklike" onClick={() => setAll(true)}>{tasks.length - shown.length} more</button>}
      {going > 0 && <p className="fine">{going === 1 ? "The result will show up here." : "Their results will show up here."}</p>}
    </section>
  );
}

function GoingTask({ task }: { task: Task }) {
  const open = useOpenTask();
  const run = useHost((s) => latestRun(task, s.runs));
  const standing = useStanding(task);
  const queue = useHost((s) => s.queues[task.project_id]);
  return (
    <button type="button" className="chat-tasks__row" onClick={() => open(task)}>
      <span className="chat-tasks__title">{task.title}</span>
      {!standing?.asking && <span className="chat-tasks__state"><StatusBadge {...taskRowBadge(task, run, queue, standing?.kind === "blocked" ? standing.text : null)} /></span>}
      {standing && <span className="chat-tasks__line"><StandingLine standing={standing} /></span>}
      <ChevronRight aria-hidden strokeWidth={2.1} />
    </button>
  );
}
