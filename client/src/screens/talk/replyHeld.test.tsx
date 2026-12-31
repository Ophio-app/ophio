// SPDX-License-Identifier: Apache-2.0
//
// A reply to a chat must not bounce. While helpers its last reply started
// still run, the message is sent to be held until they end. A reply the
// computer refuses as a version behind goes again when the chat it was
// written to is still the same chat.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Toasts } from "../../design/Toast";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { harnesses, ids, runs, tasks } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { appLock, unavailableLock } from "../../platform/lock";
import type { Command, Run, Task } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { stopStore } from "../control/stops";
import { CHAT_REPLY_BESIDE_FEATURE, CHAT_REPLY_HELD_FEATURE, composerMode, defaultIntent, repliesAfterHelpers, repliesBeside } from "./intent";
import { sameChat, send } from "./send";
import Talk from "./Talk";

const now = 1_800_000_000_000;
const claude = harnesses.find((h) => h.kind === "claude_code")!;
const chat = (over: Partial<Task> = {}): Task => ({ ...tasks(now)[0]!, mode: "ask", conversation: true, state: "completed", current_run: "r-done", ...over });
const ended = (over: Partial<Run> = {}): Run => ({ ...runs(now)[0]!, run_id: "r-done", state: "completed", ended_at: now, holds_writer: true, cleanup_pending: false, ...over });
const mode = (task: Task, run: Run, held = true) => composerMode(task, run, claude, null, "api", false, undefined, held);

describe("the composer on a chat whose last reply left something running", () => {
  it("sends the reply to be held until the helpers end", () => {
    const m = mode(chat(), ended());
    if (m.mode !== "ended") throw new Error(m.mode);
    expect(m.options).toEqual([{ intent: { kind: "message", delivery: "next_turn" }, label: "Reply", unavailable: null,
      detail: "Helpers the last reply started are still running. Your message is held until they end, then Claude Code replies." }]);
    expect(defaultIntent(m)).toEqual({ kind: "message", delivery: "next_turn" });
  });

  it("isn't offered for an agent that can no longer start a turn", () => {
    const m = composerMode(chat(), ended(), null, null, "api", false, undefined, true);
    if (m.mode !== "ended") throw new Error(m.mode);
    expect(m.options.map((o) => [o.intent, o.unavailable])).toEqual([[{ kind: "message", delivery: "next_turn" }, "The agent isn’t available on this computer"]]);
  });

  it("names what it waits for when that isn't known to be helpers", () => {
    const m = mode(chat(), ended({ holds_writer: false, cleanup_pending: true }));
    if (m.mode !== "ended") throw new Error(m.mode);
    expect(m.options[0]!.detail).toBe("Something the last reply started is still running. Your message is held until it ends, then Claude Code replies.");
    expect(defaultIntent(m)).toEqual({ kind: "message", delivery: "next_turn" });
  });

  it("keeps Reply as it was on a computer that doesn't hold it", () => {
    const m = mode(chat(), ended(), false);
    if (m.mode !== "ended") throw new Error(m.mode);
    expect(m.options.map((o) => o.intent)).toEqual([{ kind: "continue" }]);
    expect(defaultIntent(m)).toEqual({ kind: "continue" });
  });

  it("is only for a chat, its current reply, and only while something still runs", () => {
    for (const [task, run] of [
      [chat({ conversation: false, mode: "work" }), ended()],
      [chat(), ended({ holds_writer: false })],
      [chat(), ended({ run_id: "r-older" })],
      [chat({ state: "failed" }), ended({ state: "failed" })],
      [chat({ state: "interrupted" }), ended({ state: "interrupted" })],
    ] as const) {
      expect(repliesAfterHelpers(task, run)).toBe(false);
      const m = mode(task, run);
      if (m.mode !== "ended") throw new Error(m.mode);
      expect(m.options[0]!.intent).toEqual({ kind: "continue" });
    }
  });
});

