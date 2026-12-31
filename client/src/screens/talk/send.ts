// SPDX-License-Identifier: Apache-2.0
//
// Sending from Talk and Review. The draft is the person's work: it is
// cleared only when the computer accepts, and every other outcome is kept on
// the draft with the most precise fact the phone has (refused, never
// received, or unknown), so a restart or a lost connection never turns into
// a silent loss or a silent double send.

import { useEffect } from "react";
import { Store, useStore } from "../../state/store";
import type { App } from "../../app/context";
import { describeProtocolError, useApp, useLink } from "../../app/context";
import { talkProject, talkTask, taskOnScreen } from "../../app/taskOnScreen";
import { announce, withdraw } from "../../design/Announcer";
import { toast } from "../../design/Toast";
import { previewCaptureIn, previewDeliveryFocus, recordPreviewSend } from "../control/previewDelivery";
import { recordSend } from "../../app/outbox";
import { draftKey, type Draft, type Route, type SendAttempt, type UiState, type UiStore } from "../../app/ui";
import { journalReached } from "../../host/commandResult";
import { CommandError, NotConnectedError, OutcomeUnknownError, type HostSession } from "../../host/session";
import { TransferError } from "../../host/transfer";
import type { AnnotationBundle, Command, CommandReceipt, Task, UpdateNeeded } from "../../protocol/types";
import { updateOf, updateRoute } from "../../app/updates";
import { observedReplyForTask, refreshFromSnapshot, type HostState } from "../../state/projection";
import { uuidv7 } from "../../protocol/ids";
import { taskBadge, taskHeadingFocus } from "./TaskBar";
import { annotationStore, editedSinceSent, holdLabels, markSent, releaseLabels, toBundle } from "../../state/annotations";
import { placeMoments } from "../annotate/WatchView";
import { NEW_CONVERSATION } from "./conversation";
import { CHAT_GOAL_FEATURE, NEW_GOAL } from "./goal";
import { unplacedMoments } from "../annotate/watch";
import { consumeFiles, MissingFile, uploadFiles, withFiles } from "./chatFiles";

/** A local display only, never a delivery state or an admission. */
export type PendingReply = { text: string; afterSeq: number; files: number; markup: boolean; followUp: WeakSet<Draft> };
type SendBusy = { label: string; detail: string | null; reply?: PendingReply };
/** What a send needs of the app: background work has no screen of its own. */
type Sender = Pick<App, "platform" | "profile" | "session" | "ui">;
/** Where this computer's chats show now, and how to open one from anywhere. */
export type Whereabouts = { visible(): readonly UiStore[]; open(projectId: string, taskId: string): void };
type AutoSettlement = { users: number; stop(): void };

/** A computer owns sends; the independently navigable panes only observe them. */
const sendingByComputer = new WeakMap<UiStore, {
  busy: Store<Readonly<Record<string, SendBusy>>>;
  inFlight: Map<string, Promise<SendOutcome>>;
  queries: Map<string, Promise<void>>;
  automatic: Map<string, AutoSettlement>;
  origins: Map<string, Sender>;
  completed: Set<string>;
  /** What was typed under a message that is still in doubt, by its command. */
  doubted: Map<string, PendingReply>;
  /** Commands the computer is being asked about now. */
  asking: Store<Readonly<Record<string, true>>>;
  /** The connection each command last went again over by itself. */
  repeated: Map<string, number>;
  place: Whereabouts | null;
}>();

function sendState(ui: UiStore) {
  const shared = ui.sharedStore();
  let state = sendingByComputer.get(shared);
  if (!state) {
    state = {
      busy: new Store<Readonly<Record<string, SendBusy>>>({}), inFlight: new Map(),
      queries: new Map(), automatic: new Map(), origins: new Map(), completed: new Set(), doubted: new Map(),
      asking: new Store<Readonly<Record<string, true>>>({}), repeated: new Map(), place: null,
    };
    sendingByComputer.set(shared, state);
  }
  return state;
}

export function useSendBusy(projectId: string, draftTaskId: string | null): SendBusy | null {
  const { ui } = useApp();
  const key = draftKey(projectId, draftTaskId);
  return useStore(sendState(ui).busy, (state) => state[key] ?? null);
}

/** Acquire before calling work: even markup preparation can yield to another pane. */
function onceSending(app: Sender, projectId: string, draftTaskId: string | null, label: string,
  work: (progress: (detail: string | null) => void) => Promise<SendOutcome>,
  reply?: PendingReply,
): Promise<SendOutcome> {
  const state = sendState(app.ui);
  const key = draftKey(projectId, draftTaskId);
  const existing = state.inFlight.get(key);
  if (existing) return existing.then((out) => ({ ...out, joined: true }));
  let resolve!: (out: SendOutcome) => void;
  let reject!: (error: unknown) => void;
  const pending = new Promise<SendOutcome>((yes, no) => { resolve = yes; reject = no; });
  const allowPark = app.session.holdOpen();
  state.inFlight.set(key, pending);
  const progress = (detail: string | null) => state.busy.set((before) => ({ ...before, [key]: { label, detail, reply } }));
  progress(null);
  const release = () => {
    allowPark();
    state.inFlight.delete(key);
    state.busy.set((before) => {
      const { [key]: _finished, ...remaining } = before;
      return remaining;
    });
  };
  // Do not defer work to a microtask: an ordinary send still leaves in this turn.
  try {
    work(progress).then((out) => { release(); resolve(out); }, (error) => { release(); reject(error); });
  } catch (error) {
    release();
    reject(error);
  }
  return pending;
}

function rememberOrigin(app: Sender, commandId: string): void {
  const origins = sendState(app.ui).origins;
  if (!origins.has(commandId)) origins.set(commandId, app);
}

/** Claim confirmation before consuming text or notifying any mounted view. */
function completeOnce(app: Sender, commandId: string): boolean {
  const state = sendState(app.ui);
  if (state.completed.has(commandId)) return false;
  state.completed.add(commandId);
  return true;
}

/** Follow a created task while making a change of project explicit. */
function selectCreatedTask(app: Sender, projectId: string, taskId: string): boolean {
  const switched = app.ui.get().projectId !== projectId;
  app.ui.selectCreated(projectId, taskId);
  if (switched) toast(`Switched to ${app.session.state.get().projects[projectId]?.name ?? "the task’s project"} for this task`);
  return switched;
}

function onScreen({ ui, session }: Sender, projectId: string, taskId: string): boolean {
  const local = ui.get();
  const front = local.stacks[local.tab].at(-1);
  return (front?.screen === "talk" && !local.taskList && local.projectId === projectId && local.taskByProject[projectId] === taskId)
    || taskOnScreen(session.state.get(), local)?.task_id === taskId;
}

/**
 * Say once that a request for a task was confirmed. Where the task is on
 * screen its conversation shows the result, as does what it was sent from
 * when `inPlace`; anywhere else the notice offers to open it, and the person
 * stays where they are.
 */
