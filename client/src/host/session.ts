// SPDX-License-Identifier: Apache-2.0
//
// One authenticated session with one computer: the projection, queries,
// commands and their honest delivery states.

import { commandPolicy, FAST_LOAD_FEATURE, TIMELINE_MESSAGES_FEATURE, RECORDED_FEEDBACK_FEATURE, OUTSIDE_CONVERSATIONS_FEATURE, SCHEDULE_DIGEST_FEATURE, STAR_PROMPT_FEATURE, queryPolicy, requestRefusal } from "./requestPolicy";
import { FIX_LAUNCH_FEATURE, FIX_LAUNCH_UPDATE, LAUNCH_POLICY_FEATURE, LAUNCH_POLICY_UPDATE } from "../app/launchPolicy";
import { TASK_BRANCH_FEATURE, TASK_BRANCH_UPDATE } from "../app/taskBranch";
import { GITHUB_FEATURE, GITHUB_UPDATE } from "../app/githubFeature";
import { LAUNCHERS_FEATURE, LAUNCHERS_UPDATE } from "../app/launchersFeature";
import { QUEUE_MARKUP_FEATURE, QUEUE_MARKUP_UPDATE } from "../app/queueMarkupFeature";
import { SIGN_IN_ON_PHONE_FEATURE, SIGN_IN_ON_PHONE_UPDATE } from "../app/signInFeature";
import { CHECKS_COMMANDS, CHECKS_FEATURE, CHECKS_QUERIES, CHECKS_UPDATE } from "../app/checksFeature";
import { HostStateStore } from "../app/screenNames";
import { AskedQueues, holdUnread } from "./askedQueues";
import { reconcileCachedHistory } from "./history";
import { REPORT_INBOX_FEATURE, REPORT_LOOK_INTO_FEATURE, REPORT_TASK_FEATURE, REPORTS_FEATURE } from "../diagnostics/constants";
import { observe } from "../diagnostics/trouble";
import { instrumentSession } from "../diagnostics/instrumentation";
import { uuidv7 } from "../protocol/ids";
import type {
  Approval,
  Command,
  CommandReceipt,
  InputAck,
  InputEnvelope,
  ProtocolError,
  ProtocolVersion,
  Query,
  QueryData,
  Run,
  ServerFrame,
  Snapshot,
  TimelineItem,
} from "../protocol/types";
import {
  applyAuthenticated,
  applyReplay,
  applyGap,
  applyJournalReset,
  applyOlderTasks,
  applySnapshot,
  applyTaskRecords,
  applyTimelinePage,
  applyStepDetails,
  boundCommandStages,
  emptyHostState,
  interruptLive,
  readsHistory,
  refreshFromSnapshot,
  releaseTimeline,
  resumedSnapshot,
  retainTimeline,
  type HostState,
  type ProjectionFrame,
} from "../state/projection";
import { Store } from "../state/store";
import { retainedApproval, retainedDecision, retainedQuery } from "./secretAnswers";
import type { ConnectAsk, ControlLink, LinkEvent, LinkState, Opening } from "./link";

/** Phone-side delivery phase of one command. */
export type CommandPhase =
  /** Written to the link; no receipt yet. */
  | "sending"
  | "accepted"
  | "duplicate"
  | "rejected"
  /** The link dropped before a receipt; the host may or may not have it. */
  | "unknown"
  /** Confirmed after reconnect that the host never received it. */
  | "not_delivered";

export interface PendingCommand {
  id: string;
  body: Command;
  label: string;
  issuedAt: number;
  phase: CommandPhase;
  receipt: CommandReceipt | null;
  error: ProtocolError | null;
  historyId?: string;
}

export class CommandError extends Error {
  constructor(
    readonly error: ProtocolError,
    readonly command: PendingCommand | null,
  ) {
    super(error.message);
  }
}

/**
 * A request this device holds back because the computer's Øphio doesn't
 * advertise it yet. It names that update, so the error can lead to it; a
 * request with no compatibility policy at all names none.
 */
export function computerOutdated(message: string, updatable = true): CommandError {
  return new CommandError({ code: "incompatible_version", message, ...(updatable ? { update: { of: "computer" as const } } : {}) }, null);
}

export class NotConnectedError extends Error {
  constructor() {
    super("Not connected to the computer");
  }
}

/**
 * The command left the phone and the link dropped before the computer
 * answered. It may have been carried out; the session asks the computer about
 * it once connected again, and `commands` shows the answer.
 */
export class OutcomeUnknownError extends Error {
  constructor(readonly commandId: string) {
    super("The connection dropped before the computer answered");
  }
}

const QUERY_TIMEOUT_MS = 20_000;
/** The companion closes a control connection that says nothing for 30 s, and
 * the native link gives up on a computer that says nothing for 45 s. */
const PING_INTERVAL_MS = 15_000;
/** How long a request may go unanswered before the phone doubts an open
 * link. Most answers take well under a second; a dead link never answers,
 * and the native link waits for 45 s of silence before it gives up. */
export const ANSWER_MS = 5_000;
/** The longest the screen waits for a catch-up to finish before it shows
 * what has arrived so far. */
const HOLD_MS = 3_000;
const TIMELINE_PAGE = 80;
/** A page of messages alone, and of everything when the computer can't leave
 * out the steps between them. */
const MESSAGE_PAGE = 40;
const MESSAGE_PAGE_WITH_STEPS = 500;
const MESSAGES = new Set<TimelineItem["item"]["kind"]>(["user_message", "agent_message", "delivery", "shown", "run_ended"]);
/** What was said and shown in a conversation, without the steps between. */
export const isMessage = (i: TimelineItem): boolean => MESSAGES.has(i.item.kind);
const TASK_PAGE = 50;
/** The most steps one `timeline_details` may name. */
const DETAILS_AT_ONCE = 200;
/** How many conversations are read before anyone opens them, one at a time,
 * and how long nothing else may have been asked for first. */
const READ_AHEAD = 4;
const READ_AHEAD_QUIET_MS = 300;
/** After a gap this short the replay alone is the quickest way back. */
const SHORT_GAP_MS = 20_000;
/** Conversations on screen when a connection opens; two with split view. */
const OPENING_PAGES = 2;
/** The native link and the companion each refuse a larger JSON frame. */
export const MAX_FRAME_BYTES = 1024 * 1024;

/** The pending approvals `data` names instead of carrying. */
function withheld(data: QueryData): string[] {
  switch (data.kind) {
    case "snapshot":
    case "run":
      return data.withheld_approvals ?? [];
    case "resume":
      return data.snapshot.withheld_approvals ?? [];
    case "task":
    case "task_history":
      return data.records.withheld_approvals ?? [];
    default:
      return [];
  }
}

/** `data` with `approvals` among those it carries. */
function putBack(data: QueryData, approvals: Approval[]): QueryData {
  switch (data.kind) {
    case "snapshot":
    case "run":
      return { ...data, approvals: [...data.approvals, ...approvals] };
    case "resume":
      return { ...data, snapshot: { ...data.snapshot, approvals: [...data.snapshot.approvals, ...approvals] } };
    case "task":
    case "task_history":
      return { ...data, records: { ...data.records, approvals: [...data.records.approvals, ...approvals] } };
    default:
      return data;
  }
}

interface Waiter<T> {
  resolve: (v: T) => void;
  reject: (e: unknown) => void;
  timer?: ReturnType<typeof setTimeout>;
}

type Data<K extends QueryData["kind"]> = Extract<QueryData, { kind: K }>;

