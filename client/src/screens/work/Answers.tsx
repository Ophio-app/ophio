// SPDX-License-Identifier: Apache-2.0
//
// The questions a turn ended with, answered where they are read. One question
// is one tap: the agent's own pick leads, and the answer is on its way at
// once. Several are answered in any order and sent together, so the agent
// starts once with all of them. The person's own words are always an answer.

import { Check, CornerDownRight, Pencil, Send } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { LinkedText } from "../../app/LinkedText";
import { Button } from "../../design/Button";
import { TextArea } from "../../design/Field";
import { answerArrived, answerFailed, answerSent, draftAnswer, useAnswering, type Draft } from "./answering";
import type { Unsent } from "./carryOn";
import { answersMessage, isAnswered, type Answered, type AskedQuestion, type QuickAnswer } from "./questions";
import "./answers.css";

/** Answers longer than this read better under each other than in a row. */
const ROW_MAX = 24;

const given = (q: AskedQuestion, d: Draft | undefined): Answered => {
  const answer = d?.tapped === undefined ? undefined : q.answers.find((a) => a.label === d.tapped);
  return { ...(answer ? { answer } : {}), ...(d?.own ? { own: d.own } : {}) };
};
/** An answer read back to the person who gave it. */
const readBack = (a: Answered): string => [a.answer?.label, a.own?.trim()].filter(Boolean).join(". ");

export function Answers({ runId, questions, disabled, composerBelow, after, one, onSend }: {
  runId: string;
  questions: AskedQuestion[];
  /** It can't be sent from here now, for the reason shown elsewhere. */
  disabled?: boolean;
  /** The task's own message field is right below, for the person's words. It
   * also says when an answer didn't arrive, with the way to send it again. */
  composerBelow?: boolean;
  /** What happens once it is answered, said with how to answer. */
  after?: string | null;
  /** Shows only the question at `at`, and moves on with each answer. They go
   * to the agent together with the last one, so it starts once. */
  one?: { at: number; onMove: (at: number) => void };
  /** Sends the message; what went wrong when it isn't known to have arrived. */
  onSend: (text: string) => Promise<Unsent | null>;
}) {
  const { drafts, sent } = useAnswering(runId);
  const [error, setError] = useState<Unsent | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const status = useRef<HTMLParagraphElement>(null);
  const focused = useRef(false);
  useEffect(() => {
    // The tapped button is gone; what was answered takes its place.
    if (sent !== undefined && focused.current) status.current?.focus({ preventScroll: true });
    focused.current = false;
  }, [sent]);

  const send = async (answers: Answered[]) => {
    const text = answersMessage(questions, answers);
    if (!text) return;
    focused.current = !!root.current?.contains(document.activeElement);
    setError(null);
    answerSent(runId, answers.filter(isAnswered).map(readBack).join(" · "));
    const failed = await onSend(text);
    if (failed === null) answerArrived(runId);
    else { answerFailed(runId); if (!composerBelow) setError(failed); }
  };

  if (sent !== undefined) return (
    <p ref={status} tabIndex={-1} className="ask__sent" role="status">
      <Check aria-hidden strokeWidth={2.4} /><span>You answered: {sent}</span>
    </p>
  );

  const single = questions.length === 1;
  const answers = questions.map((q) => given(q, drafts[q.text]));
  const count = answers.filter(isAnswered).length;
  const picks = questions.map((q): Answered => ({ answer: q.answers.find((a) => a.pick) }));
  const allPicked = !single && !count && picks.every(isAnswered);
  if (one && !single) {
    const at = Math.min(one.at, questions.length - 1), q = questions[at]!, last = at === questions.length - 1;
    const take = (d: Draft) => {
      draftAnswer(runId, q.text, { ...d, passed: true });
      if (!last) one.onMove(at + 1);
      else void send(questions.map((x) => given(x, x === q ? d : drafts[x.text])));
    };
    const draft = drafts[q.text] ?? {};
    return (
      <div ref={root} className="ask">
        <Question key={q.text} question={q} number={null} draft={draft} disabled={disabled} composerBelow={false}
          next={last ? "Send" : "Next"} onDraft={(d) => draftAnswer(runId, q.text, d)}
          onTap={(answer) => take({ ...draft, tapped: answer.label })} onSend={() => take(draft)} />
        {error && <p className="ask__error" role="alert">{!error.unsure && "It wasn’t sent. "}{error.detail}</p>}
      </div>
    );
  }
  return (
    <div ref={root} className="ask">
      {questions.map((q, i) => (
        <Question key={q.text} question={q} number={single ? null : i + 1} draft={drafts[q.text] ?? {}} disabled={disabled}
          composerBelow={!!composerBelow && single} after={after}
          onDraft={(d) => draftAnswer(runId, q.text, d)}
          // Words written elsewhere aren't on screen here, so a tap leaves them out.
          onTap={single ? (answer) => void send([{ answer, ...(!composerBelow && drafts[q.text]?.own ? { own: drafts[q.text]!.own } : {}) }]) : undefined}
          onSend={single ? () => void send(answers) : undefined} />
      ))}
      {!single && <div className="ask__together">
        {allPicked
          ? <Button variant="primary" block icon={Send} disabled={disabled} onClick={() => void send(picks)}>Do everything it suggests</Button>
          : <Button variant="primary" block icon={Send} disabled={disabled || !count} onClick={() => void send(answers)}>
            {count === 0 ? "Choose an answer to send" : count === questions.length ? `Send ${count} answers` : `Send ${count} of ${questions.length} answers`}</Button>}
      </div>}
      {error && <p className="ask__error" role="alert">{!error.unsure && "It wasn’t sent. "}{error.detail}</p>}
    </div>
  );
}