export function confirmed(app: Sender, projectId: string, taskId: string | null, said: string, inPlace = false): void {
  const { ui, session } = app;
  if (!taskId || inPlace || onScreen(app, projectId, taskId)) announce(said);
  else toast(said, { passing: true, action: { label: session.state.get().tasks[taskId]?.conversation ? "Open conversation" : "Open task", run: () => ui.openTask(projectId, taskId) } });
}

/**
 * The computer has a draft's request. Once the draft is used up, every
 * Review of it closes in the tab it was opened from, whichever tab is
 * showing; a draft the person has changed since keeps its Review open. A
 * task the draft created replaces the draft in Talk when the person was
 * looking at the draft or Talk still shows it; the current tab never changes.
 * Call it after the sent words are consumed from the draft.
 */
function delivered(app: Sender, projectId: string, draftTaskId: string | null, body: Command | null | undefined, receipt: CommandReceipt, ordered = false, inPlace = false): void {
  const { ui, session, profile } = app;
  const ofDraft = (r: Route | undefined) => r?.screen === "review" && !r.queueItemId && r.projectId === projectId && r.taskId === draftTaskId;
  const before = ui.get();
  const spent = ui.draft(projectId, draftTaskId) === null;
  const watching = spent && ofDraft(before.stacks[before.tab].at(-1));
  const reviewing = ui.navigationStores().filter((side) => side !== ui && ofDraft(side.get().stacks[side.get().tab].at(-1)));
  if (spent) for (const side of ui.navigationStores()) side.closeReviews(ofDraft);
  const state = session.state.get();
  const task = draftTaskId ? state.tasks[draftTaskId] : undefined;
  const title = task?.title;
  // A task on its own is in the project made for it, not the draft's.
  const home = body?.command === "create_task" ? body.project_id : projectId;
  const where = state.projects[home]?.name;
  const said = receipt.status === "duplicate" ? `${profile.name} already had it`
    : body?.command === "create_task" ? `${body.goal ? "Goal started" : body.conversation ? "Conversation started" : body.placement.mode === "queue" ? "Added to Next up" : "Task started"}${where ? ` in ${where}` : ""}`
    // Talk asks read-only only for a summary.
    : body?.command === "resume_task" && body.read_only ? (title ? `Asked “${title}” for a summary` : "Asked for a summary")
    : body?.command === "resume_task" && body.mode === "work" && task?.conversation ? "Moved to Tasks"
    : body?.command === "resume_task" && task?.conversation ? "Sent"
    : body?.command === "resume_task" ? (title ? `Continued “${title}”` : "Continued")
    : body?.command === "queue_continuation" ? (title ? `Put “${title}” in Next up` : "Put in Next up")
    : title ? `Sent to “${title}”` : "Sent";
  const created = receipt.result?.kind === "task_created" ? receipt.result.task_id : null;
  if (body?.command === "reply_to_scheduled_run" && created) {
    const front = before.stacks[before.tab].at(-1);
    if (spent && front?.screen === "receipt" && front.taskId === body.task_id && (!front.runId || front.runId === body.run_id)) {
      ui.openTask(home, created, true);
      announce("Reply sent in Chat");
    } else {
      confirmed(app, home, created, "Reply sent in Chat");
    }
    return;
  }
  // Reviewing one ordered step approves only that step. Return to its card
  // after the computer confirms the task, so the rest remain actionable.
  const chat = ordered && body?.command === "create_task" && body.origin?.reviewed ? state.tasks[body.origin.chat] : undefined;
  // Another pane participates only if its visible Review was for this draft.
  // Merely showing a new-task root does not invite a background pane to jump.
  if (spent) for (const side of reviewing) {
    if (created && chat && side.get().tab === "talk") side.selectTask(chat.project_id, chat.task_id);
    else {
      const capture = side.get().tab === "control" ? previewCaptureIn(body, profile.hostId) : null;
      if (capture) previewDeliveryFocus(side).set({ captureId: capture, at: Date.now() });
      if (created && isNewDraft(draftTaskId)) {
        if (side.get().tab === "talk") taskHeadingFocus(side).set(created);
        side.selectCreated(home, created);
      }
    }
  }
  if (created && chat && watching && before.tab === "talk") {
    ui.selectTask(chat.project_id, chat.task_id);
    confirmed(app, home, created, said);
    return;
  }
  // Markup from a preview, sent from Control: Control shows where it went.
  const picture = watching && ui.get().tab === "control" ? previewCaptureIn(body, profile.hostId) : null;
  if (picture) previewDeliveryFocus(ui).set({ captureId: picture, at: Date.now() });
  // The preview already shows the first message optimistically. Replace it
  // with the actual chat once its ID arrives, unless the person left the view.
  const outside = body?.command === "create_task" ? body.continue_outside : undefined;
  const front = before.stacks[before.tab].at(-1);
  if (created && outside && front?.screen === "carry_on" && front.harness === outside.harness && front.nativeSession === outside.native_session) {
    taskHeadingFocus(ui).set(created);
    ui.selectCreated(home, created);
    announce(said);
    return;
  }
  const fresh = isNewDraft(draftTaskId);
  if (created && fresh && (watching || showsNewTask(state, ui.get(), projectId, draftTaskId))) {
    if (ui.get().tab === "talk") {
      taskHeadingFocus(ui).set(created);
      if (!selectCreatedTask(app, home, created)) announce(said);
      return;
    }
    ui.selectCreated(home, created);
  }
  confirmed(app, home, created ?? (fresh ? null : draftTaskId), said, inPlace);
}

/** Whether Talk, on its own root, shows the project's new-task draft, or its
 * new-chat draft. A late reply must not replace a different kind of draft. */
function showsNewTask(state: HostState, local: UiState, projectId: string, draftTaskId: string | null): boolean {
  const conversation = draftTaskId !== null;
  const goal = draftTaskId === NEW_GOAL;
  if (goal !== (local.goalProjectId === projectId) || (goal && !state.capabilities?.features.includes(CHAT_GOAL_FEATURE))) return false;
  const selected = local.taskByProject[projectId];
  // A chosen task the computer no longer has leaves its draft showing, as
  // does a new conversation begun with nothing chosen.
  return local.stacks.talk.length === 1 && !local.taskList && local.conversing === conversation
    && talkProject(state, local.projectId)?.project_id === projectId
    && (selected !== undefined || conversation)
    && talkTask(state, projectId, selected) === null;
}

export interface SendRequest {
  projectId: string;
  /** The task the draft belongs to; null for the new-task draft. */
  draftTaskId: string | null;
  text: string;
  annotationId: string | null;
  label: string;
  /** Show this message in its Chat from the tap, including during upload. A
   * first message opens the chat it starts. */
  previewReply?: boolean;
  expectedRevision?: number | null;
  /** The chat a reply was written to, as the person saw it: `expectedRevision` is its revision. */
  seen?: Task;
  /** A read-only question asked in the task's session, not the draft's words. */
  readOnly?: boolean;
  /** A conversation carried on as a task, in words written for that. */
  asTask?: boolean;
  /** An answer or a Carry on tapped where the work is shown, not typed in the
   * message field: files waiting there stay there. */
  card?: boolean;
  /** Where it was tapped goes on to show what came of it. */
  inPlace?: boolean;
  build(bundle: AnnotationBundle | null): Command;
}

