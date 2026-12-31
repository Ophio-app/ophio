// SPDX-License-Identifier: Apache-2.0
//
// Talk's own header, as a messaging app's chat header: the task's name on one
// line and one quiet line under it, with nothing of the project or the app
// around it. That line is how the chat stands, the model that answers next,
// what a chat's agent may reach, in a word that opens what changes it, and
// "Plan" or "Ask" when a task changes nothing. An
// open task is the whole screen, as a chat is: the tabs step aside, and the
// back arrow returns to the screen that opened it. Without that history, it
// goes to conversations for a chat or Tasks for a task, counting what needs
// the person. The ⋯ has everything else about it (D-059), its settings, and
// every other running task with its own Stop, two taps away (D-054). This
// one's Stop ends the row.

import { SplitControl } from "../../app/SplitControl";
import { Live } from "../live/Live";
import { ArrowLeft, Bot, ChevronDown, ChevronRight, Eye, Hourglass, KeyboardOff, LockKeyhole, MessageSquareReply, MoreHorizontal, Pause } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useApp, useCommand, useHost, useLink, useUi } from "../../app/context";
import { Age } from "../../design/Age";
import { StatusBadge } from "../../design/StatusMark";
import { Button, IconButton } from "../../design/Button";
import { useNow } from "../../design/time";
import type { Project, Run, Task } from "../../protocol/types";
import type { AgentChoice } from "../../app/ui";
import { isTaskRunning } from "../../state/projection";
import { needsCount, needsYou, useNeeds } from "../work/needsYou";
import { useStore } from "../../state/store";
import { settle } from "../../host/expected";
import { tabLabel } from "../../app/ui";
import { StatusButton } from "../../shell/ContextHeader";
import { useChatShown, useRailOpen } from "../../shell/focus";
import { hideKeyboard, useKeyboardOpen } from "../../shell/keyboard";
import { useMay } from "../../shell/NotAllowed";
import { StatusSheet } from "../../shell/StatusSheet";
import { StopTask } from "../control/StopTask";
import { inputState, useRail } from "../control/SafetyStrip";
import { holdsDisplay, taskDisplayId, taskDisplayLabel } from "../control/taskDisplay";
import { PrChip } from "../github/PrSheet";
import { HelpersMark } from "../work/HelpersMark";
import { RenameSheet } from "../work/RenameTask";
import { wakeSaid } from "../work/outcome";
import { taskAttentionReason } from "../work/taskActivity";
import { AccessBar, AccessShield } from "./AccessBar";
import { ReportPin } from "../work/ReportTask";
import { GoalDetails, GoalLine, StopGoal, goalActive, goalBadge } from "./GoalLine";
import { CHAT_GOAL_FEATURE, goalMayStop } from "./goal";
import { CHAT_AGENT_SWITCH_FEATURE, conversationBadge, nextChoice } from "./conversation";
import { askChat, newAsk } from "./chatRequests";
import { FromChatMark } from "./FromChatLink";
import { shortAgentLabel } from "./AgentChip";
import { agentLabel, modelWords, runAgent } from "./intent";
import { accessBarShown } from "./MayDoLine";
import { accessHeld } from "./access";
import { draftKey } from "../../app/ui";
import { MayDoLine, MayDoSheet } from "./MayDoLine";
import { MediaSheet, useMediaPermitted } from "./RecentMedia";
import { taskHeadingFocus, taskRowBadge } from "./TaskBar";
import { TaskMoreSheet } from "./TaskMore";
import "./talkHeader.css";

type HeaderSheet = "more" | "media" | "status" | "rename" | { goalId: string };

