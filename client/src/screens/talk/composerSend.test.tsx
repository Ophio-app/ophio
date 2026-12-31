// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { JOURNAL_WAIT_MS } from "../../host/commandResult";
import { CommandError, HostSession, NotConnectedError } from "../../host/session";
import type { CommandReceipt } from "../../protocol/types";
import { applyEvent, applyTimelinePage } from "../../state/projection";
import { annotationStore, blobs } from "../../state/annotations";
import { addFiles } from "./chatFiles";
import { askChat } from "./chatRequests";
import { Transcript } from "./Transcript";
import { RouteProvider } from "../../shell/Screen";
import { Composer } from "./Composer";

let app: App;
const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(0); });
const receipt: CommandReceipt = { command_id: "accepted", status: "accepted", seq: null, result: null, error: null };

beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
  window.__sim!.host.dispose();
  const state = session.state.get();
  const project = state.projects[ids.pTide]!;
  const task = { ...state.tasks[ids.tHeaders]!, conversation: true, mode: "ask" as const, state: "interrupted" as const };
  session.state.set({ ...state, tasks: { ...state.tasks, [task.task_id]: task } });
  app.ui.selectTask(project.project_id, task.task_id);
  app.ui.saveDraft(project.project_id, task.task_id, { text: "Please continue." });
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}>
    <Composer project={project} task={task} run={state.runs[task.current_run!] ?? null} harness={state.harnesses.find(h => h.kind === task.harness)!} agent={null} />
  </RouteProvider></AppProvider>);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

function showChat(summary: boolean) {
  const { session } = app;
  const task = session.state.get().tasks[ids.tHeaders]!;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  // The same words in the history must not hide a new send.
  session.state.set(s => applyTimelinePage(s, task.task_id, [{
    seq: s.journalHead, at: Date.now(), run_id: null,
    item: { kind: "user_message", text: "Please continue.", delivery: "native_delivered", bundle: null },
  }], false));
  render(<AppProvider app={app}><Transcript task={task} summary={summary} agent="Codex" /></AppProvider>);
}

it.each([true, false])("shows a reply before dispatch, replaces it once and leaves the next message selected (Summary %s)", async summary => {
  showChat(summary);
  let accept!: (value: CommandReceipt) => void;
  const pending = new Promise<CommandReceipt>(resolve => { accept = resolve; });
  const command = vi.spyOn(app.session, "command").mockReturnValueOnce(pending);
  const field = screen.getByRole<HTMLTextAreaElement>("textbox");
  doubleTapSend();
  // No timer, transfer, outbox or network response is needed to echo the tap.
  expect(field.value).toBe("");
  expect(screen.getByText("Sending")).toBeTruthy();
  expect(screen.getAllByText("Please continue.")).toHaveLength(2);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe("Please continue.");
  await tick();
  expect(command).toHaveBeenCalledTimes(1);
  const next = "Please continue. Another thing.";
  fireEvent.change(field, { target: { value: next } });
  field.setSelectionRange(2, 5);
  const at = Date.now();
  const seq = app.session.state.get().journalHead + 1;
  act(() => app.session.state.set(s => applyEvent(s, { seq, at, source: { kind: "companion" }, provenance: "native",
    event: { type: "timeline_appended", task_id: ids.tHeaders, item: { seq, at, run_id: null, item: { kind: "user_message", text: "Please continue.", bundle: null, delivery: "host_accepted" } } } }, at)));
  expect(screen.getAllByText("Please continue.")).toHaveLength(2);
  expect(screen.queryByText("Sending")).toBeNull();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.attempt?.phase).toBe("sending");
  await act(async () => { accept(receipt); });
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(next);
  expect(field.value).toBe(next);
  expect([field.selectionStart, field.selectionEnd]).toEqual([2, 5]);
});