export type SendOutcome = ({ ok: true; receipt: CommandReceipt } | { ok: false; attempt: SendAttempt }) & {
  /** Another pane owns the UI follow-up. */
  joined?: boolean;
};

/** How often a chat reply goes again when only the chat's version number had moved. */
const STALE_RETRIES = 2;

/**
 * What moves on in a chat without changing what a reply to it means: its
 * version and time, the line and counts shown beside it, its name, and what
 * it watches or works towards. Anything else, including a field added
 * later, sends the reply back to the person.
 */
const MOVES_ON: ReadonlySet<string> = new Set<keyof Task>(["revision", "updated_at", "status_line", "attention_count", "title", "notify_done", "repeat_offer", "goal", "wake"]);

function sameValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null || Array.isArray(a) !== Array.isArray(b)) return false;
  const x = a as Record<string, unknown>, y = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(x), ...Object.keys(y)]);
  for (const k of keys) if (!sameValue(x[k], y[k])) return false;
  return true;
}

/**
 * Whether the chat `now` is still the one the person replied to: the same
 * turn ended the same way, with the same agent, model and access. The
 * computer counts versions the phone may not have seen yet, so a reply it
 * refuses as out of date is sent again when this holds.
 */
export function sameChat(seen: Task, now: Task): boolean {
  const x = seen as unknown as Record<string, unknown>, y = now as unknown as Record<string, unknown>;
  const keys = new Set([...Object.keys(x), ...Object.keys(y)]);
  for (const k of keys) if (!MOVES_ON.has(k) && !sameValue(x[k], y[k])) return false;
  return true;
}

export function send(app: Sender, req: SendRequest, progress: (detail: string | null) => void): Promise<SendOutcome> {
  const reply = req.previewReply ? {
    text: req.text, afterSeq: app.session.state.get().journalHead, markup: !!req.annotationId,
    files: app.ui.draft(req.projectId, req.draftTaskId)?.files?.length ?? 0, followUp: new WeakSet<Draft>(),
  } : undefined;
  return onceSending(app, req.projectId, req.draftTaskId, req.label, (sharedProgress) => {
    const key = draftKey(req.projectId, req.draftTaskId);
    const stop = reply && watchNextMessage(app.ui.sharedStore(), key, reply);
    const pending = prepareAndSend(app, req, (detail) => { sharedProgress(detail); progress(detail); });
    if (!reply) return pending;
    return pending.finally(stop).then(out => {
      if (out.ok) showNextMessage(app.ui, key, reply);
      return out;
    });
  }, reply);
}

/** Keep new typing separate even if the app stops before an upload finishes.
 * The link is local to this send; on restart it's just another saved draft. */
export function saveNextMessage(ui: UiStore, projectId: string, taskId: string | null, reply: PendingReply, text: string) {
  const key = draftKey(projectId, taskId);
  const current = ui.get().savedDrafts[key]?.find(d => reply.followUp.has(d));
  const next = { ...current, projectId, taskId, text, annotationId: current?.annotationId ?? null, attempt: null, updatedAt: Date.now() };
  ui.set(s => ({ ...s, savedDrafts: replaceNext(s, key, reply, next) }));
}

function replaceNext(s: UiState, key: string, reply: PendingReply, next: Draft) {
  const saved = (s.savedDrafts[key] ?? []).filter(d => !reply.followUp.has(d));
  if (next.text || next.files?.length || next.annotationId || next.agent) {
    reply.followUp.add(next);
    saved.push(next);
  }
  return { ...s.savedDrafts, [key]: saved };
}

/** A picker or editor already open in another pane can still finish after
 * Send. Separate new work immediately, including in the persisted draft. An
 * upload updating the original file's transfer id is not a new attachment. */
function watchNextMessage(ui: UiStore, key: string, reply: PendingReply) {
  const original = ui.get().drafts[key];
  if (!original) return;
  const files = new Map(original.files?.map(f => [f.key, f]));
  let previous = original;
  return ui.subscribe(() => {
    const draft = ui.get().drafts[key];
    if (!draft || draft === previous) return;
    previous = draft;
    const added = draft.files?.filter(f => !files.has(f.key)) ?? [];
    const markup = draft.annotationId && draft.annotationId !== original.annotationId;
    const agent = draft.agent && draft.agent !== original.agent;
    const words = draft.text && draft.text !== original.text;
    if (!added.length && !markup && !agent && !words) return;
    ui.set(s => {
      const held = s.savedDrafts[key]?.find(d => reply.followUp.has(d));
      const next: Draft = { projectId: draft.projectId, taskId: draft.taskId, attempt: null,
        text: words ? draft.text : held?.text ?? "", updatedAt: draft.updatedAt,
        annotationId: markup ? draft.annotationId : held?.annotationId ?? null,
        agent: agent ? draft.agent : held?.agent,
        files: [...(held?.files ?? []), ...added],
      };
      const restored = { ...draft, text: original.text, annotationId: original.annotationId, agent: original.agent,
        files: original.files?.map(f => draft.files?.find(now => now.key === f.key) ?? f) };
      return { ...s, drafts: { ...s.drafts, [key]: restored }, savedDrafts: replaceNext(s, key, reply, next) };
    });
  });
}

/** Only a confirmed send releases the original draft for the next message.
 * Don't replace independent edits or attachments made in another pane. */
function showNextMessage(ui: UiStore, key: string, reply: PendingReply) {
  const { drafts, savedDrafts } = ui.get();
  const current = drafts[key];
  const next = savedDrafts[key]?.find(d => reply.followUp.has(d));
  if (!next || current?.text || current?.attempt || (current?.annotationId && next.annotationId)) return;
  const active = current ? { ...current, text: next.text,
    agent: next.agent ?? current.agent, annotationId: next.annotationId ?? current.annotationId,
    files: [...(current.files ?? []), ...(next.files ?? [])] } : next;
  reply.followUp.add(active);
  ui.set(s => ({ ...s,
    drafts: { ...s.drafts, [key]: active },
    savedDrafts: { ...s.savedDrafts, [key]: savedDrafts[key]!.filter(d => d !== next) },
  }));
}

/** The draft a task or chat is started from, rather than one's own. */
const isNewDraft = (draftTaskId: string | null) => draftTaskId === null || draftTaskId === NEW_CONVERSATION || draftTaskId === NEW_GOAL;

/** What was typed under a first message while it was on its way is the next
 * message of the chat it started, not the start of another one. Words already
 * waiting in that chat stay, and these go to its Saved drafts. */
function carryNextMessage(ui: UiStore, projectId: string, draftTaskId: string | null, home: string, taskId: string, reply: PendingReply | undefined) {
  const key = draftKey(projectId, draftTaskId), to = draftKey(home, taskId);
  const next = reply && ui.get().savedDrafts[key]?.find(d => reply.followUp.has(d));
  if (!next) return;
  ui.set(s => {
    const there = s.drafts[to], carried = { ...next, projectId: home, taskId };
    const taken = !!there && !!(there.text.trim() || there.files?.length || there.annotationId || there.attempt);
    return { ...s,
      drafts: taken ? s.drafts : { ...s.drafts, [to]: { ...there, ...carried, agent: next.agent ?? there?.agent } },
      savedDrafts: { ...s.savedDrafts, [key]: s.savedDrafts[key]!.filter(d => d !== next),
        ...(taken ? { [to]: [...(s.savedDrafts[to] ?? []), carried] } : {}) },
    };
  });
}

