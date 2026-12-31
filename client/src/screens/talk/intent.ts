// SPDX-License-Identifier: Apache-2.0
//
// What the Talk composer may honestly offer for the task on screen. The
// computer decides; this only mirrors its rules (send_message needs a running
// turn, resume_task needs an ended or unstarted task) and the harness's
// reported capabilities, so the phone never offers a delivery the agent
// cannot perform. Unsupported choices stay visible with the reason.

import { checkingLabel } from "../../app/checksFeature";
import type { CheckJob } from "../../protocol/generated/CheckJob";
import { defaultLaunchPolicy, launchChoices } from "../../app/launchPolicy";
import { prefs } from "../../app/prefs";
import { modelEfforts, modelName, ranAsAsked } from "./catalog";
import { MODEL_ROUTE_HIDDEN, selectableModelRoute } from "./modelRoutes";
import { branchCommand } from "../../app/taskBranch";
import type { AgentChoice } from "../../app/ui";
import { awaitingInputBack } from "../../state/handBack";
import { accessChanges } from "./access";
import { helpersFinishing, leftRunning, stillFinishing, type HostState, type LeftRunning } from "../../state/projection";
import { signedOutWords } from "../../app/signInFeature";
import type {
  Availability,
  Command,
  ConversationAccess,
  GithubLink,
  HarnessInfo,
  MessageDelivery,
  Mission,
  Project,
  ReviewRole,
  Run,
  RunId,
  Task,
  TaskBranch,
  TaskMode,
  TaskPlace,
  TaskPlacement,
  TaskStart,
  TaskOrigin,
  UpdateNeeded,
} from "../../protocol/types";

export type Intent =
  | { kind: "new_task" }
  | { kind: "message"; delivery: MessageDelivery }
  | { kind: "next_up" }
  | { kind: "continue" }
  /** Continue once the project is free: the message waits in Next up. */
  | { kind: "continue_later" };

export interface IntentOption {
  intent: Intent;
  label: string;
  detail: string;
  /** null when available; otherwise why it cannot be used now. */
  unavailable: string | null;
}

type ComposerMode =
  | { mode: "new" }
  | { mode: "running"; options: IntentOption[] }
  | { mode: "starting" }
  | { mode: "waiting" }
  /** `cutOff`: a chat or a task whose last turn was cut off, carrying on from it. */
  | { mode: "ended"; options: IntentOption[]; cutOff?: boolean }
  | { mode: "reconcile" }
  | { mode: "archived" };

const reason = (a: Availability | undefined, fallback: string): string | null => {
  if (!a) return fallback;
  switch (a.state) {
    case "available":
      return null;
    case "permission_missing":
      return a.remedy;
    case "revoked":
      return "This device’s permission for that was withdrawn on the computer";
    default:
      return a.reason;
  }
};

/**
 * The task whose run holds a project's writer. While it is held the computer
 * refuses to start a Work run there. A run that ended without a known result
 * keeps the writer until someone checks what happened, so it holds the
 * project without anything running, and the phone has to say which task that
 * is and let the person open it. A run that waits for the person holds it
 * too, and then the phone says what it waits for. So does a run whose turn
 * has ended while helpers it started are still finishing.
 */
export interface WriterHold {
  task: Task | null;
  unresolved: boolean;
  waiting: WriterWait | null;
  helpers: boolean;
  /** How many of those the computer lists, how many of them are background
   * commands rather than helpers, and the name of the only one. */
  left?: number;
  commands?: number;
  label?: string | null;
  /** The holder is the very task this is shown in. Naming it, or offering to
   * open it, would only point the person at where they already are. */
  own?: boolean;
  /** It was cut off and changes nothing now: only what starts by itself in
   * Next up waits, for the person to continue it. */
  cutOff?: boolean;
  checkJob?: CheckJob;
}
type WriterWait = "approval" | "input_back" | "answer";

