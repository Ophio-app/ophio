// SPDX-License-Identifier: Apache-2.0
//
// The line under a chat's or task's title in a list: what it asks, what it is
// doing now, why it failed or what it came to. One that waits for an answer
// has the question mark in front and stands out, so it is found in a long
// list without opening anything.

import type { ReactNode } from "react";
import { shallowEqual, useHost } from "../../app/context";
import { StatusMark } from "../../design/StatusMark";
import type { Task } from "../../protocol/types";
import { useStore } from "../../state/store";
import { answeringStore, askKey } from "./answering";
import { isAsking, useNeeds, waitingFromChat } from "./needsYou";
import { setAsideStore } from "./setAside";
import { taskStand, type StandKind } from "./stand";
import "./standing.css";

export interface Standing {
  kind: StandKind;
  text: string;
  /** Further questions, or things left, beyond the one in `text`. */
  more: number;
  /** Its question, or that of a task it started, is still the person's to answer. */
  asking: boolean;
}

/** Where `task` stands, with what the person did about its question on this
 * device: answered just now, or skipped. */
export function useStanding(task: Task): Standing | null {
  const run = useHost((s) => {
    const id = task.current_run ?? "", known = s.runs[id];
    return known ? askKey(known) : id;
  });
  const skipped = useStore(setAsideStore(), (all) => run in all);
  const sent = useStore(answeringStore(), (all) => all[run]?.sent !== undefined);
  const now = useNeeds((s): Standing | null => {
    const stand = taskStand(s, s.tasks[task.task_id] ?? task);
    if (stand?.kind === "asks" && isAsking(s, task.task_id)) return { ...stand, asking: true };
    // A chat with nothing to ask itself says what a task it started waits for.
    const started = task.conversation && stand?.kind !== "blocked" ? waitingFromChat(s, task.task_id) : undefined;
    if (started) return { kind: "waits", text: started.asks ? `“${started.task.title}” asks: ${started.asks.ask}` : `“${started.task.title}” needs you`, more: started.more, asking: true };
    return stand && { ...stand, asking: false };
  }, shallowEqual);
  if (!now || now.kind !== "asks" || task.state === "archived") return now;
  if (sent) return { kind: "waits", text: "Your answer is on its way", more: 0, asking: false };
  return skipped ? { ...now, text: `You skipped: ${now.text}`, more: 0 } : now;
}

/** `where` names its project first, in a list of several. `mark` is the row's
 * state where it has no place of its own, so it never stands alone on a line. */
export function StandingLine({ standing, where, mark }: { standing: Standing | null; where?: string; mark?: ReactNode }) {
  const { kind, text, more, asking } = standing ?? { kind: "result", text: "", more: 0, asking: false };
  return (
    <span className={`standing${asking ? " standing--asks" : ""}`}>
      {asking && <><StatusMark kind="question" label="Asks you" />{" "}</>}
      {!asking && mark && <>{mark}{" "}</>}
      {where && <span className="standing__where"><bdi>{where}</bdi>{text && " · "}</span>}
      {text}
      {more > 0 && <span className="standing__more"> {kind === "asks" ? `and ${more} more ${more === 1 ? "question" : "questions"}` : `and ${more} more`}</span>}
    </span>
  );
}