function takeDoubted(ui: UiStore, commandId: string): PendingReply | undefined {
  const { doubted } = sendState(ui), reply = doubted.get(commandId);
  doubted.delete(commandId);
  return reply;
}

/** The computer has the message that `reply` was typed under: it is next. */
function bringNextMessage(app: Sender, projectId: string, draftTaskId: string | null, body: Command | null | undefined, receipt: CommandReceipt, reply: PendingReply | undefined) {
  if (body?.command === "create_task" && isNewDraft(draftTaskId)) {
    if (receipt.result?.kind === "task_created") carryNextMessage(app.ui, projectId, draftTaskId, body.project_id, receipt.result.task_id, reply);
  } else if (reply) showNextMessage(app.ui, draftKey(projectId, draftTaskId), reply);
}

async function prepareAndSend(app: Sender, req: SendRequest, progress: (detail: string | null) => void): Promise<SendOutcome> {
  const { session, platform, profile, ui } = app;
  // Files, like markup and words, belong to the tap, not to later edits made
  // in either pane while preparation is waiting.
  const files = req.readOnly || req.asTask || req.card ? [] : (ui.draft(req.projectId, req.draftTaskId)?.files ?? []);
  const store = annotationStore(profile.profileId);
  let holder: string | null = null;
  let outgoingId: string | null = null;
  const fail = (a: Omit<SendAttempt, "at" | "text">): SendOutcome => {
    if (a.phase !== "unknown") {
      letGo(app, req.annotationId, holder);
      if (outgoingId) sendState(ui).origins.delete(outgoingId);
    }
    const attempt: SendAttempt = { ...a, at: Date.now(), text: req.text, annotationId: req.annotationId, ...(req.readOnly ? { readOnly: true } : {}), ...(req.asTask ? { asTask: true } : {}), ...(req.card ? { card: true } : {}) };
    const key = draftKey(req.projectId, req.draftTaskId);
    const reply = sendState(ui).busy.get()[key]?.reply;
    if (reply && ui.get().savedDrafts[key]?.some(d => reply.followUp.has(d))) {
      attempt.detail += " Your next message is in Saved drafts.";
      if (a.phase === "unknown" && a.commandId) sendState(ui).doubted.set(a.commandId, reply);
    }
    ui.saveDraft(req.projectId, req.draftTaskId, { attempt });
    return { ok: false, attempt };
  };

  let bundle: AnnotationBundle | null = null;
  if (req.annotationId) {
    // The markup goes as it is at the tap. Each comment made over a video
    // goes with its moment, or as general; edits made meanwhile wait for
    // the next message.
    store.savePendingComment(req.annotationId);
    const taken = store.take(req.annotationId);
    try {
      progress("Preparing the markup");
      if (taken && unplacedMoments(taken.draft).length) await placeMoments(store, req.annotationId);
      bundle = await toBundle({ platform, profileId: profile.profileId, session }, store, req.annotationId, (done, total) =>
        progress(done < total ? `Sending image ${done + 1} of ${total}` : "Images sent"),
      taken?.draft);
    } catch (e) {
      store.preparing.delete(req.annotationId);
      return fail(unprepared(e, profile.name));
    } finally {
      taken?.release();
    }
  }

  // A chat message's files go after its markup and before the message, so
  // the message is never on the computer without them. One that never
  // arrives keeps them, and what did upload isn't sent again.
  if (files.length) {
    try {
      bundle = withFiles(bundle, await uploadFiles(app, req.projectId, req.draftTaskId, files, progress));
    } catch (e) {
      if (req.annotationId) store.preparing.delete(req.annotationId);
      return fail(unprepared(e, profile.name, files.length === 1 ? `“${files[0]!.name}”` : "the files"));
    }
  }
  const sentFiles = files.length ? { files: files.map((f) => f.key) } : {};

  const built = req.build(bundle);
  // Keep the phone's last observed words explicitly separate from the person's
  // message and host history. Capture once, before saving the command, so a
  // retry repeats exactly the same observation rather than newer local state.
  const observed_reply = built.command === "resume_task" && !built.read_only && built.mode === undefined && !req.readOnly && !req.asTask
    ? observedReplyForTask(session.state.get(), built.task_id) : undefined;
  const body: Command = built.command === "resume_task" && observed_reply ? { ...built, observed_reply } : built;
  const delivery = body.command === "send_message" ? body.delivery : undefined;
  progress(null);
  const markup = req.annotationId ? (store.prepared.get(req.annotationId) ?? null) : null;
  // An ordinary chat reply, with the chat exactly as the person saw it.
  const seen = body.command === "resume_task" && !body.read_only && body.mode === undefined && !req.readOnly && !req.asTask
    && req.seen?.conversation && req.seen.task_id === body.task_id && req.seen.revision === req.expectedRevision ? req.seen : undefined;
  const attemptAt = async (expectedRevision: number | null, retries: number): Promise<SendOutcome> => {
    // Record the request before it leaves the phone: if the app stops before
    // the answer, the next start asks about this id instead of sending anew.
    const commandId = uuidv7();
    outgoingId = commandId;
    const previousId = ui.draft(req.projectId, req.draftTaskId)?.attempt?.commandId;
    if (previousId) sendState(ui).origins.delete(previousId);
    rememberOrigin(app, commandId);
    const historyId = session.commandHistory;
    // What it takes to finish this send, or repeat it, once its fate is known.
    const kept = { ...sentFiles, ...(seen ? { seen } : {}), ...(body.command === "send_message" ? { run: session.state.get().tasks[body.task_id]?.current_run ?? null } : {}) };
    const attempt: SendAttempt = {
      phase: "sending",
      historyId,
      at: Date.now(),
      commandId,
      delivery,
      detail: `Waiting for ${profile.name} to answer.`,
      text: req.text,
      annotationId: req.annotationId,
      ...(req.readOnly ? { readOnly: true } : {}),
      ...(req.asTask ? { asTask: true } : {}),
      ...(req.card ? { card: true } : {}),
      body,
      expectedRevision,
      markup,
      ...kept,
    };
    // The markup now holds its letters under this send until its outcome is
    // known, whatever later sends on this message do to its attempt.
    if (req.annotationId && markup) {
      holdLabels(store, req.annotationId, commandId, markup.labels);
      holder = commandId;
    }
    ui.saveDraft(req.projectId, req.draftTaskId, { attempt });
    if (req.annotationId) store.preparing.delete(req.annotationId);
    const saved = recorded(app, req.projectId, req.draftTaskId, attempt);
    if (!(typeof saved === "boolean" ? saved : await saved)) return fail({ ...unrecorded(profile.name), delivery });
    const sent = { text: req.text, annotationId: req.annotationId, markup, commandId, ...sentFiles, card: req.card };
    // The computer refused this id as out of date. If only the chat's version
    // number had moved, the same words go again under a new id.
    const again = seen && retries > 0 ? (now: Task): Promise<SendOutcome> | null => {
      if (!sameChat(seen, now)) return null;
      letGo(app, req.annotationId, holder);
      holder = null;
      sendState(ui).origins.delete(commandId);
      return attemptAt(now.revision, retries - 1);
    } : undefined;
    return deliver(app, req.projectId, req.draftTaskId, { body, commandId, expectedRevision, label: req.label, sent, seen, again, inPlace: req.inPlace }, (a) => fail({ ...a, ...(a.phase === "unknown" ? kept : {}), historyId, delivery }));
  };
  return attemptAt(req.expectedRevision ?? null, STALE_RETRIES);
}

