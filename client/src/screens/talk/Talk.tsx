// SPDX-License-Identifier: Apache-2.0
import { prefs } from "../../app/prefs";
import { useSummaryMode } from "../../app/SummaryMode";
import { useStore } from "../../state/store";
//
// Talk: one project's conversations, one at a time, as a chat (D-065). The
// header says what the agent is doing, the transcript shows what was said
// and done, and the composer offers only what the computer can honestly do
// next. Back returns to the caller. Without one, a conversation returns to
// the conversation list and a task returns to Tasks.

import { ArrowDown, Bot, FolderPlus, MessageSquare, MessageSquarePlus, Sparkles, Target } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { talkProject, talkTask, usePinnedTalkTask } from "../../app/taskOnScreen";
import { draftKey, type AgentChoice } from "../../app/ui";
import { useStickToBottom } from "./stickToBottom";
import { useComposerWanted } from "./chatRequests";
import { usePathShown } from "./usePathShown";
import { TalkPosition, useTalkPosition } from "./talkPosition";
import { ReadinessCheck } from "../work/ReadinessCheck";
import { Button } from "../../design/Button";
import { Empty } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import type { CatalogKind, Project, Run, Task } from "../../protocol/types";
import { isTaskRunning, pendingApprovals, projectTasks, replyAttention, reviewAttention } from "../../state/projection";
import { ContextHeader } from "../../shell/ContextHeader";
import { Screen, useRoute } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { HandBack } from "./HandBack";
import { useQueue } from "../work/useQueue";
import { ManualAddProject } from "../work/ProjectSheet";
import { ConnectionNote } from "../work/shared";
import { Composer } from "./Composer";
import { CHAT_GOAL_FEATURE, NEW_GOAL } from "./goal";
import { CONVERSATIONS_FEATURE, NEW_CONVERSATION, startConversation, startWith } from "./conversation";
import { accessHeld, askAccess, describeAccess, newChatAccess, unheldWords } from "./access";
import { WORK_CARDS_FEATURE } from "./workCards";
import { send, useSendBusy } from "./send";
import { LAUNCHERS_FEATURE, type LaunchStart } from "../../app/launchers";
import { StartFromSheet } from "../launch/StartFrom";
import { announce } from "../../design/Announcer";
import { TalkConversations, type ConversationListPosition } from "./Conversations";
import { useTalkAll } from "../../app/talkScope";
import { canStart, resolveAgent } from "./intent";
import { kindOf, usualAgent } from "../../app/launchMemory";
import { OneAtATime, useChatPath, useVisit } from "./OneAtATime";
import { stepSize } from "./path";
import { PathBar, PathDone, PathTimeline } from "./PathBar";
import { dropTurn } from "./pathState";
import { TalkHeader, TalkPins } from "./TalkHeader";
import { prNeed } from "../work/attention";
import { latestRun } from "../work/logic";
import { runOutcome } from "../work/outcome";
import { OutcomeCard } from "../work/OutcomeCard";
import { askKey } from "../work/answering";
import { setAsideStore } from "../work/setAside";
import { ownQuestions } from "../work/stand";
import { askedQuestions } from "../work/questions";
import { goingFrom } from "./ChatTasks";
import { pageQuestionsLine, usePageQuestions } from "./pageQuestions";
import { LinkedText } from "../../app/LinkedText";
import { StatusMark } from "../../design/StatusMark";
import { useCarryPlan } from "./carryPlan";
import { InlineApproval, StartingConversation, Transcript } from "./Transcript";
import { ContinuedHistory } from "./OutsideHistory";
import { PathText } from "../../design/PathText";
import { AlertsOffer } from "../../shell/AlertsOffer";
import { markSeen } from "../../app/putAway";
import { useViewingTask } from "../../app/viewing";
import { useScreenSeen } from "../../platform/handled";