export function TalkHeader({ project, task, run, agent, goal = false, starting, plain = false }: {
  project: Project; task: Task | undefined; run: Run | undefined;
  /** Before a task or chat starts: the agent, model and effort it would start with. */
  agent?: AgentChoice | null;
  goal?: boolean;
  /** Its first message is on its way: it is named by those words, as the
   * computer will name it. */
  starting?: { text: string };
  /** Only its name and the ways out, while the chat shows what it needs. */
  plain?: boolean;
}) {
  const { ui, profile, profiles, session } = useApp();
  // With more than one computer paired, a chat names the one it is on.
  const computer = profiles.length > 1 ? profile.name : null;
  const [sheet, setSheet] = useState<HeaderSheet | null>(null);
  const close = () => setSheet(null);
  const kb = useKeyboardOpen();
  const online = useLink().state === "online";
  const heading = useRef<HTMLHeadingElement>(null);
  const Heading = task || starting ? "h1" : "div";
  const conversing = useUi((s) => s.conversing);
  // A conversation is Talk's; a task, or a new one, belongs to Work.
  const conversation = task ? !!task.conversation : conversing;
  const focusRequest = useStore(taskHeadingFocus(ui), (s) => s);
  useEffect(() => {
    if (!task || focusRequest !== task.task_id) return;
    taskHeadingFocus(ui).set(null);
    heading.current?.focus();
  }, [ui, focusRequest, task]);
  const queue = useHost((s) => s.queues[project.project_id]);
  const reason = useHost((s) => task ? taskAttentionReason(s, task) : null);
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  // The computer's own word on the goal: a Stop just tapped isn't yet in it.
  const chatGoal = goals && task?.conversation ? session.state.base().tasks[task.task_id]?.goal ?? task.goal : undefined;
  // Keep only one Stop while the goal can be stopped, including while its
  // optimistic stop is being confirmed. A later ordinary turn has its own Stop.
  const goalHasStop = goalMayStop(chatGoal);
  // One mark: the goal's while its agent is on it, else the chat's own. A
  // conversation between replies shows none, as in Talk's list.
  const st = !task ? null : chatGoal && goalActive(task, chatGoal) ? goalBadge(chatGoal) : task.conversation ? conversationBadge(task, run, queue, reason) : taskRowBadge(task, run, queue, reason);
  const running = useHost((s) => !!task && isTaskRunning(s, task));
  // The rail leaves this task to Talk, so Talk says which display it uses.
  const where = useHost((s) => {
    const views = Object.values(s.control);
    return task && online && isTaskRunning(s, task) && taskDisplayId(task, views) ? taskDisplayLabel(task, views, s.targets, true) : null;
  });
  const attention = useNeeds((s) => needsCount(needsYou(s)));
  const count = task && !plain ? attention : 0;
  // Back leads where this was opened from, when that was somewhere else.
  const from = useUi((s) => (s.returns.talk && s.stacks.talk.length === s.returns.talk.depth ? s.returns.talk : null));
  const fromTask = useHost((s) => (from?.task?.taskId ? s.tasks[from.task.taskId]?.title ?? null : null));
  const backTo = from && from.tab !== "talk" ? `Back to ${tabLabel(from.tab)}`
    : from?.task?.stack ? "Back to where you were"
    : from?.task?.list ? "Back to conversations"
    : from?.task ? `Back to ${fromTask ? `“${fromTask}”` : "where you were"}`
    : conversation ? "Conversations" : "Tasks";
  const media = useMediaPermitted();
  const held = useHost((s) => accessHeld(s.capabilities));
  // Its details stay open through the goal's own states, not onto another goal.
  const goalId = chatGoal && task ? `${task.task_id}/${chatGoal.started_at}` : null;
  useEffect(() => {
    if (sheet && typeof sheet === "object" && sheet.goalId !== goalId) setSheet(null);
  }, [sheet, goalId]);

  return (
    <header className={`ctx chat-head${plain ? " chat-head--plain" : ""}${task?.state === "working" && task.checking ? " chat-head--checking" : ""}`}>
      {/* Without a task the tabs are up, and Work's tab carries the count; a
          conversation's back says the count is Work's, not its conversations'. */}
      <button type="button" className="chat-head__back" onClick={() => ui.leaveTask(!conversation)}
        aria-label={`${backTo}${count > 0 ? `, ${count} ${count === 1 ? "needs" : "need"} attention${conversation && from?.tab !== "work" ? " in Tasks" : ""}` : ""}`}>
        <ArrowLeft aria-hidden />
        {count > 0 && <span className="chat-head__count" aria-hidden>{count}</span>}
      </button>
      <Heading ref={heading} className="chat-head__heading" tabIndex={-1}>
        <div className="chat-head__main">
          <span className="chat-head__title">
            <span className="chat-head__title-text">{task ? task.title : starting?.text.trim() ? firstWords(starting.text) : goal ? "New goal" : conversing ? "New conversation" : "New task"}</span>
          </span>
          {!plain && <span className="chat-head__sub">
            {/* What must stay readable is one group, which shortens; what
                follows it drops out whole when the line is full. */}
            {task && <span className="chat-head__lead">
              {st && (
                <span className="chat-head__state">
                  {/* The grey mark and the lost-connection icon beside it say this
                      to the eye; the words would take the line. */}
                  {!online && <span className="visually-hidden">Last reported </span>}<StatusBadge {...st} muted={!online} />
                  <HelpersMark task={task} run={run} beside={st.label} muted={!online} />
                </span>
              )}
              {/* An archived chat takes no next message, so names no model for it. */}
              {task.conversation ? task.state !== "archived" && <ChatModel task={task} run={run} running={running} /> : <TaskModel task={task} run={run} />}
              {accessBarShown(task, held) ? <AccessShield task={task} />
                : !task.conversation && (task.mode ?? "work") !== "work" && <MayDoLine task={task} className="chat-head__may" short />}
              {!task.conversation && <FromChatMark task={task} className="chat-head__from" />}
            </span>}
            {!task && (starting && agent ? <span className="chat-head__lead"><StartingModel agent={agent} /></span>
              : <span className="chat-head__project">in {project.name}</span>)}
            <span className="chat-head__rest">
              {where && <span className="chat-head__where">on {where}</span>}
              {task && !task.conversation && !running && online && <Age className="chat-head__age" at={task.updated_at} suffix=" ago" />}
              {computer && <span className="chat-head__computer">on <bdi>{computer}</bdi></span>}
            </span>
          </span>}
        </div>
      </Heading>
      <div className="chat-head__end">
        <SplitControl focused />
        {kb && <IconButton icon={KeyboardOff} label="Hide keyboard" onClick={hideKeyboard} />}
        <StatusButton compact quiet onOpen={() => setSheet("status")} />
        {task && <IconButton icon={MoreHorizontal} label={`More about this ${conversation ? "conversation" : "task"}`} onClick={() => setSheet("more")} />}
      </div>
      {task && (goalHasStop && task.goal ? <StopGoal task={task} goal={task.goal} className="chat-head__stop" />
        : <StopTask task={task} iconOnly className="chat-head__stop" />)}
      {!task && !starting && agent && <NewModel project={project} agent={agent} purpose={goal ? "goal" : conversing ? "conversation" : "task"} />}
      {task && <TaskMoreSheet open={sheet === "more"} onClose={close} task={task} onMedia={media ? () => setSheet("media") : undefined} onRename={() => setSheet("rename")}
        onGoal={goalId ? () => setSheet({ goalId }) : undefined}
        onIntoTask={task.conversation && !running && !goalHasStop ? () => { close(); askChat(ui, task.task_id, "into_task"); } : undefined} />}
      {task && chatGoal && sheet && typeof sheet === "object" && sheet.goalId === goalId && <GoalDetails taskId={task.task_id} goal={chatGoal} onClose={close} />}
      {task && sheet === "rename" && <RenameSheet task={task} onClose={close} />}
      {task && <MayDoSheet task={task} />}
      {task && <MediaSheet open={sheet === "media"} onClose={close} taskId={task.task_id} projectId={task.project_id} />}
      <StatusSheet open={sheet === "status"} onClose={close} />
    </header>
  );
}

