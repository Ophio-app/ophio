// SPDX-License-Identifier: Apache-2.0
import { commandResult } from "../../host/commandResult";
import type { LiveAction, LiveSample, LiveSource } from "../../host/liveMedia";
import { CommandError, OutcomeUnknownError } from "../../host/session";
import { uuidv7 } from "../../protocol/ids";
import { Store } from "../../state/store";
import { blocked, current, sourceProblem, type Destination, type LiveApp } from "./destination";
import { attach, pcm, words } from "./media";
import { replyTo, spoken, type Sent } from "./reply";

type Phase = "opening" | "ready" | "recognizing" | "sharing" | "sending" | "waiting" | "ended";
interface State {
  phase: Phase;
  active: LiveSource[];
  changing?: LiveSource;
  unavailable?: LiveSample["unavailable"];
  warning?: string;
  notice?: string;
  speaking: boolean;
  hearing: boolean;
  handsFree: boolean;
  readAloud: boolean;
  draft: string;
  question?: string;
  answer?: string;
}

function reason(error: unknown) {
  return error instanceof Error && error.message ? error.message : "Live stopped. Check the conversation before trying again.";
}

function sameInputs(a: LiveSource[], b: LiveSource[]) {
  return a.length === b.length && a.every(source => b.includes(source));
}

/** Owns one on-screen conversation, one native capture lease and at most one
 * in-flight question. Never places a question or any media in the outbox. */
export class LiveSession extends Store<State> {
  readonly #id = uuidv7();
  readonly #history: string;
  readonly #stillHere: () => boolean;
  readonly #off: (() => void)[] = [];
  #timer?: ReturnType<typeof setInterval>;
  #polling = false;
  #opened = false;
  #sequence = 0;
  readonly #changing = new Set<LiveSource>();
  #work?: AbortController;
  #sent?: { result: Sent; steering: boolean };
  #suppressMicUntil = 0;