it("keeps an identical next message separate even if the app restarts during the send", async () => {
  let accept!: (value: CommandReceipt) => void;
  vi.spyOn(app.session, "command").mockReturnValueOnce(new Promise(resolve => { accept = resolve; }));
  const field = screen.getByRole<HTMLTextAreaElement>("textbox");
  doubleTapSend();
  await tick();
  fireEvent.change(field, { target: { value: "Temporary" } });
  fireEvent.change(field, { target: { value: "Please continue." } });
  field.setSelectionRange(3, 6);
  expect(app.ui.persistNow()).toBe(true);
  const restored = new UiStore(app.profile.profileId);
  const key = `${ids.pTide}/${ids.tHeaders}`;
  expect(restored.get().drafts[key]).toMatchObject({ text: "Please continue.", attempt: { phase: "unknown", text: "Please continue." } });
  expect(restored.get().savedDrafts[key]).toMatchObject([{ text: "Please continue." }]);
  await act(async () => { accept(receipt); });
  expect(field.value).toBe("Please continue.");
  expect([field.selectionStart, field.selectionEnd]).toEqual([3, 6]);
  expect(app.ui.get().savedDrafts[key]).toHaveLength(0);
});

it("restores a refused reply and keeps a follow-up separately, never sending both on retry", async () => {
  showChat(false);
  let refuse!: (reason: Error) => void;
  const pending = new Promise<CommandReceipt>((_, reject) => { refuse = reject; });
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt).mockReturnValueOnce(pending);
  const field = screen.getByRole<HTMLTextAreaElement>("textbox");
  doubleTapSend();
  await tick();
  fireEvent.change(field, { target: { value: "Keep this separate" } });
  await act(async () => { refuse(new CommandError({ code: "permission_denied", message: "Not allowed" }, null)); });
  expect(screen.queryByText("Sending")).toBeNull();
  expect(screen.getByText("Not sent")).toBeTruthy();
  expect(field.value).toBe("Please continue.");
  expect(screen.getByRole("button", { name: /Saved drafts/ })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick();
  expect(command.mock.calls.map(([body]) => "text" in body && body.text)).toEqual(["Please continue.", "Please continue."]);
  expect(app.ui.get().savedDrafts[`${ids.pTide}/${ids.tHeaders}`]).toMatchObject([{ text: "Keep this separate" }]);
});