/** As the computer names a task from its first message. */
const firstWords = (text: string) => text.trim().split(/\n|(?<=[.!?])\s/)[0]!;

/** The model a chat's next message uses, a tap from the message box's own
 * picker. Only its name shows: the agent and effort are in the picker, and in
 * what a screen reader says. */
function ChatModel({ task, run, running }: { task: Task; run?: Run; running: boolean }) {
  const { ui } = useApp();
  const harnesses = useHost((s) => s.harnesses);
  const switchAgent = useHost(s => !!s.capabilities?.features.includes(CHAT_AGENT_SWITCH_FEATURE));
  const pick = useUi((s) => s.drafts[draftKey(task.project_id, task.task_id)]?.agent);
  const next = nextChoice(task, pick, switchAgent);
  const actual = run ? { harness: run.harness, model: run.actual_model ?? run.requested_model, effort: run.actual_effort ?? run.requested_effort } : { harness: task.harness, model: task.model, effort: task.effort };
  // Compare choices, not the resolved defaults reported by the agent: an
  // unchanged “Agent’s default” is not a pending model change.
  const requested = run ? { harness: run.harness, model: run.requested_model, effort: run.requested_effort } : task;
  const changed = next.harness !== requested.harness || next.model !== requested.model || next.effort !== requested.effort;
  const said = `${switchAgent ? "Agent" : "Model"} for your next message: ${agentLabel(harnesses, next)}${running && changed ? `. Replying now: ${agentLabel(harnesses, actual)}` : ""}`;
  return (
    <button type="button" className="chat-head__model" aria-haspopup="dialog" aria-label={said} onClick={() => askChat(ui, task.task_id, "model")}>
      {/* While another model is still replying, this one is the next. */}
      <span className="chat-head__model-text" aria-hidden>{running && changed ? "Next: " : ""}{modelWords(harnesses, next)}</span>
      <ChevronDown aria-hidden strokeWidth={2.1} />
    </button>
  );
}