  constructor(readonly app: LiveApp, readonly target: Destination) {
    super({ phase: "opening", active: [], speaking: false, hearing: false, handsFree: false, readAloud: true, draft: "" });
    this.#history = app.session.commandHistory;
    const start = app.ui.get(), project = target.task.project_id;
    this.#stillHere = () => {
      const now = app.ui.get();
      return now.tab === start.tab && now.stacks[now.tab].at(-1) === start.stacks[start.tab].at(-1) &&
        now.projectId === start.projectId && now.taskByProject[project] === start.taskByProject[project] && now.taskList === start.taskList;
    };
  }

  #patch(next: Partial<State>) { this.set(s => ({ ...s, ...next })); }
  get ended() { return this.get().phase === "ended"; }
  #native(action: LiveAction) { return this.app.platform.liveMedia!({ ...action, id: this.#id }); }
  #destination() {
    const d = current(this.app, this.target.task.task_id, this.target);
    if (typeof d === "string") throw new Error(d);
    if (!this.#stillHere() || !this.app.session.sameCommandHistory(this.#history) || d.task.project_id !== this.target.task.project_id ||
        d.task.harness !== this.target.task.harness || d.model !== this.target.model || d.alias !== this.target.alias ||
        d.task.model !== this.target.task.model || d.task.effort !== this.target.task.effort ||
        JSON.stringify(d.task.access) !== JSON.stringify(this.target.task.access) || d.images !== this.target.images || d.audio !== this.target.audio ||
        d.task.state === "archived" || d.task.state === "reconciliation_required")
      throw new Error("The conversation or its agent changed. Open Live again.");
    // Revoke capture even if the phone is still showing its permission
    // dialog. A late grant must not turn on an input after access is lost.
    for (const source of [...this.get().active, ...this.#changing]) {
      const issue = sourceProblem(d, source);
      if (issue) throw new Error(issue);
    }
    return d;
  }

  async open(extrasDisabled: boolean) {
    if (this.ended || this.#off.length) return;
    if (!extrasDisabled) return this.end("Confirm paid extras are off before starting Live.");
    const { session, ui } = this.app;
    this.#off.push(session.holdOpen(), session.state.subscribe(this.#update), session.link.subscribe(this.#update), ui.subscribe(this.#update));
    try {
      const d = this.#destination();
      // An accounts query needs additional permission. Never require that
      // grant just to talk; the computer also checks at actual delivery.
      if (d.task.harness === "antigravity" && session.state.base().grants?.accounts) {
        const { view } = await session.query({ kind: "accounts" });
        if (this.ended) return;
        if (!view.accounts.some(a => a.account_id === "antigravity" && a.state.state === "active" && a.sign_in_method === "google"))
          throw new Error("Sign in to Antigravity with Google, not an API key, before using Live.");
        this.#destination();
      }
      this.#opened = true;
      const sample = await this.#native({ action: "open" });
      if (this.ended) { void this.#close(); return; }
      if (sample.active.length) throw new Error("Live must start with every input off.");
      this.#apply(sample);
      this.#patch({ phase: "ready" });
      this.#timer = setInterval(() => void this.#poll(), 300);
    } catch (e) { this.end(reason(e)); }
  }

  async #close() {
    try { await this.#native({ action: "close" }); } catch { /* Native expiry is the final backstop. */ }
  }

  end(notice?: string) {
    if (this.ended) return;
    clearInterval(this.#timer);
    for (const off of this.#off.splice(0)) off();
    this.#work?.abort();
    this.#sent = undefined;
    this.#patch({ phase: "ended", active: [], speaking: false, hearing: false, handsFree: false, changing: undefined, notice });
    if (this.#opened) void this.#close();
  }

  #update = () => {
    if (this.ended) return;
    try { this.#destination(); } catch (e) { this.end(reason(e)); return; }
    if (!this.#sent) return;
    const { result, steering } = this.#sent;
    const timeline = this.app.session.state.base().timelines[this.target.task.task_id];
    const reply = replyTo(result, timeline?.items ?? [], steering);
    if (!reply) return;
    this.#sent = undefined;
    if ("notice" in reply) { this.#patch({ phase: "ready", notice: reply.notice, handsFree: false }); return; }
    const answer = spoken(reply.text);
    this.#patch({ phase: "ready", answer: answer || "See the reply in the conversation." });
    if (answer && this.get().readAloud && !this.get().unavailable?.voice) void this.#voice({ action: "speak", text: answer });
  };

  #cancelPreparation() {
    if (!this.#work || this.get().phase === "sending") return;
    this.#work.abort();
    this.#work = undefined;
    this.#patch({ phase: "ready", notice: "Inputs changed. Nothing was sent to the agent." });
  }

  #apply(sample: LiveSample) {
    if (this.ended) return;
    const s = this.get();
    const changed = !sameInputs(s.active, sample.active);
    if (changed) {
      this.#cancelPreparation();
      // A dropped camera or screen changes the meaning of “look at this”.
      // Require review before this same poll can submit speech on its own.
      if (s.handsFree && s.active.some(source => !this.#changing.has(source) && !sample.active.includes(source)))
        this.#patch({ handsFree: false, notice: "An input stopped. Check your inputs before turning Hands-free back on." });
    }
    if (s.speaking || sample.speaking) this.#suppressMicUntil = Date.now() + 500;
    if (changed || s.hearing !== sample.hearing || s.speaking !== sample.speaking ||
        s.warning !== sample.warning || JSON.stringify(s.unavailable) !== JSON.stringify(sample.unavailable)) {
      this.#patch({ active: sample.active, hearing: sample.hearing, speaking: sample.speaking, unavailable: sample.unavailable,
        warning: sample.warning, ...(!sample.active.includes("mic") ? { handsFree: false } : {}) });
    }
  }

  async #poll() {
    if (this.ended || this.#polling) return;
    this.#polling = true;
    const sequence = this.#sequence;
    try {
      const sample = await this.#native({ action: "poll" });
      if (this.ended || sequence !== this.#sequence) return;
      this.#apply(sample);
      const state = this.get();
      if (sample.utterance && state.active.includes("mic") && !state.speaking && !state.changing &&
          state.phase === "ready" && !state.draft && Date.now() >= this.#suppressMicUntil)
        void this.#prepare(sample.utterance);
    } catch (e) { this.end(reason(e)); }
    finally { this.#polling = false; }
  }

  async toggle(source: LiveSource) {
    const s = this.get(), enabled = !s.active.includes(source);
    if (this.ended || s.phase === "opening" || s.changing && enabled || this.#changing.has(source)) return;
    this.#cancelPreparation();
    ++this.#sequence;
    // Turning an input off must stay available during another permission
    // prompt, but it must not clear that prompt's block on sending.
    this.#changing.add(source);
    this.#patch({ changing: s.changing ?? source, notice: undefined });
    try {
      const issue = enabled && sourceProblem(this.#destination(), source);
      if (issue) throw new Error(issue);
      const sample = await this.#native({ action: "set", source, enabled });
      ++this.#sequence;
      this.#apply(sample);
    } catch (e) {
      if (!enabled) this.end(reason(e));
      else if (!this.ended) this.#patch({ notice: reason(e) });
    } finally {
      this.#changing.delete(source);
      if (!this.ended) this.#patch({ changing: this.#changing.values().next().value });
    }
  }

  setHandsFree(enabled: boolean) {
    this.#cancelPreparation();
    this.#patch({ handsFree: enabled && this.get().active.includes("mic") });
  }
  setDraft(draft: string) { if (this.get().phase === "ready") this.#patch({ draft, notice: undefined }); }
  setReadAloud(readAloud: boolean) {
    this.#patch({ readAloud });
    if (!readAloud) this.silence();
  }
  silence() { if (!this.ended) void this.#voice({ action: "silence" }); }
  async #voice(action: LiveAction) {
    const seq = ++this.#sequence;
    this.#suppressMicUntil = Date.now() + 500;
    try {
      const sample = await this.#native(action);
      if (this.#sequence === seq) { ++this.#sequence; this.#apply(sample); }
    } catch (e) { if (!this.ended) this.#patch({ notice: reason(e) }); }
  }

  dismissReply() {
    if (!this.#sent) return;
    this.#sent = undefined;
    this.#patch({ phase: "ready", handsFree: false, notice: "The agent can keep working. See replies in the conversation." });
  }

  ask() { return this.#prepare(); }
  async #prepare(utterance?: string) {
    const { active, phase, draft, changing, handsFree } = this.get();
    if (phase !== "ready" || changing || this.#work || !utterance && !draft.trim()) return;
    const work = this.#work = new AbortController();
    const signal = work.signal, started = Date.now();
    const timeout = "That question took too long to prepare. Review it and ask again.";
    const timer = setTimeout(() => {
      if (this.ended || this.#work !== work || this.get().phase === "sending") return;
      work.abort();
      this.#work = undefined;
      this.#patch({ phase: "ready", handsFree: false, notice: timeout });
    }, 30000);
    const check = () => {
      signal.throwIfAborted();
      if (Date.now() - started > 30000) throw new Error(timeout);
      return this.#destination();
    };
    try {
      const d = check();
      this.#patch({ phase: utterance ? "recognizing" : "sharing", notice: undefined });
      const share = active.some(s => s !== "mic") && (!utterance || handsFree);
      const sample = share ? await this.#native({ action: "snapshot" }) : undefined;
      check();
      let text = draft.trim();
      if (utterance) {
        text = await words(this.app, pcm(utterance, 15), signal);
        signal.throwIfAborted();
        if (!text) throw new Error("I didn’t catch that. Try speaking again or type your question.");
        this.#patch({ draft: text });
        if (!handsFree) { this.#patch({ phase: "ready", notice: "Review your words, then tap Ask." }); return; }
      }
      const ensure = () => {
        const now = check(), issue = blocked(now, active);
        if (issue) throw new Error(issue);
        if (now.task.revision !== d.task.revision || now.task.current_run !== d.task.current_run || now.task.state !== d.task.state)
          throw new Error("The conversation changed. Check it before asking again.");
        return now;
      };
      ensure();
      this.#patch({ phase: "sharing" });
      const parts = sample ? await attach(this.app, d, active, sample, started, signal) : { bundle: null };
      ensure();
      // A native Stop in a preview can end capture while recognition or
      // upload is in flight. Confirm the lease again before admission.
      const last = await this.#native({ action: "poll" });
      const { task } = ensure();
      if (!sameInputs(active, last.active)) throw new Error("Inputs changed. Check them before asking again.");
      this.#patch({ phase: "sending" });
      const receipt = await this.app.session.command({ command: "live_turn", task_id: task.task_id, harness: task.harness,
        model: d.model, text, ...parts, extras_disabled: true }, { label: "Send Live question", expectedRevision: task.revision, expiresInMs: 15000 });
      signal.throwIfAborted();
      const result = await commandResult(this.app.session, receipt);
      signal.throwIfAborted();
      if (result?.kind !== "live_turn") throw new OutcomeUnknownError(receipt.command_id);
      this.#sent = { result, steering: task.state === "working" };
      this.#patch({ phase: "waiting", question: text, answer: undefined, draft: "" });
      this.#update();
    } catch (e) {
      if (signal.aborted) return;
      const unknown = e instanceof OutcomeUnknownError || e instanceof CommandError && e.error.code === "outcome_unknown";
      this.#patch({ phase: "ready", handsFree: false, notice: unknown ? "Delivery is uncertain. Check the conversation before sending again." : reason(e) });
    } finally {
      clearTimeout(timer);
      if (this.#work === work) this.#work = undefined;
    }
  }
}
