// SPDX-License-Identifier: Apache-2.0
import { useCrampedLayout, useTightLayout } from "../../shell/keyboard";
import { carryOnHold, carryOn as sendOn } from "../work/carryOn";
import { SavedRetryDrafts } from "../work/RetryRequest";
import { unstartedQueueItem } from "../work/queueStatus";
import { StillRunning } from "../work/StillRunning";
import { pendingQueueItems, queueItemState } from "../work/useQueue";
//
// Where the person writes to the agent. It offers only what the computer
// and the agent can do for the task on screen, keeps the text on the device
// until the computer accepts it, and says plainly what happened when it did
// not. A new task or a markup going into Next up needs Request review;
// ordinary messages with or without pictures are sent from here.
// In a conversation it is a chat's composer: the first message starts it, a
// reply goes at once, the model can change between messages, and it can be
// turned into a task.

import { useCarryPlan, reviewPlan } from "./carryPlan";
import { ComposerNotice, ComposerReason } from "./ComposerReason";
import { Bot, ChevronDown, ChevronRight, File as FileIcon, GitPullRequest, Hammer, ListChecks, ListPlus, NotebookPen, Paperclip, ScrollText, SendHorizontal, SlidersHorizontal, Sparkles, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type KeyboardEvent } from "react";
import { shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { draftKey, hasReviewDetails, type AgentChoice, type ReviewIntent, type SendAttempt, type SourceStart } from "../../app/ui";
import { rememberedPr, rememberPr, usualAgent } from "../../app/launchMemory";
import { draftNewTask, useGithubProject, useGithubSupported } from "../../app/github";
import { useSignInOn } from "../settings/signIn";
import { HEARS_BACK_FEATURE, planTyped } from "./workCards";
import "./workCards.css";
import { announce } from "../../design/Announcer";
import { outsideDraftKey } from "./outside";
import { Button, IconButton } from "../../design/Button";
import { Chip } from "../../design/Chip";
import { TextArea } from "../../design/Field";
import { ListRow } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import type { ContinueOutside, HarnessInfo, Project, Run, Task, UpdateNeeded } from "../../protocol/types";
import { annotationStore, describe, summarize, useAnnotation } from "../../state/annotations";
import { TaskRecipient, useRetryRecipient, useTaskRecipient } from "./TaskRecipient";
import { AgentSheet } from "./AgentSheet";
import { MODEL_ROUTE_HIDDEN, selectableModelRoute } from "./modelRoutes";
import { kindOf, rememberUsual } from "../../app/launchMemory";
import { TaskAgentSheet, useTaskAgent } from "./TaskAgent";
import { agentLabel, resolveAgent, composerMode, CHAT_CARRY_ON_FEATURE, CHAT_REPLY_BESIDE_FEATURE, CHAT_REPLY_HELD_FEATURE, defaultIntent, modeSupport, writerBlockLine, writerHold, writerQueueLine, HOLDER_TITLE, needsReview, repliesBeside, sameIntent, sendLabel, type Intent, type IntentOption } from "./intent";
import { CHAT_AGENT_SWITCH_FEATURE, CONVERSATIONS_FEATURE, CONVERSATIONS_UPDATE, NEW_CONVERSATION, conversationSummary, intoTask, nextChoice, startConversation, turnAgent } from "./conversation";
import { CHAT_GOAL_FEATURE, NEW_GOAL, goalMayStop } from "./goal";
import { INTO_TASK_TEXT, IntoTaskSheet } from "./IntoTask";
import { SwitchToWorkChip } from "./SwitchToWorkChip";
import { availabilityText } from "../../design/Notice";
import { check, repeatable, resend, saveNextMessage, send, useAutoSettle, useDoubt, useSendBusy, type Doubt, type SendRequest } from "./send";
import { READ_ONLY_TURN_FEATURE, summarizable, summaryRequest } from "./summarize";

import { continuationBlocker } from "../control/readiness";
import { Unlock, useUnlockable } from "../control/Unlock";
import { continuationSelection, planReviewSelection } from "./continuationSelection";
import { removeMarkup } from "./removedMarkup";
import { AttachSheet } from "./Attach";
import { addFiles, amount, CHAT_FILES_FEATURE, fitting, removeFile, useFileProgress, type FileDraft } from "./chatFiles";
import { useStore } from "../../state/store";
import { LAUNCHERS_FEATURE, setDraftStart, startedLabel } from "../../app/launchers";
import { QUEUE_MARKUP_FEATURE, QUEUE_MARKUP_UPDATE } from "../../app/queueMarkupFeature";
import { StartFromSheet } from "../launch/StartFrom";
import { accessHeld, newChatAccess, normalizedAccess } from "./access";
import { AccessRow, rememberChatAccess } from "./AccessBar";
import { accessBarShown } from "./MayDoLine";
import { newAsk, useChatAsk } from "./chatRequests";
import { LiveButton } from "../live/Live";
import { toast } from "../../design/Toast";
import { useOnScreen } from "../../shell/Screen";
import { pictureNotSent, takeMarkupSend } from "./sendOnOpen";
import { UpdateButton } from "../../app/UpdateButton";

function reviewIntent(i: Intent): ReviewIntent {
  return i.kind === "message" ? i.delivery : i.kind === "continue_later" ? "continue" : i.kind;
}

function placeholder(i: Intent, agent: string, project: string): string {
  switch (i.kind) {
    case "new_task":
      return `What should ${agent} do in ${project}?`;
    case "next_up":
      return "Describe a task for Next up";
    case "continue":
      return "What should it do next?";
    case "continue_later":
      return "What should it do once the project is free?";
    case "message":
      return i.delivery === "steer" ? `Tell ${agent} while it works` : i.delivery === "next_turn" ? "Message for after this turn" : "Stop the turn and say…";
  }
}

/** Shorter visible placeholder; the send-options chip already says how it
 * goes. Where the text is large for the screen, only a word or two fits
 * beside the tools. */
function shortPlaceholder(i: Intent, agent: string, tight: boolean, separate = false): string {
  switch (i.kind) {
    case "new_task":
      return tight ? "New task" : separate ? "Describe a separate task" : "Describe the task";
    case "next_up":
      return tight ? "Next up" : "Task for Next up";
    case "continue":
    case "continue_later":
      return "What next?";
    case "message":
      return i.delivery === "interrupt_and_send" ? "Stop and say…" : tight ? "Message" : `Message ${agent}`;
  }
}

/** The end of the bar that is not in use: out of sight, reach and speech. */
const away = { inert: true, "aria-hidden": true } as const;
const PENDING_TOOLS = "Attachments and message settings are available after sending.";
const FILES_UPDATE = "Update Øphio on this computer to send files. Until then, remove them to send your message.";
const GOAL_UPDATE = "Update Øphio on this computer to start a goal.";
const NO_FEATURES: readonly string[] = [];

type ComposerProps = {
  onSent?: () => void;
  /** With no task: the first message starts a conversation, not a task. */
  conversation?: boolean;
  /** With no task: that new conversation starts with a goal. */
  startingGoal?: boolean;
  /** Starts a copy with this agent, using the project’s chat defaults. */
  continueOutside?: ContinueOutside;
  /** A reply from a finished schedule opens Chat, never resumes the scheduled task. */
  scheduledSummary?: { taskId: string; runId: string };
  project: Project;
  task: Task | null;
  run: Run | null;
  /** The task's harness, or the one a new task would use. */
  harness: HarnessInfo | null;
  /** For a new task: the agent it would start with (null when none can). */
  agent: AgentChoice | null;
};

/** What the chat's heading and ⋯ ask of the message box. */
const CHAT_ASKS = ["model", "into_task"] as const;

export function Composer({ scheduledSummary, ...props }: ComposerProps) {
  return scheduledSummary
    ? <ScheduledReply key={scheduledSummary.runId} projectId={props.project.project_id} {...scheduledSummary} />
    : <TaskComposer {...props} />;
}

function ComposerField(props: ComponentProps<typeof TextArea>) {
  const tight = useTightLayout(), cramped = useCrampedLayout();
  return <TextArea className="composer__field" hideLabel maxRows={cramped ? 1 : tight ? 2 : 6}
    enterKeyHint="enter" autoCapitalize="sentences" spellCheck {...props} />;
}

/** The ordinary Chat send/outbox, without task or agent choices on a receipt. */
function ScheduledReply({ projectId, taskId, runId }: { projectId: string; taskId: string; runId: string }) {
  const app = useApp();
  const { profile, ui } = app;
  const online = useLink().state === "online";
  const canSend = useHost((s) => !!s.grants?.tasks);
  const draftId = `scheduled-reply:${runId}`;
  const draft = useUi((s) => s.drafts[draftKey(projectId, draftId)]);
  const text = draft?.text ?? "";
  const attempt = draft?.attempt ?? null;
  const sending = useSendBusy(projectId, draftId) !== null || attempt?.phase === "sending";
  const unknown = attempt?.phase === "unknown";
  const canRepeat = repeatable(attempt, app.session);
  const [checking, setChecking] = useState(false);
  useAutoSettle(projectId, draftId, attempt);
  const doubt = useDoubt(projectId, draftId);
  const go = async () => {
    if (!online || !canSend || sending || !text.trim() || unknown) return;
    const out = await send(app, { projectId, draftTaskId: draftId, text, annotationId: null, label: "Send reply",
      build: () => ({ command: "reply_to_scheduled_run", task_id: taskId, run_id: runId, text: text.trim() }),
    }, () => undefined);
    if (!out.ok && !out.joined) announce(out.attempt.detail, "assertive");
  };
  const recheck = async () => {
    if (!attempt) return;
    setChecking(true);
    try { await check(app, projectId, draftId, attempt); }
    catch { announce(`Couldn’t ask ${profile.name} yet. Try again when it’s connected.`, "assertive"); }
    finally { setChecking(false); }
  };
  const retry = async () => {
    if (!attempt || !canRepeat) { await go(); return; }
    try {
      const out = await resend(app, projectId, draftId, attempt, "Send reply again");
      if (!out.ok && !out.joined) announce(out.attempt.detail, "assertive");
    } catch (e) { announce(e instanceof Error ? e.message : "Couldn’t send the reply again.", "assertive"); }
  };
  return <div className="composer composer--scheduled" aria-label="Reply about this run">
    {attempt && !sending && <AttemptNotice body={attempt.body} doubt={doubt} phase={attempt.phase} detail={attempt.detail} update={attempt.update} checking={checking}
      canCheck={online && attempt.commandId !== null} repeatable={canRepeat} retryBlocked={!canSend || !online}
      allowNewAttempt={false} onCheck={() => void recheck()} onRetry={() => void retry()}
      onDismiss={() => ui.saveDraft(projectId, draftId, { attempt: null })} />}
    <div className="composer__row"><div className="composer__bubble has-content">
      <ComposerField label="Reply in Chat" placeholder="Reply in Chat…" value={text} maxLength={8000}
        onChange={(value) => ui.saveDraft(projectId, draftId, { text: value })}
        onKeyDown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); void go(); } }} />
      <IconButton icon={SendHorizontal} variant="primary" className="composer__send" label={sending ? "Sending reply" : "Send reply"}
        aria-busy={sending || undefined} disabled={!text.trim() || !canSend || !online || sending || unknown} onClick={() => void go()} />
    </div></div>
    {!online && <ComposerReason className="composer__hint" status text={`Connect to ${profile.name} to reply. Your draft stays here.`} />}
    {online && !canSend && <p className="composer__hint">This device needs Tasks permission to reply.</p>}
  </div>;
}