it.each([true, false])("keeps a second pane's late file, markup and model with the next message (accepted %s)", async accepted => {
  const other = app.ui.fork("other");
  const projectId = ids.pTide, taskId = ids.tHeaders, key = `${projectId}/${taskId}`;
  const task = app.session.state.get().tasks[taskId]!;
  const state = app.session.state.get();
  const nextAgent = { harness: "codex", model: "next-model", effort: "high" } as const;
  const annotationId = annotationStore(app.profile.profileId).create(projectId, taskId).id;
  vi.spyOn(blobs, "put").mockResolvedValue("next-blob");
  let accept!: (receipt: CommandReceipt) => void;
  let refuse!: (reason: Error) => void;
  const pending = new Promise<CommandReceipt>((resolve, reject) => { accept = resolve; refuse = reject; });
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt).mockReturnValueOnce(pending);
  doubleTapSend();
  await tick();
  const side = render(<AppProvider app={{ ...app, ui: other }}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}>
    <Composer project={state.projects[projectId]!} task={task} run={state.runs[task.current_run!] ?? null} harness={state.harnesses.find(h => h.kind === task.harness)!} agent={null} />
  </RouteProvider></AppProvider>);
  for (const tools of screen.getAllByRole<HTMLButtonElement>("button", { name: "Message tools" })) expect(tools.disabled).toBe(true);
  expect(screen.getAllByText(/Attachments and message settings are available/)).toHaveLength(2);
  expect(screen.queryByLabelText("Images to attach")).toBeNull();
  act(() => askChat(other, taskId, "model"));
  expect(screen.queryByRole("dialog")).toBeNull();
  const field = screen.getAllByRole<HTMLTextAreaElement>("textbox")[1]!;
  fireEvent.change(field, { target: { value: "Next" } });
  // An already open picker or editor can finish even after its control locks.
  await act(async () => {
    expect(await addFiles(other, projectId, taskId, [new File(["later"], "next.txt")])).toBeNull();
    other.saveDraft(projectId, taskId, { annotationId, agent: nextAgent });
  });
  fireEvent.change(field, { target: { value: "Next, separately" } });
  const next = { text: "Next, separately", annotationId, agent: nextAgent, files: [{ name: "next.txt", blobKey: "next-blob" }] };
  expect(other.get().savedDrafts[key]).toMatchObject([next]);
  expect(app.ui.get().savedDrafts[key]).toMatchObject([next]);
  expect(app.ui.draft(projectId, taskId)?.files).toBeUndefined();
  expect(app.ui.draft(projectId, taskId)?.annotationId).toBeNull();
  await act(async () => {
    if (accepted) accept(receipt);
    else refuse(new CommandError({ code: "permission_denied", message: "Not allowed" }, null));
  });
  side.unmount();
  other.retire();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Message tools" }).disabled).toBe(false);
  if (accepted) {
    expect(app.ui.draft(projectId, taskId)).toMatchObject(next);
    expect(screen.getByText("next.txt")).toBeTruthy();
    expect(app.ui.get().savedDrafts[key]).toHaveLength(0);
  } else {
    expect(app.ui.draft(projectId, taskId)?.text).toBe("Please continue.");
    expect(app.ui.get().savedDrafts[key]).toMatchObject([next]);
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await tick();
    expect(command).toHaveBeenCalledTimes(2);
    expect(command.mock.calls[1]![0]).toEqual(command.mock.calls[0]![0]);
    expect(command.mock.calls[1]![0]).not.toHaveProperty("bundle");
    expect(app.ui.get().savedDrafts[key]).toMatchObject([next]);
  }
});

it("waits for the other pane to close an editor for the very same drawing", async () => {
  const other = app.ui.fork("editor");
  const store = annotationStore(app.profile.profileId);
  const { id } = store.create(ids.pTide, ids.tHeaders);
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt);
  act(() => {
    store.record(id, d => ({ ...d, sources: [{ key: "S1", blobKey: null, artifactId: "shot", sha256: "a".repeat(64),
      mediaType: "image/png", width: 640, height: 360, durationMs: null, origin: { kind: "phone_import", original_name: null },
      capturedAt: 1, derivedFrom: null, derivation: null }] }));
    app.ui.saveDraft(ids.pTide, ids.tHeaders, { annotationId: id });
    other.push({ screen: "annotate", annotationId: id });
  });
  doubleTapSend();
  await tick();
  expect(command).not.toHaveBeenCalled();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.annotationId).toBe(id);
  other.back();
  doubleTapSend();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Remove the markup" }).disabled).toBe(true);
  await tick();
  expect(command).toHaveBeenCalledTimes(1);
  expect(command.mock.calls[0]![0]).toHaveProperty("bundle");
  other.retire();
});

it("refuses a stale file picker that finishes saving only after the original is rejected", async () => {
  let finish!: (key: string) => void;
  vi.spyOn(blobs, "put").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const remove = vi.spyOn(blobs, "remove").mockResolvedValue(undefined);
  const files = addFiles(app.ui, ids.pTide, ids.tHeaders, [new File(["late"], "late.txt")]);
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt)
    .mockRejectedValueOnce(new CommandError({ code: "permission_denied", message: "Not allowed" }, null));
  doubleTapSend();
  await tick();
  finish("late-blob");
  expect(await files).toMatch(/Attach them again/);
  expect(remove).toHaveBeenCalledWith("late-blob");
  doubleTapSend();
  await tick();
  expect(command).toHaveBeenCalledTimes(2);
  expect(command.mock.calls[1]![0]).not.toHaveProperty("bundle");
});

