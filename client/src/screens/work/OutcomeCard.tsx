// SPDX-License-Identifier: Apache-2.0
//
// The top of a receipt: what the latest run came to and what to do about it.
// What it asks is answered right here, what it left undone comes with the way
// to carry on, and a line says what happens next, or that nothing will;
// separate work it found is offered to start as tasks of their own, never
// started by the agent itself, with any change of mode said right above its
// Start; once it is done the task can be archived, alone or to start a new
// one. A button
// that says what it sends sends it: Start and Carry out this plan go through
// Review, which stays open only when something there needs choosing.
// It heads a receipt and ends the conversation in Talk, where the message
// below is always open. What the run showed the person, its pictures,
// previews and asks, is here with what it came to, however far up the
// conversation it was shown.

import { useEffect, useId, useMemo, useState, type ReactNode } from "react";
import { Archive, CircleDot, FileDiff, GitPullRequest, ListChecks, MessageSquare, Pencil, Play, SquareArrowOutUpRight } from "lucide-react";
import { describeError, shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { LinkedText } from "../../app/LinkedText";
import { draftNewTask, taskPr, useGithubSupported } from "../../app/github";
import { Age } from "../../design/Age";
import { Button } from "../../design/Button";
import { Pill } from "../../design/Chip";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import { useNow } from "../../design/time";
import type { NewWork, Project, Run, Task } from "../../protocol/types";
import { defaultLaunchPolicy } from "../../app/launchPolicy";
import { Brief } from "../talk/Brief";
import { reviewPlan, type CarryPlan } from "../talk/carryPlan";
import { ModeSwitch } from "../talk/ModeSwitch";
import { writerHoldState } from "../talk/intent";
import { sendOnOpen, takeSendAsk } from "../talk/sendOnOpen";
import { PictureGroup } from "../../design/PictureViewer";
import { ShownCard } from "../talk/Shown";
import { openOnPage, pageQuestionsLine, usePageQuestions } from "../talk/pageQuestions";
import { answersSaved } from "../talk/previewAnswers";
import { useStore } from "../../state/store";
import { ChatResults } from "../talk/ChatResults";
import { isResult, reportShown, type ChatResultHistory } from "../talk/resultItems";
import { useGithubLinkable } from "../github/GithubDoors";
import { PrSheet } from "../github/PrSheet";
import { ReviewResultCard, TaskFindings } from "../github/ReviewResult";
import { useArchive } from "./archive";
import { Answers } from "./Answers";
import { askKey, useAnswering } from "./answering";
import { type Unsent, useCarryOn } from "./carryOn";
import { CARRY_ON, LOOK_INTO, TRY_AGAIN, newWorkMeta, reachesRunStart, runShown, type Outcome, type RunShown } from "./outcome";
import { prNeed } from "./attention";
import { useCanWork } from "./shared";
import { followUpLine, verificationLine } from "./logic";
import { askTitle, type AskedQuestion } from "./questions";
import { asksYou, messageWaits, ownQuestions, taskStand } from "./stand";
import { useQueue } from "./useQueue";
import "./work.css";

function WakeTime({ at }: { at: number }) {
  return at > useNow() ? <>Ophio wakes it <Age at={at} /></> : "Ophio wakes it once the project is free";
}

const NONE: AskedQuestion[] = [];

export function OutcomeCard({ task, run, project, outcome, plan, writing, compact, summary, hideShown, receiptResult, moreActions, onWrite, onSent, onCorrect, onFollow, onSeeChanges, chatReport }: {
  task: Task;
  run: Run;
  project: Project;
  outcome: Outcome;
  plan: CarryPlan | null;
  /** Whether the message below is open, so there's no need to offer it. */
  writing: boolean;
  /** Smaller buttons, where it ends a conversation. */
  compact?: boolean;
  /** Keep secondary actions out of the way of the answer and result. */
  summary?: boolean;
  /** The conversation already shows this run’s media and invitations. */
  hideShown?: boolean;
  /** In a short receipt the result belongs with the outcome, above its actions. */
  receiptResult?: ReactNode;
  moreActions?: ReactNode;
  /** Opens the message below. */
  onWrite?: () => void;
  /** After Carry on or Try again reached the computer. */
  onSent?: () => void;
  /** Drafts what to fix, on a picture where there is one. */
  onCorrect?: () => void;
  /** Opens the conversation in Talk. */
  onFollow?: () => void;
  /** Shows what changed here; otherwise the receipt opens at the changed
   * files. Null where they are already in view with nothing more to open. */
  onSeeChanges?: (() => void) | null;
  /** Shows this task's result under a turn of the chat that started it. */
  chatReport?: {
    history: ChatResultHistory; visible: boolean; canContinue: boolean; requests: ReactNode; onOpenTask: () => void;
    /** What the task waits for now, where that says more than this turn's outcome. */
    status?: string | null;
  };
}) {
  const app = useApp();
  const { ui, profile } = app;
  const heading = useId();
  const can = useCanWork();
  const github = useGithubLinkable(project);
  const archive = useArchive();
  const [error, setError] = useState<string | null>(null);
  const [planning, setPlanning] = useState(false);
  const [prOpen, setPrOpen] = useState(false);
  const { hold, inDoubt, carrying, carry: sendNext } = useCarryOn(task);
  const asks = outcome.kind === "needs_you";
  const questions = useHost((s) => asks ? ownQuestions(s, run) : NONE, shallowEqual);
  const open = useHost((s) => asks && asksYou(s.tasks[task.task_id] ?? task, run));
  // An answer or a Carry on that waits for the project isn't sent twice.
  useQueue(ended(outcome) && outcome.kind !== "done" ? task.project_id : null);
  // One just told to continue behind another task shows so at the tap.
  const joining = carrying && !!hold && !!run.carried_on;
  const waits = useHost((s) => messageWaits(s, task) || joining) && task.current_run === run.run_id;
  const prWaits = useHost((s) => task.current_run === run.run_id ? prNeed(s, task.task_id) : null);
  const since = useHost((s) => {
    if (!asks || open || task.state === "archived") return null;
    const now = taskStand(s, s.tasks[task.task_id] ?? task);
    return now ? `${now.kind === "now" ? "It’s working on it now" : "It has gone on since"}: ${now.text}` : "It has gone on since.";
  });
  const onPage = usePageQuestions(task.task_id, run);
  const answered = useAnswering(askKey(run)).sent !== undefined;
  const found = task.github?.link.type === "find";
  const shown = useRunShown(task, run, ended(outcome), hideShown ? false : chatReport?.visible, chatReport?.history, hideShown);
  const visuals = chatReport ? shown.filter(isResult) : [];
  const cards = chatReport ? shown.filter(r => !isResult(r)) : shown;
  const showing = chatReport ? cards.slice(0, SHOWN_IN_CARD) : cards.slice(-SHOWN_IN_CARD);
  const more = cards.length - showing.length;
  const size = compact ? "sm" : undefined;
  // A chat's “Stopped” line above already says it stopped: only the way on is left.
  const quiet = compact && !!task.conversation && outcome.kind === "stopped" && !outcome.items.length;
  const archived = () => toast(`Archived “${task.title}”`);
  const start = (w: NewWork) => {
    setError(null);
    sendOnOpen(task.project_id, null);
    try {
      draftNewTask(ui, task.project_id, {
        text: w.brief || w.title, title: w.title, mode: w.mode,
        // A chat's mode is not what it may do, so Review doesn't call it Ask.
        ...(task.conversation ? {} : { from: task.mode ?? "work" }),
        // The issue it filed is linked where the project uses GitHub.
        link: w.issue && github ? { type: "issue", number: w.issue } : undefined,
        agent: { harness: run.harness, model: run.requested_model, effort: run.requested_effort },
      });
    } catch (e) {
      takeSendAsk(task.project_id, null);
      setError(describeError(e, profile.name));
    }
  };
  /** The error when it wasn't sent, else null. */
  const reply = async (text: string): Promise<Unsent | null> => {
    const failed = await sendNext(text);
    if (failed === null) onSent?.();
    return failed;
  };
  const carry = async (text: string) => {
    setError(null);
    const failed = await reply(text);
    if (failed === null) return;
    // What happened to it is kept with the message below, where there is one.
    if (onWrite) onWrite(); else if (!writing) setError(failed.detail);
  };
  const carryButton = (label: string, text: string, variant: "primary" | "secondary" = "primary") => <Button variant={variant} size={size} icon={Play}
    pending={carrying} disabled={!can || inDoubt} onClick={() => void carry(text)}>{label}</Button>;
  const carryOutPlan = async () => {
    setPlanning(true); setError(null);
    try { await reviewPlan(app, task, undefined, { send: true }); } catch (e) { setError(describeError(e, profile.name)); } finally { setPlanning(false); }
  };
  // A finished task leads with what it made: its pull request, or the files
  // it changed. Only that one button is lime; the first new work's Start
  // leads when there's nothing to look at, and Archive when there's neither.
  const pr = taskPr(task.github);
  const prShown = useGithubSupported() && !!pr;
  const changed = run.outcome?.changed_files.length ?? 0;
  // One that asks is answered first: what it made is there to look at beside
  // the question. A chat's changes are already in view above.
  const look = asks ? "secondary" : "primary";
  const result = (outcome.kind === "done" || chatReport || (asks && !task.conversation)) && !plan && (prShown
    ? <Button variant={look} size={size} icon={GitPullRequest} onClick={() => setPrOpen(true)}>See pull request #{pr!.number}</Button>
    : changed > 0 && onSeeChanges !== null && <Button variant={look} size={size} icon={FileDiff}
      onClick={onSeeChanges ?? (() => ui.push({ screen: "receipt", taskId: task.task_id, runId: run.run_id, section: "changes" }))}>
      See changes · {changed} {changed === 1 ? "file" : "files"}</Button>);
  const archiveButtons = ended(outcome) && !chatReport && <>
    <Button icon={Archive} size={size} variant={outcome.kind === "done" && !plan && !outcome.doubts.length && !outcome.newWork.length && !result ? "primary" : "secondary"}
      disabled={!archive.can} onClick={() => archive.ask([task], archived)}>Archive</Button>
    {outcome.kind === "done" && <Button icon={Pencil} size={size} disabled={!archive.can}
      onClick={() => archive.ask([task], () => ui.openTask(task.project_id, null))}>Archive and start new</Button>}
  </>;
  const mayContinue = (!chatReport || chatReport.canContinue) && !waits;
  const answerable = asks && questions.length > 0 && (answered || (open && !waits && (!chatReport || chatReport.canContinue)));
  // It said it needs the person without a question to answer here.
  const answer = asks && !questions.length && !writing && onWrite && <Button variant="primary" size={size} icon={MessageSquare} onClick={onWrite}>Answer</Button>;
  const title = chatReport?.status ?? (!asks || !outcome.items.length ? outcome.title
    : answered ? "You answered" : open ? askTitle(questions)
      : `It asked you ${questions.length === 1 ? "something" : `${questions.length} things`}`);
  const left = outcome.kind === "done" ? run.outcome?.report?.remaining ?? [] : [];
  const waitsWhy = hold ? ` ${writerHoldState(hold)}.` : "";
  // What happens from here: the person's to start, or nobody's to wait for.
  const next = outcome.kind === "done" && onPage && !waits ? pageQuestionsLine(onPage)
    : waits ? `Your ${asks ? "answer" : "message"} is in Next up.${waitsWhy}`
    : !mayContinue || quiet ? null
      : asks ? !answerable || answered ? null
        : hold ? `Your answer will wait in Next up.${waitsWhy}`
          : questions.every((q) => q.kind === "do") ? "It carries on once you say it’s done." : "It carries on as soon as you answer."
        : hold && CARRIES[outcome.kind] ? `${CARRIES[outcome.kind]} waits in Next up.${waitsWhy}`
          : outcome.kind === "cut_off" ? "Nothing is running. It stays like this until you continue."
          : outcome.kind === "unfinished" || outcome.kind === "stopped" ? "Nothing is running. It stays like this until you carry on."
            : outcome.kind === "failed" ? "Nothing is running now."
              : outcome.kind === "done" && prWaits ? prWaits
              : outcome.kind === "done" && !chatReport && !plan && !outcome.doubts.length && !outcome.newWork.length && !left.length ? "Nothing needed from you." : null;
  // With one question and the message box right below, one line says both how
  // to answer and what happens then.
  const besideAnswers = !!answerable && !answered && !!writing && questions.length === 1;
  const newWork = outcome.newWork.length > 0 && !task.conversation && !chatReport;
  return (
    <section className={`receipt-outcome receipt-outcome--${outcome.kind}${outcome.doubts.length ? " receipt-outcome--doubt" : ""}${quiet ? " receipt-outcome--quiet" : ""}`} aria-labelledby={heading}>
      {chatReport ? <>
        <h3 id={heading} className="receipt-outcome__title">{task.title}</h3>
        <p className="task-report__status">{title}</p>
      </> : <h2 id={heading} className={quiet ? "visually-hidden" : "receipt-outcome__title"}>{title}</h2>}
      {/* What finished work came to is said before what is still in doubt. */}
      {outcome.kind === "done" && receiptResult}
      {outcome.detail && !quiet && <p className="receipt-outcome__detail">{outcome.detail}</p>}
      {outcome.kind === "failed" && outcome.items.length > 0 && <p className="receipt-outcome__detail">Left to do:</p>}
      {outcome.kind === "done" && run.outcome?.verification?.status !== "failed" && verificationLine(run) && <p className="fine">{verificationLine(run)}</p>}
      {followUpLine(run) && <p className="fine">{followUpLine(run)}</p>}
      {outcome.kind === "watching" && task.wake && <p className="fine">
        Nothing’s needed from you. {task.wake.answer ? "Ophio wakes it when the answer comes" : <WakeTime at={task.wake.at} />}.
      </p>}
      {answerable ? <Answers runId={askKey(run)} questions={questions} disabled={!can || inDoubt} composerBelow={writing} after={besideAnswers ? next : null} onSend={reply} />
        : outcome.items.length > 0 && <ul className="receipt-outcome__items">
          {(asks ? questions.map((q) => q.text) : outcome.items).map((item, i) => <li key={i}><LinkedText text={item} /></li>)}
        </ul>}
      {since && <p className="fine">{since}</p>}
      {left.length > 0 && <details className="work-details">
        <summary>Left for later · {left.length}</summary>
        <ul className="receipt-outcome__items">{left.map((item, i) => <li key={i}><LinkedText text={item} /></li>)}</ul>
      </details>}
      {chatReport?.requests}
      {summary && answer}
      {outcome.kind !== "done" && receiptResult}
      {/* Its pull request's review, and what a review task's findings came to. */}
      {!summary && prShown && <ReviewResultCard task={task} />}
      {!summary && <TaskFindings review={task.review} />}
      {(!summary || chatReport) && shown.length > 0 && <div className="receipt-outcome__shown">
        <h3>{shown.length === 1 ? "What it showed you" : `What it showed you · ${shown.length}`}</h3>
        {chatReport && visuals.length > 0 && <ChatResults items={visuals} chatId={chatReport.history.chatId} fromTask={task.task_id} inReport />}
        <PictureGroup order={showing.map(r => r.key)}>
          {showing.map((r) => <ShownCard key={r.key} pictureKey={r.key} shown={r.shown} taskId={task.task_id} at={r.at} />)}
        </PictureGroup>
        {more > 0 && (chatReport ? <MoreShown items={cards.slice(SHOWN_IN_CARD)} taskId={task.task_id} />
          : <p className="fine">{more === 1 ? "It showed you one more earlier in the conversation."
            : `It showed you ${more} more earlier in the conversation.`}</p>)}
      </div>}
      {/* Carrying out a plan is Work: said right above the button. */}
      {outcome.kind === "done" && plan && <ModeSwitch from={task.mode ?? "work"} to="work" who="It"
        flags={task.launch_policy ? { harness: task.harness, launchPolicy: task.launch_policy } : null} />}
      <div className="work-actions">
        {outcome.kind === "waiting" && onFollow && <Button variant="primary" icon={MessageSquare} onClick={onFollow}>Open the conversation</Button>}
        {!summary && answer}
        {mayContinue && outcome.kind === "cut_off" && carryButton("Continue", CARRY_ON)}
        {mayContinue && (outcome.kind === "unfinished" || outcome.kind === "stopped") && carryButton("Carry on", CARRY_ON)}
        {mayContinue && outcome.kind === "watching" && carryButton("Carry on now", CARRY_ON, "secondary")}
        {mayContinue && outcome.kind === "failed" && <>
          {carryButton("Try again", TRY_AGAIN)}
          {onCorrect && <Button onClick={onCorrect}>Say what to fix</Button>}
        </>}
        {/* Continuing is the button below, or the message itself in Talk. */}
        {outcome.kind === "done" && plan && <Button variant="primary" size={size} pending={planning} disabled={!can} onClick={() => void carryOutPlan()}>Carry out this plan</Button>}
        {result}
        {/* Something unsettled is a question to put to the agent, not a dead end. */}
        {mayContinue && outcome.kind === "done" && outcome.doubts.length > 0 && !plan && carryButton("Have it look into this", LOOK_INTO, "secondary")}
        {!summary && archiveButtons}
        {chatReport && <Button size={size} icon={SquareArrowOutUpRight} onClick={chatReport.onOpenTask}>Open task</Button>}
      </div>
      {next && !besideAnswers && <p className="fine">{next}</p>}
      {mayContinue && inDoubt && (answerable || CARRIES[outcome.kind]) && <p className="fine">
        {chatReport ? "Open the task to check the message" : "Check the message below first"}: it may already have reached {profile.name}.
      </p>}
      {summary && !chatReport && <SummaryShown items={shown} run={run} taskId={task.task_id} finished={outcome.kind === "done"} />}
      {summary && prShown && <ReviewResultCard task={task} brief />}
      {summary && <TaskFindings review={task.review} />}
      <SecondaryActions fold={!!((summary || outcome.kind === "cut_off") && (archiveButtons || moreActions || newWork || found))}>
      {summary && archiveButtons && <div className="work-actions">{archiveButtons}</div>}
      {moreActions}
      {found && <div className="receipt-outcome__found">
        <p>What it found is filed as issues, and fixes are queued where the review asked for them.</p>
        <div className="work-actions">
          <Button icon={CircleDot} onClick={() => ui.push({ screen: "github", projectId: task.project_id, view: "issues" })}>Issues</Button>
          <Button icon={ListChecks} onClick={() => ui.push({ screen: "next_up" }, "work")}>Next up</Button>
        </div>
      </div>}
      {/* A chat shows its suggested work as a card under the turn instead. */}
      {newWork && <div className="receipt-outcome__new">
        <h3>{outcome.newWork.length === 1 ? "New work it found" : `New work it found · ${outcome.newWork.length}`}</h3>
        {outcome.newWork.map((w, i) => <div className="receipt-new-work work-card" key={i}>
          <div className="receipt-new-work__head">
            <h4>{w.title}</h4>
            <Pill>{newWorkMeta(w)}</Pill>
          </div>
          {w.brief.trim() && w.brief.trim() !== w.title.trim() && <Brief text={w.brief.trim()} />}
          {/* It can't start as written, so it says why instead of offering to. */}
          {w.refused ? <p className="receipt-new-work__refused">{w.refused}</p> : <>
            <ModeSwitch from={task.mode ?? "work"} chat={!!task.conversation} to={w.mode} flags={{ harness: run.harness, launchPolicy: defaultLaunchPolicy(run.harness) }} />
            <Button variant={!result && i === 0 ? "primary" : "secondary"} size="sm" icon={Play} onClick={() => start(w)}>Start</Button>
          </>}
        </div>)}
      </div>}
      </SecondaryActions>
      {error && <Notice tone="stop">{error}</Notice>}
      {archive.sheet}
      {prShown && <PrSheet open={prOpen} onClose={() => setPrOpen(false)} projectId={task.project_id} number={pr!.number} task={task} />}
    </section>
  );
}

export function SecondaryActions({ fold, children }: { fold: boolean; children: ReactNode }) {
  return fold ? <details className="work-details"><summary>More actions</summary>{children}</details> : children;
}

/** Everything a turn showed, pictures and videos together. A preview still
 * belongs to this task, not a reporting chat. Once it is `finished`, what it
 * offered along the way folds. */
export function SummaryShown({ items, run, taskId, finished }: { items: RunShown[]; run: Run | undefined; taskId: string; finished?: boolean }) {
  useStore(answersSaved, (n) => n);
  const media = items.filter(isResult).filter(r => r.shown.what === "media");
  // A page with questions still to answer comes before the pictures.
  const asking = items.filter(r => openOnPage(taskId, r, run) > 0);
  const cards = items.filter(r => r.shown.what !== "media" && !asking.includes(r));
  const invitations = finished ? cards.filter(r => r.shown.what === "invitation") : [];
  if (!items.length) return null;
  return <div className="receipt-outcome__shown">
    {asking.map(r => <ShownCard key={r.key} shown={r.shown} taskId={taskId} at={r.at} />)}
    {media.length > 0 && <ChatResults items={media} chatId={taskId} fromTask={taskId} inReport />}
    {cards.filter(r => !finished || r.shown.what !== "invitation").map(r => <ShownCard key={r.key} shown={r.shown} taskId={taskId} at={r.at} />)}
    {invitations.length > 0 && <MoreShown items={invitations} taskId={taskId} />}
  </div>;
}

function MoreShown({ items, taskId }: { items: RunShown[]; taskId: string }) {
  const [open, setOpen] = useState(false);
  return <details className="work-details" onToggle={e => setOpen(e.currentTarget.open)}>
    <summary>{items.length === 1 ? "Show one more item" : `Show ${items.length} more items`}</summary>
    {open && items.map(r => <ShownCard key={r.key} shown={r.shown} taskId={taskId} at={r.at} />)}
  </details>;
}

/** The button that sends each outcome's next turn, by its name. */
const CARRIES: Partial<Record<Outcome["kind"], string>> = {
  cut_off: "Continue", unfinished: "Carry on", stopped: "Carry on", failed: "Try again", watching: "Carry on now",
};
const ended = (outcome: Outcome) => outcome.kind !== "waiting";

/** How many of the things a run showed its card holds open. */
const SHOWN_IN_CARD = 4;

// A report is a guest in another conversation. Bound automatic look-back;
// Open task still has the full history, however long the work took.
const REPORT_LOOKBACK = 480;

function useRunShown(task: Task, run: Run, ended: boolean, reportVisible?: boolean, history?: ChatResultHistory, hidden?: boolean): RunShown[] {
  const { session } = useApp();
  const link = useLink();
  const timeline = useHost((s) => hidden ? undefined : s.timelines[task.task_id]);
  const items = timeline?.items;
  const loaded = timeline?.loaded;
  const { shown, more } = useMemo(() => {
    if (!items?.length || (!loaded && !history)) return { shown: [], more: false };
    return history ? reportShown(items, task, run, history)
      : { shown: runShown(items, run.run_id), more: !reachesRunStart(items, run.run_id) };
  }, [items, loaded, task, run, history]);
  // Receipts and task conversations already load and retain their timeline.
  // A report in a different chat reads the task's timeline when reached.
  useEffect(() => {
    if (!reportVisible || link.state !== "online") return;
    return session.watchTimeline(task.task_id);
  }, [reportVisible, link.state, session, task.task_id]);
  // A new first sequence starts the next read. No progress stops paging.
  const before = ended && more && timeline?.hasMore && (!history || timeline.items.length < REPORT_LOOKBACK)
    ? timeline.items[0]?.seq : undefined;
  useEffect(() => {
    if (link.state !== "online" || reportVisible === false) return;
    if (reportVisible && !loaded) void session.loadTimeline(task.task_id).catch(() => undefined);
    else if (loaded && before !== undefined) void session.loadTimeline(task.task_id, true).catch(() => undefined);
  }, [before, loaded, reportVisible, link.state, session, task.task_id]);
  return shown;
}