/**
 * Make a send durable before its command leaves: in the platform's outbox
 * when it has one, otherwise in the phone's saved state. Without an outbox
 * there is nothing to wait for, so the command leaves in the same turn.
 */
function recorded(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt): boolean | Promise<boolean> {
  const saved = app.ui.persistNow();
  const outbox = app.platform.outbox;
  if (!outbox) return saved;
  return recordSend(outbox, app.profile.profileId, { projectId, draftTaskId, attempt }).then(
    () => true,
    () => false,
  );
}

/**
 * The markup's images go before the request, so a failure while preparing it
 * never sent the request. A lost link says only that; the computer's refusal
 * or failure follows the same sentence. A problem found on this device
 * before anything left is said as it is.
 */
function unprepared(e: unknown, computer: string, what = "the markup"): Omit<SendAttempt, "at" | "text"> {
  if (e instanceof TransferError && e.unconfirmed) {
    return { phase: "failed", commandId: null, detail: `The chat message wasn’t sent. The file may already be on ${computer}. Check Transfers before trying again.` };
  }
  const stage = `Couldn’t upload ${what}. Nothing was sent to ${computer}.`;
  if (e instanceof MissingFile) return { phase: "failed", commandId: null, detail: `${e.message} Nothing was sent to ${computer}.` };
  const lost = e instanceof NotConnectedError || e instanceof OutcomeUnknownError || (e instanceof TransferError && e.resumable)
    || (e instanceof CommandError && e.error.code === "outcome_unknown");
  if (lost) return { phase: "not_delivered", commandId: null, detail: stage };
  const why = e instanceof CommandError ? describeProtocolError(e.error) : e instanceof TransferError ? e.message : null;
  return { phase: "failed", commandId: null, detail: why ? `${stage} ${why}` : (e as Error).message, ...withUpdate(updateOf(e)) };
}

/** Keeps an update the computer named, and only one this app can open. */
const withUpdate = (update: UpdateNeeded | null | undefined): { update?: UpdateNeeded } => update && updateRoute(update) ? { update } : {};

const unrecorded = (computer: string): Omit<SendAttempt, "at" | "text"> => ({
  phase: "failed",
  commandId: null,
  detail: `This device couldn’t record this send, so it wasn’t sent. Nothing reached ${computer}.`,
});

/** Frees the letters a send held: it did not arrive, or its confirmation
 * reserved them. */
function letGo(app: Sender, annotationId: string | null | undefined, commandId: string | null): void {
  if (annotationId && commandId) releaseLabels(annotationStore(app.profile.profileId), annotationId, commandId);
}

/** Whether an unknown attempt can be sent again under its original id. */
export const repeatable = (a: SendAttempt | null, session: HostSession): boolean => a?.phase === "unknown" && !!a.body && !!a.commandId && session.sameCommandHistory(a.historyId);

/**
 * Whether a message in doubt goes again by itself once the computer says it
 * never had it. Only an ordinary reply in a chat, exactly as it still stands
 * in the composer: it was already sent once, and the same words go to the
 * same chat. Starting a task or a chat, a tapped answer and a summary wait
 * for the person, as does a message whose chat has since moved on. The computer
 * refuses one the phone hasn't heard about yet.
 */
export function goesByItself(draft: Draft | null | undefined, state: HostState, session: HostSession): boolean {
  const a = draft?.attempt;
  if (a?.phase !== "unknown" || !a.body || !a.commandId || a.held || a.card || a.readOnly || a.asTask) return false;
  // Until the computer has been heard from, its records can't be compared.
  if (session.knowsCommandHistory && !session.sameCommandHistory(a.historyId)) return false;
  const { body } = a;
  if (body.command !== "resume_task" && body.command !== "send_message") return false;
  if (body.command === "resume_task" && (!a.seen || body.read_only || body.mode !== undefined)) return false;
  const task = state.tasks[body.task_id];
  if (!task?.conversation || draft!.taskId !== body.task_id) return false;
  if (body.command === "resume_task" && !sameChat(a.seen!, task)) return false;
  if (body.command === "send_message" && (!a.run || a.run !== task.current_run)) return false;
  const files = draft!.files?.map((f) => f.key) ?? [];
  return draft!.text.trim() === a.text.trim() && (draft!.annotationId ?? null) === (a.annotationId ?? null)
    && files.length === (a.files?.length ?? 0) && files.every((key) => a.files!.includes(key));
}

/** Keep a message in doubt from going again by itself. It is still asked about. */
export function holdBack(ui: UiStore, projectId: string, draftTaskId: string | null): void {
  const attempt = ui.draft(projectId, draftTaskId)?.attempt;
  if (attempt?.phase === "unknown") ui.saveDraft(projectId, draftTaskId, { attempt: { ...attempt, held: true } });
}

/**
 * Send an unknown attempt again under its original id. The computer
 * recognises the id: it answers with what it recorded rather than acting twice.
 */
export function resend(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt, label: string): Promise<SendOutcome> {
  return onceSending(app, projectId, draftTaskId, label, () => repeatSend(app, projectId, draftTaskId, attempt, label, STALE_RETRIES));
}