/**
 * What the next connection asks first, made before it exists so the link can
 * send it with the sign-in (`Opening`). It holds good only for the computer in
 * the boot it was made for; any other sign-in drops it and asks afresh.
 *
 * - With everything up to a journal position in memory, it subscribes from
 *   there. After a longer gap it also asks for a `resume` from the same
 *   place, which brings the lists up to date in one step while the replay
 *   comes in. The phone's place in the journal moves only with the replay.
 * - Opened on a saved view, it asks for a `resume` from the saved position and
 *   subscribes from the head of the answer. The answer is the whole of what
 *   the phone starts from, so nothing before that head is needed.
 * - Without a position to resume from, it asks for the whole snapshot.
 *
 * The newest page of each conversation on screen that may have moved on comes
 * after that. The computer reads nothing asked for after the lists until it has
 * read the lists, so such a page is never older than what the phone subscribes
 * from.
 */
interface Plan {
  bootEpoch: string;
  frames: Opening["frames"];
  waiters: Map<string, Waiter<QueryData>>;
  base: Promise<Data<"resume"> | Data<"snapshot">> | null;
  pages: { taskId: string; answer: Promise<Data<"timeline_brief">> }[];
  harnesses: Promise<Data<"harnesses">>;
}

export class HostSession {
  #backgroundHolds = 0;
  #parked = false;
  #knowsHarnesses = false;
  #heldByApp = false;

  /** Keep the page socket while a user operation still depends on it. */
  holdOpen(): () => void {
    this.#backgroundHolds++;
    this.#parking();
    let done = false;
    return () => {
      if (done) return;
      done = true;
      this.#backgroundHolds--;
      this.#parking();
    };
  }

  heldByApp(on: boolean): void {
    this.#heldByApp = on;
    this.#parking();
  }

  get parksNatively(): boolean {
    return this.control.setParkable !== undefined;
  }

  get busyInBackground(): boolean {
    return this.#heldByApp || this.#backgroundHolds > 0;
  }

