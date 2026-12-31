// SPDX-License-Identifier: Apache-2.0
//
// Summary mode when a chat needs the person: one thing to settle, with what
// it takes to settle it, and nothing else. Each step leaves as it is dealt
// with and the next takes its place, until the path is clear. Whatever the
// choice rests on is in view: nothing here waits to be opened.

import { SquareArrowOutUpRight } from "lucide-react";
import { useCallback, useContext, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { useGithubProjectViews } from "../../app/github";
import { Button } from "../../design/Button";
import { toast } from "../../design/Toast";
import type { Project, Run, Task } from "../../protocol/types";
import { isTaskRunning } from "../../state/projection";
import { useStore } from "../../state/store";
import { Answers } from "../work/Answers";
import { answeringStore, askKey, useAnswering, type Draft } from "../work/answering";
import { useCarryOn } from "../work/carryOn";
import { useNeeds } from "../work/needsYou";
import { runOutcome, type RunShown } from "../work/outcome";
import { OutcomeCard, SummaryShown } from "../work/OutcomeCard";
import { bringBack, setAside } from "../work/setAside";
import { InlineApprovalDecision } from "../work/shared";
import { writerQueueLine } from "./intent";
import { openOnPage } from "./pageQuestions";
import { chatPath, samePath, shownInTurn, skipKeys, stepKeys, stepSize, type ChatPath, type PathStep } from "./path";
import { hushStep, keepTurn, keptTurns, sayStep, startingStore, togetherStore } from "./pathState";
import { answersSaved } from "./previewAnswers";
import { RunAllCard } from "./RunAllCard";
import { ScheduleCard } from "./ScheduleCard";
import { ShownCard } from "./Shown";
import { SummaryText } from "./SummaryText";
import { TalkPosition, type PathVisit } from "./talkPosition";
import { SuggestionCard } from "./WorkCard";
import { START_IN_ORDER_FEATURE, type Suggestion } from "./workCards";
import "./oneAtATime.css";

const NO_SHOWN: RunShown[] = [];
const NO_STEPS: ChatPath = { steps: [], skipped: [] };
/** A tap meant for the step that just left never lands on the next one. */
const SETTLE_MS = 450;

/** What the chat needs from the person now, in order; nothing for `null`. */
export function useChatPath(chat: Task | null): ChatPath {
  useStore(startingStore, (x) => x);
  useStore(keptTurns(), (x) => x);
  useStore(togetherStore, (x) => x);
  useStore(answersSaved, (n) => n);
  return useNeeds((s) => (chat ? chatPath(s, chat) : NO_STEPS), samePath);
}

/** One visit to a chat's steps: what has been settled, what was put last, and
 * the step in front of them, so the count only goes up while the person works
 * through them and nothing newer takes the screen from the one they are on. */
export function useVisit(chatId: string | null, steps: PathStep[]) {
  const position = useContext(TalkPosition);
  const seen = useRef<{ chat: string | null; visit: PathVisit }>({ chat: null, visit: { sizes: new Map(), finished: false } });
  const [later, setLater] = useState<string[]>([]);
  if (seen.current.chat !== chatId) {
    // Back from a task it led to, the count goes on from where it was.
    const visit = steps.length && position?.visit || { sizes: new Map<string, number>(), finished: false };
    seen.current = { chat: chatId, visit };
    if (position) position.visit = visit;
  }
  const { visit } = seen.current;
  if (steps.length) {
    // The next round of needs starts its own count.
    if (visit.finished) { visit.sizes.clear(); visit.finished = false; }
    for (const step of steps) { const keys = stepKeys(step); for (const key of keys) visit.sizes.set(key, stepSize(step) / keys.length); }
  } else if (visit.sizes.size) visit.finished = true;
  const open = new Set(steps.flatMap(stepKeys));
  let total = 0, cleared = 0;
  for (const [key, size] of visit.sizes) { total += size; if (!open.has(key)) cleared += size; }
  const queued = later.length ? [...steps.filter((x) => !later.includes(x.key)), ...steps.filter((x) => later.includes(x.key)).sort((a, b) => later.indexOf(a.key) - later.indexOf(b.key))] : steps;
  const held = visit.hold && queued.find((x) => stepKeys(x).some((k) => visit.hold!.includes(k)));
  const order = held && held !== queued[0] ? [held, ...queued.filter((x) => x !== held)] : queued;
  const postpone = useCallback((key: string) => {
    seen.current.visit.hold = null;
    setLater((all) => [...all.filter((k) => k !== key), key]);
  }, []);
  /** Keeps a step in front of them while it is open: the one on screen, or
   * one they just took back. None while they read the conversation. */
  const keep = useCallback((step: PathStep | undefined) => { seen.current.visit.hold = step ? stepKeys(step) : null; }, []);
  return { order, keep, total, cleared, finished: visit.finished, postpone };
}

/** The first question of a turn still to answer, where the person left off. */
function firstOpen(step: PathStep): number {
  if (step.kind !== "questions") return 0;
  const drafts = answeringStore().get()[askKey(step.run)]?.drafts ?? {};
  // Words they were still writing are shown again, never sent unseen.
  const done = ({ tapped, own, passed }: Draft = {}) => !!passed || (!!tapped && !own?.trim());
  const at = step.questions.findIndex((q) => !done(drafts[q.text]));
  return at < 0 ? step.questions.length - 1 : at;
}

const LABEL: Record<Exclude<PathStep["kind"], "suggested" | "request">, string> = {
  questions: "Question", page: "Questions about a page", ending: "Needs a look", look: "Needs a look",
};
const FORM_LABEL = { task: "Suggested task", set: "Suggested tasks", together: "Suggested tasks", all_issues: "Suggested work", schedule: "Suggested schedule" } as const;
const labelOf = (step: PathStep): string =>
  step.kind === "request" ? (step.approval.kind === "question" ? "Question" : "Permission needed")
  : step.kind === "suggested" ? FORM_LABEL[step.form]
  // It needs the person without having asked anything.
  : step.kind === "questions" && !step.run.outcome?.report?.questions.length ? "Needs you" : LABEL[step.kind];

/** Names what the turn showed, where it is a scroll away. */
function seeBelow(shown: RunShown[]): string {
  const pictures = shown.every((r) => r.shown.what === "media" && r.shown.media_type.startsWith("image/"));
  return !pictures ? "See what it showed, below" : shown.length === 1 ? "See the picture below" : `See the ${shown.length} pictures below`;
}

export function OneAtATime({ chat, project, steps, total, cleared, onLater, onKeep, onWrite }: {
  chat: Task; project: Project;
  /** Never empty; the first is the one shown. */
  steps: PathStep[];
  total: number; cleared: number;
  onLater: (key: string) => void;
  /** Puts a step in front again, as they undo what they did with it. */
  onKeep: (step: PathStep) => void;
  /** Goes to the conversation, to write there. */
  onWrite: () => void;
}) {
  const step = steps[0]!;
  const root = useRef<HTMLElement>(null), heading = useRef<HTMLHeadingElement>(null), evidence = useRef<HTMLDivElement>(null);
  // Which question of a turn is up, for the step it belongs to.
  const [asked, setAsked] = useState({ key: step.key, at: firstOpen(step) });
  const at = asked.key === step.key ? asked.at : firstOpen(step);
  const screen = `${step.key}#${at}`;

  // What the turn said leads into the first of its steps. After that the
  // choice comes first, with the same to check under it.
  const read = useRef(new Map<string, string>());
  const run = step.kind === "request" || step.kind === "look" ? null : step.run;
  if (run && !read.current.has(askKey(run))) read.current.set(askKey(run), screen);

  const changedAt = useRef(-Infinity), last = useRef(screen), hadFocus = useRef(false);
  useLayoutEffect(() => {
    if (last.current === screen) return;
    last.current = screen;
    changedAt.current = performance.now();
    // The button that was tapped is gone: carry on from the new step's name.
    const focus = document.activeElement;
    if (hadFocus.current && (!focus || focus === document.body || root.current?.contains(focus))) heading.current?.focus({ preventScroll: true });
  }, [screen]);
  // A suggestion's Start button waits on this, so it is read before its turn.
  useGithubProjectViews(project.vcs?.kind === "git" && steps.some((x) => x.kind === "suggested") ? [project.project_id] : []);
  const guard = (e: MouseEvent) => {
    // A key or a screen reader is never a leftover tap.
    if (e.detail === 0 || performance.now() - changedAt.current >= SETTLE_MS) return;
    e.preventDefault();
    e.stopPropagation();
  };

  const task = step.kind === "suggested" ? chat : step.task;
  const number = Math.min(cleared + at + 1, total);
  const skip = skipKeys(step);
  const questions = step.kind === "questions" ? step.questions.length : 1;
  const first = !!run && read.current.get(askKey(run)) === screen;
  // A page that asks something is a step of its own.
  const shown = useHost((s) => (run ? shownInTurn(s, task.task_id, run.run_id).filter((r) => !openOnPage(task.task_id, r, run) && !(step.kind === "page" && r.key === step.page.key)) : NO_SHOWN), shallowEqual);
  const passOver = () => {
    if (!skip) return onLater(step.key);
    setAside(skip);
    // The finished screen offers what was skipped itself.
    if (steps.length === 1) return hushStep();
    sayStep("Skipped.", { action: { label: "Undo", run: () => { onKeep(step); bringBack(skip); } } });
  };
  const reply = run?.outcome?.summary?.trim() ? <Reply task={task} run={run} /> : null;
  const showed = shown.length > 0 && <SummaryShown items={shown} run={run ?? undefined} taskId={task.task_id} />;
  // A question is answered from the pictures, so they lead to it. Suggested
  // work is decided from the reply: pictures over it would push it off the
  // first screen, so they come open under it, and the reply says so.
  const under = first && step.kind === "suggested" && !!showed;
  return (
    <section ref={root} className="path" aria-label="What needs you" onClickCapture={guard}
      onFocusCapture={() => { hadFocus.current = true; }}
      onBlurCapture={(e) => { if (e.relatedTarget && !root.current?.contains(e.relatedTarget as Node)) hadFocus.current = false; }}>
      <header className="path__head">
        <h2 ref={heading} tabIndex={-1} className="path__label">{labelOf(step)}{total > 1 && <span className="path__count num"><span className="visually-hidden">, </span>{number} of {total}</span>}</h2>
        {total > 1 && total <= 12 && <span className="path__bar" aria-hidden>{Array.from({ length: total }, (_, i) => <span key={i} className={i < number - 1 ? "is-done" : i === number - 1 ? "is-now" : undefined} />)}</span>}
      </header>
      <div key={screen} className="path__step">
        {task.task_id !== chat.task_id && <From task={task} />}
        {first && reply}
        {under && <button type="button" className="linklike path__under" onClick={() => {
          evidence.current?.focus({ preventScroll: true });
          evidence.current?.scrollIntoView?.({ block: "start" });
        }}>{seeBelow(shown)}</button>}
        {first && !under && showed}
        <Step step={step} chat={chat} project={project} at={at} onMove={(next) => setAsked({ key: step.key, at: next })} onWrite={onWrite} />
        {under && <div ref={evidence} tabIndex={-1} className="path__evidence">{showed}</div>}
        <footer className="path__foot">
          {step.kind === "suggested" && <Together step={step} left={steps.filter((x) => x.kind === "suggested" && x.form === "task" && x.run === step.run).length} />}
          {at > 0 && <Button size="sm" variant="quiet" onClick={() => setAsked({ key: step.key, at: at - 1 })}>Back</Button>}
          {(skip || steps.length > 1) && <Button size="sm" variant="quiet" className="path__skip" onClick={passOver}>
            {!skip ? "Later" : questions > 1 ? "Skip these questions" : "Skip"}</Button>}
        </footer>
        {!first && <>{reply}{showed}</>}
      </div>
    </section>
  );
}

/** The task a step belongs to, where it isn't this chat, and the way to it. */
function From({ task }: { task: Task }) {
  const { ui } = useApp();
  return (
    <button type="button" className="path__from" onClick={() => ui.openTask(task.project_id, task.task_id)}>
      <span>From “{task.title}”</span><SquareArrowOutUpRight aria-hidden />
    </button>
  );
}

/** What the turn said, which its questions and suggestions are about. */
function Reply({ task, run }: { task: Task; run: Run }) {
  return <SummaryText key={run.run_id} text={run.outcome?.summary?.trim() ?? ""} taskId={task.task_id} questions={run.outcome?.report?.questions} every />;
}

function Step({ step, chat, project, at, onMove, onWrite }: { step: PathStep; chat: Task; project: Project; at: number; onMove: (at: number) => void; onWrite: () => void }): ReactNode {
  switch (step.kind) {
    case "request": return <Request step={step} />;
    case "questions": return <Questions step={step} chat={chat} at={at} onMove={onMove} />;
    case "page": return <ShownCard shown={step.page.shown} taskId={step.task.task_id} at={step.page.at} />;
    case "ending": return <Ending task={step.task} run={step.run} onWrite={step.task.task_id === chat.task_id ? onWrite : undefined} />;
    case "look": return <Look step={step} />;
    case "suggested": return <Suggested step={step} chat={chat} project={project} />;
  }
}

function Request({ step }: { step: PathStep & { kind: "request" } }) {
  const agent = useHost((s) => {
    const harness = s.runs[step.approval.run_id ?? ""]?.harness ?? step.task.harness;
    return s.harnesses.find((h) => h.kind === harness)?.display_name ?? "The agent";
  });
  return <InlineApprovalDecision approval={step.approval} agent={agent} />;
}

function Questions({ step, chat, at, onMove }: { step: PathStep & { kind: "questions" }; chat: Task; at: number; onMove: (at: number) => void }) {
  const { profile } = useApp();
  const online = useLink().state === "online";
  // Øphio can have the agent report back while a question waits.
  const reporting = useHost((s) => isTaskRunning(s, step.task));
  const may = useHost((s) => s.grants?.tasks !== false);
  const { hold, inDoubt, carry } = useCarryOn(step.task, true);
  const { drafts } = useAnswering(askKey(step.run));
  const several = step.questions.length > 1, last = at >= step.questions.length - 1;
  const why = !online ? `${profile.name} isn’t connected, so an answer can’t be sent yet.`
    : !may ? `This phone isn’t allowed to answer on ${profile.name}.`
    : reporting ? "The agent is reporting on finished work. You can answer as soon as it’s done."
    : inDoubt ? step.task.task_id === chat.task_id ? "Your last message here may not have arrived. Check it below before you answer."
      : "Your last message to this task may not have arrived. Open the task to check it before you answer."
    : null;
  // The step leaves at the tap, so what went wrong is said over what's next.
  const send = async (text: string) => {
    const own = step.task.task_id === chat.task_id;
    if (own) keepTurn(chat.task_id, step.run.run_id);
    const failed = await carry(text);
    if (failed === null) sayStep(several ? "Answers sent." : "Answer sent.");
    else toast(failed.unsure ? failed.detail : `Your answer wasn’t sent. ${failed.detail}`, { tone: "stop" });
    return failed;
  };
  const answered = step.questions.some((q) => drafts[q.text]?.tapped || drafts[q.text]?.own?.trim());
  return <div className="path__card">
    {/* Answers to earlier ones are kept while offline; only the last sends. */}
    <Answers runId={askKey(step.run)} questions={step.questions} disabled={!!why && (last || !may)} one={{ at, onMove }} onSend={send} />
    {why ? <p className="path__note">{why}</p>
      : hold && last ? <p className="path__note">Your answer w{writerQueueLine(hold).slice(1)}.</p>
      : several && !last ? <p className="path__note">Your answers go to the agent together, after the last one.</p>
      : several && answered ? <p className="path__note">This sends all your answers.</p> : null}
  </div>;
}

function Ending({ task, run, onWrite }: { task: Task; run: Run; onWrite?: () => void }) {
  const { ui } = useApp();
  const project = useHost((s) => s.projects[task.project_id]);
  const outcome = runOutcome(task, run);
  if (!outcome || !project) return null;
  return <OutcomeCard task={task} run={run} project={project} outcome={outcome} plan={null} writing compact summary hideShown
    onWrite={onWrite ?? (() => ui.openTask(task.project_id, task.task_id))} />;
}

function Look({ step: { task, title, note, opens, alert } }: { step: PathStep & { kind: "look" } }) {
  const { ui } = useApp();
  const open = () => opens === "alert" && alert ? ui.push({ screen: "attention", attentionId: alert.attention_id })
    : opens === "receipt" ? ui.push({ screen: "receipt", taskId: task.task_id, taskEntry: true, ...(alert?.run_id ? { runId: alert.run_id } : {}) })
    : ui.openTask(task.project_id, task.task_id);
  return <div className="path__card">
    <p className="path__title">{title}</p>
    <p className="path__note">{note}</p>
    <Button variant="primary" icon={SquareArrowOutUpRight} onClick={open}>{!task.conversation ? "Open task" : opens === "receipt" ? "See what happened" : "Open chat"}</Button>
  </div>;
}

function Suggested({ step, chat, project }: { step: PathStep & { kind: "suggested" }; chat: Task; project: Project }) {
  const { run, form, indices } = step;
  const all = (run.outcome?.report?.new_work ?? []) as Suggestion[];
  const scheduled = !!run.outcome?.report?.scheduled;
  if (form === "all_issues") return <RunAllCard chat={chat} run={run} project={project} index={indices[0]!} />;
  if (form === "schedule") return <ScheduleCard chat={chat} run={run} project={project} index={indices[0]!} />;
  if (form === "set") return <SuggestionCard chat={chat} run={run} project={project} all={all} indices={indices} ordered step />;
  // Its rows keep what became of them by place: other rows, another card.
  return <SuggestionCard key={indices.join()} chat={chat} run={run} project={project} all={all} indices={indices} ordered={false} scheduled={scheduled} step />;
}

/** Suggestions that stand alone come one by one; seen together, they can
 * also be started in order. */
function Together({ step: { run, form }, left }: { step: PathStep & { kind: "suggested" }; left: number }) {
  const inOrder = useHost((s) => !!s.capabilities?.features.includes(START_IN_ORDER_FEATURE));
  if (!inOrder || run.outcome?.report?.scheduled) return null;
  if (form === "together") return <Button size="sm" variant="quiet" onClick={() => togetherStore.set(() => null)}>Show one at a time</Button>;
  return form === "task" && left > 1 ? <Button size="sm" variant="quiet" onClick={() => togetherStore.set(() => run.run_id)}>{`See all ${left} together`}</Button> : null;
}