/** The model a chat's first message left with, where `ChatModel` will be: the
 * chat has to exist before another can be picked for it. */
function StartingModel({ agent }: { agent: AgentChoice }) {
  const harnesses = useHost((s) => s.harnesses);
  return (
    <span className="chat-head__model">
      <span className="chat-head__model-text">{modelWords(harnesses, agent)}</span>
      <ChevronDown aria-hidden strokeWidth={2.1} />
    </span>
  );
}

/** The model a task runs: it keeps its agent, so this opens what that is and
 * how it was started. */
function TaskModel({ task, run }: { task: Task; run?: Run }) {
  const { ui } = useApp();
  const harnesses = useHost((s) => s.harnesses);
  const choice = run ? { harness: run.harness, model: run.actual_model ?? run.requested_model, effort: run.actual_effort ?? run.requested_effort } : { harness: task.harness, model: task.model, effort: task.effort };
  const label = run ? runAgent(harnesses, run).label : agentLabel(harnesses, choice);
  return (
    <button type="button" className="chat-head__model" aria-haspopup="dialog" aria-label={`This task’s agent: ${label}`} onClick={() => askChat(ui, task.task_id, "model")}>
      <span className="chat-head__model-text" aria-hidden>{modelWords(harnesses, choice)}</span>
      <ChevronDown aria-hidden strokeWidth={2.1} />
    </button>
  );
}

/** On a new task or chat, before it starts: the agent, model and effort it
 * will start with, opening the message box's picker, which remembers the
 * person's own pick for that kind of work. */
function NewModel({ project, agent, purpose }: { project: Project; agent: AgentChoice; purpose: "goal" | "conversation" | "task" }) {
  const { ui } = useApp();
  const harnesses = useHost((s) => s.harnesses);
  const label = agentLabel(harnesses, agent);
  return (
    <span className="chat-head__sub--model">
      <button type="button" className="chat-head__model" aria-haspopup="dialog" aria-label={`Agent for this ${purpose}: ${label}`} onClick={() => askChat(ui, newAsk(project.project_id), "model")}>
        <Bot aria-hidden strokeWidth={2.1} />
        <span className="chat-head__model-text" aria-hidden>{shortAgentLabel(label)}</span>
        <ChevronDown aria-hidden strokeWidth={2.1} />
      </button>
    </span>
  );
}

/** Under the chat header, only what needs a look or an answer: what the agent
 * was kept from, a goal that ended or waits, what the task is watching or
 * waiting for, the task that asked it, its pull request, a display that waits
 * for the person, and Live while it runs. Usually nothing. */
export function TalkPins({ task, project, goal = false, starting = false, onlyNeeds = false }: { task: Task | undefined; project?: Project | null; goal?: boolean;
  /** Only what can wait on the person, while the chat shows what it needs. */
  onlyNeeds?: boolean;
  /** Its first message is on its way: the screen is already the chat's. */
  starting?: boolean }) {
  useChatShown(task?.task_id ?? null, starting);
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  if (onlyNeeds) return (
    <div className="chat-pins">
      {task && <TalkActivity task={task} />}
      {task && <Live task={task} asked />}
    </div>
  );
  return (
    <div className="chat-pins">
      {/* A chat that has started keeps what it may reach in its ⋯. */}
      {project && !starting && <AccessBar project={project} task={task} goal={goal} />}
      {goals && task?.conversation && task.goal && <GoalLine task={task} goal={task.goal} />}
      {task && <WatchPin task={task} />}
      {task && <AskedPin task={task} />}
      {task?.report && <ReportPin task={task} />}
      {task && <PrChip task={task} />}
      {task && <TalkActivity task={task} />}
      {task && <Live task={task} asked />}
    </div>
  );
}

/**
 * Between turns, what the agent asked Ophio to wake it for and when, or the
 * other agent's answer it waits for. The project is free meanwhile; Stop
 * watching drops the wake, and the task rests as it ended.
 */
/** A sentence fit between the pin's dots: no full stop of its own. */
const withoutStop = (text: string) => text.trim().replace(/[.。]+$/, "");