describe("a message to a chat whose agent stays on for its helpers", () => {
  const helper = { child_id: "h-1", native_ref: "h-1", label: "Check the docs", lifetime: "in_process", state: "active", started_at: now, ended_at: null, provenance: "native" } as Run["children"][number];
  const own = { harness: "claude_code", model: "sonnet", effort: "high" } as const;
  const task = chat(own);
  const run = ended({ harness: "claude_code", requested_model: "sonnet", requested_effort: "high", children: [helper] });

  it("is answered now unless it changes the agent, model or effort", () => {
    expect(repliesBeside(task, run)).toBe("now");
    expect(repliesBeside(task, run, own)).toBe("now");
    for (const change of [{ harness: "codex" as const }, { model: "opus" }, { effort: "low" as const }, { model: null }])
      expect(repliesBeside(task, run, { ...own, ...change })).toBe("changes");
  });

  it("is held as before for an agent that doesn't stay on, or with no helper known to run", () => {
    expect(repliesBeside(chat({ ...own, harness: "codex" }), { ...run, harness: "codex" })).toBeNull();
    expect(repliesBeside(task, { ...run, children: [] })).toBeNull();
    expect(repliesBeside(task, { ...run, children: [{ ...helper, state: "unknown" }] })).toBeNull();
    expect(repliesBeside(chat({ ...own, conversation: false }), run)).toBeNull();
  });

  it("says what happens to it, and why when it waits", () => {
    const detail = (beside: ReturnType<typeof repliesBeside>) => {
      const m = composerMode(task, run, claude, null, "api", false, undefined, true, beside);
      if (m.mode !== "ended") throw new Error(m.mode);
      expect(m.options.map((o) => o.intent)).toEqual([{ kind: "message", delivery: "next_turn" }]);
      return m.options[0]!.detail;
    };
    expect(detail("now")).toBe("Claude Code replies now. What its last reply started keeps running.");
    expect(detail("changes")).toMatch(/A different agent, model or effort needs a fresh start, so your message is held until .*, then Claude Code replies\.$/);
    expect(detail(null)).not.toContain("fresh start");
  });
});

describe("whether a chat is still the one a reply was written to", () => {
  const seen = chat({ revision: 7, access: { projects: [], folders: ["/a", "/b"] } as unknown as Task["access"] });

  it("is, when only its version, time, name and the lines beside it moved", () => {
    expect(sameChat(seen, { ...seen, revision: 9, updated_at: seen.updated_at + 5, status_line: "A helper finished", attention_count: 2, title: "Renamed" })).toBe(true);
    // The same access, as another copy with its keys in another order.
    expect(sameChat(seen, { ...seen, revision: 8, access: { folders: ["/a", "/b"], projects: [] } as unknown as Task["access"] })).toBe(true);
  });

  it("isn't, once the turn, the agent or what it may do has changed", () => {
    for (const change of [
      { state: "working" }, { current_run: "r-late" }, { harness: "codex" }, { model: "another" }, { effort: "low" }, { mode: "work" },
      { access: { projects: [], folders: ["/a"] } }, { project_id: "p-other" }, { checking: { since: 1 } },
    ] as unknown as Partial<Task>[]) expect(sameChat(seen, { ...seen, revision: 8, ...change })).toBe(false);
  });

  it("isn't, when the computer reports something this app doesn't know of", () => {
    expect(sameChat(seen, { ...seen, revision: 8, something_new: true } as Task)).toBe(false);
    expect(sameChat({ ...seen, something_new: true } as Task, { ...seen, revision: 8 })).toBe(false);
  });
});