/** @param viewer the task the hold is shown in, if any. */
export function writerHold(id: RunId | null | undefined, s: Pick<HostState, "runs" | "tasks" | "control" | "checkJobs">, viewer?: string | null): WriterHold | null {
  if (id == null) return null;
  const run = s.runs[id];
  const task = (run && s.tasks[run.task_id]) || Object.values(s.tasks).find(task => task.checking?.job_id === id) || null;
  const unresolved = run?.state === "reconciliation_required" || task?.state === "reconciliation_required";
  const waiting = unresolved || !run || !task ? null
    : run.state === "awaiting_approval" ? "approval"
    : awaitingInputBack(task, run, s.control[task.target_id ?? ""]) ? "input_back"
    : run.state === "awaiting_input" ? "answer"
    : null;
  const checkJob = s.checkJobs?.[id];
  const helpers = !task?.checking && !!run && helpersFinishing(run);
  const own = helpers && !!task && task.task_id === viewer;
  return { task, unresolved, waiting, helpers, ...(helpers && leftRunning(run)), ...(own && { own }), ...(checkJob ? { checkJob } : {}) };
}

/** How much of the holder's title a sentence names. */
export const HOLDER_TITLE = 48;
const writerHolder = (hold: WriterHold, max = HOLDER_TITLE) => (hold.task ? `“${firstLine(hold.task.title, max)}”` : "Another task");
/** Short enough that the line beside the composer keeps its ending in two lines. */
const COMPOSER_HOLDER = 32;

/** What a finished turn left running, and the words that agree with it:
 * “Build preview” ends, its 2 helpers finish.
 * @param from the task it belongs to, or null in that task itself. */
export function leftWords({ left = 0, commands = 0, label }: Partial<LeftRunning>, from: string | null, max = HOLDER_TITLE) {
  const only = left > 0 && commands === left ? "background command" : commands ? "" : "helper";
  const one = left === 1 || (from === null && !left);
  const who = from !== null
    ? `${left === 1 ? `a ${only}` : `${only || "helper"}s`} from ${from}`
    : left === 1 && label ? `“${firstLine(label, max)}”`
    : !left ? "what it started"
    : only ? `its ${left} ${only}s` : `the ${left} things it left running`;
  return {
    who, Who: who[0]!.toUpperCase() + who.slice(1),
    until: `${who} ${one ? "ends" : only === "helper" ? "finish" : "end"}`,
    still: `${one ? "is" : "are"} still ${only === "helper" && !one ? "finishing" : "running"}`,
    they: one ? "it ends" : "they end",
    stop: one ? "stop it" : "stop them",
  };
}
const leftBy = (hold: WriterHold, max = HOLDER_TITLE) =>
  leftWords(hold, hold.own ? null : hold.task ? writerHolder(hold, max) : "another task", max);

const WAITS_FOR: Record<WriterWait, string> = { approval: "your approval", input_back: "you to resume it", answer: "your answer" };

/** What the holder is doing now, as a sentence without its full stop. */
export function writerActivity(hold: WriterHold, project: string): string {
  const checking = hold.task && checkingLabel(hold.task);
  if (checking) return `${checking} for ${writerHolder(hold)} in ${project}`;
  if (hold.checkJob) return hold.checkJob.state === "uncertain"
    ? "Ophio could not confirm that this project’s checks stopped"
    : "Ophio is running this project’s checks";
  if (hold.helpers) return `${leftBy(hold).Who} ${leftBy(hold).still} in ${project}`;
  if (hold.task?.conversation && !hold.unresolved) return hold.waiting
    ? `Chat ${writerHolder(hold)} is waiting for ${WAITS_FOR[hold.waiting]}`
    : `Chat ${writerHolder(hold)} is replying in ${project}`;
  return hold.waiting ? `${writerHolder(hold)} is waiting for ${WAITS_FOR[hold.waiting]}` : `${writerHolder(hold)} is changing files in ${project}`;
}

/** The one line a Continue that `hold` stops shows in place of the composer. */
export function writerBlockLine(hold: WriterHold, max = COMPOSER_HOLDER): string {
  const holder = hold.task ? writerHolder(hold, max) : "another task";
  if (hold.task && checkingLabel(hold.task)) return `Waiting for Ophio to finish checking ${holder}`;
  if (hold.checkJob) return "Waiting for Ophio to finish this project’s checks";
  if (hold.unresolved) return `Blocked until you check how ${holder} ended`;
  if (hold.helpers) return `Blocked until ${leftBy(hold, max).until}`;
  if (hold.task?.conversation) return `Wait for chat ${holder} to finish its reply`;
  return hold.waiting ? `Blocked: ${holder} is waiting for ${WAITS_FOR[hold.waiting]}` : `Blocked until ${holder} finishes`;
}