function WatchPin({ task }: { task: Task }) {
  const { session } = useApp();
  const execute = useCommand();
  const allowed = useMay("tasks");
  const online = useLink().state === "online";
  const running = useHost((s) => isTaskRunning(s, task));
  const now = useNow();
  const wake = task.wake;
  // The pin goes at the tap, and a second tap before the computer answers
  // finds nothing to stop; a refusal puts the pin back beside its toast.
  const stop = async (label: string, success: string) => {
    const id = task.task_id;
    const state = session.state;
    if (!state.get().tasks[id]?.wake) return;
    const drop = state.expect((s) => {
      const current = s.tasks[id];
      return current?.wake ? { ...s, tasks: { ...s.tasks, [id]: { ...current, wake: undefined } } } : s;
    });
    const receipt = await execute({ command: "stop_task", task_id: id }, { label, success });
    if (!receipt) { drop(); return; }
    settle(state, drop, (s) => !s.tasks[id]?.wake);
  };
  if (!wake || running) return null;
  if (wake.answer) return (
    <div className="chat-watch" role="group" aria-label="Waiting">
      <Hourglass className="chat-watch__icon" aria-hidden />
      <span className="chat-watch__text">{wake.person_reason?.trim() ? withoutStop(wake.person_reason) : <>Waiting for {wake.reason}</>} · wakes it when it comes</span>
      <Button variant="quiet" size="sm" className="chat-watch__stop" disabled={!allowed || !online}
        onClick={() => void stop("Stop waiting", "Stopped waiting. The answer stays in its own task.")}>
        Stop waiting
      </Button>
    </div>
  );
  const when = wake.at > now ? <>wakes it <Age at={wake.at} /></> : "wakes it when the project is free";
  // The agent's plain sentence for the person, never its own reminder.
  const said = wakeSaid(wake);
  return (
    <div className="chat-watch" role="group" aria-label="Watching">
      <Eye className="chat-watch__icon" aria-hidden />
      <span className="chat-watch__text">{said ? <>{withoutStop(said)} · </> : null}{when}</span>
      <Button variant="quiet" size="sm" className="chat-watch__stop" disabled={!allowed || !online}
        onClick={() => void stop("Stop watching", "Stopped watching")}>
        Stop watching
      </Button>
    </div>
  );
}

/** A task another agent asked, read-only: its answer goes back to that one,
 * which this opens. */
function AskedPin({ task }: { task: Task }) {
  const { ui } = useApp();
  const asker = useHost((s) => (task.asked_by ? s.tasks[task.asked_by] : undefined));
  if (!task.asked_by) return null;
  return (
    <div className="chat-watch" role="group" aria-label="Asked by another agent">
      <MessageSquareReply className="chat-watch__icon" aria-hidden />
      <span className="chat-watch__text">{asker ? <>Asked by “{asker.title}” · its answer goes back there</> : "Another agent asked this · its answer goes back to it"}</span>
      {asker && <Button variant="quiet" size="sm" className="chat-watch__stop" onClick={() => ui.openTask(asker.project_id, asker.task_id)}>Open</Button>}
    </div>
  );
}

/**
 * One line while a display waits for the person, opening the rail with its
 * input controls. This task's own display, driven by its agent as expected,
 * is not news, and a task that uses no display hears of none. What else runs
 * is in ⋯, never here.
 */
function TalkActivity({ task }: { task: Task }) {
  const { profile } = useApp();
  const open = useRailOpen();
  const online = useLink().state === "online";
  const { relevant, targets, controls } = useRail({ taskId: task.task_id, keepDisplay: true });
  const view = taskDisplayId(task, controls)
    ? relevant.find((v) => !(holdsDisplay(task, v) && v.input_state === "agent" && v.desktop_lock !== "locked")) : undefined;
  if (!open || !view) return null;
  const Icon = view.desktop_lock === "locked" ? LockKeyhole : Pause;
  const text = `${targets.find((t) => t.target_id === view.target_id)?.label ?? "Display"} · ${online ? inputState(view, profile.deviceId, null) : "Input state unknown"}`;
  return (
    <button type="button" className="chat-activity" onClick={() => open.set(true)} aria-label={`${text}. Show input controls`}>
      <Icon className="chat-activity__icon" aria-hidden />
      <span className="chat-activity__text">{text}</span>
      <ChevronRight className="chat-activity__chev" aria-hidden />
    </button>
  );
}