export default function Talk(_: RouteProps<"talk">) {
  const caughtUp = useHost((s) => s.caughtUp);
  const across = useTalkAll();
  const positions = useRef(new Map<string, ConversationListPosition>());
  const chosen = useUi((s) => s.projectId);
  const project = useHost((s) => talkProject(s, chosen));
  const list = useUi((s) => s.taskList);
  const conversing = useUi((s) => s.conversing);
  const pid = project?.project_id;
  const startingGoal = useUi((s) => !!pid && s.goalProjectId === pid);
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  const selected = useUi((s) => (pid ? s.taskByProject[pid] : undefined));
  const showingList = useUi((s) => s.tab === "talk" && s.taskList);
  const position = useTalkPosition(showingList ? undefined : selected ?? null);
  // With nothing chosen, Talk opens on a conversation still replying, else on the list.
  const replying = useHost((s) => !!pid && selected === undefined && !!talkTask(s, pid, undefined));

  if (!project) {
    // Still catching up, the header names the screen, so it always has its heading.
    return <Screen header={caughtUp ? undefined : <ContextHeader heading />}>{caughtUp ? <NoProjects /> : <div className="talk-loading" aria-busy="true" aria-label="Loading projects"><span /><span /><span /></div>}</Screen>;
  }
  if (list || (startingGoal && !goals && selected === null) || (selected === undefined && (!replying || across) && !conversing)) return <TalkConversations key={across ? "all" : project.project_id} project={project} positions={positions.current} />;
  return <TalkPosition.Provider value={position}><TalkProject key={project.project_id} project={project} /></TalkPosition.Provider>;
}