async function repeatSend(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt, label: string, retries: number): Promise<SendOutcome> {
  const { body, commandId } = attempt;
  if (!body || !commandId || !repeatable(attempt, app.session)) throw new Error("This attempt can’t be repeated safely. Check its outcome first.");
  rememberOrigin(app, commandId);
  const expectedRevision = attempt.expectedRevision ?? null;
  const fail = (a: Omit<SendAttempt, "at" | "text">): SendOutcome => {
    const { update: _, ...earlier } = attempt;
    const next: SendAttempt = { ...earlier, ...a, at: Date.now() };
    if (next.phase !== "unknown") {
      letGo(app, attempt.annotationId, commandId);
      sendState(app.ui).origins.delete(commandId);
    }
    app.ui.saveDraft(projectId, draftTaskId, { attempt: next });
    return { ok: false, attempt: next };
  };
  const sending: SendAttempt = { ...attempt, phase: "sending", at: Date.now() };
  app.ui.saveDraft(projectId, draftTaskId, { attempt: sending });
  const saved = recorded(app, projectId, draftTaskId, sending);
  if (!(typeof saved === "boolean" ? saved : await saved))
    return fail({
      phase: "unknown",
      commandId,
      detail: `This device couldn’t record this send, so it wasn’t sent again. The first one may still have reached ${app.profile.name}.`,
    });
  // The computer may have restarted while the outbox write was pending.
  if (!repeatable(attempt, app.session)) {
    settle(app, projectId, draftTaskId, attempt, null);
    throw new Error("This attempt can’t be repeated safely. Check its outcome first.");
  }
  const sent = { text: attempt.text, annotationId: attempt.annotationId ?? null, markup: attempt.markup ?? null, commandId, files: attempt.files, card: attempt.card };
  // As for a first send: refused only because the chat's version number had
  // moved, as it does while the phone is away, it goes under a new id.
  const { seen } = attempt;
  const again = seen && retries > 0 ? (now: Task): Promise<SendOutcome> | null => {
    if (!sameChat(seen, now)) return null;
    const next: SendAttempt = { ...attempt, commandId: uuidv7(), historyId: app.session.commandHistory, expectedRevision: now.revision };
    letGo(app, attempt.annotationId, commandId);
    if (attempt.annotationId && attempt.markup?.labels !== undefined) holdLabels(annotationStore(app.profile.profileId), attempt.annotationId, next.commandId!, attempt.markup.labels);
    const { origins } = sendState(app.ui);
    origins.set(next.commandId!, origins.get(commandId) ?? app);
    origins.delete(commandId);
    return repeatSend(app, projectId, draftTaskId, next, label, retries - 1);
  } : undefined;
  return deliver(app, projectId, draftTaskId, { body, commandId, expectedRevision, label, sent, seen, again }, (a) =>
    // Its id stays bound to that request, so a refusal can't be retried under it.
    fail(a.phase === "unknown" ? { ...a, body, expectedRevision }
      // The repeat never left, but the first send may still have arrived.
      : a.phase === "not_delivered" ? { phase: "unknown", commandId, body, expectedRevision, detail: `${app.profile.name} isn’t connected, so it wasn’t sent again. The first one may still have reached it.` }
      : a),
  );
}

async function deliver(
  app: Sender,
  projectId: string,
  draftTaskId: string | null,
  out: { body: Command; commandId: string; expectedRevision: number | null; label: string; sent: Sent; inPlace?: boolean;
    /** The chat as the person saw it, when a refusal should say what changed since then. */
    seen?: Task;
    /** Sends a refused chat reply again when `now` is still the chat it was written to; null when it isn't. */
    again?: (now: Task) => Promise<SendOutcome> | null },
  fail: (a: Omit<SendAttempt, "at" | "text">) => SendOutcome,
): Promise<SendOutcome> {
  const { session, platform, profile } = app;
  const { body, commandId } = out;
  const accepted = async (receipt: CommandReceipt): Promise<SendOutcome> => {
    // The answer comes ahead of the message's own record. Keep the words in
    // the composer, still sending, until the conversation shows them.
    await journalReached(session, receipt.seq);
    if (!completeOnce(app, commandId)) return { ok: true, receipt };
    const origin = sendState(app.ui).origins.get(commandId) ?? app;
    sendState(app.ui).origins.delete(commandId);
    recordPreviewSend(app, body, receipt);
    const ordered = !out.sent.card && !!app.ui.draft(projectId, draftTaskId)?.review?.ordered;
    consume(app, projectId, draftTaskId, out.sent);
    const state = sendState(app.ui);
    // After an ordinary reply, `send` brings it once this one is through.
    bringNextMessage(app, projectId, draftTaskId, body, receipt, takeDoubted(app.ui, commandId)
      ?? (body.command === "create_task" ? state.busy.get()[draftKey(projectId, draftTaskId)]?.reply : undefined));
    platform.haptic?.("confirm");
    delivered(origin, projectId, draftTaskId, body, receipt, ordered, out.inPlace);
    return { ok: true, receipt };
  };
  // The computer's record of it may already be on screen, but is no proof
  // that it is kept: `useAutoSettle` asks.
  const unknown = (detail: string) =>
    fail({ phase: "unknown", commandId, detail, body, expectedRevision: out.expectedRevision, markup: out.sent.markup });
  try {
    return await accepted(await session.command(body, { label: out.label, expectedRevision: out.expectedRevision, commandId }));
  } catch (e) {
    if (e instanceof CommandError) {
      if (e.error.code === "outcome_unknown") return unknown(`${e.error.message} Look at the conversation before sending again.`);
      if (e.error.code === "stale_revision" && body.command === "resume_task") {
        // What the person saw, not what has arrived since: the phone may have
        // caught up between the send and its refusal.
        const before = out.seen ?? session.state.get().tasks[body.task_id];
        const chat = !!before?.conversation;
        let detail = chat ? "This chat changed before your message arrived, so it was not sent." : "The task changed. Your message was not sent.";
        let loaded = false;
        try {
          const snapshot = await session.query({ kind: "snapshot" });
          session.state.set((state) => refreshFromSnapshot(state, snapshot, Date.now()));
          loaded = true;
        } catch {
          detail += chat ? " The chat could not be loaded. Reconnect, then send it again." : " The current task could not be loaded. Reconnect and review it before continuing.";
        }
        if (loaded) {
          const current = session.state.get();
          const after = current.tasks[body.task_id];
          const retried = after && out.again?.(after);
          if (retried) return retried;
          if (after) {
            const changes = [
              before?.title !== after.title ? `${chat ? "Its name is now" : "Title:"} ${after.title}.` : "",
              before?.state !== after.state ? `Now ${taskBadge(after, after.current_run ? current.runs[after.current_run] : undefined, current.queues[after.project_id]).label}.` : "",
              before?.current_run !== after.current_run ? chat ? "A new reply started in the meantime." : "The computer reported a different run." : "",
              before?.status_line !== after.status_line ? after.status_line : "",
            ].filter(Boolean).join(" ");
            detail += chat
              ? `${changes && ` ${changes}`} Check the chat, then send it again.`
              : ` ${changes || "The computer reported a newer version of this task."} Review the task before choosing Continue again.`;
          } else detail += chat ? " The chat is no longer on this computer." : " The task is no longer on this computer.";
        }
        return fail({ phase: "rejected", commandId: null, detail });
      }
      const outside = body.command === "create_task" && body.continue_outside;
      return fail({ phase: "rejected", commandId: null, detail: (outside && e.error.message) || describeProtocolError(e.error), ...withUpdate(e.error.update) });
    }
    if (e instanceof OutcomeUnknownError) return unknown(`The connection dropped before ${profile.name} answered. It may have arrived.`);
    if (e instanceof NotConnectedError)
      return fail({ phase: "not_delivered", commandId: null, detail: `${profile.name} isn’t connected, so nothing was sent.` });
    return fail({ phase: "failed", commandId: null, detail: (e as Error).message || "Something went wrong." });
  }
}

/**
 * The computer has what was sent: take exactly that out of the draft. Text
 * typed or markup changed after Send is newer work and stays.
 */
type Sent = { text: string; annotationId: string | null; markup: SendAttempt["markup"]; commandId: string | null; files?: string[]; card?: boolean };

