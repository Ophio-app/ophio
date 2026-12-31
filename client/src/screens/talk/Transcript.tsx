// SPDX-License-Identifier: Apache-2.0
import { carriedPlan, sentPlan, useCarryPlan, type CarryPlan } from "./carryPlan";
import { continuationSelection, planReviewSelection } from "./continuationSelection";
import { StepsMark } from "./StepsMark";
import { ToolInput, toolInput, toolLabel } from "./toolInput";
import { unstartedQueueItem } from "../work/queueStatus";
import { taskActivity, taskStatus } from "../work/taskActivity";
import { awaitingInputBack } from "../../state/handBack";
import { ReproductionReceipt } from "../annotate/ReproductionReview";
//
// One task's conversation. The person's words and the agent's replies lead;
// tool steps fold into quiet groups that open on demand; approvals are
// answered where they appear; each message says how far it really got.

import { AlarmClock, ChevronDown, CircleCheck, CircleHelp, CircleSlash, CircleX, MessageSquareReply, Paperclip, ReceiptText, ScrollText, ShieldCheck, ShieldQuestion, ShieldX } from "lucide-react";
import { memo, useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { TaskMarkdown } from "./TaskMarkdown";
import { Age } from "../../design/Age";
import { StatusBadge, StatusMark, type StatusKind } from "../../design/StatusMark";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { StateLine, type DeliveryPhase } from "../../design/StateLine";
import { clockTime, useNow } from "../../design/time";
import type { DeliveryState, Project, QueueItem, Run, Task, TaskMode } from "../../protocol/types";
import { InlineApprovalDecision } from "../work/shared";
import { withoutOutcome } from "../../state/outcomeReport";
import { isTaskRunning, liveTextForTask, pendingApprovals, taskRuns, timelineForTask } from "../../state/projection";
import { HeldMessage } from "./HeldMessage";
import { WorkCard } from "./WorkCard";
import { PictureGroup } from "../../design/PictureViewer";
import { ShownCard } from "./Shown";
import { ChatResults } from "./ChatResults";
import { chatResults, type ChatResultHistory } from "./resultItems";
import { TaskReportCard } from "./TaskReportCard";
import { useStore } from "../../state/store";
import { handBackHistory, withHandBacks } from "./handBackHistory";
import { NotAllowed } from "../../shell/NotAllowed";
import { modelName } from "./catalog";
import { agentLabel } from "./intent";
import { CONVERSATION_SUMMARY_PROMPT, routineActivity } from "./conversation";
import { SUMMARY_PROMPT } from "./summarize";
import { SentFiles } from "./SentFiles";
import { useSendBusy, type PendingReply as PendingSend } from "./send";
import { RunStruggle } from "../RunStruggle";
import { bundleSummary, hasMarkup, keepUnchanged, leftOut, NOT_RUN, rows, runEnd, stepSummary, stepsSummary, type ActivityItem, type Row, type Step } from "./timeline";
import { UpdateButton } from "../../app/UpdateButton";
import { latestRun } from "../work/logic";
import { summaryRows } from "./summaryRows";
import { useFollowTimeline } from "./useFollowTimeline";
import { PreviousMessages } from "./PreviousMessages";
import { beforeThose, messageRows, rowKeys } from "./earlierMessages";
import { relayed, type Relayed } from "./relayed";
import { ShortMessage, SummaryText } from "./SummaryText";
import { LatestJudges } from "./Judges";
import { ChatTasks } from "./ChatTasks";
import { TurnNow } from "./TurnNow";
import { updateRoute } from "../../app/updates";

// Only plan steps need the earlier text; every other row keeps a stable prop so RowView stays memoized.
export const NO_PLANS: string[] = [];

const DELIVERY: Record<DeliveryState, DeliveryPhase> = {
  host_accepted: "agent_unconfirmed",
  queued_for_boundary: "queued_for_boundary",
  native_delivered: "native_delivered",
  failed: "not_delivered",
  unknown: "unknown",
  cancelled: "not_delivered",
};

export const Transcript = memo(function Transcript({ task, agent, summary = false, focused = false, afterReply, outcome }: {
  task: Task; agent: string; summary?: boolean; focused?: boolean;
  /** Warnings on a finished Task belong just after the answer, not below its pictures. */
  afterReply?: React.ReactNode;
  /** What a Chat's latest turn came to: right under its reply, above its files. */
  outcome?: React.ReactNode;
}) {
  const newest = useHost(s => latestRun(task, s.runs));
  const latest = summary ? newest : undefined;
  const { session, profile } = useApp();
  const plan = useCarryPlan(task);
  const taskId = task.task_id;
  const handBacks = useStore(handBackHistory(session), records => records);
  const online = useLink().state === "online";
  const active = useHost((s) => isTaskRunning(s, task));
  const currentRun = useHost(s => {
    const run = s.runs[task.current_run ?? ""];
    return run?.task_id === taskId ? run : undefined;
  });
  const control = useHost(s => s.control[task.target_id ?? ""]);
  const status = taskStatus(task, currentRun, control);
  const waitingStatus = awaitingInputBack(task, currentRun, control) ? status : null;
  const targetKnown = useHost((s) => s.targets.some((t) => t.target_id === task.target_id));
  const blocking = useHost(s => pendingApprovals(s, taskId).filter(a => a.run_id === task.current_run).map(a => a.kind), shallowEqual);
  const approvalBlocked = blocking.length > 0;
  const waiting = approvalBlocked || !!waitingStatus || task.state === "awaiting_decision" || currentRun?.state === "awaiting_input" || currentRun?.state === "awaiting_approval";
  const runs = useHost(s => taskRuns(s, taskId), shallowEqual);
  const harnesses = useHost(s => s.harnesses);
  const queue = useHost(s => s.queues[task.project_id]);
  const queued = unstartedQueueItem(task, runs, queue);
  // Before any run the first message has reached only the computer; the
  // queue item, when there is one, says where it waits.
  const unstarted = task.state === "accepted" && !task.current_run && runs.length === 0;
  const timeline = useHost((s) => timelineForTask(s, taskId));
  const project = useHost((s) => s.projects[task.project_id]);
  // Rows keep their identity until the timeline or runs change, so the clock and streamed text leave RowView memoized,
  // and a new item leaves every row it does not change as it was, so only that row renders.
  // What this phone holds is shown while the newest page is on its way,
  // rather than loading dots. The page then joins it in place.
  const showing = !!timeline && (timeline.loaded || timeline.items.length > 0);
  const loadedItems = showing ? timeline.items : null;
  const history = useMemo(() => task.conversation && loadedItems ? chatResults(task, loadedItems, runs) : null, [loadedItems, runs, task]);
  const shownRows = useRef<Row[]>([]);
  const timelineRows = useMemo(() => shownRows.current = keepUnchanged(shownRows.current, loadedItems ? rows(loadedItems, runs, !!task.conversation) : []), [loadedItems, runs, task.conversation]);
  const byId = useMemo(() => new Map(runs.map(run => [run.run_id, run])), [runs]);
  // A live text delta can introduce a new speaker, but it doesn't change
  // who wrote any earlier reply. Don't scan the history on every delta.
  const speakers = useMemo(() => {
    const agents = new Set<string>();
    if (task.conversation) for (const row of timelineRows) {
      if (row.kind !== "agent" || !row.runId) continue;
      const run = byId.get(row.runId);
      if (run) agents.add(run.harness);
      if (agents.size > 1) break;
    }
    return agents;
  }, [timelineRows, byId, task.conversation]);
  const showSpeakers = useHost(s => {
    if (!task.conversation) return false;
    if (speakers.size > 1) return true;
    let speaker = speakers.values().next().value;
    for (const l of liveTextForTask(s, taskId)) {
      const run = s.runs[l.runId];
      if (!run || speaker === run.harness || !withoutOutcome(l.text).trim()) continue;
      if (speaker !== undefined) return true;
      speaker = run.harness;
    }
    return false;
  });
  // Summary presents deliverables here, not a second time in the outcome.
  const { error, older, load, allowed } = useFollowTimeline(taskId, summary && latest && (latest.ended_at != null || waiting) ? latest.run_id : null);

  if (!showing || !timeline) {
    return !allowed ? (
      <NotAllowed what="read or steer tasks" permission="tasks" />
    ) : <>{afterReply}{(error || !online) && outcome}{error ? (
      <Notice tone="warn" title="Couldn’t load this conversation" action={<Button size="sm" onClick={() => load(false)}>Try again</Button>}>
        {error.text}
      </Notice>
    ) : (
      <div className="talk-loading" aria-busy="true" aria-label="Loading the conversation">
        <span />
        <span />
        <span />
      </div>
    )}{task.conversation && <PendingReply task={task} summary={summary} />}</>;
  }

  const all = withHandBacks(timelineRows, handBacks.filter(r => r.taskId === taskId && session.sameCommandHistory(r.history)));
  // In a conversation each message is a run; the person's words mark it.
  const kept = summary ? summaryRows(all, task, runs, latest, focused) : [];
  // Until a running task has something to show, what it was asked fills the page.
  const asked = summary && !kept.length && active && !waiting && !plan?.latest && !latest?.outcome?.summary
    ? all.findLast(r => r.kind === "user" && !relayed(r.text)) : undefined;
  const list = summary ? asked ? [asked] : kept
    : task.conversation ? all.filter(r => r.kind !== "run_started" || r.number === 1 || !!byId.get(r.runId)?.chat_handover) : all;
  const questions = latest?.state === "completed" && latest.outcome?.report?.status === "needs_you" && task.state !== "archived" ? latest.outcome.report.questions : undefined;
  const result = summary && latest?.outcome?.summary && !list.some(r => r.kind === "agent" && r.runId === latest.run_id)
    ? latest.outcome.summary : null;
  // The model can change between a conversation's messages, so a reply from
  // another model than the one before it says which.
  const switched = new Map<string, string>();
  if (task.conversation) {
    let before: string | null = null;
    for (const r of list) {
      if (r.kind !== "run_ended") continue;
      const run = byId.get(r.runId);
      const model = run ? run.actual_model ?? run.requested_model : null;
      if (before !== null && model && model !== before) switched.set(r.runId, modelName(model, harnesses.find(h => h.kind === run?.harness)));
      if (model) before = model;
    }
  }
  const firstUser = list.findIndex(r => r.kind === "user");
  const lastUser = list.findLastIndex((r) => r.kind === "user");
  const inlinePlan = plan?.latest ? plan : null;
  const planMessage = inlinePlan ? list.findLastIndex(r => r.kind === "agent" && !!r.text.trim() && inlinePlan.text.includes(r.text.trim()) && timeline.items.some(i => `s${i.seq}` === r.key && i.run_id === inlinePlan.runId)) : -1;
  const planStep = inlinePlan ? list.findLastIndex(r => r.kind === "steps" && r.steps.some(st => st.run_id === inlinePlan.runId && st.item.tool === "ExitPlanMode")) : -1;
  const planPosition = planMessage >= 0 ? planMessage : planStep >= 0 ? planStep : list.length - 1;
  const carries = (row: Row) => row.kind !== "user" ? undefined : sentPlan(row.text, row.carried, runs, timeline);

  const anchor = summary && task.conversation && !focused ? list.findLastIndex((r, i) => i > lastUser && r.kind === "agent" && r.runId === latest?.run_id) : -1;
  // Summary keeps what matters now in view and puts the rest one tap away, in
  // its own sheet: a page loaded in place would be hidden again at once.
  // Until its page is read, a conversation may be only what arrived lately.
  // Online the page is on its way; offline, say that this isn't all of it.
  const fromStart = timelineRows.some(r => r.kind === "run_started" && r.number === 1);
  const onScreen = () => new Set(list.flatMap(rowKeys));
  const offered = summary && allowed && ((timeline.hasMore && (timeline.loaded || !online && !fromStart))
    || beforeThose(messageRows(all, runs, !!task.goal || !task.conversation), onScreen()).length > 0);
  const earlier = summary ? <PreviousMessages key={taskId} task={task} agent={agent} project={project} runs={runs} timeline={timeline} offered={offered} onScreen={onScreen} />
    : timeline.hasMore && !focused && (timeline.loaded ? <div className="talk-log__earlier">
    <Button variant="quiet" size="sm" pending={older} onClick={() => load(true)}>
      {older ? "Loading earlier messages" : "Show earlier messages"}
    </Button>
  </div> : !online && !fromStart && <p className="talk-log__earlier">Earlier messages load once {profile.name} is connected.</p>);
  const fromTop = summary && (focused || !task.conversation);
  const last = list.at(-1);
  const stepping = last?.kind === "steps" && stepsSummary(last.steps, last.ended).running;
  // What the turn came to is read with its reply: before files, results and
  // suggestions that can push it off the screen.
  const cardAt = outcome && summary ? list.findLastIndex((r, i) => i > lastUser && r.kind === "agent" && r.runId === latest?.run_id) : -1;
  const fallback = result && !inlinePlan && <li data-summary-start="" className="talk-log__item talk-log__item--agent">
    <SummaryText key={latest?.run_id} taskId={taskId} text={result} questions={questions} />
    {cardAt < 0 && outcome}
  </li>;
  return (
    <div className="talk-log">
      {earlier}
      {error?.earlier && (
        <Notice tone="warn" title="Couldn’t load earlier messages">
          {error.text}
        </Notice>
      )}
      <PictureGroup order={list.filter(r => r.kind === "shown").map(r => r.key)}>
      <ol className="talk-log__list" aria-label="Conversation">
        {fromTop && fallback}
        {afterReply && list[0]?.kind !== "agent" && <li>{afterReply}</li>}
        {list.map((r, i) => (
          <li key={r.key} data-summary-start={i === anchor ? "" : undefined} className={`talk-log__item talk-log__item--${r.kind}`}>
            {inlinePlan && i === planPosition && planMessage < 0 && <FinishedPlan task={task} plan={inlinePlan} showText summary={summary} />}
            <RowView summary={summary} questions={r.kind === "agent" && r.runId === latest?.run_id ? questions : undefined}
              row={r} carries={carries(r)} shownPlans={r.kind === "steps" && r.steps.some(st => st.item.tool === "ExitPlanMode") ? list.slice(0, i).flatMap(row => row.kind === "agent" ? [row.text] : []).concat(inlinePlan && i >= planPosition && planMessage < 0 ? [inlinePlan.text] : []) : NO_PLANS} showDelivery={r.kind === "user" && (summary || i === lastUser || r.delivery === "failed" || r.delivery === "unknown" || r.delivery === "queued_for_boundary" || r.delivery === "cancelled")} agent={agent} taskId={taskId} conversation={!!task.conversation} showSpeaker={showSpeakers} replyModel={r.kind === "run_ended" ? switched.get(r.runId) : undefined} currentMode={r.kind === "run_ended" && r.runId === task.current_run ? task.mode ?? "work" : undefined} unstarted={i === firstUser && unstarted} queued={i === firstUser ? queued : undefined} />
            {inlinePlan && i === planPosition && planMessage >= 0 && <FinishedPlan task={task} plan={inlinePlan} showText={false} />}
            {i === 0 && r.kind === "agent" && afterReply}
            {i === cardAt && outcome}
            {history && r.kind === "run_ended" && !r.resumed && <>
              {!summary && r.struggle && <RunStruggle struggle={r.struggle} />}
              <TurnWork task={task} run={byId.get(r.runId)} project={project} history={history.get(r.runId)} summary={summary} />
            </>}
          </li>
        ))}
        {!fromTop && fallback}
        {!summary && <LiveReplies taskId={taskId} showSpeaker={showSpeakers} />}
        {error && !error.earlier && <li><Notice tone="warn" title="Couldn’t load the newest messages" action={<Button size="sm" onClick={() => load(false)}>Try again</Button>}>
          {error.text}
        </Notice></li>}
        {task.conversation && allowed && <PendingReply task={task} summary={summary} list={list} />}
      </ol>
      </PictureGroup>
      {inlinePlan && list.length === 0 && <FinishedPlan task={task} plan={inlinePlan} showText summary={summary} />}
      {cardAt < 0 && !fallback && outcome}
      {/* With none of their messages loaded, the last is no later than what is. */}
      {summary && task.conversation && <LatestJudges task={task} alone={!list.length && !fallback}
        spokeAt={all.findLast(r => r.kind === "user" && !relayed(r.text))?.at ?? (timeline?.hasMore ? loadedItems?.[0]?.at : undefined)} />}
      {task.conversation && <ChatTasks chat={task} latest={newest} />}
      {active && online && <TurnNow key={task.current_run} task={task} summary={summary} waiting={waiting} lastStep={summary ? latestStep(timelineRows) : null}
        shown={summary ? lastWords(list, task.current_run) : undefined} />}
      {/* A paused agent's bar, just below, says so with its Resume. */}
      {active && !(waitingStatus && targetKnown) && !(summary && approvalBlocked) && <Working task={task} online={online} summary={summary} stepping={stepping} waiting={waiting ? (approvalBlocked ? blocking.every(k => k === "question") ? "Waiting for your answer" : "Waiting for your approval" : waitingStatus ?? "Waiting for you") : null} status={status} />}
    </div>
  );
});

/** The step the turn is on now, which Summary leaves out of the conversation. */
function latestStep(list: Row[]): string | null {
  const row = list.findLast((r) => r.kind === "steps" || r.kind === "run_started");
  return row?.kind === "steps" && !row.ended ? stepsSummary(row.steps).latest : null;
}

/** The last thing the turn's agent said that is on screen. */
function lastWords(list: Row[], runId: string | null | undefined): string | undefined {
  const row = list.findLast((r) => r.kind === "agent");
  return row?.kind === "agent" && row.runId === runId ? row.text : undefined;
}

/** The host can show the message before the request returns. Matching a new
 * visible row only hides our preview; only the receipt can spend the draft. */
function PendingReply({ task, summary, list }: { task: Task; summary: boolean; list?: Row[] }) {
  const reply = useSendBusy(task.project_id, task.task_id)?.reply;
  if (!reply) return null;
  const text = reply.text.trim();
  if (list?.some(row => row.kind === "user" && row.messageSeq > reply.afterSeq && row.text === text &&
    (row.bundle?.files?.length ?? 0) === reply.files && !!(row.bundle && hasMarkup(row.bundle)) === reply.markup)) return null;
  const bubble = <PendingMessage reply={reply} summary={summary} />;
  return list ? bubble : <ol className="talk-log__list">{bubble}</ol>;
}

/** A conversation from the tap that starts it until the computer has it: the
 * first message, on its way, where the transcript will show it. */
export function StartingConversation({ reply }: { reply: PendingSend }) {
  return <div className="talk-log">
    <ol className="talk-log__list" aria-label="Conversation"><PendingMessage reply={reply} summary={false} /></ol>
  </div>;
}

function PendingMessage({ reply, summary }: { reply: PendingSend; summary: boolean }) {
  const text = reply.text.trim();
  return <li className="talk-log__item talk-log__item--user" data-summary-start={summary ? "" : undefined}>
    <div className="talk-user">
      {text && (summary ? <ShortMessage text={text} /> : <p className="talk-user__text">{text}</p>)}
      {(reply.markup || reply.files > 0) && <p className="talk-user__attach">
        <Paperclip aria-hidden strokeWidth={2.1} />
        {[reply.markup && "Markup", reply.files > 0 && `${reply.files} ${reply.files === 1 ? "file" : "files"}`].filter(Boolean).join(" · ")}
      </p>}
      <StateLine phase="sending" className="talk-user__state" />
    </div>
  </li>;
}

/** Reuse the transcript's runs subscription, not one per completed turn. */
export const TurnWork = memo(function TurnWork({ task, run, project, history, summary }: { task: Task; run: Run | undefined; project: Project | undefined; history?: ChatResultHistory; summary: boolean }) {
  // A scheduled run's suggestions start separate tasks, one at a time: never
  // Do it here, which would continue the restricted scheduled task.
  return run ? <>
    {history && !!run.reported?.length && <TaskReportCard reported={run.reported} history={history} summary={summary} />}
    {project && <WorkCard chat={task} run={run} project={project} scheduled={!!run.outcome?.report?.scheduled} summary={summary} />}
  </> : null;
});

// Streamed text, live activity and the clock change many times a second; each
// is read by the small part that shows it, so the conversation above stays put.

function LiveReplies({ taskId, showSpeaker }: { taskId: string; showSpeaker: boolean }) {
  const live = useHost((s) => liveTextForTask(s, taskId), shallowEqual);
  return live.map((l) => (
    <li key={l.key} className="talk-log__item talk-log__item--agent">
      <div className="talk-agent talk-agent--live" aria-live="off">
        {showSpeaker && <RunSpeaker runId={l.runId} />}
        <TaskMarkdown text={withoutOutcome(l.text)} taskId={taskId} />
      </div>
    </li>
  ));
}

/** What holds the agent up, or the step it says it is on, after the last
 * message. The chat's heading has the one working mark: that it is working at
 * all, or on the step the row just above names, shows nothing more here, and
 * is only said to a screen reader. */
function Working({ task, online, waiting, status, summary, stepping }: { task: Task; online: boolean; waiting: string | null; status: string | null; summary: boolean; stepping: boolean }) {
  const activity = useHost((s) => summary ? null : taskActivity(s, task));
  const text = waiting ?? activity?.text ?? (task.state === "dispatching" ? "Starting" : status ?? "Working");
  const said = !waiting && online && (routineActivity(text) || stepping || (!!task.checking && !activity));
  return (
    <p className={said ? "visually-hidden" : "talk-working"} role="status">
      {text}{!online && <> · last reported <Age at={activity?.at ?? task.updated_at} suffix=" ago" /></>}
    </p>
  );
}

/** Another agent's answer, or a reminder the agent set: one line across the
 * conversation, opening to the rest. The person sent none of it. */
function RelayedNote({ note, taskId }: { note: Relayed; taskId: string }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const Icon = note.kind === "answer" ? MessageSquareReply : AlarmClock;
  const line = <>
    <Icon className="talk-relayed__icon" aria-hidden strokeWidth={2.1} />
    <span className="talk-relayed__text"><span className="talk-relayed__title">{note.title}</span>{" "}<span className="talk-relayed__about">{note.about}</span></span>
  </>;
  return (
    <div className="talk-relayed">
      {note.body === null ? <p className="talk-relayed__head">{line}</p> : <button type="button" className="talk-relayed__head" aria-expanded={open} aria-controls={id} onClick={() => setOpen((o) => !o)}>
        {line}
        <ChevronDown className="talk-steps__chev" aria-hidden />
      </button>}
      {open && note.body !== null && <div className="talk-relayed__body" id={id}><TaskMarkdown text={note.body} taskId={taskId} /></div>}
    </div>
  );
}

/** A first message before any run: where it waits, and whether it may start without asking while that permission lasts. */
function Unstarted({ queued, computer }: { queued?: QueueItem; computer: string }) {
  const now = useNow();
  const permission = queued ? queued.authorization === "auto_start" && (!queued.authorization_expires_at || queued.authorization_expires_at > now) ? "Starts by itself" : "Asks you first" : undefined;
  return <StateLine phase={permission ? "waiting_in_next_up" : "host_accepted"} detail={permission} computer={computer} className="talk-user__state" />;
}

/** A request Øphio words for the person: the bubble says what they asked, and opens to the words sent. */
const ASKED: Record<string, string> = { [CONVERSATION_SUMMARY_PROMPT]: "Sum up so far", [SUMMARY_PROMPT]: "Summarize what happened" };

export const RowView = memo(function RowView({ row, carries, showDelivery, agent, taskId, conversation, showSpeaker, replyModel, currentMode, unstarted, queued, shownPlans, summary, questions }: { summary?: boolean; questions?: string[]; row: Row; carries?: string; showDelivery: boolean; agent: string; taskId: string; conversation: boolean; showSpeaker: boolean; replyModel?: string; currentMode?: TaskMode; unstarted: boolean; queued?: QueueItem; shownPlans: string[] }) {
  const { profile, ui } = useApp();
  switch (row.kind) {
    case "user": {
      const note = row.bundle ? null : relayed(row.text);
      if (note && row.delivery !== "queued_for_boundary" && row.delivery !== "cancelled") return <RelayedNote note={note} taskId={taskId} />;
      // An annotation sent on its own is the whole message: it takes the bubble.
      const alone = !row.text.trim();
      const carried = carriedPlan(row.text, carries);
      const asked = ASKED[row.text];
      return (
        <div className="talk-user">
          {!alone && (asked ? (
            <details className="talk-user__text talk-user__asked">
              <summary><ScrollText aria-hidden strokeWidth={2.1} />{asked}<ChevronDown aria-hidden strokeWidth={2.1} className="talk-user__more" /></summary>
              <p>{row.text}</p>
            </details>
          ) : summary ? <ShortMessage text={carried?.message ?? row.text} /> : <p className="talk-user__text">{carried?.message ?? row.text}</p>)}
          {carried && !summary && <PlanFigure carried={carried} taskId={taskId} />}
          {row.bundle && hasMarkup(row.bundle) && (
            <p className={`talk-user__attach${alone ? " talk-user__attach--alone" : ""}`}>
              <Paperclip aria-hidden strokeWidth={2.1} />
              {bundleSummary({ ...row.bundle, files: [] })}
            </p>
          )}
          {!!row.bundle?.files?.length && <SentFiles files={row.bundle.files} />}
          {row.bundle && <ReproductionReceipt bundle={row.bundle} delivery={row.delivery} />}
          {unstarted && row.delivery === "host_accepted"
            ? <Unstarted queued={queued} computer={profile.name} />
            : row.delivery === "queued_for_boundary" || row.delivery === "cancelled"
            ? <HeldMessage taskId={taskId} messageSeq={row.messageSeq} delivery={row.delivery} withdrawn={row.withdrawn} revoked={row.revoked}
                request={{ item: { kind: "user_message", text: row.text, bundle: row.bundle, delivery: row.delivery } }} />
            : showDelivery && !(summary && row.delivery === "native_delivered") && <StateLine phase={DELIVERY[row.delivery]} computer={profile.name} className="talk-user__state" />}
        </div>
      );
    }
    case "agent":
      return (
        <div className="talk-agent">
          {showSpeaker && <RunSpeaker runId={row.runId} />}
          {summary ? <SummaryText text={row.text} taskId={taskId} questions={questions} />
            : <TaskMarkdown text={row.text} taskId={taskId} />}
        </div>
      );
    case "steps":
      return <Steps taskId={taskId} steps={row.steps} ended={row.ended} stopped={row.stopped} shownPlans={shownPlans} />;
    case "approval":
      return <InlineApproval approvalId={row.approvalId} runId={row.runId} agent={agent} />;
    case "run_started":
      return conversation ? <ChatHandover runId={row.runId} startedAt={row.number === 1 ? row.at : undefined} /> : <RunStart at={row.at} number={row.number} />;
    case "helpers_checked":
      return <p className="talk-divider"><span>{`Helpers checked ${row.decision.by.kind === "device" && row.decision.by.device_id === profile.deviceId ? "by you" : "by a person"} · ${clockTime(row.at)} · not verified by the computer`}</span></p>;
    case "decision":
      return <p className="talk-divider"><span>{`Marked ${row.decision.resolution === "mark_failed" ? "failed" : "completed"} ${row.decision.by.kind === "device" && row.decision.by.device_id === profile.deviceId ? "by you" : "by a person"} · ${clockTime(row.at)} · not verified by the computer`}</span></p>;
    case "run_ended": {
      if (summary && row.state === "completed" && !row.withdrawn && !row.cutOff) return null;
      const mode = row.mode ?? currentMode;
      const label = row.cutOff ? "Cut off" : runEnd(row.state, mode, conversation);
      const detail = `${replyModel ? `${replyModel} · ` : ""}${clockTime(row.at)}${row.withdrawn > 0 ? ` · ${row.withdrawn === 1 ? "1 held message" : `${row.withdrawn} held messages`} withdrawn` : ""}`;
      // Cut-off and unconfirmed outcomes need the explanation and the visible
      // way to review them. Never give either a success or a stop mark.
      const kind = row.cutOff ? null : row.state === "completed" ? !conversation && mode === "plan" ? "plan" : "done"
        : row.state === "interrupted" ? "stopped" : row.state === "failed" ? "failed" : null;
      return (
        <p className={`talk-divider talk-divider--${row.cutOff ? "cut_off" : row.state}`}>
          {kind ? <RunStamp kind={kind} label={label} detail={detail} /> : <span>{`${label} · ${detail}`}</span>}
          <button type="button" className="linklike talk-divider__link" title="What happened" onClick={() => ui.push({ screen: "receipt", taskId, runId: row.runId })}>
            <ReceiptText aria-hidden strokeWidth={2.1} />
            <span className={kind ? "visually-hidden" : undefined}>What happened</span>
          </button>
        </p>
      );
    }
    case "receipt": {
      // Only a fully confirmed receipt earns the check; the summary says the rest.
      const Icon = { confirmed: ShieldCheck, open: ShieldQuestion, failed: ShieldX }[row.outcome];
      return (
        <p className={`talk-note talk-note--receipt talk-note--${row.outcome}`}>
          <Icon aria-hidden strokeWidth={2.1} />
          <span>{`${row.summary} · ${clockTime(row.at)}`}</span>
        </p>
      );
    }
    case "note":
      // A refusal that an update would fix leads to that update.
      return updateRoute(row.update)
        ? <div className="talk-note talk-note--update"><p>{row.text}</p><UpdateButton update={row.update} /></div>
        : <p className="talk-note">{!row.update && routineActivity(row.text) ? <StatusBadge label={row.text} muted /> : row.text}</p>;
    case "results":
      return <ChatResults items={row.items} chatId={taskId} fromTask={conversation ? row.fromTask : undefined} />;
    case "shown":
      return <ShownCard shown={row.shown} taskId={taskId} at={row.at} pictureKey={row.key} />;
  }
});

/** An agent's plan sent with a message, quoted under its source so it never reads as the person's words. */
export function PlanFigure({ carried, taskId }: { carried: { number: number; plan: string }; taskId: string }) {
  return (
    <figure className="talk-user__plan">
      <figcaption>Plan from run {carried.number}</figcaption>
      <blockquote className="plan-quote"><TaskMarkdown text={carried.plan} taskId={taskId} /></blockquote>
    </figure>
  );
}

function StepIcon({ status, notRun, ended }: { status: ActivityItem["item"]["status"]; notRun: ActivityItem["item"]["not_run"]; ended: boolean }) {
  const online = useLink().state === "online";
  if (notRun) return <CircleSlash className="talk-steps__icon" aria-label={NOT_RUN[notRun].label} strokeWidth={2.1} />;
  switch (status) {
    case "running":
      if (ended) return <CircleHelp className="talk-steps__icon" aria-label="Ended without a result" strokeWidth={2.1} />;
      return online ? <span className="stateline__spinner talk-steps__spin" aria-label="Running" /> : <CircleHelp className="talk-steps__icon" aria-label="Last reported running" />;
    case "succeeded":
      return <CircleCheck className="talk-steps__icon talk-steps__icon--ok" aria-label="Done" strokeWidth={2.1} />;
    case "failed":
      return <CircleX className="talk-steps__icon talk-steps__icon--failed" aria-label="Failed" strokeWidth={2.1} />;
    default:
      return <CircleHelp className="talk-steps__icon" aria-label="Result unknown" strokeWidth={2.1} />;
  }
}

export function Steps({ taskId, steps, ended, stopped = false, shownPlans = [] }: { taskId?: string; steps: Step[]; ended: boolean; stopped?: boolean; shownPlans?: string[] }) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const summary = stepsSummary(steps, ended);
  const s = { ...summary, running: summary.running && !ended };
  const online = useLink().state === "online";
  const output = useLeftOut(taskId, steps, open);
  return (
    <div className={`talk-steps${open ? " is-open" : ""}`}>
      <button type="button" className="talk-steps__head" aria-expanded={open} aria-controls={id} onPointerDown={open ? undefined : output.read} onClick={() => setOpen((o) => !o)}>
        <StepsMark running={s.running} online={online} stopped={stopped || s.notRun.stopped > 0} />
        <span className="talk-steps__latest">{s.latest}{s.running && !online && <> · last reported <Age at={steps.at(-1)?.at ?? 0} suffix=" ago" /></>}</span>
        <span className="talk-steps__count">
          {s.count}
          {s.failed > 0 && <span className="talk-steps__failed"> · {s.failed} failed</span>}
          {(["denied", "stopped"] as const).map(why => s.notRun[why] > 0 && <span key={why}> · {s.notRun[why]} {NOT_RUN[why].counted}</span>)}
        </span>
        <ChevronDown className="talk-steps__chev" aria-hidden />
      </button>
      {open && (
        <ol className="talk-steps__list" id={id}>
          {steps.map((st) => (
            <li key={st.seq} className="talk-steps__row">
              <StepIcon status={st.item.status} notRun={st.item.not_run} ended={ended} />
              <div className="talk-steps__body">
                <p className="talk-steps__summary">{stepSummary(st, ended)}</p>
                <p className="talk-steps__tool">
                  {/* The tool's name, unless the line above already is it. */}
                  {toolLabel(st.item.tool) === stepSummary(st, ended) ? clockTime(st.at) : `${toolLabel(st.item.tool)} · ${clockTime(st.at)}`}
                </p>
                {st.item.detail && (planAlreadyShown(st, shownPlans)
                  ? <p className="talk-steps__detail">Plan shown above.</p>
                  : <ToolInput tool={st.item.tool} detail={st.item.detail} taskId={taskId} />)}
                {st.output && !planAlreadyShown(st, shownPlans, st.output) && <pre className="talk-steps__detail" aria-label="Result">{st.output}</pre>}
                <LeftOut step={st} state={output.state} retry={output.read} />
              </div>
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

type LeftOutState = "coming" | "away" | "failed" | "gone";

/** Reads the long text of these steps that the computer left out: when the
 * finger goes down on them, and while they are open as more arrive. */
function useLeftOut(taskId: string | undefined, steps: Step[], open: boolean): { state: (seq: number) => LeftOutState; read: () => void } {
  const { session } = useApp();
  const online = useLink().state === "online";
  const [asked, setAsked] = useState<ReadonlyMap<number, "coming" | "failed" | "gone">>(new Map());
  const reading = useRef(new Set<number>());
  const missing = steps.flatMap(leftOut);
  const latest = useRef(missing);
  latest.current = missing;
  const read = useCallback(() => {
    const seqs = latest.current.filter(seq => !reading.current.has(seq));
    if (!taskId || !seqs.length || !session.online || !session.fast) return;
    const mark = (state: "coming" | "failed" | "gone") => setAsked(m => new Map([...m, ...seqs.map(seq => [seq, state] as const)]));
    for (const seq of seqs) reading.current.add(seq);
    mark("coming");
    // What the computer did not send back is no longer there.
    void session.loadStepDetails(taskId, seqs).then(() => mark("gone"), () => {
      for (const seq of seqs) reading.current.delete(seq);
      mark("failed");
    });
  }, [session, taskId]);
  const wanted = missing.filter(seq => !asked.has(seq)).join();
  useEffect(() => { if (open && online && wanted) read(); }, [open, online, wanted, read]);
  // One that failed for want of a connection is asked for again with it.
  useEffect(() => { if (online) setAsked(m => m.size ? new Map([...m].filter(([, state]) => state !== "failed")) : m); }, [online]);
  return { read, state: seq => { const state = asked.get(seq); return state === "gone" ? state : !online ? "away" : state ?? "coming"; } };
}

/** The place of a step's long text until it is here. Its output takes the
 * height it nearly always fills, so nothing moves when it arrives. */
function LeftOut({ step, state, retry }: { step: Step; state: (seq: number) => LeftOutState; retry: () => void }) {
  const seqs = leftOut(step);
  if (!seqs.length) return null;
  const states = seqs.map(state);
  if (states.includes("away")) return <p className="talk-steps__tool">Output not on this device</p>;
  if (states.includes("failed")) return <p className="talk-steps__tool">Couldn’t load the output. <button type="button" className="linklike" onClick={retry}>Try again</button></p>;
  if (!states.includes("coming")) return <p className="talk-steps__tool">The computer no longer has this output</p>;
  return <div className={`talk-steps__detail talk-steps__coming${step.outputLeftOut !== undefined ? " talk-steps__coming--output" : ""}`}>Loading the output</div>;
}

/** Labels come from the historical run, never today's next-message choice. */
function RunSpeaker({ runId }: { runId?: string | null }) {
  const run = useHost(s => s.runs[runId ?? ""]);
  const harnesses = useHost(s => s.harnesses);
  if (!run) return null;
  return <p className="talk-agent__speaker">{agentLabel(harnesses, { harness: run.harness, model: run.actual_model ?? run.requested_model, effort: null })}</p>;
}

/** Keep one complete text node for phone readers beside the receipt button.
 * The visible time, model change and withdrawal count are already in it. */
function RunStamp({ kind, label, detail }: { kind: StatusKind; label: string; detail: string }) {
  return <span className="talk-divider__stamp">
    <StatusMark kind={kind} label={`${label} · ${detail}`} />
    <span aria-hidden>{detail}</span>
  </span>;
}

function RunStart({ at, number = 1 }: { at: number; number?: number }) {
  return <p className="talk-divider">
    <RunStamp kind="started" label={number > 1 ? "Continued" : "Started"} detail={`${number > 1 ? `run ${number} · ` : ""}${clockTime(at)}`} />
  </p>;
}

/** Only a durable handover record claims that context was supplied. */
function ChatHandover({ runId, startedAt }: { runId: string; startedAt?: number }) {
  const run = useHost(s => s.runs[runId]);
  const harnesses = useHost(s => s.harnesses);
  if (!run?.chat_handover) return startedAt === undefined ? null : <RunStart at={startedAt} />;
  const name = harnesses.find(h => h.kind === run.harness)?.display_name ?? "The agent";
  return <p className="talk-note talk-handover">{name} {run.chat_handover.resumed ? "returns" : "takes over"} with the recent conversation, not the other agent’s own memory.</p>;
}

export function InlineApproval({ approvalId, runId, agent }: { approvalId: string; runId: string | null; agent: string }) {
  const { session } = useApp();
  const link = useLink();
  const approval = useHost((s) => s.approvals[approvalId]);
  const actualAgent = useHost(s => {
    const run = s.runs[approval?.run_id ?? runId ?? ""];
    return run ? s.harnesses.find(h => h.kind === run.harness)?.display_name ?? "The agent" : agent;
  });
  const held = !!approval;
  const readable = useHost((s) => s.grants?.approvals === true);
  // A decision on an earlier run of a long task is read with that run.
  useEffect(() => {
    if (held || !runId || !readable || link.state !== "online" || !session.readsHistory) return;
    void session.loadRun(runId).catch(() => undefined);
  }, [held, runId, readable, link.state, session]);
  if (!approval) return <p className="talk-note">An approval request that this device can’t see.</p>;
  return <InlineApprovalDecision key={`${approval.approval_id}/${approval.requested_at}`} approval={approval} agent={actualAgent} />;
}

function FinishedPlan({ task, plan, showText, summary }: { task: Task; plan: CarryPlan; showText: boolean; summary?: boolean }) {
  const { ui } = useApp();
  return <div className="talk-plan">
    {showText && (summary ? <SummaryText text={plan.text} taskId={task.task_id} /> : <TaskMarkdown text={plan.text} taskId={task.task_id} />)}
    <div className="talk-plan__actions" role="group" aria-label="Plan next steps">
      <Button variant="primary" onClick={() => planReviewSelection(ui).set({ taskId: task.task_id, send: true })}>Carry out this plan</Button>
      <Button variant="secondary" onClick={() => continuationSelection(ui).set({ taskId: task.task_id })}>Ask for changes</Button>
    </div>
  </div>;
}

function planAlreadyShown(step: Step, shownPlans: string[], detail = step.item.detail): boolean {
  if (step.item.tool !== "ExitPlanMode" || !detail) return false;
  const plan = toolInput("ExitPlanMode", detail)?.text.trim();
  return !!plan && shownPlans.some(text => text.includes(plan));
}