function TaskComposer({ project, task, run, harness, agent, onSent, conversation = false, startingGoal = false, continueOutside }: ComposerProps) {
  const app = useApp();
  const [planFailure, setPlanFailure] = useState<{ context: { key: string }; message: string } | null>(null);
  const plan = useCarryPlan(task);
  const { ui, profile } = app;
  const projectId = project.project_id;
  // A new conversation, or one going on: messages go straight to the agent.
  const fresh = conversation && !task;
  const talking = fresh || !!task?.conversation;
  const goal = fresh && startingGoal && !continueOutside;
  const initialChatDraft = goal ? NEW_GOAL : NEW_CONVERSATION;
  const taskId = task?.task_id ?? (continueOutside ? outsideDraftKey(continueOutside) : fresh ? initialChatDraft : null);
  const draft = useUi((s) => s.drafts[draftKey(projectId, taskId)] ?? null);
  const harnesses = useHost((s) => s.harnesses);
  const queue = useHost((s) => s.queues[projectId]);
  const queued = task ? unstartedQueueItem(task, run ? [run] : [], queue) : undefined;
  const ready = queued?.state.state === "awaiting_start" && !queue?.paused;
  const canWork = useHost((s) => s.grants?.tasks ?? false);
  const link = useLink();
  const store = annotationStore(profile.profileId);
  const annotationDraft = useAnnotation(store, draft?.annotationId ?? null);
  // Opening Annotate alone is not an attachment. Keep the empty workspace
  // available to reopen without a chip or a detour through Review.
  const annotation = annotationDraft?.sources.length ? annotationDraft : null;
  const field = useRef<HTMLTextAreaElement>(null);
  const readinessHint = useRef<HTMLDivElement>(null);

  const writer = useHost((s) => writerHold(s.projects[projectId]?.active_writer, s, taskId), shallowEqual);
  // Its own finished turn can hold the project, for something it left running.
  const ownRun = useHost((s) => writer?.own ? s.projects[projectId]?.active_writer ?? null : null);
  const sentItem = taskId ? pendingQueueItems(queue).find((i) => i.task_id === taskId) : undefined;
  const sentLater = !!sentItem;
  const [stillRunning, setStillRunning] = useState<{ runId: string; sent: boolean } | null>(null);
  const carryOn = useHost((s) => !!s.capabilities?.features.includes(CHAT_CARRY_ON_FEATURE));
  const switchAgent = useHost((s) => !!s.capabilities?.features.includes(CHAT_AGENT_SWITCH_FEATURE));
  const next = task?.conversation ? nextChoice(task, draft?.agent, switchAgent) : null;
  const changingAgent = !!next && next.harness !== (run?.harness ?? task?.harness);
  const destination = changingAgent ? harnesses.find(h => h.kind === next.harness) ?? null : undefined;
  const runningHarness = run ? harnesses.find(h => h.kind === run.harness) ?? null : harness;
  const replyHeld = useHost((s) => !!s.capabilities?.features.includes(CHAT_REPLY_HELD_FEATURE));
  const replyBeside = useHost((s) => !!s.capabilities?.features.includes(CHAT_REPLY_BESIDE_FEATURE));
  const beside = replyBeside ? repliesBeside(task, run, next) : null;
  const mode = useMemo(() => composerMode(task, run, runningHarness, writer, project.name, carryOn, destination, replyHeld, beside), [task, run, runningHarness, writer, project.name, carryOn, destination, replyHeld, beside]);
  // A chat whose last reply was cut off: the next message carries on from it.
  const cutOff = mode.mode === "ended" && !!mode.cutOff;
  const options: IntentOption[] = (mode.mode === "running" || mode.mode === "ended" ? mode.options : []).map(o =>
    changingAgent && o.intent.kind === "message" && o.intent.delivery !== "next_turn"
      ? { ...o, unavailable: "Another agent can reply after this turn. It can’t steer or interrupt this agent’s reply." }
      : o);
  const [chosen, setChosen] = useState<Intent | null>(null);
  const [picking, setPicking] = useState(false);
  const [toolsOpen, setToolsOpen] = useState(false);
  const accessKept = useHost((s) => accessHeld(s.capabilities));
  const [attaching, setAttaching] = useState(false);
  const [choosingAgent, setChoosingAgent] = useState(false);
  const [showingAgent, setShowingAgent] = useState(false);
  const [choosingStart, setChoosingStart] = useState(false);
  const [choosingModel, setChoosingModel] = useState(false);
  /** Turn into a task is open, with the words it opened with. */
  const [carrying, setCarrying] = useState<string | null>(null);
  const [carryPick, setCarryPick] = useState<AgentChoice | null>(null);
  const conversations = useHost((s) => !!s.capabilities?.features.includes(CONVERSATIONS_FEATURE));
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  const launchers = useHost((s) => !!s.capabilities?.features.includes(LAUNCHERS_FEATURE));
  const readOnlyTurns = useHost((s) => !!s.capabilities?.features.includes(READ_ONLY_TURN_FEATURE));
  const queueMarkup = useHost((s) => !!s.capabilities?.features.includes(QUEUE_MARKUP_FEATURE));
  // Files go with a chat's messages, from a device that may upload them, to
  // a computer that takes them.
  const filesTaken = useHost((s) => !!s.capabilities?.features.includes(CHAT_FILES_FEATURE));
  const mayUpload = useHost((s) => !!s.grants?.transfers);
  const chatFiles = filesTaken && talking && mayUpload;
  const [fileRefusal, setFileRefusal] = useState<string | null>(null);
  const sending = useSendBusy(projectId, taskId);
  const [checking, setChecking] = useState(false);

  useEffect(() => setChosen(null), [taskId]);
  const continuation = useStore(continuationSelection(ui), s => s);
  useEffect(() => {
    if (continuation?.taskId === taskId) {
      setChosen({ kind: "continue" });
      field.current?.focus();
    }
  }, [continuation, taskId]);

  const readOnly = mode.mode === "waiting" || mode.mode === "reconcile" || mode.mode === "archived";
  const intent: Intent = (() => {
    if (readOnly || mode.mode === "new") return { kind: "new_task" };
    if (mode.mode === "starting" || (mode.mode === "running" && changingAgent)) return { kind: "message", delivery: "next_turn" };
    // A way that can't be used now, such as Continue while another task
    // holds the project, gives way to the default, so an answer to the agent
    // can still wait in Next up.
    const ok = chosen && options.find((o) => sameIntent(o.intent, chosen) && !o.unavailable);
    return ok ? chosen! : defaultIntent(mode);
  })();
  // A message that starts a new task, including writing on a read-only one,
  // isn't read by this task's agent, so the chip only shows for this task.
  const taskAgent = useTaskAgent(talking ? null : task, run);
  // A message that starts another task doesn't go to this one's agent.
  const toTask = intent.kind !== "new_task" && intent.kind !== "next_up";
  const controlReason = useHost((s) => intent.kind === "continue" ? continuationBlocker(task, s.capabilities, s.targets, s.control, s.grants) : null);
  const unlockable = useUnlockable(intent.kind === "continue" ? task?.target_id : null);
  useEffect(() => {
    if (controlReason) readinessHint.current?.scrollIntoView?.({ block: "nearest" });
  }, [controlReason]);
  const option = options.find((o) => sameIntent(o.intent, intent));
  // A reply to an ended chat, whether it starts the next turn now or is held
  // until helpers the last one started have ended.
  const replying = talking && (intent.kind === "continue" || (mode.mode === "ended" && intent.kind === "message"));

  // Keep the attempted text durable but free the field from the tap. Both
  // panes see the same editable follow-up, even if the first pane closes.
  const reply = sending?.reply;
  // The attachment editor and delivery settings still target the submitted
  // draft. Close them in both panes, including sheets open before Send.
  useLayoutEffect(() => {
    if (!reply) return;
    setToolsOpen(false);
    setAttaching(false);
    setChoosingModel(false);
    setPicking(false);
    setCarrying(null);
  }, [reply]);
  const followUp = useUi(s => reply && s.savedDrafts[draftKey(projectId, taskId)]?.find(d => reply.followUp.has(d)));
  const text = reply && !(draft && reply.followUp.has(draft)) ? followUp?.text ?? "" : draft?.text ?? "";
  // Drafts are immutable. Comparing their identity avoids serializing the
  // entire request (including prepared markup) on every keystroke.
  const planContext = JSON.stringify([taskId, intent]);
  const currentPlanContext = useRef({ key: planContext, draft });
  if (currentPlanContext.current.key !== planContext || currentPlanContext.current.draft !== draft) currentPlanContext.current = { key: planContext, draft };
  const context = currentPlanContext.current;
  const mounted = useRef(false);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  // An old plan error belongs only to the request that produced it. Derive
  // its visibility instead of resetting state in an effect on every edit:
  // that extra update can hit React's nested-update limit during fast input.
  const planError = planFailure?.context === context ? planFailure.message : null;
  const carryPlan = task && plan ? ({ send }: { send?: boolean } = {}) => {
    setPicking(false); setToolsOpen(false); setPlanFailure(null);
    const stillCurrent = () => mounted.current && currentPlanContext.current === context;
    void reviewPlan(app, task, stillCurrent, { send }).catch((e: unknown) => {
      if (stillCurrent()) setPlanFailure({ context, message: e instanceof Error ? e.message : "Couldn’t load the plan." });
    });
  } : undefined;
  const planSelection = planReviewSelection(ui);
  const planRequest = useStore(planSelection, s => s);
  useEffect(() => {
    if (planRequest?.taskId === taskId) {
      planSelection.set(null);
      carryPlan?.({ send: planRequest.send });
    }
  }, [planRequest, taskId, planSelection, carryPlan]);
  const files = draft?.files ?? [];
  const goalMissing = goal && !text.trim();
  const hasContent = !!reply || text.trim().length > 0 || annotation !== null || files.length > 0;
  const attempt = draft?.attempt ?? null;
  const newDraft = useUi(s => s.drafts[draftKey(projectId, fresh ? initialChatDraft : null)]);
  const recipient = intent.kind === "new_task" ? resolveAgent(project, harnesses, newDraft?.agent ?? agent)?.harness : next?.harness ?? run?.harness ?? harness?.kind;
  const agentName = harnesses.find(h => h.kind === recipient)?.display_name ?? "the agent";
  const currentAgentName = harnesses.find(h => h.kind === (run?.harness ?? task?.harness))?.display_name ?? agentName;
  const online = link.state === "online";
  const tight = useTightLayout();
  const newTaskNeedsAgent = intent.kind === "new_task" && mode.mode === "new" && !agent;
  const taskRecipient = useTaskRecipient(project, task);
  const retryRecipient = useRetryRecipient(projectId, taskId);
  const recipientBlocked = intent.kind !== "new_task" && intent.kind !== "next_up" && taskRecipient.blocked;
  const askHarness = next ? harnesses.find(h => h.kind === next.harness) : harness;
  const askSupport = (fresh || changingAgent) && askHarness ? modeSupport(askHarness, "ask") : null;
  const askUnavailable = askSupport ? availabilityText(askSupport.availability) : null;
  const askReason = askUnavailable && !askUnavailable.ok ? `${agentName} can’t hold a read-only conversation here. ${askUnavailable.detail ?? ""}`.trim() : null;
  // Steering an active reply keeps its current route. Only a new reply
  // checks a draft's route against the latest Library setting.
  const launchesNextReply = intent.kind === "continue" || (intent.kind === "message" && intent.delivery === "next_turn" && switchAgent);
  const nextReply = fresh ? agent : launchesNextReply ? next : null;
  const routeHidden = nextReply && askHarness && !selectableModelRoute(askHarness, nextReply.model);
  const disabledReason = recipientBlocked
    ? "Confirm which agent should receive this message."
    : !online && (fresh || !needsReview(intent, annotation !== null))
    ? `Connect to ${profile.name} to send. Your text stays on this device.`
    : !canWork
    ? `This device isn’t allowed to work with tasks on ${profile.name}.`
    : mode.mode === "starting"
      ? `${agentName} is starting. You can send once it’s working.`
      : newTaskNeedsAgent
        ? "No agent on this computer can start work from the device yet."
        : fresh && !conversations
        ? CONVERSATIONS_UPDATE
        : goal && !goals
        ? GOAL_UPDATE
        : askReason
        ? askReason
        : routeHidden ? MODEL_ROUTE_HIDDEN
        : intent.kind === "continue_later" && annotation && !queueMarkup
          ? QUEUE_MARKUP_UPDATE
          : files.length && !filesTaken
          ? FILES_UPDATE
          : files.length && intent.kind === "continue_later"
          ? "Files can’t wait in Next up. Send them once the project is free, or remove them."
          : sentLater && intent.kind === "continue_later"
          ? "A message already waits in Next up. Add this to it, or send it once that one has gone."
          : option?.unavailable ?? controlReason;
  // The reasons above that an update clears lead to that update: these
  // until Øphio on the computer is updated, Ask until the agent is.
  const reasonUpdate: UpdateNeeded | null = !disabledReason ? null
    : [CONVERSATIONS_UPDATE, GOAL_UPDATE, QUEUE_MARKUP_UPDATE, FILES_UPDATE].includes(disabledReason) ? { of: "computer" }
    : disabledReason === askReason ? askSupport?.update ?? null : null;
  const continueOption = options.find((o) => o.intent.kind === "continue");
  const blockedByWriter = (intent.kind === "continue" || intent.kind === "continue_later") && (task?.mode ?? "work") === "work" && !(cutOff && writer?.task?.task_id === taskId) && !!continueOption?.unavailable && writer?.task;
  // Held by the writer, a message can still wait in Next up for its turn.
  const waitsInNextUp = blockedByWriter && intent.kind === "continue_later";
  // Only one can wait. With one there and nothing else written, the way on is
  // to change that one, so there is no empty box to write a second in.
  const alreadyWaits = waitsInNextUp ? sentItem : undefined;
  const canRepeat = repeatable(attempt, app.session);
  // A message for a run that has since ended. Repeating the same request is
  // still safe, but sending anew would start a new run, which is asked in Review.
  const overtaken = !!attempt?.delivery && (intent.kind === "continue" || intent.kind === "continue_later") && !canRepeat;
  // While the last send's fate is unknown, Send waits: the words may already
  // be there. The notice checks, or repeats that request under its id.
  const sendingAnother = sending !== null || attempt?.phase === "sending";
  const unresolved = attempt?.phase === "unknown";
  const doubt = useDoubt(projectId, taskId);
  const unresolvedReason = !unresolved ? null : doubt.stage === "asking" ? "Checking whether your last message arrived." : `Check whether ${profile.name} received your last message first, or choose ${canRepeat ? "Send again" : "Send anyway"}.`;
  // Asking for a summary needs no writer, so it stays offered while another
  // task holds the project; it waits only for an earlier send to settle.
  const summary = readOnlyTurns && !!task && mode.mode === "ended" && !cutOff && summarizable(task, run, harness);
  const summaryBusy = !online || !canWork || sending !== null || attempt?.phase === "sending";
  // A new task whose settings need no choosing starts from here, saying on
  // one quiet line what it starts as; anything else is chosen in Review.
  const typing = mode.mode === "new" && !fresh && taskId === null && !annotation && (draft?.mode ?? "work") === "work"
    && !hasReviewDetails(draft?.review ? { ...draft.review, github: null } : null)
    && (draft?.review?.github == null || draft.review.github.type === "new_pr");
  const githubSupported = useGithubSupported();
  const features = useHost((s) => s.capabilities?.features ?? NO_FEATURES);
  // Turning a chat into a task makes a new task, as Tasks would, and the
  // chat stays, where the computer can tell the chat how it ended.
  const keepsChat = !!task?.conversation && features.includes(HEARS_BACK_FEATURE);
  const carryingNew = keepsChat && carrying !== null;
  const githubRead = useGithubProject((typing || carryingNew) && githubSupported && canWork && online && project.vcs?.kind === "git" ? projectId : null);
  const signInOn = useSignInOn();
  const planFor = (words: string, as: AgentChoice | null, pr: boolean) => planTyped({
    text: words, project, agent: as, harnesses,
    github: !githubSupported || project.vcs?.kind !== "git" ? null : githubRead.error ? undefined : githubRead.view ?? undefined,
    pr, writer: writer ? { title: writer.task?.title ?? null } : null,
    paused: !!queue?.paused, features, canStart: online && canWork, signInOn,
  });
  const typed = typing ? planFor(text, agent, draft?.review?.github !== null) : null;
  // Send says nothing about starting, so the line above it does.
  const typedLine = typed && (typed.when ? typed.line : `${typed.line} Starts now.`);
  // The person's usual agent for a change here, as a new task from Tasks gets.
  // Or the one picked in the sheet, which becomes the usual, as a card's pick does.
  const carryAgent = keepsChat ? carryPick ?? usualAgent(profile.profileId, project, "change", harnesses)?.agent ?? null : null;
  const carryPr = rememberedPr(profile.profileId, projectId);
  const carried = carryingNew ? planFor(carrying || INTO_TASK_TEXT, carryAgent, carryPr) : null;
  const direct = typed?.start && !githubRead.error ? typed.start : null;
  const review = !fresh && !direct && needsReview(intent, annotation !== null);
  const label = fresh ? goal ? "Start goal" : "Start conversation"
    : direct ? typed!.queued ? "Add to Next up" : "Start task"
    : intent.kind === "message" && intent.delivery === "interrupt_and_send" && !review ? "Stop and send" : sendLabel(intent, annotation !== null, talking);
  // What the next message in a conversation uses, and carrying it into Work.
  const hasActiveGoal = goals && task && goalMayStop(app.session.state.base().tasks[task.task_id]?.goal ?? task.goal);
  const carryable = !!task?.conversation && mode.mode === "ended" && !cutOff && !hasActiveGoal;
  // Asked for from the chat's heading or its menu.
  useChatAsk(task ? task.task_id : !continueOutside && mode.mode === "new" && agent ? newAsk(projectId) : undefined, CHAT_ASKS, (ask) => {
    // A task keeps its agent: this only says what it is.
    if (ask === "model" && taskAgent) { setShowingAgent(true); return; }
    if (reply) { toast(PENDING_TOOLS); return; }
    if (ask === "model") (task ? setChoosingModel : setChoosingAgent)(true);
    else if (carryable) setCarrying(text.trim() || INTO_TASK_TEXT);
    else toast("Once this reply ends, you can turn the chat into a task.");
  });
  const carryBlocked = !task ? null
    : !online ? `Connect to ${profile.name} to start it.`
    : !canWork ? `This device isn’t allowed to work with tasks on ${profile.name}.`
    // A new task waits its turn in Next up, or starts from Review.
    : keepsChat ? (unresolved || attempt?.phase === "sending" || sending ? "Wait for your last message to settle first." : null)
    : writer && writer.task?.task_id !== task.task_id ? `${writerBlockLine(writer, HOLDER_TITLE)}.`
    : !harness || harness.capabilities.start_run.state !== "available" ? `${agentName} can’t start work on ${profile.name} now.`
    : unresolved || attempt?.phase === "sending" || sending ? "Wait for your last message to settle first."
    : null;

  useAutoSettle(projectId, taskId, attempt);

  const setText = (text: string) => reply ? saveNextMessage(ui, projectId, taskId, reply, text) : ui.saveDraft(projectId, taskId, { text });

  /** Carry what was typed on a task over to a new task in the same project. */
  const moveToNewTask = () => {
    const target = ui.draft(projectId, null);
    const merged = [target?.text.trim(), text.trim()].filter(Boolean).join("\n\n");
    const carry = draft?.annotationId && !target?.annotationId ? draft.annotationId : null;
    // A start still in doubt on the new-task draft stays, so it is checked or
    // repeated under its id rather than sent again as another task.
    const inDoubt = target?.attempt?.phase === "unknown" || target?.attempt?.phase === "sending";
    // Attached files go with the words, as many as one message can carry;
    // any that don't fit stay here rather than being lost.
    const held = target?.files ?? [], own = ui.draft(projectId, taskId)?.files ?? [];
    const { take: moved } = fitting(held, own);
    ui.saveDraft(projectId, null, { text: merged, ...(draft?.agent ? { agent: draft.agent } : {}), ...(carry ? { annotationId: carry } : {}), ...(inDoubt ? {} : { attempt: null }),
      ...(moved.length ? { files: [...held, ...moved] } : {}) });
    if (carry) store.update(carry, (d) => ({ ...d, taskId: null }));
    ui.saveDraft(projectId, taskId, { text: "", attempt: null, ...(carry ? { annotationId: null } : {}),
      ...(moved.length ? { files: own.filter((f) => !moved.includes(f)) } : {}) });
    ui.openTask(projectId, null);
  };

  // A way to send is chosen for one message, like its text; the next one
  // starts again from the least disruptive way.
  const sent = () => {
    setChosen(null);
    onSent?.();
  };

  /** Sends once however fast the taps come; true when the computer took it. */
  const submit = async (req: SendRequest): Promise<boolean> => {
    // send() locks this draft across panes synchronously, even before the
    // button repaints. A late reply must not pull a reader back down again.
    const pending = send(app, req, () => {});
    if (req.previewReply) onSent?.();
    const out = await pending;
    if (out.joined) return false;
    if (out.ok) {
      // A different message (or Chat) may already have its own delivery choice.
      if (req.previewReply) setChosen(current => current === chosen ? null : current);
      else sent();
    } else if (continueOutside && out.attempt.phase === "rejected") toast(out.attempt.detail, { tone: "stop" });
    else announce(out.attempt.detail, "assertive");
    return out.ok;
  };

  const go = async (anyway = false) => {
    if (!hasContent || goalMissing || disabledReason || sendingAnother) return;
    if (unresolved && !anyway) return;
    if (fresh) {
      if (!agent) return;
      const words = text.trim();
      const chosenAgent = agent;
      // What the bar above chose, on a computer that holds the agent to it.
      const host = app.session.state.get();
      if (goal && !host.capabilities?.features.includes(CHAT_GOAL_FEATURE)) return;
      const drafted = continueOutside ? undefined : app.ui.get().drafts[draftKey(projectId, taskId)]?.access;
      const access = accessHeld(host.capabilities) ? newChatAccess(host.projects[projectId], projectId, drafted, host.projects) : null;
      const ok = await submit({ projectId, draftTaskId: taskId, text, annotationId: null, label, previewReply: !continueOutside, build: (bundle) => startConversation(projectId, words, chosenAgent, { access, bundle, outside: continueOutside, goal }) });
      // What the person chose for this chat is where the project's next one
      // starts, once the computer has it. A remembered choice that named a
      // project the computer no longer lists is kept without it.
      const remembered = host.projects[projectId]?.chat_access;
      if (ok && !continueOutside && access && (drafted || remembered) && JSON.stringify(normalizedAccess(access)) !== JSON.stringify(remembered ? normalizedAccess(remembered) : null))
        void rememberChatAccess(app.session, projectId, normalizedAccess(access));
      return;
    }
    if (intent.kind === "new_task" && taskId !== null) {
      moveToNewTask();
      ui.push({ screen: "review", projectId, taskId: null, intent: "new_task" });
      return;
    }
    if (direct) {
      const start = direct;
      // Through the same single-flight send: a double tap starts one task.
      const prOn = !!githubRead.view && githubRead.view.settings.mode !== "off";
      const ok = await submit({ projectId, draftTaskId: null, text, annotationId: null, label, previewReply: !typed!.queued, build: () => start });
      // As Review keeps it: whether Work here gets its own pull request.
      if (ok && start.command === "create_task" && prOn) rememberPr(profile.profileId, projectId, start.github?.type === "new_pr");
      return;
    }
    if (review) {
      ui.push({ screen: "review", projectId, taskId, intent: reviewIntent(intent) });
      return;
    }
    if (!task) return;
    const body = text.trim();
    const annotationId = annotation?.id ?? null;
    // An already open editor changes the same drawing in place. It cannot
    // safely double as the next message's markup if this one is refused.
    if (task.conversation && annotationId && ui.retainedNavigationStores().some(view => view !== ui &&
      Object.values(view.get().stacks).some(stack => stack.some(r => r.screen === "annotate" && r.annotationId === annotationId)))) {
      toast("Close this drawing in the other pane before sending. Edits there would change this message too.");
      return;
    }
    const req: SendRequest =
      intent.kind === "continue"
        ? { projectId, draftTaskId: taskId, text, annotationId, label, expectedRevision: task.revision, ...(task.conversation ? { seen: task } : {}), build: (bundle) => ({ command: "resume_task", task_id: task.task_id, text: body, ...(bundle ? { bundle } : {}), ...(task.conversation ? turnAgent(task, harnesses, draft?.agent, switchAgent) : {}) }) }
        : intent.kind === "continue_later"
        ? { projectId, draftTaskId: taskId, text, annotationId: null, label: "Put in Next up", expectedRevision: task.revision, build: (bundle) => ({ command: "queue_continuation", task_id: task.task_id, text: body, ...(bundle ? { bundle } : {}), authorization: "auto_start" }) }
        : {
            projectId,
            draftTaskId: taskId,
            text,
            annotationId,
            label: option?.label ?? "Send",
            build: (bundle) => ({
              command: "send_message",
              task_id: task.task_id,
              text: body,
              bundle,
              delivery: intent.kind === "message" ? intent.delivery : "next_turn",
              ...(task.conversation && switchAgent && intent.kind === "message" && intent.delivery === "next_turn" ? turnAgent(task, harnesses, draft?.agent, true) : {}),
            }),
          };
    const ok = await submit({ ...req, previewReply: !!task.conversation && intent.kind !== "continue_later" });
    // The choice leaves the composer with the message, so say now why this
    // one waits when the others don't.
    if (ok && beside === "changes") {
      const what = changingAgent ? "agent" : next!.model !== run!.requested_model ? "model" : "effort";
      toast(`A different ${what} needs a fresh start, so this waits for the helpers to finish.`);
    }
  };

  const active = useOnScreen();
  useLayoutEffect(() => {
    if (!active) return;
    const asked = takeMarkupSend(ui, projectId, taskId, annotation?.id ?? null);
    if (!asked) return;
    // Recheck the way the person agreed to send, not just whether it stops
    // this turn. Don't queue, continue, or pick a different delivery for them.
    const refusal = !online ? `Reconnect to ${profile.name}, then send the picture from here.`
      : sendingAnother ? "Wait for your last message to finish before sending the picture."
      : unresolvedReason ? unresolvedReason
      : review || !task || reviewIntent(intent) !== asked.intent
        ? "The way this message would be sent has changed. Choose how to send it before trying again."
        : disabledReason;
    if (refusal) pictureNotSent(refusal);
    else void go();
  });

  /** Ask the task's own agent, read-only, what happened. The field is left as it is. */
  const askSummary = async (anyway = false) => {
    setToolsOpen(false);
    if (!task || !summary || summaryBusy || (unresolved && !anyway)) return;
    await submit(task.conversation ? conversationSummary(projectId, task) : summaryRequest(projectId, task));
  };

  /** Carry the conversation on as a task in Work, in the words the sheet holds. */
  const carry = async (words: string, picked?: AgentChoice) => {
    if (!task || carryBlocked) return;
    if (keepsChat) {
      const as = picked ?? carryAgent;
      const plan = planFor(words, as, carryPr);
      const chatId = task.task_id;
      if (plan.start?.command === "create_task" && !githubRead.error) {
        const start = { ...plan.start, from_chat: chatId };
        const prOn = !!githubRead.view && githubRead.view.settings.mode !== "off";
        // Through the same single-flight send, kept with the chat's draft
        // until the computer answers; the chat stays where it is.
        const ok = await submit({ projectId, draftTaskId: chatId, text: words, annotationId: null, label: "Turn into a task", asTask: true, build: () => start });
        if (ok) setCarrying(null);
        if (ok && prOn) rememberPr(profile.profileId, projectId, start.github?.type === "new_pr");
        return;
      }
      // Anything that would ask the person something is chosen in Review.
      setCarrying(null);
      try {
        draftNewTask(ui, projectId, { text: words, mode: "work", agent: as, fromChat: chatId });
      } catch (e) {
        toast((e as Error).message, { tone: "stop" });
      }
      return;
    }
    await submit(intoTask(projectId, task, words));
    setCarrying(null);
  };

  const onKey = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void go();
    }
  };

  /** Opens this message's drawing, started at what was chosen under Attach. */
  const attach = (start?: SourceStart) => {
    let id = draft?.annotationId ?? null;
    if (!id || !store.get()[id]) {
      id = store.create(projectId, taskId).id;
      ui.saveDraft(projectId, taskId, { annotationId: id });
    }
    if (start) ui.requestSource(id, start);
    ui.push({ screen: "annotate", annotationId: id, intent: reviewIntent(intent),
      sendFromComposer: !fresh && !needsReview(intent, true) });
  };

  /** Keeps the files chosen under Attach with this message. */
  const attachFiles = (picked: File[]) => {
    setAttaching(false);
    setFileRefusal(null);
    void addFiles(ui, projectId, taskId, picked).then((refused) => {
      if (!refused) return;
      setFileRefusal(refused);
      announce(refused, "assertive");
    });
  };

  const detach = () => {
    if (draft?.annotationId) removeMarkup(ui, store, projectId, taskId, draft.annotationId);
  };

  const dismiss = () => ui.saveDraft(projectId, taskId, { attempt: null });
  const reviewContinuation = () => {
    // A message that never left has nothing to settle; one that may have
    // arrived stays, so Review still asks before sending anyway.
    if (attempt?.phase !== "unknown") dismiss();
    ui.push({ screen: "review", projectId, taskId, intent: "continue" });
  };
  /** Sends an answer tapped above again, whatever the field now holds. */
  const answerAgain = () => {
    if (task && attempt) return sendOn(app, task, attempt.text, carryOnHold(app.session.state.get(), task) !== null);
  };
  const again = async () => {
    if (!attempt || retryRecipient.blocked || sending) return;
    let out;
    try {
      out = await resend(app, projectId, taskId, attempt, "Send again");
    } catch (e) {
      // Refused before anything left: the draft already says why.
      announce((e as Error).message, "assertive");
      return;
    }
    if (out.joined) return;
    if (out.ok) sent();
    else announce(out.attempt.detail, "assertive");
  };
  const recheck = async () => {
    if (!attempt) return;
    setChecking(true);
    try {
      await check(app, projectId, taskId, attempt);
    } catch {
      announce(`Couldn’t ask ${profile.name} yet. Try again when it’s connected.`, "assertive");
    } finally {
      setChecking(false);
    }
  };

  return (
    <div className={`composer${hasContent ? " is-typing" : ""}`} aria-label="Message">
      {!reply && <SavedRetryDrafts projectId={projectId} taskId={taskId} />}
      {/* Unless it can wait in Next up, nothing typed here could go anywhere, so only the block shows. */}
      {blockedByWriter && writer && <div className={`composer__blocker${waitsInNextUp ? " is-queued" : ""}`}>
        <ComposerReason status text={waitsInNextUp ? writerQueueLine(writer, sentLater) : writerBlockLine(writer)} />
        <span className="composer__blocker-actions">
          {summary && !waitsInNextUp && <Button size="sm" variant="quiet" icon={ScrollText} pending={sending !== null} disabled={summaryBusy || unresolved} onClick={() => void askSummary()}>Summarize</Button>}
          {alreadyWaits && <Button size="sm" variant="secondary" aria-label="Edit your waiting message" onClick={() => ui.push({ screen: "review", projectId, taskId, queueItemId: alreadyWaits.item_id })}>Edit</Button>}
          {ownRun ? <Button size="sm" variant="secondary" aria-label="Show what is still running" onClick={() => setStillRunning({ runId: ownRun, sent: sentLater })}>Show</Button>
          : <Button size="sm" variant="secondary" aria-label={writer.unresolved ? "Check how the blocking task ended" : "Open the blocking task"} onClick={() => {
            if (writer.unresolved) ui.push({ screen: "receipt", taskId: blockedByWriter.task_id });
            else ui.openTask(blockedByWriter.project_id, blockedByWriter.task_id);
          }}>{writer.unresolved ? "Check" : "Open"}</Button>}
        </span>
      </div>}
      {canRepeat && !doubt.stage && <TaskRecipient recipient={retryRecipient} retry />}
      {attempt && !sending && (
        <AttemptNotice body={attempt?.body} doubt={doubt}
          phase={attempt.phase}
          detail={attempt.detail}
          update={attempt.update}
          checking={checking}
          canCheck={online && attempt.commandId !== null}
          repeatable={canRepeat}
          retryBlocked={canRepeat ? retryRecipient.blocked : attempt.readOnly ? !summary || summaryBusy : attempt.asTask ? false : attempt.card ? !online || !canWork || sendingAnother : recipientBlocked}
          reviews={!canRepeat && !attempt.readOnly && !attempt.asTask && !attempt.card && (review || overtaken)}
          ended={overtaken}
          asked={attempt.readOnly || attempt.card}
          onCheck={() => void recheck()}
          onRetry={() => void (canRepeat ? again() : attempt.readOnly ? askSummary(true) : attempt.asTask ? setCarrying(attempt.text) : attempt.card ? answerAgain() : overtaken ? reviewContinuation() : go(true))}
          onDismiss={dismiss}
        />
      )}
      {mode.mode === "waiting" && (
        <div className={`composer__queue${queued && queue?.paused ? " is-paused" : ""}`}>
          <details>
            <summary>{queued ? queue?.paused ? "Next up is paused" : queueItemState(queued, Math.max(0, pendingQueueItems(queue).indexOf(queued))) : queue ? "Not queued" : "Queue unknown"}</summary>
            <p>{ready ? "Nothing starts until you say so. Review its prompt and start it." : queued ? "This task is waiting in Next up. Next up shows whether it starts by itself or asks you first." : queue ? "This task has no pending queue item. It won’t start from Next up." : "Connect to check whether this task is still in Next up."} Anything you write here becomes a separate task.</p>
          </details>
          {queued && queue?.paused && <ComposerReason text={queue.pause_reason ?? "Automatic starts are paused."} />}
          {/* The task waits on the person: the way on is the button, not a link. */}
          <Button size="sm" variant={ready ? "primary" : "quiet"} onClick={() => { if (queued) ui.push({ screen: "review", projectId, taskId, queueItemId: queued.item_id }); else ui.push({ screen: "next_up" }, "work"); }}>{ready ? "Review and start" : queued ? "Review queued task" : "Next up"}</Button>
        </div>
      )}
      {mode.mode === "reconcile" && (
        <ComposerNotice
          tone="warn"
          title="Outcome unknown"
          action={
            <Button size="sm" variant="secondary" trailingIcon={ChevronRight} onClick={() => task && ui.push({ screen: "receipt", taskId: task.task_id })}>
              What happened
            </Button>
          }
        >
          {`${profile.name} couldn’t confirm how the last run ended. Look at what happened before starting more work. Anything you write here becomes a separate task.`}
        </ComposerNotice>
      )}
      {cutOff && task && (
        <p className="composer__hint composer__cut-off">{task.conversation ? "The last reply was cut off. Your next message carries on from there." : "This task was cut off. Your message carries on from there."}</p>
      )}
      {mode.mode === "archived" && (
        <Notice tone="info" title="Archived">
          This task is kept for the record. Anything you write here becomes a separate task.
        </Notice>
      )}

      {/* A message waiting for the computer already says it isn't connected. */}
      {!online && !(doubt.stage && !sending) && <details className="composer__connection">
        <summary>{link.state === "failed" ? "Access unavailable" : "Offline"}<span className="composer__connection-more"> · Details</span></summary>
        <p>{disabledReason ?? `${profile.name} isn’t connected. What you write stays on this device.`}</p>
      </details>}
      {(!blockedByWriter || (waitsInNextUp && (!alreadyWaits || hasContent))) && <>
        {intent.kind !== "new_task" && intent.kind !== "next_up" && <TaskRecipient recipient={taskRecipient} onNewTask={unresolved || attempt?.phase === "sending" || sending ? undefined : () => {
          moveToNewTask();
          ui.push({ screen: "review", projectId, taskId: null, intent: "new_task" });
        }} />}
        <div className="composer__chips">
          {/* What a new task or chat starts with is the chip under its
              heading, where a chat's model is. */}
          {mode.mode === "new" && !fresh && launchers && canWork && (draft?.review?.start ? (
            <span className="composer__attach">
              <button type="button" className="composer__attach-open" onClick={() => setChoosingStart(true)} aria-haspopup="dialog">
                {draft.review.start.start.type === "scratch" ? <NotebookPen aria-hidden strokeWidth={2.1} /> : draft.review.start.start.type === "agent" ? <Bot aria-hidden strokeWidth={2.1} /> : <Sparkles aria-hidden strokeWidth={2.1} />}
                {startedLabel(draft.review.start)}
              </button>
              <button type="button" className="composer__attach-x" aria-label={`Don’t start from ${draft.review.start.name}`} onClick={() => setDraftStart(ui, projectId, null)}>
                <X aria-hidden strokeWidth={2.2} />
              </button>
            </span>
          ) : (
            <Chip icon={Sparkles} className="composer__chip composer__opt composer__extra" onClick={() => setChoosingStart(true)} aria-haspopup="dialog">
              Start from
              <ChevronDown className="composer__chip-chev" aria-hidden />
            </Chip>
          ))}
          {mode.mode === "new" && !fresh && draft?.review?.github?.type === "new_pr" && (
            <span className="composer__attach">
              <span className="composer__attach-open"><GitPullRequest aria-hidden strokeWidth={2.1} />Pull request</span>
              <button type="button" className="composer__attach-x" aria-label="Don’t open a pull request"
                onClick={() => ui.saveDraft(projectId, null, { review: { ...draft.review!, github: null } })}>
                <X aria-hidden strokeWidth={2.2} />
              </button>
            </span>
          )}
          {/* The model is under the title, and Turn into a task is in the
              chat's menu and Message tools: the box stays the message. */}
          {task && !task.conversation && <SwitchToWorkChip task={task} />}
          {/* How to send matters once there is something to send. */}
          {options.length > (talking ? 1 : 0) && (hasContent || label === "Stop and send") && (
            <Chip className={`composer__chip composer__how${label === "Stop and send" ? " composer__how--warn" : " composer__opt"}`} disabled={!!reply} onClick={() => setPicking(true)} aria-haspopup="dialog">
              {intent.kind === "message" && <><span className="visually-hidden">How to send:</span>{" "}</>}{option?.label ?? "Send"}
              <ChevronDown className="composer__chip-chev" aria-hidden />
            </Chip>
          )}
          {summary && !talking && (
            <Chip icon={ScrollText} className="composer__chip composer__opt composer__summary" disabled={summaryBusy || unresolved} onClick={() => void askSummary()}>
              Summarize
            </Chip>
          )}
          {(readOnly || (intent.kind === "new_task" && mode.mode !== "new")) && (
            <span className="composer__as">
              <ListPlus aria-hidden strokeWidth={2.1} />
              New task in {project.name}
            </span>
          )}
          {annotation && (
            <span className="composer__attach">
              <button type="button" className="composer__attach-open" disabled={!!reply} onClick={() => attach()}>
                <Paperclip aria-hidden strokeWidth={2.1} />
                {describe(summarize(annotation))}
              </button>
              <button type="button" className="composer__attach-x" aria-label="Remove the markup" disabled={!!reply} onClick={detach}>
                <X aria-hidden strokeWidth={2.2} />
              </button>
            </span>
          )}
        </div>

        {files.length > 0 && (
          <ul className="composer__files" aria-label={`${files.length} ${files.length === 1 ? "file" : "files"} to send`}>
            {files.map((f) => <FileChip key={f.key} file={f} locked={sending !== null || attempt?.phase === "sending" || unresolved}
              onRemove={() => { setFileRefusal(null); removeFile(ui, projectId, taskId, f.key); }} />)}
          </ul>
        )}
        {fileRefusal && (
          <ComposerNotice tone="warn" title="Not attached" className="composer__notice"
            action={<IconButton icon={X} label="Dismiss" className="composer__notice-x" onClick={() => setFileRefusal(null)} />}>
            {fileRefusal}
          </ComposerNotice>
        )}
        {direct && hasContent && (
          <button type="button" className="composer__launch" onClick={() => ui.push({ screen: "review", projectId, taskId: null, intent: "new_task" })}
            aria-label={`${typedLine} Review or change the settings`}>
            <span className="composer__launch-line">{typedLine}</span>
            <ChevronRight className="composer__launch-chev" aria-hidden strokeWidth={2.1} />
          </button>
        )}
        <div className="composer__row">
          {/* One bar, as in a chat app: the tools at its start, then the words,
              and at its end Live and Attach while the field is empty, or Send
              once there is something to send. */}
          <div className={`composer__bubble${hasContent ? " has-content" : ""}`}>
            {!continueOutside && <IconButton icon={SlidersHorizontal} label="Message tools" disabled={!!reply} className="composer__tools" aria-haspopup="dialog" onClick={() => setToolsOpen(true)} />}
            <ComposerField
              ref={field}
              label={goal ? "What should the agent get done?" : fresh ? `Ask ${agentName} anything about ${project.name}` : replying ? `Reply to ${agentName}` : placeholder(intent, agentName, project.name)}
              placeholder={goal ? (tight ? "Describe the goal" : "What should the agent get done?") : fresh ? (tight ? "Message" : `Message ${agentName}`) : replying ? (tight ? "Reply" : `Reply to ${agentName}`) : shortPlaceholder(intent, agentName, tight, !!task && readOnly)}
              value={text}
              onChange={setText}
              onKeyDown={onKey}
            />
            {task && !continueOutside && <LiveButton task={task} className="composer__live" {...(hasContent ? away : {})} />}
            {!continueOutside && (!fresh || chatFiles) && <IconButton icon={Paperclip} label="Attach" disabled={!!reply} className="composer__pic" aria-haspopup="dialog" onClick={() => setAttaching(true)} {...(hasContent ? away : {})} />}
            {/* One icon for every way of sending; its name says which, and
                Review only opens the review, so nothing goes unseen. */}
            <IconButton
              icon={SendHorizontal}
              variant="primary"
              label={sending ? `Sending to ${profile.name}` : label}
              className={`composer__send${label === "Stop and send" ? " composer__send--warn" : ""}${sending ? " is-pending" : ""}`}
              aria-busy={sending !== null || undefined}
              disabled={!hasContent || goalMissing || disabledReason !== null || unresolvedReason !== null || sendingAnother}
              onClick={() => void go()}
              {...(hasContent ? {} : away)}
            />
          </div>
        </div>
        {controlReason && (unlockable ? <Unlock />
          : <Button onClick={() => ui.push({ screen: "control" }, "control")}>Open Control</Button>)}
        {/* The card above already says it is being checked. */}
        {(sending || (online && (disabledReason || (unresolvedReason && !doubt.stage)))) && (
          <ComposerReason anchor={readinessHint} className="composer__hint" status text={sending
            ? (sending.detail ?? (reply ? PENDING_TOOLS : `Sending to ${profile.name}`))
            : (disabledReason ?? unresolvedReason ?? `${profile.name} isn’t connected. What you write stays on this device.`)} />
        )}
        {!sending && online && reasonUpdate && <UpdateButton update={reasonUpdate} variant="secondary" />}
      </>}

      {planError && <ComposerNotice tone="warn">{planError}</ComposerNotice>}
      <Sheet open={toolsOpen} onClose={() => setToolsOpen(false)} title="Message tools">
        <div className="group">
          {(!fresh || chatFiles) && <ListRow icon={Paperclip} title="Attach" subtitle={fresh ? "Files from this device" : chatFiles ? "Screen, images, a clip, files or markup" : "Screen, images, a clip or markup"} chevron onClick={() => { setToolsOpen(false); setAttaching(true); }} />}
          {mode.mode === "new" && agent && <ListRow icon={Bot} title="Agent, model and effort" subtitle={agentLabel(harnesses, agent)} chevron onClick={() => { setToolsOpen(false); setChoosingAgent(true); }} />}
          {next && <ListRow icon={Bot} title={switchAgent ? "Agent, model and effort" : "Model and effort"} subtitle={`${agentLabel(harnesses, next)} · From your next message`} chevron onClick={() => { setToolsOpen(false); setChoosingModel(true); }} />}
          {mode.mode === "new" && !fresh && launchers && canWork && <ListRow icon={Sparkles} title="Start from" subtitle={startedLabel(draft?.review?.start) ?? undefined} chevron onClick={() => { setToolsOpen(false); setChoosingStart(true); }} />}
          {task && accessBarShown(task, accessKept) && <AccessRow task={task} onOpen={() => setToolsOpen(false)} />}
          {taskAgent && toTask && <ListRow icon={Bot} title="Agent, model and effort" subtitle={taskAgent.label} chevron onClick={() => { setToolsOpen(false); setShowingAgent(true); }} />}
          {carryPlan && <ListRow icon={ListChecks} title="Carry out this plan" subtitle="Review a new run in Work mode" chevron onClick={() => carryPlan()} />}
          {summary && <ListRow icon={ScrollText} title={talking ? "Sum up so far" : "Summarize what happened"}
            subtitle={talking ? `Asks ${currentAgentName} for what was discussed and decided, and what’s still open.` : `Asks ${taskAgent?.label ?? agentName} in this task’s session. It can read but not change anything.`} chevron
            onClick={summaryBusy || unresolved ? undefined : () => void askSummary()} className={summaryBusy || unresolved ? "talk-agents__off" : undefined} />}
          {carryable && <ListRow icon={Hammer} title="Turn into a task" subtitle={`${currentAgentName} carries on in Work mode and can change files`} chevron
            onClick={() => { setToolsOpen(false); setCarrying(text.trim() || INTO_TASK_TEXT); }} />}
          {options.length > (talking ? 1 : 0) && <ListRow icon={SendHorizontal} title="How to send" subtitle={option?.label} chevron onClick={() => { setToolsOpen(false); setPicking(true); }} />}
        </div>
      </Sheet>
      {!reply && (!fresh || chatFiles) && (
        <AttachSheet
          open={attaching}
          recordingTarget={task ? { projectId, taskId: task.task_id } : undefined}
          onClose={() => setAttaching(false)}
          online={online}
          computer={profile.name}
          markup={annotation && describe(summarize(annotation))}
          // A chat's first message carries files, not markup.
          onStart={fresh ? undefined : (start) => {
            setAttaching(false);
            attach(start);
          }}
          onFiles={chatFiles ? attachFiles : undefined}
        />
      )}
      {options.length > 0 && (
        <IntentSheet
          open={picking}
          onClose={() => setPicking(false)}
          options={options}
          value={intent}
          onCarryPlan={carryPlan && (() => carryPlan())}
          onPick={(i) => {
            setChosen(i);
            setPicking(false);
            field.current?.focus();
          }}
        />
      )}
      {taskAgent && <TaskAgentSheet open={showingAgent} onClose={() => setShowingAgent(false)} agent={taskAgent}
        onNewTask={unresolved || attempt?.phase === "sending" || sending ? undefined : moveToNewTask} />}
      {mode.mode === "new" && agent && (
        <AgentSheet
          open={choosingAgent}
          onClose={() => setChoosingAgent(false)}
          project={project}
          value={agent}
          onChange={(a) => {
            ui.saveDraft(projectId, taskId, { agent: a });
            // The person's own pick for this kind of task; a chat's agent isn't one.
            if (!fresh) rememberUsual(profile.profileId, projectId, kindOf(draft?.mode ?? "work", { issue: draft?.review?.github?.type === "issue" }), a);
          }}
          {...(fresh ? { mode: "ask" as const, launchFlags: false, title: goal ? "Agent for this goal" : "Agent for this conversation", doneLabel: goal ? "Use this agent" : "Chat with this agent" } : {})}
        />
      )}
      {task && next && (
        <AgentSheet
          open={choosingModel}
          onClose={() => setChoosingModel(false)}
          project={project}
          value={next}
          onChange={(a) => ui.saveDraft(projectId, taskId, { agent: { harness: a.harness, model: a.model, effort: a.effort } })}
          mode="ask"
          launchFlags={false}
          fixedAgent={!switchAgent}
          nextMessage
          conversationTask={task}
          title={switchAgent ? "Agent for your next message" : "Model for your next message"}
          doneLabel="Use from the next message"
          note={switchAgent ? mode.mode === "running" ? "After this reply, in this chat only." : "In this chat only." : mode.mode === "running" ? "This reply finishes as it started. Your next message after it uses this." : "Your next message uses this, and later ones keep it until you change it."}
        />
      )}
      {task && carryable && (
        <IntoTaskSheet
          open={carrying !== null}
          onClose={() => setCarrying(null)}
          project={project}
          agent={currentAgentName}
          access={task.access ?? null}
          keeps={carried ? { line: carried.line, agent: carried.chip, review: carried.start ? null : carried.refused ?? carried.review ?? "It starts from Review." } : null}
          initial={carrying ?? ""}
          blocked={carryBlocked}
          onOpenBlocker={writer?.task && writer.task.task_id !== task.task_id ? () => {
            const held = writer.task!;
            setCarrying(null);
            if (writer.unresolved) ui.push({ screen: "receipt", taskId: held.task_id });
            else ui.openTask(held.project_id, held.task_id);
          } : undefined}
          pending={sending !== null}
          onStart={(words, picked) => void carry(words, picked)}
          onPick={(a) => { setCarryPick(a); if (a) rememberUsual(profile.profileId, projectId, "change", a); }}
        />
      )}
      {task && stillRunning && (
        <StillRunning open onClose={() => setStillRunning(null)} task={task} runId={stillRunning.runId} sent={stillRunning.sent} agent={agentName} />
      )}
      {mode.mode === "new" && !fresh && launchers && canWork && (
        <StartFromSheet
          open={choosingStart}
          onClose={() => setChoosingStart(false)}
          projectId={projectId}
          onChoose={(start, a) => { setChoosingStart(false); setDraftStart(ui, projectId, start, a); }}
        />
      )}
    </div>
  );
}