function Question({ question: q, number, draft, disabled, composerBelow, after, next = "Send", onDraft, onTap, onSend }: {
  question: AskedQuestion;
  number: number | null;
  draft: Draft;
  disabled?: boolean;
  composerBelow: boolean;
  after?: string | null;
  /** What the button beside the person's own words does. */
  next?: string;
  onDraft: (d: Draft) => void;
  /** Sends this answer at once, where it is the only question. */
  onTap?: (answer: QuickAnswer) => void;
  onSend?: () => void;
}) {
  const id = useId();
  const [writing, setWriting] = useState(!!draft.own);
  const field = useRef<HTMLTextAreaElement>(null);
  // With nothing to tap, the field is the answer.
  const open = !composerBelow && (writing || q.answers.length === 0);
  const stacked = q.answers.some((a) => a.label.length > ROW_MAX);
  const done = q.kind === "do" || q.kind === "look";
  return (
    <div className="ask__question" role="group" aria-labelledby={`${id}-ask`}>
      {q.context && <p className="ask__context"><LinkedText text={q.context} /></p>}
      <p id={`${id}-ask`} className="ask__ask">{number !== null && <span className="ask__number num">{number}.</span>}<span className="ask__lines">{q.ask.split("\n").map((line, i) => <span key={i}><LinkedText text={line} /></span>)}</span></p>
      {q.advice && <p className="ask__advice"><CornerDownRight aria-hidden strokeWidth={2} /><span><LinkedText text={q.advice} /></span></p>}
      {q.answers.length > 0 && <div className={`ask__answers${stacked ? " ask__answers--stacked" : ""}`}>
        {q.answers.map((a) => {
          const chosen = draft.tapped === a.label;
          // The words above a yes or a no already say which one it would pick.
          const tag = a.pick && !a.says && q.kind === "choice";
          return <Button key={a.label} size="sm" variant={chosen || (onTap && a.pick && draft.tapped === undefined) ? "primary" : "secondary"} disabled={disabled}
            {...(onTap && !chosen ? {} : { "aria-pressed": chosen })} icon={chosen ? Check : undefined}
            onClick={() => onTap ? onTap(a) : onDraft({ ...draft, tapped: chosen ? undefined : a.label })}>
            {a.label}{tag ? <span className="ask__pick"> its pick</span> : a.pick && !a.says && <span className="visually-hidden"> (its pick)</span>}
          </Button>;
        })}
        {!composerBelow && !open && <Button size="sm" variant="quiet" icon={Pencil} disabled={disabled}
          onClick={() => { setWriting(true); requestAnimationFrame(() => field.current?.focus()); }}>In your own words</Button>}
      </div>}
      {open && <div className="ask__own">
        <TextArea ref={field} label={`${done ? "Write back" : "Your answer"}: ${q.ask}`} hideLabel placeholder={done ? "Write back" : "Your answer"} value={draft.own ?? ""} maxRows={6}
          onChange={(own) => onDraft({ ...draft, own, passed: undefined })} />
        {onSend && <Button size="sm" variant={q.answers.some((a) => a.pick) && !draft.own?.trim() ? "secondary" : "primary"} icon={next === "Send" ? Send : undefined} disabled={disabled || !draft.own?.trim()} onClick={onSend}>{next}</Button>}
      </div>}
      {composerBelow && <p className="fine">{q.answers.length ? "Or write your own answer below." : done ? "Write back below when that’s done." : "Write your answer below."}{after && ` ${after}`}</p>}
    </div>
  );
}
