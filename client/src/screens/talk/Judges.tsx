// SPDX-License-Identifier: Apache-2.0
//
// What the judges of a goal's work last said, as its agent reported it: one
// card after the chat's latest message, and the same round in full in the
// goal's details. A score is the judge's own words ("8.3", "17 of 20"), so it
// is only ever shown, never read as a number.
import { ChevronDown } from "lucide-react";
import { fromMarkdown } from "mdast-util-from-markdown";
import type { Nodes } from "mdast";
import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Age } from "../../design/Age";
import { MAX_MARKDOWN_NESTING, markdownNesting } from "../../design/markdownNesting";
import { StatusMark } from "../../design/StatusMark";
import type { GoalRound, JudgeVerdict, Task } from "../../protocol/types";
import { useSendBusy } from "./send";
import { TaskMarkdown } from "./TaskMarkdown";
import "./judges.css";

const flat = (text: string) => text.replace(/\s+/gu, " ").trim();

/** The feedback's words without its Markdown, for the lines a closed judge
 * shows: nothing in them opens a link or takes the tap that opens the judge. */
function plainWords(text: string): string {
  if (markdownNesting(text) > MAX_MARKDOWN_NESTING) return flat(text);
  const read = (n: Nodes): string => n.type === "html" ? "" : "value" in n ? n.value
    : "children" in n ? n.children.map(read).join(n.type === "paragraph" || n.type === "heading" || n.type === "link" || n.type === "strong" || n.type === "emphasis" ? "" : " ")
    : n.type === "break" ? " " : "";
  try { return flat(read(fromMarkdown(text))) || flat(text); } catch { return flat(text); }
}

/** One round of judging. `full` lays every judge open, for a sheet that is
 * already about the goal; otherwise each opens in place. */
export function Judges({ round, taskId, full = false, start = false }: { round: GoalRound; taskId: string; full?: boolean; start?: boolean }) {
  const id = useId();
  const Heading = full ? "h3" : "h2";
  return (
    <section className={full ? "judges judges--full" : "judges"} aria-labelledby={id} data-summary-start={start ? "" : undefined}>
      <header className="judges__head">
        <Heading id={id} className="judges__title">{round.round === undefined ? "Judges" : `Judges · Round ${round.round}`}</Heading>
        <Age at={round.at} suffix=" ago" className="judges__age" />
      </header>
      {/* Keyed by name: judges join a round as they finish, and the one being
          read stays open when they do. */}
      <ul className="judges__list">
        {round.judges.map((judge, i) => <Judge key={round.judges.findIndex(j => j.name === judge.name) === i ? judge.name : `${judge.name}/${i}`} judge={judge} taskId={taskId} full={full} />)}
      </ul>
    </section>
  );
}

function Judge({ judge, taskId, full }: { judge: JudgeVerdict; taskId: string; full: boolean }) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const { name, score, satisfied, feedback, scores = [] } = judge;
  const short = useMemo(() => full ? "" : plainWords(feedback), [full, feedback]);
  const line = useRef<HTMLParagraphElement>(null);
  const [cut, setCut] = useState(false);
  useLayoutEffect(() => {
    const el = line.current;
    if (!el) return;
    const measure = () => setCut(el.scrollHeight > el.clientHeight + 1);
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [short, open]);

  // A judge whose few words all show has nothing to open.
  const opens = !full && (open || cut || scores.length > 0 || short !== flat(feedback));
  const head = <>
    <span className="judge__who">
      <span className="judge__name" dir="auto">{name}</span>{" "}
      <span className="judge__verdict"><StatusMark kind={satisfied ? "done" : "inactive"} label={satisfied ? "Satisfied" : "Not yet"} showLabel /></span>
    </span>{" "}
    {score !== undefined && <span className="judge__score"><span className="visually-hidden">Score</span>{" "}<bdi>{score}</bdi></span>}
  </>;
  return (
    <li className="judge">
      {opens
        ? <button type="button" className="judge__head" aria-expanded={open} aria-controls={id} onClick={() => setOpen(o => !o)}>
          {head}
          <ChevronDown className="judge__chev" aria-hidden />
        </button>
        : <div className="judge__head">{head}</div>}
      <div id={id} className="judge__body">
        {full || open
          ? <TaskMarkdown text={feedback} taskId={taskId} className="judge__feedback" />
          : short && <p ref={line} className="judge__short" dir="auto">{short}</p>}
        {(full || open) && scores.length > 0 && <dl className="judge__scores" aria-label={`${name}’s scores`}>
          {scores.map((s, i) => <div key={i}><dt dir="auto">{s.name}</dt><dd><bdi>{s.score}</bdi></dd></div>)}
        </dl>}
      </div>
    </li>
  );
}

/** The latest round, after the chat's latest message. A goal that has ended
 * keeps it until the person next writes: from then on it is in the goal's
 * details, not under replies the judges never saw. What they wrote while it
 * was still going changes nothing. With no
 * message to start from (`alone`), the chat opens at the top of the card. */
export function LatestJudges({ task, spokeAt, alone }: { task: Task; spokeAt: number | undefined; alone: boolean }) {
  const sending = !!useSendBusy(task.project_id, task.task_id)?.reply;
  const goal = task.goal;
  if (!goal?.judged?.judges.length) return null;
  const ended = goal.state === "done" || goal.state === "stopped";
  if (ended && (sending || (spokeAt ?? 0) > (goal.ended_at ?? goal.judged.at))) return null;
  return <Judges key={`${task.task_id}/${goal.started_at}`} round={goal.judged} taskId={task.task_id} start={alone && !sending} />;
}