/** The same line when the message waits in Next up for the hold to end.
 * @param sent it is already there, rather than about to be written. */
export function writerQueueLine(hold: WriterHold, sent = false): string {
  const line = queueLine(hold);
  return sent ? line.replace("Waits in Next up", "Your message waits") : line;
}
function queueLine(hold: WriterHold): string {
  const holder = hold.task ? writerHolder(hold, COMPOSER_HOLDER) : "another task";
  if (hold.task && checkingLabel(hold.task)) return `Waits in Next up until Ophio finishes checking ${holder}`;
  if (hold.checkJob) return "Waits in Next up until Ophio finishes this project’s checks";
  if (hold.unresolved) return `Waits in Next up until you check how ${holder} ended`;
  if (hold.helpers) return `Waits in Next up until ${leftBy(hold, COMPOSER_HOLDER).until}`;
  if (hold.task?.conversation) return `Waits in Next up until chat ${holder} finishes its reply`;
  return hold.waiting ? `Waits in Next up: ${holder} is waiting for ${WAITS_FOR[hold.waiting]}` : `Waits in Next up until ${holder} finishes`;
}

/** Why a Work run can't start in `project` while `hold` stands. */
export function writerHoldText(hold: WriterHold, project: string): string {
  if (hold.task?.conversation && !hold.unresolved && !hold.helpers)
    return `${writerActivity(hold, project)}. This task can start when its reply ends.`;
  return hold.unresolved
    ? `${writerHolder(hold)} ended without a known result, so nothing else can change files in ${project} until you check what happened.`
    : hold.waiting
      ? `${writerActivity(hold, project)}. It is changing files in ${project}, so this can’t start until it finishes.`
      : `${writerActivity(hold, project)}, so this can’t start until ${hold.helpers ? leftBy(hold).they : "it finishes"}.`;
}

/** The same hold, for a read-only run that may start beside it. */
export function writerHoldBesideText(hold: WriterHold, project: string, mode: string): string {
  if (hold.task?.conversation && !hold.unresolved && !hold.helpers)
    return `${writerActivity(hold, project)}. ${mode} only reads, so it can start now, but it may see changes from the chat before its reply ends.`;
  return hold.unresolved
    ? `${writerHolder(hold)} ended without a known result and may have left files in ${project} half changed. ${mode} only reads, so it can start now.`
    : hold.waiting
      ? `${writerActivity(hold, project)} partway through changing files in ${project}. ${mode} only reads, so it can start now, but it may see those changes half done.`
      : `${writerActivity(hold, project)}. ${mode} only reads, so it can start now, but it may see those changes half done.`;
}

/** What a queued Work task at the front of Next up waits for while `hold` stands. */
export function writerHoldState(hold: WriterHold): string {
  const holder = hold.task ? writerHolder(hold) : "another task";
  const checking = hold.task && checkingLabel(hold.task);
  if (checking) return `${checking} for ${holder}`;
  if (hold.cutOff) return `Waiting for you to continue ${holder}`;
  if (hold.checkJob) return "After Ophio finishes this project’s checks";
  if (hold.unresolved) return `Waiting for you to check ${holder}`;
  if (hold.helpers) return `After ${leftBy(hold).until}`;
  if (hold.task?.conversation) return `Can start when chat ${holder} finishes its reply`;
  switch (hold.waiting) {
    case "approval": return `Waiting for your approval on ${holder}`;
    case "input_back": return `Waiting for you to resume ${holder}`;
    case "answer": return `Waiting for your answer to ${holder}`;
    default: return `After ${holder} finishes`;
  }
}

/** The computer settles a chat's cut-off reply when the person writes again. */
export const CHAT_CARRY_ON_FEATURE = "chat_carry_on_v1";

/**
 * A chat or a task whose last turn was cut off, where the computer has
 * confirmed that the agent and what it started under Øphio have stopped: the
 * person's next message, or their Continue on a task, carries on in the same
 * session. Anything that may still run keeps the review.
 */
