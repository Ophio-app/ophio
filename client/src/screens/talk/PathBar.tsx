// SPDX-License-Identifier: Apache-2.0
//
// Around a chat's steps in Summary mode: the conversation they come from kept
// up to date while it isn't shown, and, while it is, the way back to what
// needs the person or on to what else does.

import { ArrowRight, Check } from "lucide-react";
import { useEffect, useId, useRef } from "react";
import { shallowEqual, useApp, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import type { Run, Task } from "../../protocol/types";
import { isTaskRunning, type HostState } from "../../state/projection";
import { needsYou, useNeeds } from "../work/needsYou";
import { bringBack } from "../work/setAside";
import { fromChatId } from "./fromChat";
import { withoutStep } from "./path";
import { useFollowTimeline } from "./useFollowTimeline";
import "./oneAtATime.css";

export function PathTimeline({ chat, run }: { chat: Task; run: Run | null }) {
  const { error, load } = useFollowTimeline(chat.task_id, run?.ended_at != null ? run.run_id : null);
  if (!error) return null;
  return <Notice tone="warn" title="Couldn’t load the conversation" action={<Button size="sm" onClick={() => void load(false)}>Try again</Button>}>{error.text}</Notice>;
}

/** Every step is settled: said once, with what else needs the person, if
 * anything does. Otherwise they can close the app. */
export function PathDone({ chat, skipped }: { chat: Task; skipped: string[] }) {
  const { ui } = useApp();
  const next = useNeeds((s) => nextNeed(s, chat.task_id), shallowEqual);
  const running = useHost((s) => isTaskRunning(s, chat));
  // Something about this very chat that only the conversation can settle.
  const here = next?.taskId === chat.task_id;
  const heading = useRef<HTMLHeadingElement>(null), id = useId();
  // The button that settled the last step is gone.
  useEffect(() => { if (document.activeElement === document.body) heading.current?.focus({ preventScroll: true }); }, []);
  return (
    <section className="path-done" aria-labelledby={id}>
      {!here && <Check aria-hidden className="path-done__mark" strokeWidth={2.4} />}
      <h2 ref={heading} id={id} tabIndex={-1} className="path-done__title">{here ? "This chat still needs you" : next ? "That’s everything here" : "That’s everything"}</h2>
      <p className="path-done__line" role="status">{here ? "See the conversation to settle it." : running ? next ? "The agent is working. Meanwhile, something else needs you." : "The agent is working. Its reply will show up here." : next ? "Something else needs you." : "Nothing else needs you."}</p>
      {next && !here && <Button block variant="primary" icon={ArrowRight} onClick={() => ui.openTask(next.projectId, next.taskId)}>
        <span className="path-done__next">{next.title}</span></Button>}
      <Skipped keys={skipped} />
    </section>
  );
}

function Skipped({ keys, onShow }: { keys: string[]; onShow?: () => void }) {
  if (!keys.length) return null;
  return <Button size="sm" variant="quiet" onClick={() => { bringBack(keys); onShow?.(); }}>Show what you skipped</Button>;
}

/** Above the message box while the conversation shows. */
export function PathBar({ waiting, skipped, onBack }: {
  /** Decisions still open in this chat. */
  waiting: number;
  skipped: string[];
  onBack: () => void;
}) {
  if (!waiting && !skipped.length) return null;
  return <div className="path-bar">
    {waiting ? <Button block variant="primary" onClick={onBack}>{waiting === 1 ? "1 thing needs you" : `${waiting} things need you`}</Button>
      : <Skipped keys={skipped} onShow={onBack} />}
  </div>;
}

/** What else needs the person: the chat it is settled in, or the task. What
 * this chat's own work needs comes first, where none of its steps said so. */
export function nextNeed(s: HostState, chatId: string): { projectId: string; taskId: string; title: string } | null {
  const chat = s.tasks[chatId], left = chat?.conversation ? withoutStep(s, chat) : null;
  if (left) return { projectId: left.project_id, taskId: left.task_id, title: left.title };
  const n = needsYou(s);
  for (const task of [...n.requests.map((r) => s.tasks[r.task_id!]), ...n.asks.map((a) => a.task)]) {
    if (!task) continue;
    const from = s.tasks[fromChatId(task) ?? ""];
    const at = from?.conversation && from.state !== "archived" ? from : task;
    if (at.task_id !== chatId) return { projectId: at.project_id, taskId: at.task_id, title: at.title };
  }
  return null;
}