describe("in Chat", () => {
  let app: App;
  const tick = (ms = 1500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  beforeEach(async () => {
    localStorage.clear(); vi.useFakeTimers();
    vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () { this.open = false; };
    const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
    appLock(platform).accept(unavailableLock);
    const session = new HostSession(profile.profileId, platform.control(profile.profileId));
    app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
    session.start(); await tick(900);
    app.ui.selectProject(ids.pTide);
    await tick(100);
    const route = { screen: "talk" as const };
    render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /><Toasts /></RouteProvider></AppProvider>);
    await tick(100);
  });
  afterEach(() => { cleanup(); stopStore(app.session).dispose(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

  const host = () => window.__sim!.host;
  const composer = () => screen.getAllByRole("textbox").at(-1)!;
  const onHost = (taskId: string) => host().tasks.find((t) => t.task_id === taskId)!;
  const onPhone = (taskId: string) => app.session.state.get().tasks[taskId]!;
  /** What the phone asked of the chat, with the version each request named. */
  const asked = (command: { mock: { calls: unknown[][] } }, taskId: string) => command.mock.calls
    .map(([body, options]) => ({ body: body as Command, expected: (options as { expectedRevision?: number | null } | undefined)?.expectedRevision ?? null }))
    .filter(({ body }) => (body.command === "resume_task" || body.command === "send_message") && body.task_id === taskId);

  /** A new chat whose first reply has ended. */
  async function begin(): Promise<string> {
    fireEvent.click(screen.getByRole("button", { name: "New conversation" }));
    await tick(100);
    fireEvent.change(composer(), { target: { value: "How does the rate limiter decide when to back off?" } });
    fireEvent.click(screen.getByRole("button", { name: "Start conversation" }));
    await tick(4000);
    const taskId = app.ui.get().taskByProject[ids.pTide]!;
    expect(onPhone(taskId)).toMatchObject({ conversation: true, state: "completed" });
    return taskId;
  }

  /** As the computer reports a reply that ended while what it started still runs. */
  async function leaveRunning(taskId: string, what: Partial<Run> = { holds_writer: true }) {
    const run = host().runs.find((r) => r.run_id === onHost(taskId).current_run)!;
    expect(run).toMatchObject({ state: "completed" });
    Object.assign(run, what);
    host().emit({ type: "run_upserted", run });
    await tick(100);
  }

  /** The computer's copy of the chat moves on before the phone has heard of it. */
  function movesOn(taskId: string, change: Partial<Task> = {}) {
    const all = host().tasks;
    const i = all.findIndex((t) => t.task_id === taskId);
    all[i] = { ...all[i]!, ...change, revision: all[i]!.revision + 1 };
  }

  const reply = (taskId: string, text: string, seen = onPhone(taskId)) => send(app, {
    projectId: ids.pTide, draftTaskId: taskId, text, annotationId: null, label: "Send", expectedRevision: seen.revision, seen,
    build: () => ({ command: "resume_task", task_id: taskId, text }),
  }, () => {});

  it("holds a reply sent while helpers finish, and Stop withdraws it", async () => {
    const taskId = await begin();
    await leaveRunning(taskId);
    const command = vi.spyOn(app.session, "command");
    expect(screen.getByRole("textbox", { name: /^Reply to / })).toBe(composer());
    fireEvent.change(composer(), { target: { value: "Also check the retry path." } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick(1000);
    expect(asked(command, taskId)).toEqual([{ expected: null,
      body: expect.objectContaining({ command: "send_message", text: "Also check the retry path.", delivery: "next_turn" }) }]);
    expect(screen.getByText("Held until helpers finish")).toBeTruthy();
    expect(screen.getByText("Also check the retry path.")).toBeTruthy();
    expect(screen.queryByText(/not sent/i)).toBeNull();
    expect((composer() as HTMLTextAreaElement).value).toBe("");
    // The reply's own turn has not started: the helpers still hold the chat.
    expect(onHost(taskId).state).toBe("completed");

    void app.session.command({ command: "stop_task", task_id: taskId }, { label: "Stop" });
    await tick(1500);
    expect(screen.getByText("Withdrawn by Stop · not sent")).toBeTruthy();
    expect(screen.queryByText("Held until helpers finish")).toBeNull();
  });

  it("says what a held reply waits for when that isn't known to be helpers", async () => {
    const taskId = await begin();
    await leaveRunning(taskId, { cleanup_pending: true });
    fireEvent.change(composer(), { target: { value: "And the tests." } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick(1000);
    expect(screen.getByText("Held until what the last reply started ends")).toBeTruthy();
  });

  /** A helper the last reply started, still at work. */
  const helping = (): Partial<Run> => ({ holds_writer: true, cleanup_pending: true, children: [{ child_id: "h-1", native_ref: "h-1", label: "Check the docs",
    lifetime: "in_process", state: "active", started_at: Date.now(), ended_at: null, provenance: "native" }] as Run["children"] });
  const write = (text: string) => {
    fireEvent.change(composer(), { target: { value: text } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
  };
  const without = (feature: string) => act(() => app.session.state.set((s) => ({ ...s, capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter((f) => f !== feature) } })));

  it("has a message answered at once while the helpers go on", async () => {
    const taskId = await begin();
    await leaveRunning(taskId, helping());
    const run = onHost(taskId).current_run!;
    const replies = () => app.session.state.get().timelines[taskId]!.items.filter((i) => i.item.kind === "agent_message").length;
    const before = replies();
    write("How far are you?");
    await tick(300);
    expect(screen.getByText("How far are you?")).toBeTruthy();
    expect(screen.queryByText(/^Held until/)).toBeNull();
    await tick(700);
    expect(onPhone(taskId)).toMatchObject({ state: "working", current_run: run });
    expect(screen.queryByText(/^Held until/)).toBeNull();
    // The agent is at work as in any turn: Stop is there.
    expect(screen.getAllByRole("button", { name: /^Stop/ }).length).toBeGreaterThan(0);
    await tick(8000);
    expect(replies()).toBe(before + 1);
    expect(onPhone(taskId)).toMatchObject({ state: "completed", current_run: run });
    expect(app.session.state.get().runs[run]!.children).toMatchObject([{ child_id: "h-1", state: "active" }]);
    expect(screen.queryByText(/^Held until|not sent/i)).toBeNull();
    // And the next one the same way.
    write("And now?");
    await tick(9000);
    expect(replies()).toBe(before + 2);
  });

  it("has the message answer what the turn asked, and keeps what it suggested", async () => {
    const taskId = await begin();
    const was = host().runs.find((r) => r.run_id === onHost(taskId).current_run)!;
    await leaveRunning(taskId, { ...helping(), outcome: { ...was.outcome!, report: { status: "needs_you", questions: ["Shall I publish it?"], remaining: ["Publish it."],
      new_work: [{ title: "Copy the settings", brief: "Copy the settings.", mode: "work" }] } } });
    write("Yes, publish it.");
    await tick(1000);
    const { runs, timelines } = app.session.state.get();
    const run = runs[was.run_id]!;
    const message = timelines[taskId]!.items.find((i) => i.item.kind === "user_message" && i.item.text === "Yes, publish it.")!;
    expect(run.answered_by).toBe(message.seq);
    expect(run.outcome!.report).toMatchObject({ status: "done", questions: [], remaining: [], new_work: [{ title: "Copy the settings" }] });
  });

  it("says a message that changes the model waits, and holds it", async () => {
    const taskId = await begin();
    await leaveRunning(taskId, helping());
    const run = host().runs.find((r) => r.run_id === onHost(taskId).current_run)!;
    // As if the composer's choice had moved on from what the agent runs.
    Object.assign(run, { requested_model: "another" });
    host().emit({ type: "run_upserted", run });
    await tick(100);
    write("Use this one instead.");
    await tick(1000);
    expect(screen.getAllByText("A different model needs a fresh start, so this waits for the helpers to finish.").length).toBeGreaterThan(0);
    expect(onHost(taskId).state).toBe("completed");
    expect(screen.getByText("Held until “Check the docs” ends")).toBeTruthy();
  });

  it("still says Held on a computer that keeps the message for the helpers' end", async () => {
    const taskId = await begin();
    host().host.capabilities.features = host().host.capabilities.features.filter((f) => f !== CHAT_REPLY_BESIDE_FEATURE);
    await without(CHAT_REPLY_BESIDE_FEATURE);
    await leaveRunning(taskId, helping());
    write("How far are you?");
    await tick(1000);
    expect(screen.getByText("Held until “Check the docs” ends")).toBeTruthy();
    expect(onHost(taskId).state).toBe("completed");
  });

  it("names the command a held reply waits for, and shows it", async () => {
    const taskId = await begin();
    host().host.capabilities.features = host().host.capabilities.features.filter((f) => f !== CHAT_REPLY_BESIDE_FEATURE);
    await without(CHAT_REPLY_BESIDE_FEATURE);
    await leaveRunning(taskId, { holds_writer: true, cleanup_pending: true, children: [{ child_id: "left-1", native_ref: "left-1", label: "Serve the preview",
      lifetime: "separate_process", state: "active", started_at: Date.now(), ended_at: null, provenance: "native", stop: { state: "available" } }] });
    fireEvent.change(composer(), { target: { value: "And the tests." } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick(1000);
    expect(screen.getByText("Held until “Serve the preview” ends")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Show what is still running" }));
    const sheet = within(screen.getByRole("dialog", { name: "Still running" }));
    expect(sheet.getByText(/Your message waits until it ends\./)).toBeTruthy();
    expect(sheet.getByRole("button", { name: "Stop command · Serve the preview" })).toBeTruthy();
  });

  it("replies as before on a computer that doesn't hold the message", async () => {
    const taskId = await begin();
    act(() => app.session.state.set((s) => ({ ...s, capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter((f) => f !== CHAT_REPLY_HELD_FEATURE) } })));
    await leaveRunning(taskId);
    const command = vi.spyOn(app.session, "command");
    fireEvent.change(composer(), { target: { value: "Also check the retry path." } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick(1000);
    expect(asked(command, taskId).map(({ body }) => body.command)).toEqual(["resume_task"]);
  });

  it("the computer holds only a chat's message for its next turn", async () => {
    const taskId = await begin();
    await leaveRunning(taskId);
    const refusal = async (text: string, delivery: "steer" | "next_turn") => {
      const answer = app.session.command({ command: "send_message", task_id: taskId, text, bundle: null, delivery }, { label: "Send" }).then(() => null, (e: unknown) => e);
      await tick(600);
      return answer;
    };
    expect(await refusal("Now.", "steer")).toMatchObject({ error: { code: "conflict", message: "Task has no running turn" } });
    // Once nothing of the reply is left running, the next message is a new turn.
    await leaveRunning(taskId, { holds_writer: false });
    expect(await refusal("Later.", "next_turn")).toMatchObject({ error: { code: "conflict", message: "Task has no running turn" } });
  });

  it("sends a reply again when the chat was only a version ahead of the phone", async () => {
    const taskId = await begin();
    const seen = onPhone(taskId);
    movesOn(taskId, { status_line: "A helper finished" });
    const command = vi.spyOn(app.session, "command");
    fireEvent.change(composer(), { target: { value: "Thanks. Tell me more about that." } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick(4000);
    const sent = asked(command, taskId);
    expect(sent.map(({ body, expected }) => [body.command, expected])).toEqual([["resume_task", seen.revision], ["resume_task", seen.revision + 1]]);
    expect(sent[1]!.body).toEqual(sent[0]!.body);
    // Each goes under its own id: the computer has refused the first.
    const idsUsed = command.mock.calls.map(([, o]) => (o as { commandId?: string }).commandId).filter(Boolean);
    expect(new Set(idsUsed).size).toBe(idsUsed.length);
    expect(screen.queryByText(/not sent/i)).toBeNull();
    expect(screen.getByText("Thanks. Tell me more about that.")).toBeTruthy();
    expect((composer() as HTMLTextAreaElement).value).toBe("");
    expect(app.ui.draft(ids.pTide, taskId)?.attempt ?? null).toBeNull();
    expect(onHost(taskId).current_run).not.toBe(seen.current_run);
  });

  it("gives a reply back, in a chat's words, when the chat itself changed", async () => {
    const taskId = await begin();
    app.ui.saveDraft(ids.pTide, taskId, { text: "Thanks. Tell me more about that." });
    movesOn(taskId, { state: "working", current_run: "r-late" });
    const command = vi.spyOn(app.session, "command");
    const out = reply(taskId, "Thanks. Tell me more about that.");
    await tick(2000);
    const result = await out;
    expect(asked(command, taskId)).toHaveLength(1);
    if (result.ok) throw new Error("sent");
    expect(result.attempt.phase).toBe("rejected");
    expect(result.attempt.detail).toMatch(/^This chat changed before your message arrived, so it was not sent\. /);
    expect(result.attempt.detail).toContain("A new reply started in the meantime.");
    expect(result.attempt.detail).toMatch(/ Check the chat, then send it again\.$/);
    expect(result.attempt.detail).not.toMatch(/task|Continue/);
    expect(app.ui.draft(ids.pTide, taskId)?.text).toBe("Thanks. Tell me more about that.");
  });

  it("stops sending again when the chat's version keeps moving", async () => {
    const taskId = await begin();
    const real = host().command.bind(host());
    vi.spyOn(host(), "command").mockImplementation((...args) => { movesOn(taskId); return real(...args); });
    const command = vi.spyOn(app.session, "command");
    const out = reply(taskId, "Thanks.");
    await tick(4000);
    const result = await out;
    expect(asked(command, taskId)).toHaveLength(3);
    if (result.ok) throw new Error("sent");
    expect(result.attempt.detail).toBe("This chat changed before your message arrived, so it was not sent. Check the chat, then send it again.");
  });

  it("never sends a task's Continue again by itself", async () => {
    const taskId = host().tasks.find((t) => !t.conversation && t.state === "completed" && (t.mode ?? "work") === "work")!.task_id;
    const seen = onPhone(taskId);
    movesOn(taskId);
    const command = vi.spyOn(app.session, "command");
    // Even handed the task as seen: only a chat's reply is sent again.
    const out = reply(taskId, "Carry on.", seen);
    await tick(2000);
    const result = await out;
    expect(asked(command, taskId)).toHaveLength(1);
    if (result.ok) throw new Error("sent");
    expect(result.attempt.detail).toMatch(/^The task changed\. Your message was not sent\. .*Review the task before choosing Continue again\.$/);
  });
});
