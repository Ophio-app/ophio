// SPDX-License-Identifier: Apache-2.0
import { useMemo, useState } from "react";
import { TaskMarkdown } from "./TaskMarkdown";
import { briefReply, excerpt, shortEnough } from "./briefReply";
import "./summaryText.css";

/** Points the writer numbered keep their own numbers, so an answer can name one. */
const numbered = (points: readonly string[]) => points.every(p => /^\d+[.)]\s/.test(p));

/** A local reading aid. Expanding a reply neither changes modes nor sends a message.
 * `every` leaves none of its points or questions for a tap to bring out. */
export function SummaryText({ text, taskId, questions, every = false }: { text: string; taskId: string; questions?: readonly string[]; every?: boolean }) {
  const brief = useMemo(() => briefReply(text, questions, every), [text, questions, every]);
  const [expanded, expand] = useState(false);
  const [allQuestions, showQuestions] = useState(every);
  if (questions?.includes(text.trim())) return null;
  if (!brief) return <TaskMarkdown text={text} taskId={taskId} />;
  return <div className="summary-text">
    {expanded ? <TaskMarkdown text={text} taskId={taskId} /> : <>
      {brief.asks.slice(0, allQuestions ? undefined : 2).map(ask => <p key={ask} className="summary-text__ask">{excerpt(ask)}</p>)}
      {!allQuestions && brief.asks.length > 2 && <button className="linklike" type="button" onClick={() => showQuestions(true)}>
        {brief.asks.length === 3 ? "1 more question" : `${brief.asks.length - 2} more questions`}
      </button>}
      {brief.lead && <p>{brief.lead}</p>}
      {brief.points.length > 0 && <ul className={`summary-text__points${numbered(brief.points) ? " is-numbered" : ""}`}>
        {brief.points.map(point => <li key={point}>{point}</li>)}
        {brief.morePoints > 0 && <li className="summary-text__more">and {brief.morePoints} more</li>}
      </ul>}
      {brief.limit && <p className="summary-text__ask">{brief.limit}</p>}
      {brief.links && <TaskMarkdown text={brief.links} taskId={taskId} className="summary-text__links" />}
    </>}
    <button type="button" className="linklike" aria-expanded={expanded} onClick={() => expand(!expanded)}>
      {expanded ? "Show less" : brief.moreLinks ? `Full reply · ${brief.moreLinks} more ${brief.moreLinks === 1 ? "link" : "links"}` : "Full reply"}
    </button>
  </div>;
}

export function ShortMessage({ text }: { text: string }) {
  const [expanded, expand] = useState(false);
  return <p className="talk-user__text">{expanded ? text : excerpt(text)}
    {!shortEnough(text) && <button className="linklike summary-text__message" type="button" aria-expanded={expanded} onClick={() => expand(!expanded)}>
      {expanded ? "Show less" : "Full message"}
    </button>}
  </p>;
}