export function cutOff(task: Task | null, run: Run | null): boolean {
  return !!task && !!run
    && task.state === "reconciliation_required"
    && task.current_run === run.run_id
    && run.state === "reconciliation_required"
    && !!run.nothing_running
    && !run.cleanup_pending
    && !run.children.some((c) => c.state === "active" || c.state === "unknown");
}

/** Whether what was cut off goes on once the person says so. A computer only
 * confirms it of a task's turn where it can carry one on. */
export function carriesFromCut(s: Pick<HostState, "runs" | "capabilities">, task: Task): boolean {
  return cutOff(task, s.runs[task.current_run ?? ""] ?? null)
    && (!task.conversation || !!s.capabilities?.features.includes(CHAT_CARRY_ON_FEATURE));
}

/** A task, not a chat, that a restart cut off: Continue carries it on. */
export const cutOffTask = (task: Task, run: Run | null | undefined): boolean => !task.conversation && cutOff(task, run ?? null);

/**
 * The computer keeps a chat's next message while helpers its last reply
 * started still run, and starts the turn once they end.
 */
export const CHAT_REPLY_HELD_FEATURE = "chat_reply_held_v1";

/**
 * A chat whose reply has ended while something it started still runs. The
 * computer refuses to carry it on until that ends, so the next message is
 * sent to be held instead.
 */
export function repliesAfterHelpers(task: Task | null, run: Run | null): run is Run {
  return !!task && !!run
    && !!task.conversation
    && task.state === "completed"
    && task.current_run === run.run_id
    && stillFinishing(run);
}

/**
 * An agent that keeps running for its helpers takes a chat's next message at
 * once, and they go on beside it.
 */
export const CHAT_REPLY_BESIDE_FEATURE = "chat_reply_beside_helpers_v1";

/**
 * Whether the chat's agent, still there for helpers its last reply started,
 * takes a message now. Which agent, model and effort it has was settled when
 * it started, so a message that changes one waits: `changes` says so.
 * @param choice what the message asks for; absent for the chat's own.
 */
export function repliesBeside(task: Task | null, run: Run | null, choice?: AgentChoice | null): "now" | "changes" | null {
  if (!repliesAfterHelpers(task, run) || run.harness !== "claude_code" || !run.children.some((c) => c.state === "active")) return null;
  const { harness, model, effort } = choice ?? task!;
  return harness === run.harness && model === run.requested_model && effort === run.requested_effort ? "now" : "changes";
}

function heldDetail(run: Run, agent: string, beside: ReturnType<typeof repliesBeside>): string {
  if (beside === "now") return `${agent} replies now. What its last reply started keeps running.`;
  const left = leftRunning(run);
  const words = left.left ? leftWords(left, null) : null;
  const [what, until] = words ? [`${words.Who} ${words.still}`, words.they]
    : helpersFinishing(run) ? ["Helpers the last reply started are still running", "they end"]
    : ["Something the last reply started is still running", "it ends"];
  return `${what}. ${beside === "changes" ? "A different agent, model or effort needs a fresh start, so your" : "Your"} message is held until ${until}, then ${agent} replies.`;
}

/**
 * @param destination a different agent chosen for the chat's next reply.
 *   Null means that agent is no longer reported by the computer.
 * @param replyHeld the computer advertises {@link CHAT_REPLY_HELD_FEATURE}.
 * @param beside {@link repliesBeside}, on a computer that advertises {@link CHAT_REPLY_BESIDE_FEATURE}.
 * @param carryOn the computer advertises {@link CHAT_CARRY_ON_FEATURE}.
 * @param writer the run holding this project's writer, if any. The computer
 *   refuses to start a Work run here until it is released. Ask and Plan runs
 *   only read, so they start beside it.
 */
