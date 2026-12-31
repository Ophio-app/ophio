// SPDX-License-Identifier: Apache-2.0
//
// The questions chats and tasks ended with, answered here without opening
// them. The first is open with its answers; the rest are a line each, so a
// long list is read at a glance and any of them is one tap from an answer.
// One that was answered keeps its place, and says what happens next, until
// the person leaves the screen: nothing moves under their finger. A chat that
// only suggested work asks nothing here: its line leads to the cards there.

import { ChevronDown, ChevronRight } from "lucide-react";
import { useId, useLayoutEffect, useRef, useState } from "react";
import { shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { Age } from "../../design/Age";
import { Button } from "../../design/Button";
import { useHoldPlace } from "../../design/holdPlace";
import { StatusMark } from "../../design/StatusMark";
import { toast } from "../../design/Toast";
import type { Task } from "../../protocol/types";
import { useOnScreen } from "../../shell/Screen";
import { isTaskRunning, type HostState } from "../../state/projection";
import { useStore } from "../../state/store";
import { writerQueueLine } from "../talk/intent";
import { Answers } from "./Answers";
import { answeringStore, askKey } from "./answering";
import { useCarryOn } from "./carryOn";
import { asideKeys, needsYouIn, useNeeds, type Asking } from "./needsYou";
import { bringBack, setAside } from "./setAside";
import { messageWaits } from "./stand";
import "./questionsForYou.css";

/** More than this many are folded behind one button. */
const SHOWN = 6;

const runOf = (a: Asking) => askKey(a.run);

function skip(asks: Asking[], s: HostState): void {
  const ids = asks.flatMap((a) => asideKeys(s, a));
  setAside(ids);
  const chats = asks.every((a) => a.task.conversation);
  const where = asks.length === 1 ? (chats ? "its chat" : "its task") : chats ? "their chats" : "their chats and tasks";
  toast(`Skipped. You can still answer in ${where}.`, { action: { label: "Undo", run: () => bringBack(ids) } });
}

/** `projectId` null is every project; `where` names the computer and project
 * on each. `first` opens the newest one. */
export function QuestionsForYou({ projectId, where = false, first = false }: { projectId: string | null; where?: boolean; first?: boolean }) {
  const { asks, older } = useNeeds((s) => {
    const n = needsYouIn(s, projectId);
    return { asks: n.asks, older: n.older };
  }, (a, b) => shallowEqual(a.asks, b.asks) && shallowEqual(a.older, b.older));
  const recent = useAnswered(asks);
  const old = useAnswered(older);
  const [all, setAll] = useState(false);
  // What the person opened or closed themselves; until then, the first one
  // still to answer is open.
  const [chosen, setChosen] = useState<Record<string, boolean>>({});
  const open = (a: Asking, lead: boolean) => chosen[runOf(a)] ?? lead;
  // The one that opened by itself stays the open one while it waits: a newer
  // question never closes it as the person reads or answers.
  const led = useRef<string | undefined>(undefined);
  const next = first ? asks.find((a) => runOf(a) === led.current) ?? asks.find((a) => !a.suggests) : undefined;
  led.current = next && runOf(next);
  const { session } = useApp();
  const card = (a: Asking, still: boolean) => {
    if (a.suggests) return <SuggestsRow key={runOf(a)} asking={a} where={where} />;
    const on = open(a, a === next);
    return <QuestionCard key={runOf(a)} asking={a} answered={!still} where={where} open={on}
      onToggle={() => setChosen((c) => ({ ...c, [runOf(a)]: !on }))} />;
  };
  const shown = all || recent.length <= SHOWN + 1 ? recent : recent.slice(0, SHOWN);
  const waiting = new Set(asks), waitingOld = new Set(older);
  return <>
    {recent.length > 0 && <ul className="group asks" role="list" aria-label="Questions for you">
      {shown.map((a) => card(a, waiting.has(a)))}
      {shown.length < recent.length && <li><Button variant="quiet" block onClick={() => setAll(true)}>Show {recent.length - shown.length} more questions</Button></li>}
    </ul>}
    {old.length > 0 && <details className="group asks asks--older">
      <summary>{older.length === 1 ? "1 question" : `${older.length} questions`} from more than 3 days ago</summary>
      <ul role="list">{old.map((a) => card(a, waitingOld.has(a)))}</ul>
      {older.length > 1 && <div className="asks__foot"><Button size="sm" variant="quiet" onClick={() => skip(older, session.state.get())}>Skip all {older.length}</Button></div>}
    </details>}
  </>;
}

/** `asks`, with the ones answered since this screen was opened still where
 * they were. */
function useAnswered(asks: Asking[]): Asking[] {
  const here = useOnScreen();
  const answers = useStore(answeringStore(), (x) => x);
  const seen = useRef(new Map<string, Asking>());
  if (!here) seen.current.clear();
  for (const a of asks) seen.current.set(runOf(a), a);
  const left = new Set(asks.map(runOf));
  const kept = [...seen.current.values()].filter((a) => !left.has(runOf(a)) && answers[runOf(a)]?.sent !== undefined);
  return kept.length ? [...asks, ...kept].sort((a, b) => b.at - a.at || runOf(a).localeCompare(runOf(b))) : asks;
}

/** Which chat or task it is about, and when. */
function AskedFrom({ task, at, where }: { task: Task; at: number; where: boolean }) {
  const { profile } = useApp();
  const project = useHost((s) => s.projects[task.project_id]?.name);
  return <span>{where && <><bdi>{profile.name}</bdi>{project ? ` · ${project}` : ""} · </>}{task.title} · <Age at={at} suffix=" ago" /></span>;
}

function SuggestsRow({ asking, where }: { asking: Asking; where: boolean }) {
  const { ui } = useApp();
  const task = useHost((s) => s.tasks[asking.task.task_id]) ?? asking.task;
  return (
    <li className="asks__item">
      <button type="button" className="asks__head" onClick={() => ui.openTask(task.project_id, task.task_id)}>
        <span className="asks__words">
          <span className="asks__from"><StatusMark kind="question" label="Suggested work" /><AskedFrom task={task} at={asking.at} where={where} /></span>
          <span className="asks__line">{asking.questions[0]!.ask}</span>
        </span>
        <ChevronRight className="asks__chevron" aria-hidden />
      </button>
    </li>
  );
}

function QuestionCard({ asking, answered, where, open, onToggle }: { asking: Asking; answered: boolean; where: boolean; open: boolean; onToggle: () => void }) {
  const { profile, ui, session } = useApp();
  const id = useId();
  const task = useHost((s) => s.tasks[asking.task.task_id]) ?? asking.task;
  const online = useLink().state === "online";
  const may = useHost((s) => s.grants?.tasks !== false);
  const { hold, inDoubt, carry } = useCarryOn(task, true);
  const [question, ...rest] = asking.questions;
  const shown = open || answered;
  const row = useRef<HTMLLIElement>(null);
  useHoldPlace(row, shown);
  // The answers close up as one is sent: what says so stays in view when the
  // question began above it.
  const wasAnswered = useRef(answered);
  useLayoutEffect(() => {
    if (answered && !wasAnswered.current) row.current?.scrollIntoView?.({ block: "nearest" });
    wasAnswered.current = answered;
  }, [answered]);
  const why = !online ? `${profile.name} isn’t connected, so an answer can’t be sent yet.`
    : !may ? `This phone isn’t allowed to answer on ${profile.name}.`
    : inDoubt ? "Your last message here may not have arrived. Open it to check before you answer."
    : null;
  const noun = task.conversation ? "chat" : "task";
  const openIt = () => {
    // The task's report has the whole result the question is about.
    if (task.conversation) ui.openTask(task.project_id, task.task_id);
    else ui.push({ screen: "receipt", taskId: task.task_id, taskEntry: true });
  };
  return (
    <li ref={row} className={`asks__item${shown ? " is-open" : ""}`}>
      <button type="button" className="asks__head" aria-expanded={answered ? undefined : shown} aria-controls={shown ? id : undefined} onClick={answered ? openIt : onToggle}>
        <span className="asks__words">
          <span className="asks__from">
            {!answered && <StatusMark kind="question" label="Question" />}
            <AskedFrom task={task} at={asking.at} where={where} />
          </span>
          {!shown && <span className="asks__line">{question!.ask}</span>}
          {!shown && rest.length > 0 && <span className="asks__more">and {rest.length} more {rest.length === 1 ? "question" : "questions"}</span>}
        </span>
        {!answered && <ChevronDown className="asks__chevron" aria-hidden />}
      </button>
      {shown && <div id={id} className="asks__body">
        <Answers runId={runOf(asking)} questions={asking.questions} disabled={!!why} onSend={carry} />
        {answered ? <Next task={task} asking={asking} />
          : why ? <p className="asks__note">{why}</p>
          : hold && <p className="asks__note">Your answer w{writerQueueLine(hold).slice(1)}.</p>}
        <div className="asks__foot">
          <Button size="sm" variant="quiet" onClick={openIt}>Open {noun}</Button>
          {!answered && <Button size="sm" variant="quiet" onClick={() => skip([asking], session.state.get())}>Skip</Button>}
        </div>
      </div>}
    </li>
  );
}

/** What an answer set going, in place of the question. */
function Next({ task, asking }: { task: Task; asking: Asking }) {
  const line = useHost((s) => {
    const now = s.tasks[task.task_id] ?? task;
    if (messageWaits(s, now)) return "It’s in Next up, and the agent carries on when the project is free.";
    if (isTaskRunning(s, now)) return "The agent is working on it now.";
    const run = s.runs[now.current_run ?? ""];
    if (now.current_run === asking.run.run_id && (!run || askKey(run) === runOf(asking))) return "Sending it to the agent…";
    return run?.ended_at != null ? "The agent has finished with it." : "The agent has it.";
  });
  return <p className="asks__note" role="status">{line}</p>;
}