function TalkProject({ project }: { project: Project }) {
  const pid = project.project_id;
  const selected = useUi((s) => s.taskByProject[pid]);
  const hasQueued = useHost(s => projectTasks(s, pid).some(t => t.state === "accepted"));
  const caughtUp = useHost((s) => s.caughtUp);
  const harnesses = useHost((s) => s.harnesses);

  const task = usePinnedTalkTask(pid);
  useQueue(hasQueued ? pid : null);
  const missing = typeof selected === "string" && !task;
  const arriving = useArrival(missing ? selected : null);
  const run = useHost((s) => task ? latestRun(task, s.runs) ?? null : null);
  const conversing = useUi((s) => s.conversing) && !task;
  const goalProjectId = useUi((s) => s.goalProjectId);
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  const goal = goals && conversing && goalProjectId === pid;
  const newChatDraft = goal ? NEW_GOAL : NEW_CONVERSATION;
  const starting = useSendBusy(pid, conversing ? newChatDraft : null)?.reply;
  const startingHere = task ? undefined : starting;
  const chosenAgent = useUi((s) => s.drafts[draftKey(pid, conversing ? newChatDraft : null)]?.agent ?? null);
  // A new task starts with the person's usual agent for its kind of work.
  const newKind = useUi((s) => {
    const d = s.drafts[draftKey(pid, null)];
    return kindOf(d?.mode ?? "work", { issue: d?.review?.github?.type === "issue" });
  });
  const { profile } = useApp();
  useStore(prefs, p => p);
  const usual = task || conversing || chosenAgent ? null : usualAgent(profile.profileId, project, newKind, harnesses)?.agent ?? null;
  const agent = task ? null : resolveAgent(project, harnesses, chosenAgent ?? usual);
  const harness = harnesses.find((h) => h.kind === (task ? task.harness : agent?.harness)) ?? null;

  const summary = useSummaryMode(task);
  const pending = useHost(s => summary && task?.current_run && s.grants?.approvals && isTaskRunning(s, task)
    ? pendingApprovals(s, task.task_id).filter(a => a.run_id === task.current_run) : [], shallowEqual);
  // A Task reads from its outcome down. A Chat follows its replies, with what
  // each came to right under it, unless a decision needs the first screen.
  // Don't wait on history to show a request.
  const outcome = summary && task && run ? runOutcome(task, run) : null;
  const priority = outcome && !task?.conversation && (outcome.kind === "needs_you" || outcome.kind === "failed" || outcome.kind === "unfinished" ||
    outcome.kind === "stopped" || outcome.kind === "cut_off" || outcome.doubts.length > 0);
  // A Chat that needs something shows only that, one step at a time.
  const chat = summary && task?.conversation ? task : null;
  const path = useChatPath(chat);
  const visit = useVisit(chat?.task_id ?? null, path.steps);
  const step = visit.order[0], first = path.steps[0];
  const running = useHost((s) => !!chat && isTaskRunning(s, chat));
  const written = useUi((s) => {
    const d = chat ? s.drafts[draftKey(pid, chat.task_id)] : undefined;
    return !!d && (!!d.text.trim() || !!d.files?.length || !!d.annotationId || !!d.attempt);
  });
  const scrolledUp = useRef(false);
  const { shown: stepping, leave, back } = usePathShown({
    chatId: chat?.task_id ?? null, keys: useMemo(() => path.steps.map((x) => x.key), [path]), finished: visit.finished, running, busy: scrolledUp.current || written,
    urgent: first?.kind === "request" && first.task === task ? first.key : null,
  });
  // The step on screen stays there while it is open, whatever else comes up.
  const { keep } = visit;
  useLayoutEffect(() => keep(stepping ? step : undefined), [keep, stepping, step]);
  // The menu's Turn into a task opens from the message box.
  useComposerWanted(stepping && !written ? chat?.task_id : undefined, leave);
  const lead = summary && task && (!task.conversation || pending.length > 0);
  const { ref, away, jump, sent } = useStickToBottom(task ? `${task.task_id}:${summary}` : startingHere ? "starting" : null,
    stepping ? step?.key ?? "done" : lead ? pending[0]?.approval_id ?? `${task.task_id}:${run?.run_id}:${run?.state}` : null, summary);
  scrolledUp.current = away && !stepping;
  useRepliesRead(task);

  if (missing && (!caughtUp || arriving)) {
    return (
      <Screen>
        <div className="talk-loading" aria-busy="true" aria-label="Loading the task">
          <span />
          <span />
          <span />
        </div>
      </Screen>
    );
  }

  // A finished Task can still need review. Lead with the actual answer,
  // then its warnings and review controls, before any gallery of files.
  const afterReply = priority && outcome.kind === "done";
  const result = task && run && <TalkOutcome project={project} task={task} run={run} summary={summary} />;
  // The person's own message is their answer to whatever was still open.
  const onSent = () => {
    if (chat) { dropTurn(chat.task_id); leave(); }
    sent();
  };
  const composer = <Composer project={project} task={task} run={run} harness={harness} agent={agent} conversation={conversing} startingGoal={goal} onSent={onSent} />;
  if (stepping && chat) return (
    <Screen
      className="talk"
      bodyRef={ref}
      header={<TalkHeader project={project} task={chat} run={run ?? undefined} agent={agent} goal={goal} plain />}
      top={<TalkPins task={chat} project={project} goal={goal} onlyNeeds />}
      footerFlows
      footer={<div className="talk-foot">
        {/* Words already written, or a send to settle, stay in reach. */}
        {written ? composer : <Button variant="quiet" block icon={MessageSquare} onClick={leave}>See the conversation</Button>}
      </div>}
    >
      <PathTimeline chat={chat} run={run} />
      {step ? <OneAtATime chat={chat} project={project} steps={visit.order} total={visit.total} cleared={visit.cleared} onLater={visit.postpone} onKeep={keep} onWrite={leave} />
        : <PathDone chat={chat} skipped={path.skipped} />}
      <HandBack task={chat} />
    </Screen>
  );
  return (
    <Screen
      className="talk"
      bodyRef={ref}
      header={<TalkHeader project={project} task={task ?? undefined} run={run ?? undefined} agent={agent} goal={goal} starting={startingHere} />}
      top={<TalkPins task={task ?? undefined} project={project} goal={goal} starting={!!startingHere} />}
      footerFlows={pending.length > 0}
      footer={
        <div className="talk-foot">
          {task?.conversation && task.state === "archived"
            ? <ArchivedConversation project={project} />
            : <>
              {chat && <PathBar waiting={path.steps.reduce((n, x) => n + stepSize(x), 0)} skipped={path.skipped} onBack={back} />}
              {composer}
            </>}
        </div>
      }
    >
      {pending.map(a => <div key={`${a.approval_id}/${a.requested_at}`} className="talk-request">
        <InlineApproval approvalId={a.approval_id} runId={a.run_id} agent={harness?.display_name ?? "The agent"} />
      </div>)}
      {priority && !afterReply && result}
      {!summary && task?.continued_from && <ContinuedHistory from={task.continued_from} />}
      {task
        ? <Transcript task={task} agent={harness?.display_name ?? "The agent"} summary={summary} focused={!!lead} afterReply={afterReply && result} outcome={task.conversation && result} />
        : startingHere
          ? <StartingConversation reply={startingHere} />
        : conversing
          ? <NewConversation project={project} agent={agent} goal={goal} hasAgent={harnesses.some(canStart)} missing={missing} />
          : <NewTask project={project} hasAgent={harnesses.some(canStart)} missing={missing} />}
      {!priority && !task?.conversation && result}
      {task && <HandBack task={task} />}
      {!summary && <AlertsOffer projectId={pid} taskId={task?.task_id ?? null} />}
      {away && task && (
        <div className="talk-jump">
          <button type="button" className="talk-jump__pill" onClick={jump}>
            <ArrowDown aria-hidden strokeWidth={2.2} />
            <span className="talk-jump__label">Latest</span>
          </button>
        </div>
      )}
    </Screen>
  );
}