export function composerMode(task: Task | null, run: Run | null, harness: HarnessInfo | null, writer: WriterHold | null = null, project = "this project", carryOn = false, destination?: HarnessInfo | null, replyHeld = false, beside: ReturnType<typeof repliesBeside> = null): ComposerMode {
  if (!task) return { mode: "new" };
  // What was cut off is replied to like what ended. Writing settles the
  // cut-off turn, and with it any hold a chat's reply kept on the project.
  const cut = cutOff(task, run) && (carryOn || !task.conversation);
  if (cut && writer?.task?.task_id === task.task_id) writer = null;
  const name = harness?.display_name ?? "The agent";
  const switching = !!task.conversation && destination !== undefined;
  const nextStart = switching ? reason(destination?.capabilities.start_run, "The selected agent isn’t available on this computer") : null;
  // A new task from one that only reads starts in Work (Review), but a
  // stranger's work in Next up stays read-only.
  // A chat is never called Ask: only its access decides what it may do.
  const reads = task.conversation ? null : (task.mode ?? "work") !== "work" ? task.mode === "plan" ? "Plan" : "Ask" : null;
  switch (cut ? "interrupted" : task.state) {
    case "working":
    case "awaiting_decision": {
      const waiting = run?.state === "awaiting_approval" || run?.state === "awaiting_input";
      // Ophio's report back only reads and has no tools, so a message
      // steered into it couldn't be acted on: it waits for the turn after.
      const report = !!run?.chat_report && task.current_run === run.run_id;
      const afterReport = "Ophio’s report back only reads, so your message is sent after it";
      const steer = report
        ? afterReport
        : waiting
        ? "Answer the waiting request first, or send after this turn"
        : reason(harness?.capabilities.steer_running, `${name} doesn’t report whether it can take messages mid-turn`);
      // Stop ends the report, and what was sent for after it then starts.
      const interrupt = report ? afterReport : reason(harness?.capabilities.interrupt, `${name} doesn’t report whether it can be interrupted`);
      const options: IntentOption[] = [
        { intent: { kind: "message", delivery: "steer" }, label: "Steer now", detail: `${name} reads this while it works.`, unavailable: steer },
        { intent: { kind: "message", delivery: "next_turn" }, label: "After this turn", detail: "Held until the current turn ends, then delivered.", unavailable: nextStart },
        {
          intent: { kind: "message", delivery: "interrupt_and_send" },
          label: "Stop the turn and send",
          detail: "Ends what it’s doing now, then sends this.",
          unavailable: interrupt,
        },
        { intent: { kind: "next_up" }, label: "Add to Next up", detail: reads && !task.github?.from_stranger ? `Saved as a new task that waits its turn, in Work mode so it can change files. This task stays in ${reads}.` : `Saved as a new task that waits its turn. This ${task.conversation ? "chat" : "task"} isn’t changed.`, unavailable: null },
      ];
      // A conversation's messages stay in it; work for later is a task in Work.
      return { mode: "running", options: task.conversation ? options.filter((o) => o.intent.kind !== "next_up") : options };
    }
    case "accepted":
      return { mode: "waiting" };
    case "dispatching":
      return { mode: "starting" };
    case "completed":
    case "failed":
    case "interrupted": {
      const agentStart = switching ? nextStart
        : reason(harness?.capabilities.start_run, `${name} isn’t available on this computer`)
          ?? reason(harness?.capabilities.resume_session, `${name} doesn’t report that it can continue a task`);
      const start = writer && (task.mode ?? "work") === "work"
        ? writer.unresolved
          ? `Can’t continue yet: ${writerHoldText(writer, project)} Check it first, or put your message in Next up.`
          : writer.helpers
            ? `Can’t continue yet: ${writerActivity(writer, project)}. Continue once ${leftBy(writer).they}, or ${leftBy(writer).stop}.`
            : writer.task?.conversation
              ? `Can’t continue yet: ${writerHoldText(writer, project)} Put your message in Next up to continue then.`
              : `Can’t continue yet: ${writerActivity(writer, project)}. Put your message in Next up to continue when it finishes.`
        : agentStart;
      const fresh = switching || harness?.capabilities.resume_session.state === "available" ? "" : ` ${name} starts a fresh session and won’t remember this conversation.`;
      const replyName = switching ? destination?.display_name ?? "The selected agent" : name;
      // Sent now and held, as a message written during the reply is: nothing
      // here waits for the project, which those helpers still hold. The
      // agent must still be able to start the turn that takes it.
      if (replyHeld && repliesAfterHelpers(task, run))
        return { mode: "ended", options: [{ intent: { kind: "message", delivery: "next_turn" }, label: "Reply", detail: heldDetail(run, replyName, beside), unavailable: agentStart }] };
      if (task.conversation)
        return { mode: "ended", ...(cut && { cutOff: true }), options: [{ intent: { kind: "continue" }, label: "Reply", detail: `Goes on with the conversation${cut ? " from where the last reply was cut off" : ""}. ${task.access && accessChanges(task.access) ? `${replyName} may change files where you’ve let it, and run commands there.` : `${replyName} reads but changes nothing.`}${fresh}`, unavailable: start }] };
      // Held only by the project's writer, the message can wait its turn.
      const later: IntentOption[] = writer && (task.mode ?? "work") === "work" && !reason(harness?.capabilities.start_run, "unknown")
        ? [{ intent: { kind: "continue_later" }, label: "Continue in Next up", detail: `Waits in Next up, then continues this task with your message. ${writerHoldState(writer)}.${fresh}`, unavailable: null }]
        : [];
      return {
        mode: "ended",
        ...(cut && { cutOff: true }),
        options: [
          { intent: { kind: "continue" }, label: "Continue this task", detail: `${cut ? "The same agent checks what’s already done, then carries on with your message." : "Starts a new run of this task with your message."}${fresh}`, unavailable: start },
          ...later,
          { intent: { kind: "new_task" }, label: "Start a new task", detail: reads ? `A separate task in this project, in Work mode so it can change files. This one stays in ${reads}.` : "A separate task in this project. This one stays as it is.", unavailable: null },
        ],
      };
    }
    case "reconciliation_required":
      return { mode: "reconcile" };
    case "archived":
      return { mode: "archived" };
  }
}