  #parking(): void {
    this.control.setParkable?.(!this.busyInBackground);
  }

  readonly state = new HostStateStore(emptyHostState, () => this.profileId);
  readonly link = new Store<LinkState>({ state: "idle" });
  readonly negotiated = new Store<ProtocolVersion | null>(null);
  readonly commands = new Store<Record<string, PendingCommand>>({});
  /** Whether an open link may be dead: something sent has gone unanswered
   * for ANSWER_MS, or this device reports no network. An answer to a
   * request made after the offline report can clear that report. */
  readonly unanswered = new Store<boolean>(false);

  #queries = new Map<string, Waiter<QueryData>>();
  /** The last large read, which the next waits for. */
  #largeReads: Promise<unknown> = Promise.resolve();
  #receipts = new Map<string, Waiter<CommandReceipt>>();
  #inputAcks = new Set<(ack: InputAck) => void>();
  #unlisten: (() => void) | null = null;
  #canConnect = true;
  #ping: ReturnType<typeof setInterval> | null = null;
  /** Requests on this connection still waiting for an answer, by when sent. */
  #asked = new Map<string, { at: number; order: number }>();
  #answerTimer: ReturnType<typeof setTimeout> | null = null;
  // Order requests against the offline report even when they share a millisecond.
  #askOrder = 0;
  #deviceOfflineSince: number | null = null;
  #snapshotLoaded = false;
  /** Which state of the computer the restored view is, until something newer
   * takes its place. */
  #position: { bootEpoch: string; seq: number | null } | null = null;
  #plan: Plan | null = null;
  /** The plan was handed over before the link said it is connecting, and is
   * still the one to use when it does. */
  #planFresh = false;
  /** Counts snapshots and newest pages as they are asked for, since a page
   * asked for before the snapshot may lack what came in between. */
  #order = 0;
  #baseOrder = 0;
  #pageOrders = new Map<string, number>();
  #newestPages = new Map<string, Promise<void>>();
  /** The lists already show the computer up to here, until a replay is done.
   * One is not shown in part before it reaches that far, which would take
   * them back: not after a while, nor when the connection goes. */
  #shownThrough = 0;
  /** The conversations on screen, which a connection asks for first. */
  onScreen: () => readonly string[] = () => [];
  #ahead: readonly string[] = [];
  #aheadTimer: ReturnType<typeof setTimeout> | undefined;
  /** Asked for once a connection: a refusal isn't repeated while it lasts. */
  #aheadAsked = new Set<string>();
  readonly #askedQueues = new AskedQueues({ state: () => this.state.base(), set: (change) => this.state.set(change), now: () => this.#now(),
    read: async (project_id) => (await this.query({ kind: "queue", project_id })).queue });
  #generation = 0;
  #bootstrapError = false;
  #snapshotRequest: { generation: number; promise: Promise<void> } | null = null;
  #now: () => number;
  /** The phone's journal baseline. Only a rollback resets the view; an
   * ordinary restart keeps the conversation and known command outcomes. */
  #history: { id: string; head: number };
  /** Taken from authentication, never from replayed journal events. A backup
   * can preserve every stored id while losing commands and catching up. */
  #commandEpoch: string | null = null;
  /** Events and live frames received while the phone catches up, applied
   * together so the screen moves straight to where the computer is instead
   * of through every step it took on the way. */
  #held: ProjectionFrame[] = [];
  /** What each catch-up waits for: `caught_up` after a subscribe, or the
   * answer to a ping sent when the app came back to the front. */
  #holds = new Set<string>();
  #holdTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    readonly profileId: string,
    private readonly control: ControlLink,
    now: () => number = Date.now,
  ) {
    this.#now = now;
    instrumentSession(this, now);
    let history: { id: string; head: number } | undefined;
    try {
      const saved = JSON.parse(localStorage.getItem(`command-history.${profileId}`) ?? "null");
      if (saved && typeof saved.id === "string" && typeof saved.head === "number") history = { id: saved.id, head: saved.head };
    } catch { /* Without a durable baseline, old attempts remain uncertain. */ }
    this.#history = history ?? { id: uuidv7(this.#now()), head: 0 };

  }

  /** Start from a view this device kept. `position` says which state of the
   * computer it is exactly; without one everything is read again. */
  restore(state: HostState, position: { bootEpoch: string; seq: number | null } | null): void {
    this.state.set(state);
    this.#position = position;
  }

  start(connect = true): void {
    if (this.#unlisten) return;
    this.#canConnect = connect;
    this.#parking();
    this.#unlisten = this.control.listen((e) => this.#onLink(e));
    this.#deviceOfflineSince = navigator.onLine ? null : this.#askOrder;
    window.addEventListener("offline", this.#networkLost);
    window.addEventListener("online", this.#networkBack);
    document.addEventListener("visibilitychange", this.#shown);
    navigatorConnection()?.addEventListener?.("change", this.#networkChanged);
    this.#judge();
    if (connect) this.#dial();
  }

  #dial(): void {
    this.#prepare();
    this.#planFresh = this.#plan !== null;
    this.control.connect();
  }

  stop(): void {
    this.#generation++;
    this.#unlisten?.();
    this.#unlisten = null;
    window.removeEventListener("offline", this.#networkLost);
    window.removeEventListener("online", this.#networkBack);
    document.removeEventListener("visibilitychange", this.#shown);
    navigatorConnection()?.removeEventListener?.("change", this.#networkChanged);
    this.#plan = null;
    this.#parked = false;
    clearTimeout(this.#aheadTimer);
    this.#endHold();
    this.#stopPing();
    this.#asked.clear();
    this.#judge();
    this.control.disconnect();
    this.#failWaiters();
    // Its link no longer reports here; a stopped session is not connected.
    this.link.set({ state: "idle" });
  }

  /** The first dial can wait for the person’s local network choice. */
  allowConnection(): void {
    if (!this.#unlisten || this.#canConnect) return;
    this.#canConnect = true;
    this.#dial();
  }

  /** Try now. `ask` says why, which the native link uses to tell the
   * person's Retry from other reasons. */
  reconnect(ask: ConnectAsk = "event"): void {
    if (!this.#canConnect) return;
    // A refused query leaves the transport usable; native disconnect disposes it.
    if (this.#bootstrapError) {
      this.#bootstrapError = false;
      this.link.set({ state: "online", since: this.#now() });
      void this.#resume();
      return;
    }
    this.control.connect(ask);
  }

  get online(): boolean {
    return this.link.get().state === "online";
  }

  /** The app is back in front. What the link delivered while it was away can
   * arrive in a burst; it is shown in one step once the computer answers a
   * ping sent now, which comes after everything sent before it. */
  foreground(): void {
    this.#check();
    if (!this.online || this.#bootstrapError || [...this.#holds].some((k) => k.startsWith("ping:"))) return;
    const key = this.#sendPing();
    if (key) this.#hold(key);
  }

  #shown = (): void => {
    if (document.visibilityState !== "visible") return;
    this.foreground();
  };

  /** Something says the network may have changed under the link. */
  #check(): void {
    if (this.#unlisten && this.#canConnect && !this.#bootstrapError) this.control.check?.();
  }

  /** Both the local history id and boot epoch at send time, persisted as one
   * key with pending commands and outbox attempts. Legacy id-only keys fail
   * closed, since they cannot establish which boot received the command. */
  get commandHistory(): string { return JSON.stringify([this.#history.id, this.#commandEpoch]); }

  /** Whether this connection has said which history it keeps. */
  get knowsCommandHistory(): boolean { return this.#commandEpoch !== null; }

  sameCommandHistory(id: string | null | undefined): boolean {
    return this.#commandEpoch !== null && id === this.commandHistory;
  }

  #rememberHistory(): void {
    try { localStorage.setItem(`command-history.${this.profileId}`, JSON.stringify(this.#history)); }
    catch { /* Outbox attempts retain their id; losing this baseline fails closed. */ }
  }

  // ---- Queries -----------------------------------------------------------

  query<K extends QueryData["kind"]>(q: Query & { kind: K }): Promise<Extract<QueryData, { kind: K }>> {
    if (CHECKS_QUERIES.includes(q.kind) && !this.state.get().capabilities?.features.includes(CHECKS_FEATURE)) {
      return Promise.reject(computerOutdated(CHECKS_UPDATE));
    }
    if (q.kind === "inbox_report_code" && !this.state.get().capabilities?.features.includes("report_inbox_code_v1")) {
      return Promise.reject(computerOutdated("This computer needs an update to show report tests."));
    }
    if (q.kind === "report_task_project" && !this.state.get().capabilities?.features.includes(REPORT_TASK_FEATURE)) {
      return Promise.reject(computerOutdated("This computer needs an update to have an agent look into reports."));
    }
    if (["reports", "report", "report_preview"].includes(q.kind) && !this.state.get().capabilities?.features.includes(REPORTS_FEATURE)) {
      return Promise.reject(computerOutdated("This computer needs an update to receive reports."));
    }
    return this.#request<K>(q).then((data) => this.#complete(data));
  }

  #request<K extends QueryData["kind"]>(q: Query & { kind: K }): Promise<Extract<QueryData, { kind: K }>> {
    const refusal = requestRefusal(queryPolicy[q.kind], this.state.get().capabilities?.features);
    if (refusal) return Promise.reject(computerOutdated(refusal, !!queryPolicy[q.kind]));
    const query_id = uuidv7(this.#now());
    const query = this.#shape(q);
    return new Promise((resolve, reject) => {
      if (!this.control.send({ type: "query", query_id, query })) {
        if (__PERSONAL_BUILD__) observe(log => log.request(this, q.kind, "failed"));
        reject(new NotConnectedError());
        return;
      }
      this.#awaitAnswer(query_id, q.kind, { resolve: resolve as (v: QueryData) => void, reject });
    });
  }

  /** The query as this app asks it, with what it can show. */
  #shape(q: Query): Query {
    const features = this.state.get().capabilities?.features;
    const digest = features?.includes(SCHEDULE_DIGEST_FEATURE) ? { schedule_digest: true } : {};
    switch (q.kind) {
      // A computer that reads history names the pending approvals a snapshot
      // leaves out only for a phone that says it reads them itself.
      // This app shows the computer's notices about an account, so it asks
      // for them (older computers ignore the word). It finishes sign-ins in
      // its own browser, so it asks for their links where the computer can.
      case "snapshot": return { kind: "snapshot", account_items: true, ...(this.readsHistory ? { reads_withheld: true } : {}), ...digest };
      case "resume": return { ...q, account_items: true, ...digest };
      case "accounts": return features?.includes(SIGN_IN_ON_PHONE_FEATURE) ? { kind: "accounts", on_phone: true } : q;
      default: return q;
    }
  }

  #awaitAnswer(query_id: string, name: Query["kind"], waiter: Waiter<QueryData>): void {
    if (__PERSONAL_BUILD__) observe(log => {
      log.request(this, name, "pending");
      const at = this.#now(), { resolve, reject } = waiter;
      waiter.resolve = data => {
        observe(r => r.request(this, name, "accepted", this.#now() - at));
        resolve(data);
      };
      waiter.reject = error => {
        observe(r => r.request(this, name, "failed", this.#now() - at, error instanceof CommandError ? error.error.code : undefined));
        reject(error);
      };
    });
    this.#ask(query_id);
    waiter.timer = setTimeout(() => {
      this.#queries.delete(query_id);
      waiter.reject(new Error("The computer did not answer in time"));
    }, QUERY_TIMEOUT_MS);
    this.#queries.set(query_id, waiter);
  }

  /** A reply names the pending approvals too large to share one frame with
   * the rest. Each is read alone and put back before anyone sees the reply,
   * so every reader finds them all. One gone meanwhile is left out. */
  async #complete<D extends QueryData>(data: D): Promise<D> {
    const named = withheld(data);
    if (named.length === 0) return data;
    const read = await Promise.all(named.map((approval_id) => this.#readApproval(approval_id)));
    return putBack(data, read.filter((a): a is Approval => a !== null)) as D;
  }

  #readApproval(approval_id: string): Promise<Approval | null> {
    return this.#large({ kind: "approval", approval_id }).then(
      (r) => r.approval,
      (e: unknown) => {
        if (e instanceof CommandError && e.error.code === "not_found") return null;
        throw e;
      },
    );
  }

  /** Withheld approvals and whole runs are read one after another across the
   * session. Each reply can be large, and the computer closes a connection
   * whose replies back up faster than it can send them. Only the asking
   * waits its turn, so a reply's own withheld approvals never wait on it. */
  #large<K extends QueryData["kind"]>(q: Query & { kind: K }): Promise<Extract<QueryData, { kind: K }>> {
    const asked = this.#largeReads.then(() => this.#request<K>(q));
    this.#largeReads = asked.catch(() => undefined);
    return asked;
  }

  /** Keep the conversation's loaded pages while a screen is reading them. */
  watchTimeline(taskId: string): () => void {
    this.state.set((s) => retainTimeline(s, taskId));
    let watching = true;
    return () => {
      if (!watching) return;
      watching = false;
      this.state.set((s) => releaseTimeline(s, taskId));
    };
  }

  /** The newest page, or with `older` the one before what is held. */
  loadTimeline(taskId: string, older = false): Promise<void> {
    if (older) return this.#readPage(taskId, true);
    return this.#newestPages.get(taskId) ?? this.#newestPage(taskId);
  }

  #newestPage(taskId: string, answer?: Promise<Data<"timeline_brief">>): Promise<void> {
    const read = this.#readPage(taskId, false, answer).finally(() => {
      if (this.#newestPages.get(taskId) === read) this.#newestPages.delete(taskId);
    });
    this.#newestPages.set(taskId, read);
    return read;
  }

  /** The conversations most likely to be opened next, best first. Their newest
   * page is read while nothing else is asked for. Returns how to stop. */
  readAhead(taskIds: readonly string[]): () => void {
    const ahead = taskIds.slice(0, READ_AHEAD);
    this.#ahead = ahead;
    this.#aheadSoon();
    return () => { if (this.#ahead === ahead) { this.#ahead = []; clearTimeout(this.#aheadTimer); } };
  }

  /** A finger is on a conversation: its page is on its way when it opens. */
  touched(taskId: string): void {
    const s = this.state.get();
    if (this.fast && this.online && s.caughtUp && !s.timelines[taskId]?.loaded && !this.#newestPages.size) void this.loadTimeline(taskId).catch(() => undefined);
  }

  #aheadSoon(): void {
    clearTimeout(this.#aheadTimer);
    const next = () => this.#ahead.find((id) => !this.#aheadAsked.has(id) && !this.state.get().timelines[id]?.loaded);
    if (!this.fast || !next() || savesData()) return;
    this.#aheadTimer = setTimeout(() => {
      // Started again by `caught_up`.
      if (!this.online || !this.state.get().caughtUp) return;
      const taskId = next();
      if (taskId === undefined) return;
      if (this.#queries.size || this.#receipts.size || this.#holds.size || document.visibilityState !== "visible") return this.#aheadSoon();
      this.#aheadAsked.add(taskId);
      void this.loadTimeline(taskId).catch(() => undefined).then(() => this.#aheadSoon());
    }, READ_AHEAD_QUIET_MS);
  }

  async #readPage(taskId: string, older: boolean, answer?: Promise<Data<"timeline_brief">>): Promise<void> {
    const release = this.watchTimeline(taskId);
    try {
      for (;;) {
        const tl = this.state.get().timelines[taskId];
        // Earlier items extend only a timeline known to be whole; after a gap the
        // newest page comes first.
        const earlier = older && !!tl?.loaded && tl.items.length > 0;
        const before = earlier ? tl.items[0]!.seq : null;
        const order = ++this.#order;
        const r = await (answer ?? this.query({ kind: this.fast ? "timeline_brief" : "task_timeline", task_id: taskId, before_seq: before, limit: TIMELINE_PAGE }));
        answer = undefined;
        // Asked for before the snapshot this phone follows the journal from,
        // it may lack what came between the two.
        const behind = !earlier && order < this.#baseOrder;
        if (!earlier) this.#pageOrders.set(taskId, order);
        this.state.set((s) => {
          const next = applyTimelinePage(s, taskId, r.items, r.has_more, earlier);
          return behind ? { ...next, timelines: { ...next.timelines, [taskId]: { ...next.timelines[taskId]!, loaded: false } } } : next;
        });
        if (!behind) return;
      }
    } finally {
      release();
    }
  }

  /** The messages just before `before`, without the steps between them. A page
   * can hold few or none and still have a `next`, where the one before it
   * starts; without a `next` the conversation's start was reached. They are the
   * caller's: the conversation this phone follows stays as it was. */
  async loadMessages(taskId: string, before: number): Promise<{ items: TimelineItem[]; next?: number }> {
    if (this.state.get().capabilities?.features.includes(TIMELINE_MESSAGES_FEATURE)) {
      const { items, next } = await this.query({ kind: "timeline_messages", task_id: taskId, before_seq: before, limit: MESSAGE_PAGE });
      return { items, next };
    }
    const r = await this.query({ kind: this.fast ? "timeline_brief" : "task_timeline", task_id: taskId, before_seq: before, limit: MESSAGE_PAGE_WITH_STEPS });
    return { items: r.items.filter(isMessage), next: r.has_more ? r.items[0]?.seq : undefined };
  }

  /** The long output of steps that arrived without it (`detail_bytes`). */
  async loadStepDetails(taskId: string, seqs: readonly number[]): Promise<void> {
    const release = this.watchTimeline(taskId);
    try {
      const wanted = [...seqs].sort((a, b) => a - b);
      while (wanted.length) {
        const asked = wanted.slice(0, DETAILS_AT_ONCE);
        const r: { items: TimelineItem[]; more: boolean } = await this.query({ kind: "timeline_details", task_id: taskId, seqs: asked });
        this.state.set((s) => applyStepDetails(s, taskId, r.items));
        const last = r.items.at(-1)?.seq;
        wanted.splice(0, r.more && last !== undefined ? Math.max(1, asked.indexOf(last) + 1) : asked.length);
      }
    } finally {
      release();
    }
  }

  /** The computer sends steps without their long output, and only what
   * changed since a view this phone kept. */
  get fast(): boolean {
    return !!this.state.get().capabilities?.features.includes(FAST_LOAD_FEATURE);
  }

  /** The next page of a project's tasks older than those this phone holds. */
  async loadOlderTasks(projectId: string): Promise<void> {
    const from = this.state.get().olderTasks[projectId];
    if (!from) return;
    const r = await this.query({ kind: "task_history", project_id: projectId, from, limit: TASK_PAGE });
    this.state.set((s) => applyOlderTasks(s, projectId, from, r.records, r.next));
  }

  /** The computer reads older tasks and whole runs on request. */
  get readsHistory(): boolean {
    return readsHistory(this.state.get());
  }

  /** One task this phone does not hold, with its runs and attention. */
  async loadTask(taskId: string): Promise<void> {
    const r = await this.query({ kind: "task", task_id: taskId });
    this.state.set((s) => applyTaskRecords(s, r.records));
  }

  /** One run whole, with the diffs its agent reported. Its approvals and
   * attention, and the run itself, join what this phone holds if missing.
   * One read serves everyone asking for the run meanwhile. */
  loadRun(runId: string): Promise<Run> {
    const pending = this.#runs.get(runId);
    if (pending) return pending;
    const read = this.#large({ kind: "run", run_id: runId })
      .then((data) => this.#complete(data))
      .then((r) => {
        this.state.set((s) => applyTaskRecords(s, { tasks: [], runs: [r.run], approvals: r.approvals, attention: r.attention }));
        return r.run;
      })
      .finally(() => this.#runs.delete(runId));
    this.#runs.set(runId, read);
    return read;
  }
  readonly #runs = new Map<string, Promise<Run>>();

  async refreshHarnesses(): Promise<void> {
    const r = await this.query({ kind: "harnesses" });
    this.#knowsHarnesses = true;
    this.state.set((s) => ({ ...s, harnesses: r.harnesses }));
  }

  // ---- Commands ----------------------------------------------------------

  /**
   * Send a command. Resolves with the receipt when the host accepts (or
   * reports a duplicate); rejects with CommandError when it refuses and with
   * NotConnectedError when nothing was sent. If the link drops in between,
   * the command stays visible with phase `unknown` and the promise rejects
   * with OutcomeUnknownError.
   */
  command(
    body: Command,
    opts: { label: string; expectedRevision?: number | null; expiresInMs?: number; commandId?: string } = { label: "" },
  ): Promise<CommandReceipt> {
    if (CHECKS_COMMANDS.includes(body.command) && !this.state.get().capabilities?.features.includes(CHECKS_FEATURE)) {
      return Promise.reject(computerOutdated(CHECKS_UPDATE));
    }
    if (["submit_report", "answer_report_question", "withdraw_report", "set_report_settings"].includes(body.command)
      && !this.state.get().capabilities?.features.includes(REPORTS_FEATURE)) {
      return Promise.reject(computerOutdated("This computer needs an update to receive reports."));
    }
    if (body.command === "set_report_verdict" && !this.state.get().capabilities?.features.includes(REPORT_INBOX_FEATURE)) {
      return Promise.reject(computerOutdated("This computer needs an update to answer problem reports."));
    }
    if (body.command === "start_report_task" && !this.state.get().capabilities?.features.includes(REPORT_TASK_FEATURE)) {
      return Promise.reject(computerOutdated("This computer needs an update to have an agent look into reports."));
    }
    if (body.command === "look_into_report" && !this.state.get().capabilities?.features.includes(REPORT_LOOK_INTO_FEATURE)) {
      return Promise.reject(new CommandError({ code: "unsupported", message: "The report fixer isn't on for this computer." }, null));
    }
    if (body.command === "create_task" && body.continue_outside != null
      && !this.state.get().capabilities?.features.includes(OUTSIDE_CONVERSATIONS_FEATURE)) {
      return Promise.reject(computerOutdated("Update this computer to carry on an outside conversation."));
    }
    if (body.command === "create_task" && body.launch_policy != null
      && !this.state.get().capabilities?.features.includes(LAUNCH_POLICY_FEATURE)) {
      return Promise.reject(computerOutdated(LAUNCH_POLICY_UPDATE));
    }
    if (body.command === "create_task" && body.github?.type === "find" && body.github.fix_with.launch_policy != null
      && !this.state.get().capabilities?.features.includes(FIX_LAUNCH_FEATURE)) {
      return Promise.reject(computerOutdated(FIX_LAUNCH_UPDATE));
    }
    if (body.command === "create_task" && body.branch != null
      && !this.state.get().capabilities?.features.includes(TASK_BRANCH_FEATURE)) {
      return Promise.reject(computerOutdated(TASK_BRANCH_UPDATE));
    }
    if (body.command === "create_task" && (body.start != null || body.place != null)
      && !this.state.get().capabilities?.features.includes(LAUNCHERS_FEATURE)) {
      return Promise.reject(computerOutdated(LAUNCHERS_UPDATE));
    }
    if (body.command === "create_task" && body.github != null
      && !this.state.get().capabilities?.features.includes(GITHUB_FEATURE)) {
      return Promise.reject(computerOutdated(GITHUB_UPDATE));
    }
    if ("bundle" in body && body.bundle && typeof body.bundle === "object" && "feedback" in body.bundle && body.bundle.feedback
      && !this.state.get().capabilities?.features.includes(RECORDED_FEEDBACK_FEATURE)) {
      return Promise.reject(computerOutdated("Update Øphio on this computer to send a recording."));
    }
    // An older computer would keep only the words and drop the markup.
    if (body.command === "queue_continuation" && body.bundle != null
      && !this.state.get().capabilities?.features.includes(QUEUE_MARKUP_FEATURE)) {
      return Promise.reject(computerOutdated(QUEUE_MARKUP_UPDATE));
    }
    // An older computer refuses what it doesn't know, and a code for it is a secret.
    if (body.command === "account" && (body.action.action === "submit_sign_in_code" || (body.action.action === "sign_in" && body.action.on_phone !== undefined))
      && !this.state.get().capabilities?.features.includes(SIGN_IN_ON_PHONE_FEATURE)) {
      return Promise.reject(computerOutdated(SIGN_IN_ON_PHONE_UPDATE));
    }
    const policy = body.command === "github" && body.action.action === "star_ophio"
      ? { feature: STAR_PROMPT_FEATURE } : commandPolicy[body.command];
    const refusal = requestRefusal(policy, this.state.get().capabilities?.features);
    if (refusal) return Promise.reject(computerOutdated(refusal, !!commandPolicy[body.command]));
    // A caller that persisted its intent first passes that id, so a retry of
    // an unknown outcome is deduplicated by the host instead of repeated.
    if (this.#bootstrapError) return Promise.reject(new NotConnectedError());
    const id = opts.commandId ?? uuidv7(this.#now());
    const issuedAt = this.#now();
    const pending: PendingCommand = { id, body: withoutSecret(body, body.command === "resolve_approval" ? this.state.get().approvals[body.approval_id] : undefined), label: opts.label, issuedAt, phase: "sending", receipt: null, error: null, historyId: this.commandHistory };
    const frame = {
      type: "command" as const,
      command_id: id,
      issued_at: issuedAt,
      expected_revision: opts.expectedRevision ?? null,
      // The computer counts a deadline from when it receives the command, on
      // its own clock; the absolute one is for a computer that predates that.
      expires_at: opts.expiresInMs ? issuedAt + opts.expiresInMs : null,
      ...(opts.expiresInMs ? { expires_in_ms: opts.expiresInMs } : {}),
      body,
    };
    // Handed to the link, a frame this large would be refused there and the
    // connection dropped, leaving an outcome that looks unknown.
    const size = new TextEncoder().encode(JSON.stringify(frame)).byteLength;
    if (size > MAX_FRAME_BYTES) {
      const mb = (size / (1024 * 1024)).toFixed(1);
      return Promise.reject(new CommandError({ code: "limit_exceeded", message: `Nothing was sent: this is ${mb} MB and the computer accepts up to 1 MB at a time. Make it shorter.` }, null));
    }
    this.#rememberHistory();
    const release = this.holdOpen();
    const sent = this.control.send(frame);
    if (!sent) {
      release();
      if (__PERSONAL_BUILD__) observe(log => log.request(this, body.command, "failed"));
      return Promise.reject(new NotConnectedError());
    }
    this.#ask(id);
    this.commands.set((c) => ({ ...c, [id]: pending }));
    return new Promise<CommandReceipt>((resolve, reject) => this.#receipts.set(id, { resolve, reject })).finally(release);
  }

  /** Fire-and-report helper for UI actions that surface errors inline. */
  commandId(receiptPromise: Promise<CommandReceipt>): Promise<string | null> {
    return receiptPromise.then(
      (r) => r.command_id,
      () => null,
    );
  }

  dismissCommand(id: string): void {
    this.commands.set((c) => {
      const next = { ...c };
      delete next[id];
      return next;
    });
  }

  // ---- Input -------------------------------------------------------------

  sendInput(env: InputEnvelope): boolean {
    return this.control.send({ type: "input", ...env });
  }

  renewLease(leaseId: string, generation: number): boolean {
    return this.control.send({ type: "renew_lease", lease_id: leaseId, generation });
  }

  onInputAck(cb: (ack: InputAck) => void): () => void {
    this.#inputAcks.add(cb);
    return () => this.#inputAcks.delete(cb);
  }

  // ---- Link handling -----------------------------------------------------

  #onLink(e: LinkEvent): void {
    if (__PERSONAL_BUILD__) observe(log => log.link(this, this.control, e));
    switch (e.type) {
      case "state":
        if (e.state.state === "online" && this.#bootstrapError) return;
        if (e.state.state === "parked") this.#parked = true;
        if (e.state.state === "failed") this.#parked = false;
        // What arrived before the link changed is shown before the change.
        if (e.state.state !== "online") this.#endHold();
        this.link.set(e.state);
        if (e.state.state !== "online") {
          this.#bootstrapError = false;
          this.#generation++;
          this.#stopPing();
          this.#failWaiters();
          this.#askedQueues.stop();
          this.#asked.clear();
          this.#judge();
          if (e.state.state === "connecting") {
            if (!this.#parked && !this.#planFresh) this.#prepare();
            this.#planFresh = false;
          } else if (e.state.state !== "authenticating") this.#plan = null;
          if (e.state.state === "parked") {
            this.state.set(s => ({ ...interruptLive(s), caughtUp: false }));
            // Wait to see the computer's boot, grants and journal head
            // before asking it to replay the retained view.
            this.control.setOpening?.(null);
            this.#planFresh = false;
          }
        }
        return;
      case "authenticated": {
        this.#endHold();
        this.#bootstrapError = false;
        this.#generation++;
        this.#failWaiters();
        this.#askedQueues.stop();
        const made = this.#plan;
        this.#plan = null;
        const { boot_epoch } = e.challenge;
        if (this.#position && this.#position.bootEpoch !== boot_epoch) this.#position = null;
        const base = this.state.base();
        const sameHost = base.hostId === e.auth.host_id;
        const sameBoot = base.bootEpoch === boot_epoch;
        const grants = base.grants;
        const sameGrants = !!grants && (Object.keys(e.auth.grants) as (keyof typeof grants)[])
          .every(key => grants[key] === e.auth.grants[key]);
        const reusable = sameHost && sameBoot && sameGrants;
        if (!sameHost || !sameBoot || (this.#parked && !sameGrants)) {
          this.#snapshotLoaded = false;
          this.#knowsHarnesses = false;
        }
        const warm = this.#parked && reusable && this.#snapshotLoaded && this.#knowsHarnesses;
        this.#parked = false;
        this.#commandEpoch = boot_epoch;
        this.negotiated.set(e.challenge.selected);
        this.state.set((s) => applyAuthenticated(s, e.auth, boot_epoch, this.#now()));
        const replaced = this.#checkHead(e.auth.journal_head);
        this.#history.head = Math.max(this.#history.head, e.auth.journal_head);
        this.#rememberHistory();
        this.#asked.clear();
        this.#judge();
        const plan = made?.bootEpoch === boot_epoch && sameHost && !replaced && this.fast && this.#adopt(made, e.opened === true) ? made : null;
        this.link.set({ state: "online", since: this.#now() });
        void this.#resume(plan, warm && !replaced);
        return;
      }
      case "frame":
        this.#onFrame(e.frame);
    }
  }

  // ---- Opening -----------------------------------------------------------

  /** Decide what the next connection asks first, and hand it to the link. */
  #prepare(): void {
    const plan = this.#plan = this.#makePlan();
    this.control.setOpening?.(plan && { bootEpoch: plan.bootEpoch, frames: plan.frames });
  }

  #makePlan(): Plan | null {
    const s = this.state.base();
    const held = this.#snapshotLoaded ? { bootEpoch: s.bootEpoch, seq: s.journalHead } : this.#position ?? { bootEpoch: s.bootEpoch, seq: null };
    if (!this.fast || !held.bootEpoch) return null;
    const plan: Plan = { bootEpoch: held.bootEpoch, frames: [], waiters: new Map(), base: null, pages: [], harnesses: null! };
    const ask = <K extends QueryData["kind"]>(q: Query & { kind: K }): Promise<Data<K>> => {
      const query_id = uuidv7(this.#now());
      plan.frames.push({ type: "query", query_id, query: this.#shape(q) });
      return new Promise<QueryData>((resolve, reject) => plan.waiters.set(query_id, { resolve, reject })).then((d) => this.#complete(d as Data<K>));
    };
    const { seq } = held;
    if (seq === null) plan.base = ask({ kind: "snapshot" });
    else if (!this.#snapshotLoaded || this.#now() - (s.lastHeardAt ?? 0) >= SHORT_GAP_MS) plan.base = ask({ kind: "resume", boot_epoch: held.bootEpoch, seq });
    if (this.#snapshotLoaded) plan.frames.push(this.#subscription(s.journalHead));
    const shown = new Set([...this.onScreen(), ...Object.keys(s.timelineReaders)]);
    plan.pages = [...shown].filter((taskId) => !this.#snapshotLoaded || !s.timelines[taskId]?.loaded).slice(0, OPENING_PAGES)
      .map((taskId) => ({ taskId, answer: ask({ kind: "timeline_brief", task_id: taskId, before_seq: null, limit: TIMELINE_PAGE }) }));
    plan.harnesses = ask({ kind: "harnesses" });
    return plan;
  }

  /** Take the plan up on the connection now signed in. Its answers may be on
   * their way already; otherwise this asks. */
  #adopt(plan: Plan, opened: boolean): boolean {
    if (!opened && !plan.frames.every((frame) => this.control.send(frame))) return false;
    for (const frame of plan.frames) {
      if (frame.type === "subscribe") this.#hold("caught_up");
      else this.#awaitAnswer(frame.query_id, frame.query.kind, plan.waiters.get(frame.query_id)!);
    }
    if (!this.#snapshotLoaded) this.#baseOrder = ++this.#order;
    for (const { taskId, answer } of plan.pages) void this.#newestPage(taskId, answer).catch(() => undefined);
    const generation = this.#generation;
    plan.harnesses.then((r) => {
      if (generation !== this.#generation) return;
      this.#knowsHarnesses = true;
      this.state.set((s) => ({ ...s, harnesses: r.harnesses }));
    }, () => undefined);
    return true;
  }

  async #resume(plan: Plan | null = null, warm = false): Promise<void> {
    const generation = this.#generation;
    this.#startPing();
    try {
      if (!this.#snapshotLoaded) await this.#loadSnapshot(plan);
      else if (plan) plan.base?.then((r) => { if (generation === this.#generation) this.#showResumed(r); }, () => undefined);
      else if (!this.#subscribe(this.state.get().journalHead)) throw new NotConnectedError();
    } catch (error) {
      this.#bootstrapFailed(error, generation);
      return;
    }
    if (generation !== this.#generation) return;
    if (!plan && !warm) void this.refreshHarnesses().catch(() => undefined);
    void this.#reconcileUnknownCommands().catch(() => undefined);
  }

  /** The lists as they are now, ahead of the replay that brings the rest.
   * Without something the computer left out, the replay alone does it. */
  #showResumed(r: Data<"resume"> | Data<"snapshot">): void {
    if (!this.#holds.has("caught_up")) return;
    const now = r.kind === "snapshot" ? r : resumedSnapshot(this.state.base(), r);
    if (!now || now.journal_head <= this.state.base().journalHead) return;
    this.#shownThrough = now.journal_head;
    this.state.set((s) => holdUnread(s, refreshFromSnapshot(s, now, this.#now()), this.#now()));
    this.#askedQueues.look();
  }

  #bootstrapFailed(error: unknown, generation: number): void {
    if (generation !== this.#generation) return;
    this.#generation++;
    this.#snapshotLoaded = false;
    this.#bootstrapError = true;
    this.#endHold();
    this.#failWaiters();
    this.#askedQueues.stop();
    this.state.set(s => ({ ...interruptLive(s), caughtUp: false }));
    this.link.set({ state: "offline", since: this.#now(), retryAt: null,
      reason: `Could not load the computer: ${error instanceof Error ? error.message : "Reconnect to try again."}` });
  }

  #loadSnapshot(plan: Plan | null): Promise<void> {
    const generation = this.#generation;
    if (this.#snapshotRequest?.generation === generation) return this.#snapshotRequest.promise;
    const promise = this.#applyBootstrap(generation, plan).finally(() => {
      if (this.#snapshotRequest?.promise === promise) this.#snapshotRequest = null;
    });
    this.#snapshotRequest = { generation, promise };
    return promise;
  }

  #wholeSnapshot(): Promise<Data<"snapshot">> {
    this.#baseOrder = ++this.#order;
    return this.query({ kind: "snapshot" });
  }

  /** What the plan asked for, or the whole snapshot where that won't do. */
  async #plannedSnapshot(plan: Plan, generation: number): Promise<Snapshot> {
    try {
      const r = await plan.base!;
      const whole = r.kind === "snapshot" ? r : resumedSnapshot(this.state.base(), r);
      if (whole) return whole;
    } catch (error) {
      if (!(error instanceof CommandError)) throw error;
    }
    if (generation !== this.#generation) throw new NotConnectedError();
    return this.#wholeSnapshot();
  }

  async #applyBootstrap(generation: number, plan: Plan | null): Promise<void> {
    const snap = await (plan?.base ? this.#plannedSnapshot(plan, generation) : this.#wholeSnapshot());
    if (generation !== this.#generation) throw new NotConnectedError();
    // The phone follows the journal from this snapshot on. A timeline kept from
    // before it, from the offline cache or a page asked for first, may lack
    // what the computer added in between; as after a gap, its newest page is
    // loaded again and nothing is left behind a hole.
    this.#askedQueues.replaced(this.state.base().queues);
    this.state.set((s) => {
      const next = holdUnread(s, applySnapshot(reconcileCachedHistory(s, snap), snap, this.#now()), this.#now());
      return { ...next, timelines: Object.fromEntries(Object.entries(next.timelines).map(([id, tl]) =>
        [id, { ...tl, loaded: tl.loaded && (this.#pageOrders.get(id) ?? 0) > this.#baseOrder }])) };
    });
    this.#snapshotLoaded = true;
    this.#position = null;
    this.#shownThrough = 0;
    if (!this.#subscribe(snap.journal_head)) throw new NotConnectedError();
    this.#askedQueues.look();
    // Reload timelines the person has open. The others are read when opened.
    const { timelines, timelineReaders } = this.state.get();
    for (const [taskId, tl] of Object.entries(timelines)) {
      if (!tl.loaded && timelineReaders[taskId]) void this.loadTimeline(taskId).catch(() => undefined);
    }
  }

  readonly #statuses = new Map<string, Promise<Extract<QueryData, { kind: "command_status" }>>>();

  /** What became of a command, asked once however many wait for the answer. */
  commandStatus(id: string): Promise<Extract<QueryData, { kind: "command_status" }>> {
    const asked = this.#statuses.get(id);
    if (asked) return asked;
    const answer = this.query({ kind: "command_status", command_id: id });
    this.#statuses.set(id, answer);
    const done = () => { if (this.#statuses.get(id) === answer) this.#statuses.delete(id); };
    void answer.then(done, done);
    return answer;
  }

  async #reconcileUnknownCommands(): Promise<void> {
    const unknown = Object.values(this.commands.get()).filter((c) => c.phase === "unknown");
    for (const c of unknown) {
      const r = await this.commandStatus(c.id).catch((error: unknown) => {
        // Lost access hides the outcome, not the original send's identity.
        // Other commands can still be reconciled under their own permissions.
        if (error instanceof CommandError && error.error.code === "permission_denied") return null;
        throw error;
      });
      if (!r) continue;
      // Sent again under the same id while the question was on its way: that
      // answer is older than the repeat and says nothing about it.
      this.#updateCommand(c.id, (p) =>
        p.phase !== "unknown" || p.issuedAt !== c.issuedAt ? p
        : r.receipt
          ? { ...p, phase: r.receipt.status === "rejected" ? "rejected" : "accepted", receipt: r.receipt, error: r.receipt.error }
          : { ...p, phase: this.sameCommandHistory(p.historyId) ? "not_delivered" : "unknown" },
      );
    }
  }

  #onFrame(f: ServerFrame): void {
    if (this.#bootstrapError && ["event", "live", "caught_up", "subscription_closed", "journal_gap"].includes(f.type)) return;
    const now = this.#now();
    switch (f.type) {
      case "receipt": {
        const { type: _t, ...receipt } = f;
        void _t;
        // A resent id the computer had refused comes back as a duplicate that
        // still carries the refusal; it was never accepted.
        const refused = receipt.status === "rejected" || (receipt.status === "duplicate" && !!receipt.error);
        const phase: CommandPhase = refused ? "rejected" : receipt.status;
        this.#answered(receipt.command_id);
        this.#updateCommand(receipt.command_id, (p) => ({ ...p, phase, receipt, error: receipt.error }));
        const w = this.#receipts.get(receipt.command_id);
        this.#receipts.delete(receipt.command_id);
        if (refused) {
          w?.reject(
            new CommandError(
              receipt.error ?? { code: "internal", message: "Rejected" },
              this.commands.get()[receipt.command_id] ?? null,
            ),
          );
        } else {
          w?.resolve(receipt);
        }
        return;
      }
      case "query_result": {
        this.#answered(f.query_id);
        const w = this.#queries.get(f.query_id);
        if (!w) return;
        this.#queries.delete(f.query_id);
        if (w.timer) clearTimeout(w.timer);
        if ("Ok" in f.result) w.resolve(retainedQuery(f.result.Ok));
        else w.reject(new CommandError(f.result.Err, null));
        return;
      }
      case "event": {
        const { type: _t, ...env } = f;
        void _t;
        if (env.event.type === "approval_upserted") {
          env.event = { ...env.event, approval: retainedApproval(env.event.approval) };
        }
        this.#held.push({ env, now });
        if (this.#holds.size === 0) this.#release();
        return;
      }
      case "live": {
        const { type: _t, ...live } = f;
        void _t;
        this.#held.push({ live, now });
        if (this.#holds.size === 0) this.#release();
        return;
      }
      case "journal_gap":
        this.#endHold();
        this.#snapshotLoaded = false;
        this.state.set((s) => applyGap(s, f.requested_from, f.oldest_retained, now));
        void this.#resume();
        return;
      case "subscription_closed":
        if (this.#snapshotRequest) return;
        // The host's per-connection queue overflowed; nothing was lost from
        // the journal. Resubscribe from what this phone has applied.
        this.#releaseCut();
        this.state.set((s) => ({ ...interruptLive(s), caughtUp: false, lastHeardAt: now }));
        this.#subscribe(Math.min(f.after_seq, this.state.get().journalHead));
        return;
      case "caught_up":
        // The whole backlog is shown at once, with the computer's head.
        this.#shownThrough = 0;
        this.#unhold("caught_up");
        this.#release();
        if (this.#checkHead(f.head)) {
          void this.#resume();
          return;
        }
        this.state.set((s) => ({ ...s, caughtUp: true, lastHeardAt: now }));
        this.#askedQueues.look();
        this.#aheadAsked.clear();
        this.#aheadSoon();
        return;
      case "pong":
        this.#answered(`ping:${f.nonce}`);
        this.state.set((s) => ({ ...s, lastHeardAt: now }));
        this.#unhold(`ping:${f.nonce}`);
        return;
      case "input_ack": {
        const { type: _t, ...ack } = f;
        void _t;
        for (const cb of this.#inputAcks) cb(ack);
        return;
      }
      case "fatal":
      case "challenge":
      case "authenticated":
        // Handled by the native layer; a fatal frame is followed by a link
        // state change that explains it.
        return;
    }
  }

  /** A computer whose journal ends before what this phone applied has lost or
   * replaced its records. Every later event would look like a replay and be
   * ignored, so the phone starts over from a snapshot instead. */
  #checkHead(head: number): boolean {
    if (head >= Math.max(this.state.get().journalHead, this.#history.head)) return false;
    this.#resetHistory(head);
    return true;
  }

  #resetHistory(head: number): void {
    this.#history = { ...this.#history, id: uuidv7(this.#now()), head };
    this.#rememberHistory();
    this.state.set((s) => applyJournalReset(s, head, this.#now()));
    this.#snapshotLoaded = false;
    this.#position = null;
    this.#shownThrough = 0;
    this.commands.set((commands) => Object.fromEntries(Object.entries(commands).map(([id, c]) => {
      const stage = this.state.get().commandStages[id]?.stage;
      return [id, c.phase !== "rejected" && stage !== "observed" && stage !== "failed" ? { ...c, phase: "unknown" } : c];
    })));
  }

  #updateCommand(id: string, fn: (p: PendingCommand) => PendingCommand): void {
    this.commands.set((c) => {
      const p = c[id];
      return p ? { ...c, [id]: fn(p) } : c;
    });
  }

  #failWaiters(): void {
    for (const [, w] of this.#queries) {
      if (w.timer) clearTimeout(w.timer);
      w.reject(new NotConnectedError());
    }
    this.#queries.clear();
    for (const [id, w] of this.#receipts) {
      this.#updateCommand(id, (p) => (p.phase === "sending" ? { ...p, phase: "unknown" } : p));
      w.reject(new OutcomeUnknownError(id));
    }
    this.#receipts.clear();
  }

  #startPing(): void {
    this.#stopPing();
    this.#ping = setInterval(() => this.#sendPing(), PING_INTERVAL_MS);
  }

  #sendPing(): string | null {
    const nonce = Math.floor(Math.random() * 2 ** 31);
    if (!this.control.send({ type: "ping", nonce })) return null;
    this.#ask(`ping:${nonce}`);
    return `ping:${nonce}`;
  }

  // ---- Catching up -------------------------------------------------------

  /** The computer replays what this phone missed and then says it has caught
   * up; the replay is held until then. */
  #subscribe(afterSeq: number): boolean {
    this.#hold("caught_up");
    return this.control.send(this.#subscription(afterSeq));
  }

  #subscription(afterSeq: number): Extract<Opening["frames"][number], { type: "subscribe" }> {
    return {
      type: "subscribe", after_seq: afterSeq, account_items: true,
      ...(this.state.get().capabilities?.features.includes(SCHEDULE_DIGEST_FEATURE) ? { schedule_digest: true } : {}),
      ...(this.fast ? { brief: true } : {}),
    };
  }

  #hold(key: string): void {
    this.#holds.add(key);
    this.#holdTimer ??= setTimeout(this.#holdExpired, HOLD_MS);
  }

  #unhold(key: string): void {
    if (!this.#holds.delete(key) || this.#holds.size > 0) return;
    this.#endHold();
  }

  #endHold(): void {
    this.#holds.clear();
    if (this.#holdTimer) clearTimeout(this.#holdTimer);
    this.#holdTimer = null;
    this.#releaseCut();
  }

  /** Whether what is held goes at least as far as the lists already do. */
  #reaches(): boolean {
    const events = this.#held.filter((f) => "env" in f);
    return !events.length || events.some((f) => f.env.seq >= this.#shownThrough);
  }

  /** A replay that ends early is shown as far as it came, or else dropped:
   * the next one starts from what is applied, and brings it again. */
  #releaseCut(): void {
    if (!this.#reaches()) this.#held = [];
    this.#release();
  }

  /** A long replay is shown as far as it has come; an unanswered ping is no
   * longer waited for. */
  #holdExpired = (): void => {
    this.#holdTimer = null;
    if (this.#reaches()) this.#release();
    for (const key of this.#holds) if (key !== "caught_up") this.#holds.delete(key);
    if (this.#holds.size > 0) this.#holdTimer = setTimeout(this.#holdExpired, HOLD_MS);
  };

  /** Everything held, applied in the order received as one change. */
  #release(): void {
    if (this.#held.length === 0) return;
    const held = this.#held;
    this.#held = [];
    this.state.set((s) => boundCommandStages(applyReplay(s, held), this.commands.get()));
    // Live text moves no journal position; only a new head is worth a write.
    const head = this.state.get().journalHead;
    if (head <= this.#history.head) return;
    this.#history.head = head;
    this.#rememberHistory();
  }

  // ---- Answers -----------------------------------------------------------

  #ask(key: string): void {
    // Kept in the order asked, which is not always the order of the clock:
    // two requests can share a millisecond.
    this.#asked.delete(key);
    this.#asked.set(key, { at: this.#now(), order: ++this.#askOrder });
    this.#judge();
  }

  #answered(key: string): void {
    const asked = this.#asked.get(key);
    if (!asked) return;
    if (this.#deviceOfflineSince !== null && asked.order > this.#deviceOfflineSince) {
      this.#deviceOfflineSince = null;
    }
    // The computer answers in the order it was asked, so whatever was asked
    // before this has been answered as well; nothing asked after it has.
    for (const k of this.#asked.keys()) {
      this.#asked.delete(k);
      if (k === key) break;
    }
    this.#judge();
  }

  /** Update `unanswered`, and look again when the oldest open request is due. */
  #judge(): void {
    if (this.#answerTimer) clearTimeout(this.#answerTimer);
    this.#answerTimer = null;
    let oldest = Infinity;
    for (const { at } of this.#asked.values()) oldest = Math.min(oldest, at);
    const wait = oldest + ANSWER_MS - this.#now();
    if (Number.isFinite(wait) && wait > 0) this.#answerTimer = setTimeout(() => this.#judge(), wait);
    this.unanswered.set(this.#deviceOfflineSince !== null || wait <= 0);
  }

  /** The device reports no network, so an open link is in doubt at once. */
  #networkLost = (): void => {
    this.#deviceOfflineSince = this.#askOrder;
    this.#judge();
    if (this.online) this.#sendPing();
  };

  /** The network is back: connect now instead of after the wait between
   * attempts, or confirm a link that still looks open. */
  #networkBack = (): void => {
    this.#deviceOfflineSince = null;
    this.#judge();
    const { state } = this.link.get();
    if (state === "online") this.#sendPing();
    else if (state !== "idle" && state !== "failed" && this.#canConnect) this.control.connect("event");
    this.#check();
  };

  /** From Wi-Fi to mobile data, say, without a moment offline. */
  #networkChanged = (): void => this.#check();

  #stopPing(): void {
    if (this.#ping) clearInterval(this.#ping);
    this.#ping = null;
  }
}

/** What the phone keeps of a command once it has left: a key, password or
 * code typed for the computer is sent once and never held. */
export function withoutSecret(body: Command, approval?: Approval): Command {
  if (body.command === "resolve_approval") return { ...body, decision: retainedDecision(body.decision, approval) };
  if (body.command === "account" && body.action.action === "set_key") return { ...body, action: { ...body.action, key: "" } };
  if (body.command === "account" && body.action.action === "submit_sign_in_code") return { ...body, action: { ...body.action, code: "" } };
  if (body.command === "unlock_desktop") return { ...body, password: "" };
  if (body.command !== "agent_login") return body;
  const a = body.action;
  switch (a.action) {
    case "add":
    case "set_secret":
      return { ...body, action: { ...a, password: a.password === null ? null : "", code_key: a.code_key === null ? null : "" } };
    case "answer_code":
      return { ...body, action: { ...a, code: "" } };
    default:
      return body;
  }
}

/** Not in every browser, and not in TypeScript's own list. */
const savesData = (): boolean => (navigator as { connection?: { saveData?: boolean } }).connection?.saveData === true;
const navigatorConnection = (): EventTarget | undefined => (navigator as { connection?: EventTarget }).connection;