/**
 * What the latest turn came to, under it: what the agent asks or left, new
 * work it found, and archiving once it ended, as on the receipt. Carry on,
 * Try again and an answer to what it asked go to the task at once.
 * A conversation's reply is just its next message: one that asks nothing and
 * leaves nothing open gets a line at most, and only after a turn that did some work.
 */
function TalkOutcome({ project, task, run, summary }: { project: Project; task: Task; run: Run; summary: boolean }) {
  const plan = useCarryPlan(task);
  const outcome = runOutcome(task, run);
  // Skipped as a step, it stays in the reply and isn't asked again.
  const skipped = useStore(setAsideStore(), (x) => summary && !!task.conversation && askKey(run) in x);
  const passedOn = useHost((s) => askedQuestions(run.outcome?.report).length > 0 && !ownQuestions(s, run).length);
  if (!outcome || outcome.kind === "waiting" || task.state === "archived") return null;
  if (task.conversation) {
    if (outcome.kind === "watching" || (outcome.kind === "done" && !outcome.doubts.length)) return <TurnSettled task={task} run={run} />;
    // Everything it asks came from a task it reports, whose card asks it.
    if (passedOn || skipped) return null;
  }
  return (
    <div className="talk-outcome">
      <OutcomeCard task={task} run={run} project={project} outcome={outcome} plan={summary ? null : plan} writing compact summary={summary} hideShown={summary} />
    </div>
  );
}

/** A reply this quick is its own sign that the turn is over. */
const LONG_TURN_MS = 60_000;

/**
 * After a turn that changed files or took a while, and asks nothing: that
 * it is over and nothing waits for the person, with what the agent left for
 * later and what it asks about a page. What is still going, or offered next, is said by its own card.
 */
function TurnSettled({ task, run }: { task: Task; run: Run }) {
  const going = useHost((s) => goingFrom(s, task, run).length > 0);
  const prWaits = useHost((s) => prNeed(s, task.task_id) !== null);
  const report = run.outcome?.report;
  const left = report?.remaining ?? [];
  const onPage = usePageQuestions(task.task_id, run);
  const worked = onPage > 0 || !!run.outcome?.changed_files.length || (run.ended_at ?? 0) - run.admitted_at >= LONG_TURN_MS;
  if (task.goal || task.wake || report?.status !== "done" || !worked || run.reported?.length) return null;
  const offered = report.new_work.length > 0 || prWaits;
  if (!left.length && !onPage && (going || offered)) return null;
  return (
    <div className="talk-settled">
      <p><StatusMark kind="done" label={onPage ? `Done. ${pageQuestionsLine(onPage)}` : going || offered ? "Done." : "Done. Nothing needed from you."} showLabel /></p>
      {left.length > 0 && <details className="work-details">
        <summary>Left for later · {left.length}</summary>
        <ul className="receipt-outcome__items">{left.map((item, i) => <li key={i}><LinkedText text={item} /></li>)}</ul>
      </details>}
    </div>
  );
}