/** The option the composer starts on: the least disruptive one that works. */
export function defaultIntent(mode: ComposerMode): Intent {
  if (mode.mode === "ended") {
    const later = mode.options.find((o) => o.intent.kind === "continue_later");
    // An ended chat's reply may be one the computer holds for its helpers.
    return mode.options[0]?.unavailable && later ? later.intent : mode.options[0]?.intent ?? { kind: "continue" };
  }
  if (mode.mode === "running") {
    const first = mode.options.find((o) => o.unavailable === null);
    if (first) return first.intent;
  }
  return { kind: "new_task" };
}

export const sameIntent = (a: Intent, b: Intent): boolean =>
  a.kind === b.kind && (a.kind !== "message" || (b.kind === "message" && a.delivery === b.delivery));

/**
 * An ordinary message goes from Chat with or without a picture. Review is
 * for task choices, including reviewing what a continuation in Next up
 * will receive when markup is saved there for later.
 */
export function needsReview(intent: Intent, hasAttachment: boolean): boolean {
  return intent.kind === "new_task" || intent.kind === "next_up"
    || (intent.kind === "continue_later" && hasAttachment);
}

/** The button text for the composer's send action. */
export function sendLabel(intent: Intent, hasAttachment: boolean, conversation = false): string {
  if (needsReview(intent, hasAttachment)) return "Review";
  if (intent.kind === "continue") return conversation ? "Send" : "Continue";
  if (intent.kind === "continue_later") return "Put in Next up";
  return "Send";
}

// ---- Agent choice ---------------------------------------------------------

const EFFORT: Record<string, string> = {
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra high",
  max: "Max",
};

export const effortLabel = (e: string): string => EFFORT[e] ?? e.charAt(0).toUpperCase() + e.slice(1);

/** A harness can start managed work from the phone. */
export const canStart = (h: HarnessInfo): boolean => h.integration === "managed" && h.capabilities.start_run.state === "available";

/** The agent Settings names for new work, when this computer has it ready,
 * else the first that is. */
export function defaultAgent(harnesses: HarnessInfo[]): HarnessInfo | undefined {
  const named = prefs.get().defaultAgent;
  return harnesses.find((h) => h.kind === named && canStart(h)) ?? harnesses.find(canStart);
}

/** A saved choice stays visible even when unavailable. Only a task with no
 * choice or project default may be offered the default agent from Settings,
 * or the first ready one. */
export function resolveAgent(project: Project | undefined, harnesses: HarnessInfo[], chosen?: AgentChoice | null): AgentChoice | null {
  if (chosen) return chosen.launchPolicy !== undefined ? chosen : { ...chosen, launchPolicy: defaultLaunchPolicy(chosen.harness) };
  if (project?.default_harness) return { harness: project.default_harness, model: project.default_model, effort: project.default_effort, launchPolicy: defaultLaunchPolicy(project.default_harness) };
  const h = defaultAgent(harnesses);
  return h ? { harness: h.kind, model: null, effort: null, launchPolicy: defaultLaunchPolicy(h.kind) } : null;
}

