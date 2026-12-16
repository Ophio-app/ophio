// SPDX-License-Identifier: Apache-2.0
//
// The top of a receipt: what the latest run came to and what to do about it.
// What it asks or left undone comes first with the way to answer or carry on;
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
import { describeError, shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { draftNewTask, taskPr, useGithubSupported } from "../../app/github";
import { Age } from "../../design/Age";
import { Button } from "../../design/Button";
import { Pill } from "../../design/Chip";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import { useNow } from "../../design/time";
import { draftKey } from "../../app/ui";
import type { NewWork, Project, Run, Task } from "../../protocol/types";
import { defaultLaunchPolicy } from "../../app/launchPolicy";
import { reviewPlan, type CarryPlan } from "../talk/carryPlan";
import { ModeSwitch } from "../talk/ModeSwitch";
import { writerHoldState } from "../talk/intent";
import { sendOnOpen, takeSendAsk } from "../talk/sendOnOpen";
import { ShownCard } from "../talk/Shown";
import { ChatResults } from "../talk/ChatResults";
import { isResult, reportShown, type ChatResultHistory } from "../talk/resultItems";
import { useGithubLinkable } from "../github/GithubDoors";
import { PrSheet } from "../github/PrSheet";
import { ReviewResultCard, TaskFindings } from "../github/ReviewResult";
import { useArchive } from "./archive";
import { carryOn, carryOnHold } from "./carryOn";
import { CARRY_ON, TRY_AGAIN, newWorkMeta, reachesRunStart, runShown, type Outcome, type RunShown } from "./outcome";
import { useCanWork } from "./shared";
import { followUpLine, verificationLine } from "./logic";
import "./work.css";

export function OutcomeCard({ task, run, project, outcome, plan, writing, compact, onWrite, onSent, onCorrect, onFollow, onSeeChanges, chatReport }: {
  task: Task;
  run: Run;
  project: Project;
  outcome: Outcome;
  plan: CarryPlan | null;
  /** Whether the message below is open, so there's no need to offer it. */
  writing: boolean;
  /** Smaller buttons, where it ends a conversation. */
  compact?: boolean;
  /** Opens the message below. */
  onWrite?: () => void;
  /** After Carry on or Try again reached the computer. */
  onSent?: () => void;
  /** Drafts what to fix, on a picture where there is one. */
  onCorrect?: () => void;
  /** Opens the conversation in Talk. */
  onFollow?: () => void;
  /** Shows the changed files where they already are; otherwise the receipt opens at them. */
  onSeeChanges?: () => void;
  /** Shows this task's result under a turn of the chat that started it. */
  chatReport?: { history: ChatResultHistory; visible: boolean; canContinue: boolean; queued: boolean; requests: ReactNode; onOpenTask: () => void };
}) {
  const app = useApp();
  const { ui, profile } = app;
  const heading = useId();
  const can = useCanWork();
  const github = useGithubLinkable(project);
  const archive = useArchive();
  const [error, setError] = useState<string | null>(null);
  const [planning, setPlanning] = useState(false);
  const [carrying, setCarrying] = useState(false);
  const [prOpen, setPrOpen] = useState(false);
  const hold = useHost((s) => carryOnHold(s, task), shallowEqual);
  // A message still on its way, or not known to have arrived, is settled
  // first, so a second tap never sends it twice.
  const inDoubt = useUi((s) => {
    const phase = s.drafts[draftKey(task.project_id, task.task_id)]?.attempt?.phase;
    return phase === "sending" || phase === "unknown";
  });
  const now = useNow();
  const found = task.github?.link.type === "find";
  const ended = outcome.kind !== "waiting";
  const shown = useRunShown(task, run, ended, chatReport?.visible, chatReport?.history);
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
  const carry = async (text: string) => {
    setCarrying(true); setError(null);
    try {
      const sent = await carryOn(app, task, text, hold !== null);
      if (sent.ok) onSent?.();
      else {
        setError(sent.attempt.detail ?? "It wasn’t sent.");
        // What happened to it is kept with the message below.
        onWrite?.();
      }
    } finally {
      setCarrying(false);
    }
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
  const result = (outcome.kind === "done" || chatReport) && !plan && (prShown
    ? <Button variant="primary" size={size} icon={GitPullRequest} onClick={() => setPrOpen(true)}>See pull request #{pr!.number}</Button>
    : changed > 0 && <Button variant="primary" size={size} icon={FileDiff}
      onClick={onSeeChanges ?? (() => ui.push({ screen: "receipt", taskId: task.task_id, runId: run.run_id, section: "changes" }))}>
      See changes · {changed} {changed === 1 ? "file" : "files"}</Button>);
  const archiveButtons = ended && !chatReport && <>
    <Button icon={Archive} size={size} variant={outcome.kind === "done" && !plan && !outcome.doubts.length && !outcome.newWork.length && !result ? "primary" : "secondary"}
      disabled={!archive.can} onClick={() => archive.ask([task], archived)}>Archive</Button>
    {outcome.kind === "done" && <Button icon={Pencil} size={size} disabled={!archive.can}
      onClick={() => archive.ask([task], () => ui.openTask(task.project_id, null))}>Archive and start new</Button>}
  </>;
  const mayContinue = !chatReport || chatReport.canContinue;
  return (
    <section className={`receipt-outcome receipt-outcome--${outcome.kind}${outcome.doubts.length ? " receipt-outcome--doubt" : ""}${quiet ? " receipt-outcome--quiet" : ""}`} aria-labelledby={heading}>
      {chatReport ? <>
        <h3 id={heading} className="receipt-outcome__title">{task.title}</h3>
        <p className="task-report__status">{outcome.title}</p>
      </> : <h2 id={heading} className={quiet ? "visually-hidden" : "receipt-outcome__title"}>{outcome.title}</h2>}
      {outcome.detail && !quiet && <p className="receipt-outcome__detail">{outcome.detail}</p>}
      {outcome.kind === "done" && run.outcome?.verification?.status !== "failed" && verificationLine(run) && <p className="fine">{verificationLine(run)}</p>}
      {followUpLine(run) && <p className="fine">{followUpLine(run)}</p>}
      {outcome.kind === "watching" && task.wake && <p className="fine">
        Nothing’s needed from you. {task.wake.answer ? "Ophio wakes it when the answer comes" : task.wake.at > now ? <>Ophio wakes it <Age at={task.wake.at} /></> : "Ophio wakes it once the project is free"}.
      </p>}
      {outcome.items.length > 0 && <ul className="receipt-outcome__items">
        {outcome.items.map((item, i) => <li key={i}>{item}</li>)}
      </ul>}
      {chatReport?.requests}
      {/* Its pull request's review, and what a review task's findings came to. */}
      {prShown && <ReviewResultCard task={task} />}
      <TaskFindings review={task.review} />
      {shown.length > 0 && <div className="receipt-outcome__shown">
        <h3>{shown.length === 1 ? "What it showed you" : `What it showed you · ${shown.length}`}</h3>
        {chatReport && visuals.length > 0 && <ChatResults items={visuals} chatId={chatReport.history.chatId} fromTask={task.task_id} inReport />}
        {showing.map((r) => <ShownCard key={r.key} shown={r.shown} taskId={task.task_id} at={r.at} />)}
        {more > 0 && (chatReport ? <MoreShown items={cards.slice(SHOWN_IN_CARD)} taskId={task.task_id} />
          : <p className="fine">{more === 1 ? "It showed you one more earlier in the conversation."
            : `It showed you ${more} more earlier in the conversation.`}</p>)}
      </div>}
      {/* Carrying out a plan is Work: said right above the button. */}
      {outcome.kind === "done" && plan && <ModeSwitch from={task.mode ?? "work"} to="work" who="It"
        flags={task.launch_policy ? { harness: task.harness, launchPolicy: task.launch_policy } : null} />}
      <div className="work-actions">
        {outcome.kind === "waiting" && onFollow && <Button variant="primary" icon={MessageSquare} onClick={onFollow}>Open the conversation</Button>}
        {outcome.kind === "needs_you" && !writing && onWrite && <Button variant="primary" size={size} icon={MessageSquare} onClick={onWrite}>Answer</Button>}
        {mayContinue && (outcome.kind === "unfinished" || outcome.kind === "stopped") && carryButton("Carry on", CARRY_ON)}
        {mayContinue && outcome.kind === "watching" && carryButton("Carry on now", CARRY_ON, "secondary")}
        {mayContinue && outcome.kind === "failed" && <>
          {carryButton("Try again", TRY_AGAIN)}
          {onCorrect && <Button onClick={onCorrect}>Say what to fix</Button>}
        </>}
        {/* Continuing is the button below, or the message itself in Talk. */}
        {outcome.kind === "done" && plan && <Button variant="primary" size={size} pending={planning} disabled={!can} onClick={() => void carryOutPlan()}>Carry out this plan</Button>}
        {result}
        {archiveButtons}
        {chatReport && <Button size={size} icon={SquareArrowOutUpRight} onClick={chatReport.onOpenTask}>Open task</Button>}
      </div>
      {chatReport?.queued && <p className="fine">In Next up</p>}
      {mayContinue && hold && (outcome.kind === "unfinished" || outcome.kind === "stopped" || outcome.kind === "failed" || outcome.kind === "watching") && <p className="fine">
        {outcome.kind === "failed" ? "Try again" : outcome.kind === "watching" ? "Carry on now" : "Carry on"} waits in Next up. {writerHoldState(hold)}.
      </p>}
      {mayContinue && inDoubt && (outcome.kind === "unfinished" || outcome.kind === "stopped" || outcome.kind === "failed" || outcome.kind === "watching") && <p className="fine">
        {chatReport ? "Open the task to check the message" : "Check the message below first"}: it may already have reached {profile.name}.
      </p>}
      {found && <div className="receipt-outcome__found">
        <p>What it found is filed as issues, and fixes are queued where the review asked for them.</p>
        <div className="work-actions">
          <Button icon={CircleDot} onClick={() => ui.push({ screen: "github", projectId: task.project_id, view: "issues" })}>Issues</Button>
          <Button icon={ListChecks} onClick={() => ui.push({ screen: "next_up" }, "work")}>Next up</Button>
        </div>
      </div>}
      {/* A chat shows its suggested work as a card under the turn instead. */}
      {outcome.newWork.length > 0 && !task.conversation && !chatReport && <div className="receipt-outcome__new">
        <h3>{outcome.newWork.length === 1 ? "New work it found" : `New work it found · ${outcome.newWork.length}`}</h3>
        {outcome.newWork.map((w, i) => <div className="receipt-new-work work-card" key={i}>
          <div className="receipt-new-work__head">
            <h4>{w.title}</h4>
            <Pill>{newWorkMeta(w)}</Pill>
          </div>
          {w.brief && w.brief !== w.title && <p className="receipt-new-work__brief">{w.brief}</p>}
          <ModeSwitch from={task.mode ?? "work"} chat={!!task.conversation} to={w.mode} flags={{ harness: run.harness, launchPolicy: defaultLaunchPolicy(run.harness) }} />
          <Button variant={!result && i === 0 ? "primary" : "secondary"} size="sm" icon={Play} onClick={() => start(w)}>Start</Button>
        </div>)}
      </div>}
      {error && <Notice tone="stop">{error}</Notice>}
      {archive.sheet}
      {prShown && <PrSheet open={prOpen} onClose={() => setPrOpen(false)} projectId={task.project_id} number={pr!.number} task={task} />}
    </section>
  );
}

function MoreShown({ items, taskId }: { items: RunShown[]; taskId: string }) {
  const [open, setOpen] = useState(false);
  return <details className="work-details" onToggle={e => setOpen(e.currentTarget.open)}>
    <summary>{items.length === 1 ? "Show one more item" : `Show ${items.length} more items`}</summary>
    {open && items.map(r => <ShownCard key={r.key} shown={r.shown} taskId={taskId} at={r.at} />)}
  </details>;
}

/** How many of the things a run showed its card holds open. */
const SHOWN_IN_CARD = 4;

// A report is a guest in another conversation. Bound automatic look-back;
// Open task still has the full history, however long the work took.
const REPORT_LOOKBACK = 480;

function useRunShown(task: Task, run: Run, ended: boolean, reportVisible?: boolean, history?: ChatResultHistory): RunShown[] {
  const { session } = useApp();
  const link = useLink();
  const timeline = useHost((s) => s.timelines[task.task_id]);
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