/** A file going with the message: its name and size, how far its upload
 * has got while it goes, and a way to take it off. */
function FileChip({ file, locked, onRemove }: { file: FileDraft; locked: boolean; onRemove(): void }) {
  const progress = useFileProgress(file.key);
  const going = progress !== undefined;
  return (
    <li className={`composer__file${going ? " is-going" : ""}`} style={going ? { ["--sent" as string]: `${Math.round(progress * 100)}%` } : undefined}>
      <span className="composer__file-what">
        <FileIcon aria-hidden strokeWidth={2.1} />
        <span className="composer__file-name">{file.name}</span>
        <span className="composer__file-size">{going ? `${Math.floor(progress * 100)}%` : amount(file.size)}</span>
      </span>
      <button type="button" className="composer__attach-x" aria-label={`Remove ${file.name}`} disabled={locked} onClick={onRemove}>
        <X aria-hidden strokeWidth={2.2} />
      </button>
    </li>
  );
}

export function AttemptNotice({
  body,
  doubt,
  phase,
  detail,
  update,
  checking,
  canCheck,
  onCheck,
  onRetry,
  onDismiss,
  repeatable = false,
  retryBlocked = false,
  reviews = false,
  ended = false,
  asked = false,
  allowNewAttempt = true,
}: {
  body?: SendAttempt["body"];
  /** What Ophio is doing about it by itself, once it is in doubt. */
  doubt?: Doubt;
  phase: SendAttempt["phase"];
  detail: string;
  /** The update that would let it through, offered beside the refusal. */
  update?: SendAttempt["update"];
  /** Sending again reuses the original id, so the computer can't act twice. */
  repeatable?: boolean;
  retryBlocked?: boolean;
  allowNewAttempt?: boolean;
  /** The retry opens Review rather than sending, so its label says so. */
  reviews?: boolean;
  /** The message's run is over, so sending it now starts a new run. */
  ended?: boolean;
  /** Words that were never in the field: a question the app wrote, such as
   * Summarize, or a tapped answer. */
  asked?: boolean;
  checking: boolean;
  canCheck: boolean;
  onCheck: () => void;
  onRetry: () => void;
  onDismiss: () => void;
}) {
  const { profile } = useApp();
  const online = useLink().state === "online";
  const close = <IconButton icon={X} label="Dismiss" className="composer__notice-x" onClick={onDismiss} />;
  const over = ended ? " This task has finished; sending starts a new run." : "";
  const report = phase === "sending" ? false : "always";
  switch (phase) {
    case "sending":
      return (
        <ComposerNotice report={report} reportDetails={{ command: body?.command, error: { code: `send_${phase}`, message: detail } }} tone="info" title="Sending" className="composer__notice">
          {detail}
        </ComposerNotice>
      );
    case "unknown":
      // Ophio finds out by itself, so there is nothing to decide here but
      // whether the message should still go.
      if (doubt?.stage) {
        const said = !asked && (body?.command === "send_message" || body?.command === "resume_task" || (body?.command === "create_task" && body.conversation)) ? "message" : "request";
        const waiting = doubt.stage === "waiting";
        return (
          <ComposerNotice report={false} tone="info" title={`${waiting ? "Waiting for" : "Checking with"} ${profile.name}`} className="composer__notice"
            action={waiting && doubt.goes ? <Button size="sm" variant="quiet" onClick={doubt.hold}>Don’t send again</Button> : undefined}>
            {waiting ? doubt.goes ? "Øphio will check when it’s back, and send your message if it didn’t arrive."
              : `Your ${said} may have arrived. Øphio will check when it’s back.`
              : doubt.goes ? "If your message didn’t arrive, it goes now." : `Finding out whether your ${said} arrived.`}
          </ComposerNotice>
        );
      }
      return (
        <ComposerNotice report={report} reportDetails={{ command: body?.command, error: { code: `send_${phase}`, message: detail } }}
          tone="unknown"
          title="It may have arrived"
          className="composer__notice"
          action={
            <span className="composer__notice-actions">
              {online && <Button size="sm" variant="secondary" pending={checking} disabled={!canCheck} onClick={onCheck}>
                Check
              </Button>}
              {online && (repeatable || allowNewAttempt) && <Button size="sm" variant="quiet" disabled={retryBlocked} onClick={onRetry}>
                {repeatable ? "Send again" : reviews ? "Review and send anyway" : "Send anyway"}
              </Button>}
            </span>
          }
        >
          {`${detail}${repeatable ? " Sending again repeats the same request, so it can’t arrive twice." : ""}${over}`}
        </ComposerNotice>
      );
    case "not_delivered":
      // Nothing left the phone, so once the computer is back nothing is in doubt.
      return (
        <ComposerNotice report={report} reportDetails={{ command: body?.command, error: { code: `send_${phase}`, message: detail } }}
          tone={online ? "info" : "warn"}
          title={online ? "Not sent yet" : "Not sent"}
          className="composer__notice"
          action={
            <span className="composer__notice-actions">
              <Button size="sm" variant="secondary" disabled={retryBlocked} onClick={onRetry}>
                {reviews ? "Review and send again" : "Send again"}
              </Button>
              {close}
            </span>
          }
        >
          {`${detail}${online ? ` ${profile.name} is connected now.` : ""}${over}`}
        </ComposerNotice>
      );
    case "rejected":
      return (
        <ComposerNotice report={report} reportDetails={{ command: body?.command, error: { code: `send_${phase}`, message: detail } }} tone="stop" title="Not sent" className="composer__notice"
          action={update ? <span className="composer__notice-actions"><UpdateButton update={update} variant="secondary" />{close}</span> : close}>
          {`${detail}${asked ? "" : " Your text is still here."}${over}`}
        </ComposerNotice>
      );
    case "failed":
      return (
        <ComposerNotice report={report} reportDetails={{ command: body?.command, error: { code: `send_${phase}`, message: detail } }}
          tone="stop"
          title="Couldn’t send"
          className="composer__notice"
          action={
            <span className="composer__notice-actions">
              {update ? <UpdateButton update={update} variant="secondary" /> : <Button size="sm" variant="secondary" disabled={retryBlocked} onClick={onRetry}>
                {reviews ? "Review and send again" : "Try again"}
              </Button>}
              {close}
            </span>
          }
        >
          {`${detail}${over}`}
        </ComposerNotice>
      );
  }
}

function IntentSheet({
  open,
  onClose,
  options,
  value,
  onPick,
  onCarryPlan,
}: {
  open: boolean;
  onClose: () => void;
  options: IntentOption[];
  value: Intent;
  onPick: (i: Intent) => void;
  onCarryPlan?: () => void;
}) {
  return (
    <Sheet open={open} onClose={onClose} title="How to send">
      {onCarryPlan && (
        <div className="group composer__carry">
          <ListRow title="Carry out this plan" subtitle="Review Work mode and permissions before starting" chevron onClick={onCarryPlan} />
        </div>
      )}
      <div className="group" role="radiogroup" aria-label="How to send">
        {options.map((o) => (
          <ListRow
            key={o.label}
            title={o.label}
            subtitle={o.unavailable ?? o.detail}
            checked={sameIntent(o.intent, value)}
            className={o.unavailable ? "talk-agents__off" : undefined}
            onClick={o.unavailable ? undefined : () => onPick(o.intent)}
          />
        ))}
      </div>
    </Sheet>
  );
}