/** Validate without changing who receives the request. `signInOn` names
 * the computer where this phone can sign a signed-out agent in itself. */
export function agentChoiceBlocker(h: HarnessInfo | undefined, choice: AgentChoice, signInOn?: string | null): string | null {
  if (choice.launchPolicy && !launchChoices(choice.harness).some(c => c.value === choice.launchPolicy)) return "That permission setting is unavailable for the selected agent. Choose one before starting.";
  if (!h) return "The selected agent is no longer reported by this computer. Choose an agent before starting.";
  if (!canStart(h)) return reason(h.capabilities.start_run, `${h.display_name} can’t start tasks.`) ?? `${h.display_name} can’t start managed tasks.`;
  const installed = reason(h.installed, `${h.display_name} isn’t installed.`);
  if (installed) return installed;
  if (h.account.state !== "signed_in") return h.account.state === "signed_out" ? signedOutWords(h, signInOn) : h.account.reason;
  if (choice.model && (h.capabilities.model_selection.state !== "available" || !h.models.some(m => m.id === choice.model)))
    return `The selected model (${choice.model}) is unavailable. Choose a model; it won’t be replaced with the agent’s default.`;
  if (!selectableModelRoute(h, choice.model)) return MODEL_ROUTE_HIDDEN;
  if (choice.effort && (h.capabilities.effort_selection.state !== "available" || !(h.models.some(m => m.details) ? modelEfforts(h, choice.model).some(e => e.id === choice.effort) : h.efforts.includes(choice.effort))))
    return `The selected effort (${choice.effort}) is unavailable for this model. Choose an effort before starting.`;
  return null;
}

/** "Claude Code · Opus 5.5 · High", naming defaults as such. */
export function agentLabel(harnesses: HarnessInfo[], a: AgentChoice): string {
  const h = harnesses.find((x) => x.kind === a.harness);
  const agent = h?.display_name ?? a.harness;
  const parts = [agent];
  const model = a.model ?? h?.models.find((m) => m.is_default)?.id;
  if (model) parts.push(modelName(model, h, agent));
  if (a.effort) parts.push(effortLabel(a.effort));
  return parts.join(" · ");
}

/** Only the model, "Opus 5.5", for a heading; the agent's name when it
 * reports no model to name. */
export function modelWords(harnesses: HarnessInfo[], a: AgentChoice): string {
  const h = harnesses.find((x) => x.kind === a.harness);
  const agent = h?.display_name ?? a.harness;
  const model = a.model ?? h?.models.find((m) => m.is_default)?.id;
  return model ? modelName(model, h, agent) : agent;
}

interface RunAgent {
  label: string;
  /** Set when the agent reported something other than what was asked. */
  differs: string | null;
  /** True until the agent reports what it actually runs. */
  requestedOnly: boolean;
}

/** What actually ran, from the native harness's own report. */
export function runAgent(harnesses: HarnessInfo[], run: Run): RunAgent {
  const h = harnesses.find((x) => x.kind === run.harness);
  const model = run.actual_model ?? run.requested_model;
  const effort = run.actual_effort ?? run.requested_effort;
  const agent = h?.display_name ?? run.harness;
  const parts = [agent];
  if (model) parts.push(modelName(model, h, agent));
  if (effort) parts.push(effortLabel(effort));
  const asked: string[] = [];
  if (run.actual_model && run.requested_model && !ranAsAsked(run.requested_model, run.actual_model)) asked.push(modelName(run.requested_model, h));
  if (run.actual_effort && run.requested_effort && run.actual_effort !== run.requested_effort) asked.push(effortLabel(run.requested_effort));
  return {
    label: parts.join(" · "),
    differs: asked.length ? `You asked for ${asked.join(", ")}` : null,
    requestedOnly: run.actual_model === null && run.acknowledged_at === null,
  };
}

// ---- Commands -------------------------------------------------------------

