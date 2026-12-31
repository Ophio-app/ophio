// SPDX-License-Identifier: Apache-2.0
//
// What the agent is doing now, while it works: its own words about it, the
// step of its plan it is on, and the one after. It takes the place of the
// steps and passing remarks a short chat leaves out, so an answer that takes
// a while is never a blank page. The chat's heading has the one working mark.

import { Check, ChevronDown, Circle, CircleDot } from "lucide-react";
import { useId, useState } from "react";
import { useHost } from "../../app/context";
import { Age } from "../../design/Age";
import type { ProgressStep, Task } from "../../protocol/types";
import { currentStep, plainWords } from "../work/stand";
import { taskActivity } from "../work/taskActivity";
import { excerpt } from "./briefReply";
import { routineActivity } from "./conversation";
import "./turnNow.css";

const NO_STEPS: ProgressStep[] = [];

/**
 * Nothing until there is something to say beyond that it works. `lastStep`
 * is the step the conversation leaves out, for an agent that says little, and
 * `shown` its last words there, which aren't said again right below.
 */
export function TurnNow({ task, summary, waiting, lastStep, shown }: { task: Task; summary: boolean; waiting: boolean; lastStep: string | null; shown?: string }) {
  const progress = task.progress?.run_id === task.current_run ? task.progress : undefined;
  const activity = useHost((s) => taskActivity(s, task)?.text ?? null);
  const since = useHost((s) => s.runs[task.current_run ?? ""]?.admitted_at ?? null);
  const steps = progress?.steps ?? NO_STEPS;
  // Everything it said is in the full conversation, right above.
  // Up to its first heading: the parts of a long reply don't run on as one line.
  const opening = progress?.saying?.replace(/(\S[\s\S]*?)\n\s*#{1,6}\s[\s\S]*$/u, "$1");
  const words = summary && opening ? plainWords(opening) : "";
  const saying = words && !(shown && plainWords(shown).startsWith(words)) ? excerpt(words) : null;
  const doing = !summary ? null : activity && !routineActivity(activity) ? activity : lastStep ?? progress?.doing ?? null;
  const [open, setOpen] = useState(false);
  const list = useId();
  const on = currentStep(steps);
  const done = steps.filter((s) => s.state === "done").length;
  const small = doing && doing !== saying ? doing : null;
  if (!saying && !steps.length && !doing) return null;
  return (
    <section className="turn-now" aria-label={waiting ? "What it was doing" : "What it’s doing now"}>
      <p className="turn-now__head"><span>{waiting ? "Before it stopped to ask" : "Right now"}</span>{since !== null && !waiting && <span className="turn-now__age"><Age at={since} now="just started" /></span>}</p>
      {saying && <p className="turn-now__saying">{saying}</p>}
      {!saying && !steps.length && small && <p className="turn-now__saying">{small}</p>}
      {steps.length > 0 && <>
        <button type="button" className="turn-now__step" aria-expanded={open} aria-controls={list} onClick={() => setOpen(!open)}>
          <span className="turn-now__count num">{on ? `Step ${on.at} of ${steps.length}` : `All ${steps.length} steps done`}</span>
          {on && <span className="turn-now__text">{on.step.text}</span>}
          <ChevronDown aria-hidden strokeWidth={2.1} />
        </button>
        <progress className="turn-now__bar" max={steps.length} value={done} aria-label={`${done} of ${steps.length} steps done`} />
        {!open && on?.next && <p className="turn-now__next"><span>Next</span> {on.next.text}</p>}
        {open && <ol id={list} className="turn-now__steps">
          {steps.map((s, i) => <li key={i} className={`is-${s.state}`} aria-current={on?.step === s ? "step" : undefined}>
            {s.state === "done" ? <Check aria-hidden strokeWidth={2.4} /> : on?.step === s ? <CircleDot aria-hidden strokeWidth={2.1} /> : <Circle aria-hidden strokeWidth={2.1} />}
            <span>{s.text}{s.state === "done" && <span className="visually-hidden">, done</span>}</span>
          </li>)}
        </ol>}
      </>}
      {(saying || steps.length > 0) && small && <p className="turn-now__doing">{small}</p>}
    </section>
  );
}