function doubleTapSend() {
  const button = screen.getByRole<HTMLButtonElement>("button", { name: "Send" });
  expect(button.disabled).toBe(false);
  // Both taps reach the same rendered handler before React updates the button.
  act(() => { button.click(); button.click(); });
}

it("sends a stopped Codex conversation once for two fast taps, then allows later text", async () => {
  let accept!: (value: CommandReceipt) => void;
  const pending = new Promise<CommandReceipt>(resolve => { accept = resolve; });
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt).mockReturnValueOnce(pending);
  doubleTapSend();
  await tick();
  expect(command).toHaveBeenCalledTimes(1);
  expect(command.mock.calls[0]![0]).toMatchObject({ command: "resume_task", task_id: ids.tHeaders, text: "Please continue." });

  fireEvent.change(screen.getByRole("textbox"), { target: { value: "A later message." } });
  await act(async () => { accept(receipt); });
  expect(screen.queryByText("Not sent")).toBeNull();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "A later message.", attempt: null });

  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick();
  expect(command).toHaveBeenCalledTimes(2);
  expect(command.mock.calls[1]![0]).toMatchObject({ command: "resume_task", text: "A later message." });
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});

it("releases the fast-tap guard after failure so the kept text can be retried", async () => {
  const command = vi.spyOn(app.session, "command").mockResolvedValue(receipt).mockRejectedValueOnce(new NotConnectedError());
  doubleTapSend();
  await tick();
  expect(command).toHaveBeenCalledTimes(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "Please continue.", attempt: { phase: "not_delivered" } });

  fireEvent.click(screen.getByRole("button", { name: "Send again" }));
  await tick();
  expect(command).toHaveBeenCalledTimes(2);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});

it("keeps a sent message in the composer until the conversation has it, so it is never missing from both", async () => {
  vi.spyOn(app.session, "online", "get").mockReturnValue(true);
  const head = app.session.state.get().journalHead;
  // The computer answers before the message's own record reaches the phone.
  vi.spyOn(app.session, "command").mockResolvedValue({ ...receipt, seq: head + 2 });
  const shown = () => (app.session.state.get().timelines[ids.tHeaders]?.items ?? [])
    .some((i) => i.item.kind === "user_message" && i.item.text === "Please continue.");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick();
  expect(shown()).toBe(false);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "Please continue." });
  expect(screen.getByRole("button", { name: /^Sending to/ })).toBeTruthy();

  const at = Date.now();
  act(() => app.session.state.set((s) => applyEvent(s, { seq: head + 1, at, source: { kind: "companion" }, provenance: "native",
    event: { type: "timeline_appended", task_id: ids.tHeaders, item: { seq: head + 1, at, run_id: null, item: { kind: "user_message", text: "Please continue.", bundle: null, delivery: "host_accepted" } } } }, at)));
  await tick();
  // Still short of the answer's own place in the journal.
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "Please continue." });
  act(() => app.session.state.set((s) => applyEvent(s, { seq: head + 2, at, source: { kind: "companion" }, provenance: "native",
    event: { type: "command_progress", command_id: receipt.command_id, stage: "host_accepted", detail: null } }, at)));
  await tick();
  expect(shown()).toBe(true);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});

it("lets the sent words go if the conversation's record of them is slow, or the link drops", async () => {
  const online = vi.spyOn(app.session, "online", "get").mockReturnValue(true);
  const head = app.session.state.get().journalHead;
  vi.spyOn(app.session, "command").mockResolvedValue({ ...receipt, seq: head + 5 });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "Please continue." });
  await act(async () => { await vi.advanceTimersByTimeAsync(JOURNAL_WAIT_MS); });
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();

  app.ui.saveDraft(ids.pTide, ids.tHeaders, { text: "And then this." });
  await tick();
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: "And then this." });
  online.mockReturnValue(false);
  act(() => app.session.link.set({ ...app.session.link.get() }));
  await tick();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});
