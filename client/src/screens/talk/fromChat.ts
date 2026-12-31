// SPDX-License-Identifier: Apache-2.0
//
// Where a task came from, when it came from a chat: a card's Start, or Turn
// into a task. Tasks lists it with the chat's name, and the task's heading
// has the way back to the chat.

import { useHost } from "../../app/context";
import type { Task } from "../../protocol/types";

/** The chat `task` was started from, by id; null when it wasn't. */
export const fromChatId = (task: Task): string | null => task.origin?.chat ?? task.from_chat ?? null;

/** The chat's name, or null once the computer no longer has it. */
export function useFromChat(task: Task): { chatId: string; title: string | null; projectId: string | null } | null {
  const id = fromChatId(task);
  const chat = useHost((s) => (id ? s.tasks[id] : undefined));
  if (!id) return null;
  return { chatId: id, title: chat?.title ?? null, projectId: chat?.project_id ?? null };
}

/** "From chat “Upload progress”", or "From a chat" once it is gone. */
export const fromChatLine = (title: string | null): string => (title ? `From chat “${title}”` : "From a chat");

// All suggestion cards see the same task snapshot. Index it once instead of
// scanning every project for each card and step on every streamed word.
const origins = new WeakMap<Record<string, Task>, Map<string, Task[]>>();
export function fromTurn(tasks: Record<string, Task>, run: string): Task[] {
  let byRun = origins.get(tasks);
  if (!byRun) {
    byRun = new Map<string, Task[]>();
    for (const task of Object.values(tasks)) {
      if (!task.origin) continue;
      const group = byRun.get(task.origin.run) ?? [];
      group.push(task);
      byRun.set(task.origin.run, group);
    }
    origins.set(tasks, byRun);
  }
  return byRun.get(run) ?? [];
}