interface NewTaskInput {
  projectId: string;
  prompt: string;
  title: string | null;
  agent: AgentChoice;
  mode: TaskMode;
  placement: TaskPlacement;
  mission: Mission | null;
  bundle: Extract<Command, { command: "create_task" }>["bundle"];
  /** The Git branch the agent is told to work on or make; null leaves it to the agent. */
  branch?: TaskBranch | null;
  /** The agent, skill or scratch pad it starts from. */
  start?: TaskStart | null;
  /** A task on its own, in a new folder; `projectId` is then the new project's. */
  place?: TaskPlace | null;
  /** Whether Work runs may use the agent browser and logins; null leaves the computer's default. */
  browser?: boolean | null;
  /** What GitHub work it is for; null is none. */
  github?: GithubLink | null;
  /** A conversation for Talk rather than a task. */
  conversation?: boolean;
  /** What a conversation may reach, on a computer that holds it to that. */
  access?: ConversationAccess | null;
  /** Its part in a review, which gives it the project's review rules; only for a computer that has them. */
  review?: ReviewRole | null;
  /** The chat it is made from, which stays and hears how it ends. */
  fromChat?: string | null;
  /** The chat's card it was opened from in Review. */
  origin?: TaskOrigin | null;
}

export function createTaskCommand(i: NewTaskInput): Extract<Command, { command: "create_task" }> {
  return {
    command: "create_task",
    agent_chosen: true,
    project_id: i.projectId,
    kind: "coding",
    mode: i.mode,
    title: i.title?.trim() || null,
    prompt: i.prompt.trim(),
    bundle: i.bundle,
    harness: i.agent.harness,
    model: i.agent.model,
    effort: i.agent.effort,
    ...(i.agent.launchPolicy != null ? { launch_policy: i.agent.launchPolicy } : {}),
    ...(i.branch ? { branch: branchCommand(i.branch) } : {}),
    ...(i.start ? { start: i.start } : {}),
    ...(i.place ? { place: i.place } : {}),
    ...(i.browser != null ? { browser: i.browser } : {}),
    ...(i.github ? { github: i.github } : {}),
    ...(i.conversation ? { conversation: true } : {}),
    ...(i.access ? { access: i.access } : {}),
    ...(i.review ? { review: i.review } : {}),
    ...(i.fromChat ? { from_chat: i.fromChat } : {}),
    ...(i.origin ? { origin: i.origin } : {}),
    mission: i.mission,
    target_id: null,
    placement: i.placement,
  };
}

/**
 * A plain-language stopping point becomes a mission whose only bound is the
 * person's request. It is never marked enforced: adapters cannot enforce it.
 */
export function missionFrom(goal: string, stopPoint: string, boundaries = "", checks = ""): Mission | null {
  const stop = stopPoint.trim();
  const lines = (text: string) => text.split("\n").map((line) => line.trim()).filter(Boolean);
  const bounds = lines(boundaries).map((text) => ({ text, enforcement: "requested_only" as const }));
  const completion_checks = lines(checks);
  if (!stop && !bounds.length && !completion_checks.length) return null;
  return { goal: goal.trim().split("\n")[0]!.slice(0, 200), bounds, completion_checks, stop_point: stop || null };
}

/** One readable line for a prompt, used where the host has not titled a task yet. */
export function firstLine(text: string, max = 80): string {
  const line = text.trim().split("\n")[0] ?? "";
  if (line.length <= max) return line;
  // Cut at a word, unless that would leave too little of it.
  const cut = line.slice(0, max - 1), space = cut.lastIndexOf(" ");
  return `${(space > max / 2 ? cut.slice(0, space) : cut).trimEnd()}…`;
}

/**
 * What the harness declared for a task mode. A harness that declares no modes
 * is Work-only: nothing it reports restricts the agent to reading.
 */
/** `update`: the mode is off until the agent's tool is updated. */
export function modeSupport(h: HarnessInfo | undefined, mode: TaskMode): { availability: Availability; enforcement: string | null; update?: UpdateNeeded } {
  const declared = h?.modes?.find((m) => m.mode === mode);
  if (declared) return { availability: declared.availability, enforcement: declared.enforcement, ...(declared.availability.state !== "available" && declared.update && { update: declared.update }) };
  if (mode === "work") return { availability: { state: "available" }, enforcement: null };
  return {
    availability: { state: "unsupported", reason: `${h?.display_name ?? "This agent"} doesn’t report a way to keep it read-only.` },
    enforcement: null,
  };
}