function consume(app: Sender, projectId: string, draftTaskId: string | null, sent: Sent): void {
  const { ui } = app;
  // The files sent are on the computer now; any added since stay.
  consumeFiles(ui, projectId, draftTaskId, sent.files);
  const draft = ui.draft(projectId, draftTaskId);
  if (!draft) return;
  if (sent.card) {
    // Nothing of it was in the message field, so what waits there stays,
    // with the choices made for it.
    const empty = !draft.text.trim() && !draft.annotationId && !draft.files?.length && !draft.agent && !draft.access && !draft.review;
    if (empty) ui.clearDraft(projectId, draftTaskId);
    else ui.saveDraft(projectId, draftTaskId, { attempt: null });
    return;
  }
  const store = annotationStore(app.profile.profileId);
  const sentMarkup = sent.annotationId;
  if (sentMarkup && sent.markup) {
    // Exactly the markup that was submitted is now the sent revision.
    if (store.get()[sentMarkup]) markSent(store, sentMarkup, sent.markup.revision, sent.markup.content, sent.markup.labels);
  }
  letGo(app, sentMarkup, sent.commandId);
  const markup = store.get()[draft.annotationId ?? ""];
  const markupKept = draft.annotationId !== null && (draft.annotationId !== sentMarkup || (markup !== undefined && editedSinceSent(markup)));
  const text = remaining(draft.text, sent.text);
  if (!text.trim() && !markupKept && !draft.files?.length) ui.clearDraft(projectId, draftTaskId);
  // Agent and review choices belonged to the request that was sent.
  else ui.saveDraft(projectId, draftTaskId, { text, agent: null, access: undefined, attempt: null, review: null, ...(markupKept ? {} : { annotationId: null }) });
}

/** What is left of the draft once `sent` is removed from it. */
function remaining(now: string, sent: string): string {
  if (now.trim() === sent.trim()) return "";
  if (sent.trim() && now.startsWith(sent)) return now.slice(sent.length).trimStart();
  return now;
}

/**
 * Settle an unknown attempt from what the computer recorded. Accepted clears
 * what was sent (not later edits) and completes it like a direct send; never
 * received leaves the draft ready to send again.
 */
export function settle(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt, receipt: CommandReceipt | null): void {
  const { ui } = app;
  const current = ui.draft(projectId, draftTaskId)?.attempt;
  // A late receipt must not overwrite a newer command. An accepted receipt
  // can still resolve a prior rejection, or record delivery after the pending
  // draft was removed; the submitted content remains its own snapshot.
  if (!attempt.commandId || (current?.commandId && current.commandId !== attempt.commandId)) return;
  if ((!receipt || receipt.status === "rejected") && current && current.phase !== "unknown" && current.phase !== "sending") return;
  if (receipt && receipt.command_id !== attempt.commandId) return;
  const state = sendState(ui);
  if (state.completed.has(attempt.commandId)) return;
  const final = receipt !== null || app.session.sameCommandHistory(attempt.historyId);
  // A query begun before a retry can say "not received" just before that
  // retry arrives. Only positive proof claims the one-time consumption.
  const accepted = receipt !== null && receipt.status !== "rejected";
  if (accepted && !completeOnce(app, attempt.commandId)) return;
  const origin = state.origins.get(attempt.commandId) ?? app;
  if (final && (accepted || !state.inFlight.has(draftKey(projectId, draftTaskId)))) state.origins.delete(attempt.commandId);
  // Whatever it is now, it is no longer in doubt as announced.
  withdraw(attempt.detail);
  if (!receipt && !app.session.sameCommandHistory(attempt.historyId)) {
    ui.saveDraft(projectId, draftTaskId, {
      attempt: { ...attempt, phase: "unknown", detail: `${app.profile.name} restarted or its records changed since this was sent, so it can’t confirm whether it acted. Check the result before sending again.` },
    });
    return;
  }
  const reply = takeDoubted(ui, attempt.commandId);
  // Known not to have arrived, or refused: its letters are free again.
  if (!receipt || receipt.status === "rejected") letGo(app, attempt.annotationId, attempt.commandId);
  if (!receipt) {
    ui.saveDraft(projectId, draftTaskId, {
      attempt: { ...attempt, phase: "not_delivered", commandId: null, body: null, at: Date.now(), detail: `${app.profile.name} never received it.` },
    });
    return;
  }
  if (receipt.status === "rejected") {
    ui.saveDraft(projectId, draftTaskId, {
      attempt: {
        ...attempt,
        phase: "rejected",
        commandId: null,
        body: null,
        at: Date.now(),
        detail: receipt.error ? describeProtocolError(receipt.error) : "Refused.",
        ...withUpdate(receipt.error?.update),
      },
    });
    return;
  }
  recordPreviewSend(app, attempt.body, receipt, attempt.at);
  const ordered = !attempt.card && !!ui.draft(projectId, draftTaskId)?.review?.ordered;
  consume(app, projectId, draftTaskId, { text: attempt.text, annotationId: attempt.annotationId ?? null, markup: attempt.markup ?? null, commandId: attempt.commandId, files: attempt.files, card: attempt.card });
  bringNextMessage(app, projectId, draftTaskId, attempt.body, receipt, reply);
  delivered(origin, projectId, draftTaskId, attempt.body, receipt, ordered);
}

/** Explicit Check can refresh a stalled automatic query; two manual checks still join. */
export function check(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt): Promise<void> {
  return queryStatus(app, projectId, draftTaskId, attempt, false);
}

function queryStatus(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt, automatic: boolean): Promise<void> {
  if (!attempt.commandId) return Promise.resolve();
  const state = sendState(app.ui);
  if (state.completed.has(attempt.commandId)) return Promise.resolve();
  const key = JSON.stringify([draftKey(projectId, draftTaskId), attempt.commandId, automatic]);
  const existing = state.queries.get(key);
  if (existing) return existing;
  const asked = automatic ? app.session.commandStatus(attempt.commandId) : app.session.query({ kind: "command_status", command_id: attempt.commandId });
  const pending = asked.then((r) => {
    if (r.receipt || !automatic) settle(app, projectId, draftTaskId, attempt, r.receipt);
    else missing(app, projectId, draftTaskId, attempt);
  });
  state.queries.set(key, pending);
  const remove = () => { if (state.queries.get(key) === pending) state.queries.delete(key); };
  void pending.then(remove, remove);
  return pending;
}

/** The computer doesn't have it: send a chat reply again, or give the rest
 * back to the person. */