/** Whether a task this device just created is still on its way from the computer. */
function useArrival(taskId: string | null): boolean {
  const { ui } = useApp();
  const [, expire] = useState(0);
  const wait = taskId ? ui.arrivalWait(taskId) : 0;
  useEffect(() => {
    if (!wait) return;
    const t = setTimeout(() => expire((n) => n + 1), wait);
    return () => clearTimeout(t);
  }, [taskId, wait]);
  return wait > 0;
}

/**
 * While a conversation or task is on screen and the computer is connected,
 * its replies and results are read: they leave the conversations list's New
 * reply, or Finished's Unread, as a chat's unread count clears once it is open.
 */
function useRepliesRead(task: Task | null) {
  const { active } = useRoute();
  const { platform, session } = useApp();
  const seen = useScreenSeen(platform);
  useViewingTask(task?.task_id);
  const online = useLink().state === "online";
  const unread = useHost((s) => task ? (task.conversation ? replyAttention(s) : reviewAttention(s)).filter((a) => a.task_id === task.task_id).map((a) => a.attention_id) : [], shallowEqual);
  const sent = useRef(new Set<string>());
  useEffect(() => {
    // One that didn't land is unread again, and is tried again the next time
    // the chat is opened or the computer connects, not at once.
    if (!active || !seen || !online) { sent.current.clear(); return; }
    for (const id of unread) {
      if (sent.current.has(id)) continue;
      sent.current.add(id);
      markSeen(session, id, "Mark reply read").catch(() => {});
    }
  }, [active, seen, online, unread, session]);
}

/**
 * A new conversation, before its first message: what its agent may reach,
 * and a way to start it from one of the computer's agents or skills.
 */
function NewConversation({ project, agent, hasAgent, missing, goal }: { project: Project; agent: AgentChoice | null; hasAgent: boolean; missing: boolean; goal: boolean }) {
  const app = useApp();
  const { profile } = app;
  const pid = project.project_id;
  const held = useHost((s) => accessHeld(s.capabilities));
  const why = useHost((s) => unheldWords(s.capabilities));
  const chosen = useUi((s) => s.drafts[draftKey(pid, goal ? NEW_GOAL : NEW_CONVERSATION)]?.access);
  const projects = useHost((s) => s.projects);
  const access = held ? newChatAccess(project, pid, chosen, projects) : askAccess(pid);
  const lede = useHost((s) => describeAccess(access, project, s.projects, !!s.capabilities?.features.includes(WORK_CARDS_FEATURE), !goal));
  const launchers = useHost((s) => !!s.capabilities?.features.includes(LAUNCHERS_FEATURE));
  const canWork = useHost((s) => s.grants?.tasks ?? false);
  const harnesses = useHost((s) => s.harnesses);
  const [picking, setPicking] = useState<CatalogKind | null>(null);
  const [open, setOpen] = useState<CatalogKind>("agent");

  const begin = (from: LaunchStart, asked: AgentChoice | null) => {
    setPicking(null);
    // The entry's own agent, model and effort, held to what a conversation may
    // do rather than the flags it would launch a task with.
    const chosenAgent = asked ? resolveAgent(project, harnesses, { ...asked, launchPolicy: undefined }) : agent;
    if (!chosenAgent) return;
    const text = startWith(from.name);
    void send(app, { projectId: pid, draftTaskId: NEW_CONVERSATION, text, annotationId: null, label: text, previewReply: true, build: () => startConversation(pid, text, chosenAgent, { start: from.start, access: held ? access : null }) }, () => {}).then((out) => {
      if (!out.ok) announce(out.attempt.detail, "assertive");
    });
  };
  const choose = (kind: CatalogKind) => { setOpen(kind); setPicking(kind); };

  return (
    <div className="talk-new">
      {missing && (
        <Notice tone="info" title="That conversation isn’t on this computer any more">
          It may have been removed on {profile.name}. You can start a new one here.
        </Notice>
      )}
      <div className="talk-new__head">
        <div className="talk-new__identity">
          <p className="talk-new__eyebrow">{goal ? "New goal" : "New conversation"}</p>
          <h1 className="talk-new__title">{project.name}</h1>
        </div>
        {goal && <p className="talk-new__lede">The agent works on its own until it thinks the goal is done. It won’t ask questions or suggest tasks. You’ll still get access requests.</p>}
        <p className={goal ? "talk-new__why" : "talk-new__lede"}>{lede}</p>
        {why && <p className="talk-new__why">{why}</p>}
      </div>
      {!goal && hasAgent && launchers && canWork && (
        <div className="talk-new__starts">
          <Button variant="secondary" icon={Bot} onClick={() => choose("agent")}>Start from agent</Button>
          <Button variant="secondary" icon={Sparkles} onClick={() => choose("skill")}>Start from skill</Button>
        </div>
      )}
      {!hasAgent && <NoAgent />}
      {!goal && launchers && canWork && (
        <StartFromSheet open={picking !== null} onClose={() => setPicking(null)} projectId={pid} only={open} onChoose={begin} />
      )}
    </div>
  );
}