function missing(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt): void {
  const { session, ui, profile } = app, state = sendState(ui);
  // Already on its way again: that answer is older than the repeat.
  if (state.inFlight.has(draftKey(projectId, draftTaskId))) return;
  const draft = ui.draft(projectId, draftTaskId), now = draft?.attempt, link = session.link.get(), id = attempt.commandId!;
  const tell = (detail: string) => {
    const { place } = state, task = draftTaskId ? session.state.get().tasks[draftTaskId] : undefined;
    if (!task || (place?.visible() ?? [ui]).some((side) => onScreen({ ...app, ui: side }, projectId, task.task_id))) return announce(detail, "assertive");
    toast(`Your message in “${task.title}” wasn’t sent.`, { tone: "stop", action: { label: task.conversation ? "Open conversation" : "Open task",
      run: () => place ? place.open(projectId, task.task_id) : ui.openTask(projectId, task.task_id) } });
  };
  // Once over each connection, so one that keeps failing comes back to the person.
  if (now?.commandId !== id || link.state !== "online" || state.repeated.get(id) === link.since
    || !repeatable(now, session) || !goesByItself(draft, session.state.get(), session)) {
    settle(app, projectId, draftTaskId, attempt, null);
    if (ui.draft(projectId, draftTaskId)?.attempt?.phase === "not_delivered" && now?.phase === "unknown") tell(`Your message wasn’t sent. ${profile.name} never received it.`);
    return;
  }
  state.repeated.set(id, link.since);
  void resend(app, projectId, draftTaskId, now, "Send again").then((out) => {
    if (!out.ok && !out.joined && out.attempt.phase !== "unknown") tell(out.attempt.detail);
  }, (e: Error) => announce(e.message, "assertive"));
}

/** How long after an unanswered question the computer is asked again, and how often. */
const ASK_AGAIN_MS = 5_000, ASKS = 3;
/** How long the card only says it is being asked; a slower answer gives the choice back. */
export const PATIENCE_MS = 4_000;

/**
 * While a draft's last send is unknown, settle it as soon as the session
 * learns that command's fate: from its receipt, or by asking the computer.
 * It is asked as soon as the phone is connected again; for a command still in
 * doubt on the same connection, once the journal shows it. The journal alone
 * doesn't settle it: the phone hears of a message a moment before it is on
 * the computer's disk, and the draft is the only other copy until then.
 */
function watchDoubt(app: Sender, projectId: string, draftTaskId: string | null, attempt: SendAttempt): () => void {
  const { session, ui } = app, state = sendState(ui), id = attempt.commandId!;
  const link = session.link.get(), online = link.state === "online";
  const key = JSON.stringify([draftKey(projectId, draftTaskId), id, online]);
  let entry = state.automatic.get(key);
  if (!entry) {
    entry = { users: 0, stop: () => {} };
    state.automatic.set(key, entry);
    const current = () => {
      const now = ui.draft(projectId, draftTaskId)?.attempt;
      return now?.commandId === id && now.phase === "unknown";
    };
    const answered = () => state.asking.set((now) => {
      if (!now[id]) return now;
      const { [id]: _answered, ...rest } = now;
      return rest;
    });
    let asks = 0, told = false, timer: ReturnType<typeof setTimeout> | undefined, patience: ReturnType<typeof setTimeout> | undefined;
    const ask = () => {
      if (!online || !current()) return;
      // Said once: while it is asked again after no answer, the person can too.
      if (++asks === 1) {
        state.asking.set((now) => ({ ...now, [id]: true }));
        patience = setTimeout(answered, PATIENCE_MS);
      }
      void queryStatus(app, projectId, draftTaskId, attempt, true).catch(() => {
        if (asks < ASKS && state.automatic.get(key) === entry) timer = setTimeout(ask, ASK_AGAIN_MS);
      }).finally(answered);
    };
    const c = session.commands.get()[id];
    if (!c || (link.state === "online" && link.since >= c.issuedAt && c.phase === "unknown")) ask();
    const test = () => {
      const c = session.commands.get()[id];
      if (!c || !current()) return;
      if ((c.phase === "accepted" || c.phase === "duplicate" || c.phase === "rejected") && c.receipt) settle(app, projectId, draftTaskId, attempt, c.receipt);
      else if (c.phase === "not_delivered") missing(app, projectId, draftTaskId, attempt);
      else if (c.phase === "unknown" && online && !session.sameCommandHistory(attempt.historyId)) {
        if (!told) { told = true; settle(app, projectId, draftTaskId, attempt, null); }
      } else if (!asks && session.state.get().commandStages[id]) ask();
    };
    test();
    const offCommands = session.commands.subscribe(test);
    const offJournal = session.state.subscribe(test);
    entry.stop = () => { clearTimeout(timer); clearTimeout(patience); if (asks) answered(); offJournal(); offCommands(); };
  }
  entry.users++;
  return () => {
    if (--entry.users === 0) {
      entry.stop();
      state.automatic.delete(key);
    }
  };
}

export function useAutoSettle(projectId: string, draftTaskId: string | null, attempt: SendAttempt | null): void {
  const app = useApp();
  const online = useLink().state === "online";
  const id = attempt?.phase === "unknown" ? attempt.commandId : null;
  useEffect(() => id && attempt ? watchDoubt(app, projectId, draftTaskId, attempt) : undefined,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [app.ui, id, online]);
}

/** Every send in doubt on this computer, whichever screen is showing: a
 * message left waiting is settled without its chat being open. */
export function watchDoubts(app: Sender, place: Whereabouts): () => void {
  const { ui, session } = app, watching = new Map<string, () => void>(), state = sendState(ui);
  state.place = place;
  const sync = () => {
    const online = session.link.get().state === "online";
    const wanted = new Map<string, Draft>();
    for (const draft of Object.values(ui.get().drafts)) if (draft.attempt?.phase === "unknown" && draft.attempt.commandId)
      wanted.set(JSON.stringify([draftKey(draft.projectId, draft.taskId), draft.attempt.commandId, online]), draft);
    for (const [key, stop] of [...watching]) if (!wanted.has(key)) { watching.delete(key); stop(); }
    for (const [key, draft] of wanted) if (!watching.has(key)) {
      watching.set(key, () => {});
      const stop = watchDoubt(app, draft.projectId, draft.taskId, draft.attempt!);
      // Settled on the spot, it is already no longer wanted.
      if (watching.has(key)) watching.set(key, stop); else stop();
    }
  };
  sync();
  const offs = [ui.sharedStore().subscribe(sync), session.link.subscribe(sync)];
  return () => { if (state.place === place) state.place = null; for (const off of offs) off(); for (const stop of watching.values()) stop(); watching.clear(); };
}

/** What Ophio is doing by itself about a send in doubt. */
export type Doubt = {
  /** The computer isn't connected; or it is, and is being asked. */
  stage: "waiting" | "asking" | null;
  /** The message goes again by itself if it never arrived. */
  goes: boolean;
  /** Keep it from going again. */
  hold(): void;
};

export function useDoubt(projectId: string, draftTaskId: string | null): Doubt {
  const { ui, session } = useApp(), link = useLink();
  const draft = useStore(ui, (s) => s.drafts[draftKey(projectId, draftTaskId)] ?? null);
  const attempt = draft?.attempt, id = attempt?.phase === "unknown" ? attempt.commandId : null;
  const asking = useStore(sendState(ui).asking, (now) => !!id && !!now[id]);
  const goes = useStore(session.state, (state) => goesByItself(draft, state, session));
  return {
    // Without access there is nothing to wait for.
    stage: !id || link.state === "failed" ? null : link.state !== "online" ? "waiting" : asking ? "asking" : null,
    goes, hold: () => holdBack(ui, projectId, draftTaskId),
  };
}