function NoAgent() {
  const { ui, profile } = useApp();
  return (
    <Notice
      tone="warn"
      title="No agent can start work here yet"
      action={
        <ReadinessCheck>
          <Button size="sm" variant="secondary" onClick={() => ui.push({ screen: "agents" }, "work")}>
            See agents
          </Button>
        </ReadinessCheck>
      }
    >
      {profile.name} didn’t report an agent this device can start. See agents for the missing setup or ability.
    </Notice>
  );
}

function NewTask({ project, hasAgent, missing }: { project: Project; hasAgent: boolean; missing: boolean }) {
  const { profile } = useApp();
  return (
    <div className="talk-new">
      {missing && (
        <Notice tone="info" title="That task isn’t on this computer any more">
          It may have been removed on {profile.name}. You can start a new one here.
        </Notice>
      )}
      <div className="talk-new__head">
        <div className="talk-new__identity">
          <p className="talk-new__eyebrow">New task</p>
          <h1 className="talk-new__title">{project.name}</h1>
          <p className="talk-new__path">
            <PathText path={project.host_path} />
            {project.vcs?.branch ? <span className="talk-new__branch"> · {project.vcs.branch}</span> : null}
          </p>
        </div>
        <p className="talk-new__lede">
          Say what you want done. Before you send it you’ll see how it will start, and can change the agent, the folder and what it may do without asking.
        </p>
      </div>
      {!hasAgent && <NoAgent />}
    </div>
  );
}

function NoProjects() {
  const { profile } = useApp();
  return (
    <>
      <ConnectionNote />
      <Empty icon={FolderPlus} title={`Add a project on ${profile.name}`}>
        <div className="talk-addproject">
          <ManualAddProject key={profile.profileId} />
        </div>
      </Empty>
    </>
  );
}

/** An archived conversation is kept to read; talking on starts a new one. */
function ArchivedConversation({ project }: { project: Project }) {
  const { ui } = useApp();
  const supported = useHost((s) => !!s.capabilities?.features.includes(CONVERSATIONS_FEATURE));
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  return (
    <div className="composer">
      <Notice tone="info" title="Archived" className="composer__notice"
        action={<div className="talk-new__starts">
          <Button size="sm" variant="secondary" icon={MessageSquarePlus} disabled={!supported} onClick={() => ui.newConversation(project.project_id)}>New conversation</Button>
          {goals && <Button size="sm" variant="secondary" icon={Target} onClick={() => ui.newGoal(project.project_id)}>New goal</Button>}
        </div>}>
        This conversation is kept to read. To keep chatting, start a new one.
      </Notice>
    </div>
  );
}
