// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { SurfaceActive } from "../../design/surface";
import { allGrants } from "../../dev/sim/host";
import * as fx from "../../dev/sim/scenario";
import type { FeedbackDevice, FeedbackRecording } from "../../host/feedback";
import type { Platform } from "../../host/link";
import { FeedbackSendError, sendFeedback, transcribeFeedback } from "../../host/sendFeedback";
import { HostSession } from "../../host/session";
import type { ReadinessReport, SpeechSegment, Task } from "../../protocol/types";
import { PaneContext } from "../../shell/pane";
import { PreviewCard, type PreviewQuestions } from "../control/Previews";
import { previewDrafts } from "../control/previewDrafts";
import { CHAT_AGENT_SWITCH_FEATURE } from "../talk/conversation";
import { FeedbackProvider, RecordVideo, type LeaveGuard } from "./RecordVideo";

// Keep the real frame count and error classification. Only the computer and
// phone are simulated. There is never access to a screen, microphone or file.
vi.mock("../../host/sendFeedback", async original => ({
  ...await original<typeof import("../../host/sendFeedback")>(),
  sendFeedback: vi.fn(), transcribeFeedback: vi.fn(),
}));
const projectId = fx.ids.pTide;
const preview = { preview_id: "demo", project_id: projectId, label: "Demo", url: "http://localhost:3000", reachable: true, checked_at: 1 };
const clip: FeedbackRecording = {
  id: "clip", startedAtMs: 123456, width: 720, height: 1280, durationMs: 25_000, videoBytes: 2_000_000,
  videoSha256: "a".repeat(64), voiceBytes: 80_000,
  frames: Array.from({ length: 24 }, (_, i) => ({ atMs: 1000 * i, width: 720, height: 1280, bytes: 100 })),
};
const words: SpeechSegment[] = [{ segment_id: "intro", start_ms: 0, end_ms: 500, text: "Watch the corner", revision: 1, is_final: true }];
const readiness: ReadinessReport = { checked_at: 1, checks: [{ area: "speech", label: "Speech", status: "passed", detail: null, remedy: null }] };
const chat: Task = {
  ...fx.tasks(100)[0]!, project_id: projectId, state: "completed", task_id: "chat", title: "Review chat",
  conversation: true, mode: "ask", current_run: null, harness: "claude_code", model: "claude-opus-5-5",
};
const task: Task = { ...chat, task_id: "task", title: "Fix layout", conversation: false, state: "working", harness: "codex", model: "gpt-6-astra" };
let app: App, device: FeedbackDevice;
let finish: (recording?: FeedbackRecording | Error) => void;
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = async (name: string) => { await act(async () => { fireEvent.click(button(name)); }); };
const recipient = () => screen.getByRole<HTMLSelectElement>("combobox", { name: "Send to" });
const note = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Note (optional)" });
const record = () => screen.queryByRole("button", { name: "Record video" });
const wrapper = ({ locked = false, split = false, visible = true, fromChat = true } = {}, ask?: PreviewQuestions, guard?: LeaveGuard) =>
  <AppProvider app={app}><PaneContext.Provider value={{ active: true, visible: true, split, id: "one", width: 360, height: 720, root: null }}>
    <FeedbackProvider locked={locked} guard={guard}><SurfaceActive.Provider value={visible}>
      <RecordVideo taskId={chat.task_id} />
      <PreviewCard preview={preview} ask={ask} feedbackChatId={fromChat ? chat.task_id : undefined} />
    </SurfaceActive.Provider></FeedbackProvider>
  </PaneContext.Provider></AppProvider>;

beforeEach(() => {
  localStorage.clear();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.spyOn(previewDrafts, "list").mockResolvedValue([]);
  const session = new HostSession("recording", { connect() {}, disconnect() {}, send: () => false, listen: () => () => {} });
  session.link.set({ state: "online", since: 1 });
  const capabilities = fx.capabilities();
  capabilities.features.push("recorded_feedback_v1", CHAT_AGENT_SWITCH_FEATURE);
  const harnesses = fx.harnesses.map(h => ({ ...h, models: h.models.map(m => ({ ...m,
    input_modalities: h.kind === "codex" ? m.is_default ? ["text", "image", "audio"] : ["text"] : [],
  })) }));
  session.state.set(s => ({ ...s, caughtUp: true, grants: allGrants, capabilities, harnesses, readiness,
    projects: Object.fromEntries(fx.projects(100).map(p => [p.project_id, { ...p, active_writer: null }])),
    tasks: { chat, task,
      hidden: { ...task, task_id: "hidden", title: "Text only", model: "gpt-6-mini" },
      other: { ...chat, task_id: "other", project_id: "elsewhere", title: "Other project" },
      old: { ...task, task_id: "old", state: "archived", title: "Archived" },
    },
  }));
  vi.spyOn(session, "command").mockResolvedValue({ command_id: "check", status: "accepted", seq: 1, error: null,
    result: { kind: "preview_registered", preview_id: preview.preview_id } });
  device = { record: vi.fn(), stop: vi.fn(), play: vi.fn(), read: vi.fn(), discard: vi.fn() };
  const open: NonNullable<Platform["preview"]> = async (_profile, _id, _url, _change, _task, _ask, receive) => ({
    close: vi.fn(), show: () => new Promise(resolve => {
      finish = result => { if (result) receive?.(result); resolve([]); };
    }),
  });
  app = {
    session, ui: new UiStore("recording"), profiles: [], switchTo() {}, pairAnother() {}, async rename() {}, forget: async () => {},
    profile: { profileId: "recording", hostId: "host", name: "Computer", deviceId: "phone", addresses: [], certSha256: "", pairedAt: 0 },
    platform: { kind: "native", preview: vi.fn(open), feedback: device, recordedSpeech: vi.fn() } as unknown as Platform,
  };
  app.ui.selectTask(projectId, task.task_id);
});
afterEach(() => {
  cleanup(); app.session.stop(); app.ui.persistNow(); vi.restoreAllMocks(); vi.resetAllMocks();
});

async function review(recording = clip, beforeStop?: () => void) {
  const view = render(wrapper());
  await click("Open Demo");
  expect(app.platform.preview).toHaveBeenCalledWith("recording", "demo", preview.url + "/", expect.any(Function), "chat", undefined, expect.any(Function), false);
  if (beforeStop) act(beforeStop);
  await act(async () => finish(recording));
  await screen.findByRole("dialog", { name: "Review recording" });
  return view;
}

it("requires a visible single pane, native support, both grants and the host feature; scripts cannot start recording", async () => {
  const { rerender } = render(wrapper());
  expect(record()).toBeTruthy();
  await click("Record video");
  expect(device.record).not.toHaveBeenCalled();
  for (const flags of [{ split: true }, { visible: false }, { locked: true }]) {
    rerender(wrapper(flags));
    expect(record()).toBeNull();
  }
  rerender(wrapper());
  act(() => app.ui.push({ screen: "annotate", annotationId: "private", handBack: { targetId: "screen", runId: "run" } }));
  expect(record()).toBeNull();
  act(() => app.ui.back());
  expect(record()).toBeTruthy();
  app.platform.feedback = undefined;
  rerender(wrapper());
  expect(record()).toBeNull();
  app.platform.feedback = device;
  rerender(wrapper());
  expect(record()).toBeTruthy();
  for (const grants of [{ ...allGrants, tasks: false }, { ...allGrants, transfers: false }]) {
    act(() => app.session.state.set(s => ({ ...s, grants })));
    expect(record()).toBeNull();
  }
  act(() => app.session.state.set(s => ({ ...s, grants: allGrants, capabilities: fx.capabilities() })));
  expect(record()).toBeNull();
  await click("Open Demo");
  expect(vi.mocked(app.platform.preview!).mock.calls[0]?.[6]).toBeUndefined();
  await act(async () => finish());
});

it("reviews a silent preview against the original chat after navigation, not the active task, and confirms discard", async () => {
  await review({ ...clip, voiceBytes: 0 }, () => app.ui.selectProject("elsewhere"));
  expect(recipient().value).toBe("chat");
  expect(within(recipient()).getAllByRole("option").map(o => o.textContent)).toEqual(expect.arrayContaining(["Chat · Review chat", "Task · Fix layout"]));
  expect(recipient().options).toHaveLength(3);
  expect(screen.getByText("Silent")).toBeTruthy();
  expect(screen.getByText(/gets 20 pictures with timestamps/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Record again" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Transcribe" })).toBeNull();
  expect(button("Send").disabled).toBe(false);
  await click("Play recording");
  expect(device.play).toHaveBeenCalledExactlyOnceWith(clip.id);
  await click("Discard");
  expect(device.discard).not.toHaveBeenCalled();
  await click("Keep reviewing");
  await click("Close");
  await click("Discard");
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
  expect(sendFeedback).not.toHaveBeenCalled();
});

it("transcribes only on request, shows precise timestamps and sends the reviewed transcript and note", async () => {
  vi.mocked(transcribeFeedback).mockResolvedValue(words);
  await review();
  expect(transcribeFeedback).not.toHaveBeenCalled();
  expect(button("Send").disabled).toBe(true);
  await click("Record again");
  expect(app.platform.preview).toHaveBeenCalledTimes(1);
  await click("Transcribe");
  expect(transcribeFeedback).toHaveBeenCalledExactlyOnceWith(app, clip, expect.any(AbortSignal));
  expect(screen.getByText("0:00.00")).toBeTruthy();
  expect(screen.getByText(/Watch the corner/)).toBeTruthy();
  await click("Remove transcript");
  expect(button("Send").disabled).toBe(true);
  await click("Transcribe");
  fireEvent.change(note(), { target: { value: "  See the first tap  " } });
  await click("Send");
  expect(sendFeedback).toHaveBeenCalledExactlyOnceWith(app, clip, expect.objectContaining({ task: chat, audio: false, note: "See the first tap", transcript: words }));
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
});

it("changes the picture count and voice choice with the selected destination, even after a transfer error", async () => {
  vi.mocked(sendFeedback).mockRejectedValueOnce(new Error("Computer disconnected"));
  await review();
  fireEvent.change(recipient(), { target: { value: "task" } });
  expect(screen.getByText(/gets 24 pictures with timestamps, your voice/)).toBeTruthy();
  expect(screen.getByText(/after this turn/)).toBeTruthy();
  expect(screen.getByText(/saves the full video with sound/)).toBeTruthy();
  await click("Send");
  expect(screen.getByText("Computer disconnected")).toBeTruthy();
  expect(device.discard).not.toHaveBeenCalled();
  fireEvent.change(recipient(), { target: { value: "chat" } });
  expect(button("Send").disabled).toBe(true);
  fireEvent.change(recipient(), { target: { value: "task" } });
  await click("Send");
  expect(sendFeedback).toHaveBeenLastCalledWith(app, clip, expect.objectContaining({ task, audio: true, transcript: [] }));
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
});

it("honours a pending Chat model switch without spending the composer's draft", async () => {
  const agent = { harness: "codex" as const, model: "gpt-6-astra", effort: "high" };
  app.ui.saveDraft(projectId, "chat", { text: "Unsent note", agent });
  await review();
  expect(screen.getByText("GPT-6-Astra")).toBeTruthy();
  await click("Send");
  expect(sendFeedback).toHaveBeenCalledExactlyOnceWith(app, clip, expect.objectContaining({ choice: agent, audio: true, note: "" }));
  expect(app.ui.draft(projectId, "chat")?.text).toBe("Unsent note");
});

it("requires a deliberate choice to omit speech after cancellation, failure or no words", async () => {
  vi.mocked(transcribeFeedback)
    .mockImplementationOnce((_app, _clip, signal) => new Promise(resolve => signal!.addEventListener("abort", () => resolve(words))))
    .mockRejectedValueOnce(new Error("No speech service"))
    .mockResolvedValueOnce([]);
  await review();
  await click("Transcribe");
  await click("Cancel transcription");
  expect(screen.queryByText(/Watch the corner/)).toBeNull();
  await click("Transcribe");
  expect(screen.getByText("No speech service")).toBeTruthy();
  expect(button("Send").disabled).toBe(true);
  await click("Transcribe");
  expect(screen.getByText(/No speech was found/)).toBeTruthy();
  fireEvent.click(screen.getByRole("checkbox", { name: /without a transcript/ }));
  expect(button("Send").disabled).toBe(false);
  await click("Send");
  expect(sendFeedback).toHaveBeenCalledExactlyOnceWith(app, clip, expect.objectContaining({ audio: false, transcript: [] }));
});

it("checks speech readiness and keeps the recording and note while visiting voice setup", async () => {
  app.session.state.set(s => ({ ...s, readiness: { ...readiness, checks: [{ ...readiness.checks[0]!, status: "failed" }] } }));
  await review();
  expect(screen.getByText(/won’t hear or read/)).toBeTruthy();
  expect(button("Send").disabled).toBe(true);
  fireEvent.change(note(), { target: { value: "Before setup" } });
  await click("Set up local speech");
  expect(app.ui.route()).toEqual({ screen: "settings", section: "settings-voice" });
  expect(screen.queryByRole("dialog")).toBeNull();
  act(() => { app.session.state.set(s => ({ ...s, readiness })); app.ui.back(); });
  expect(note().value).toBe("Before setup");
  expect(button("Transcribe").disabled).toBe(false);
  expect(device.discard).not.toHaveBeenCalled();
});

it("never silently redirects a deleted destination and rechecks permissions before sending", async () => {
  const { rerender } = await review({ ...clip, voiceBytes: 0 });
  rerender(wrapper({ locked: true }));
  expect(screen.queryByRole("dialog")).toBeNull();
  rerender(wrapper());
  act(() => app.session.state.set(s => ({ ...s, tasks: { task } })));
  expect(recipient().value).toBe("");
  expect(button("Send").disabled).toBe(true);
  fireEvent.change(recipient(), { target: { value: "task" } });
  expect(button("Send").disabled).toBe(false);
  act(() => app.session.state.set(s => ({ ...s, grants: { ...allGrants, tasks: false } })));
  expect(button("Send").disabled).toBe(true);
  expect(device.discard).not.toHaveBeenCalled();
});

it("keeps the original unconfirmed message available when the destination disappears", async () => {
  vi.mocked(sendFeedback).mockRejectedValueOnce(new FeedbackSendError("Disconnected", false, true));
  await review({ ...clip, voiceBytes: 0 });
  fireEvent.change(note(), { target: { value: "See the last tap" } });
  await click("Send");
  expect(screen.getByText(/may already have received/)).toBeTruthy();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByRole("button", { name: "Record again" })).toBeNull();
  await click("Discard");
  expect(screen.getByText(/may already have arrived/)).toBeTruthy();
  await click("Keep reviewing");
  act(() => app.session.state.set(s => ({ ...s, tasks: {} })));
  await click("Retry original message");
  const [first, next] = vi.mocked(sendFeedback).mock.calls;
  expect(next?.[2]).toBe(first?.[2]);
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
});

it("restores the original note after an unconfirmed message is definitively refused", async () => {
  vi.mocked(sendFeedback).mockRejectedValueOnce(new FeedbackSendError("Disconnected", false, true))
    .mockRejectedValueOnce(new FeedbackSendError("The chat changed", false));
  await review({ ...clip, voiceBytes: 0 });
  fireEvent.change(note(), { target: { value: "Watch this" } });
  await click("Send");
  await click("Retry original message");
  expect(note().value).toBe("Watch this");
  expect(recipient().disabled).toBe(false);
});

it("keeps cancellation available when the selected chat disappears during transcription", async () => {
  vi.mocked(transcribeFeedback).mockImplementationOnce((_app, _clip, signal) => new Promise(resolve => {
    signal!.addEventListener("abort", () => resolve([]));
  }));
  await review();
  await click("Transcribe");
  act(() => app.session.state.set(s => ({ ...s, tasks: {} })));
  await click("Cancel transcription");
  expect(button("Discard").disabled).toBe(false);
});

it("retries only the original video save after message acceptance, even if the recipient disappears", async () => {
  vi.mocked(sendFeedback).mockRejectedValueOnce(new FeedbackSendError("Storage is full", true));
  await review({ ...clip, voiceBytes: 0 });
  await click("Send");
  expect(screen.getByText(/Retrying won’t send another message/)).toBeTruthy();
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByRole("button", { name: "Record again" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
  expect(device.discard).not.toHaveBeenCalled();
  act(() => app.session.state.set(s => ({ ...s, tasks: {} })));
  await click("Retry saving video");
  const [initial, retry] = vi.mocked(sendFeedback).mock.calls;
  expect(retry?.[1]).toBe(initial?.[1]);
  expect(retry?.[2]).toBe(initial?.[2]);
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
});

it("closes a live native recorder when transfer access is withdrawn", async () => {
  const close = vi.fn();
  vi.mocked(app.platform.preview!).mockResolvedValueOnce({
    close, show: () => new Promise(resolve => { finish = () => resolve([]); }),
  });
  render(wrapper());
  await click("Open Demo");
  expect(close).not.toHaveBeenCalled();
  act(() => app.session.state.set(s => ({ ...s, grants: { ...allGrants, transfers: false } })));
  expect(close).toHaveBeenCalledOnce();
  await act(async () => finish());
});

it("keeps submitted preview answers when the same dismissal also returns a recording", async () => {
  const picked = [{ labels: [], own: "Keep the smaller button" }];
  const ask = { questions: [{ question: "Which?", options: [] }], picked, onSubmit: vi.fn(), onPicked: vi.fn() };
  vi.mocked(app.platform.preview!).mockImplementationOnce(async (_profile, _id, _url, _change, _task, questions, receive) => ({
    close: vi.fn(), show: async () => { receive!(clip); questions!.answered(picked, true); return []; },
  }));
  render(wrapper({}, ask));
  await click("Open Demo");
  await screen.findByRole("dialog", { name: "Review recording" });
  expect(ask.onSubmit).toHaveBeenCalledExactlyOnceWith(picked);
});

it("does not open a recording preview after permission is lost while the private connection opens", async () => {
  const close = vi.fn(), show = vi.fn();
  let finishOpen!: () => void;
  vi.mocked(app.platform.preview!).mockImplementationOnce(() => new Promise(resolve => {
    finishOpen = () => resolve({ close, show });
  }));
  render(wrapper());
  await click("Open Demo");
  act(() => app.session.state.set(s => ({ ...s, grants: { ...allGrants, transfers: false } })));
  await act(async () => finishOpen());
  expect(close).toHaveBeenCalledOnce();
  expect(show).not.toHaveBeenCalled();
  expect(device.record).not.toHaveBeenCalled();
});


it("does not assume a model or pick an unrelated recipient in a standalone viewer", async () => {
  app.ui.selectTask(projectId, null);
  render(wrapper({ fromChat: false }));
  await click("Open Demo");
  await act(async () => finish(clip));
  await screen.findByRole("dialog", { name: "Review recording" });
  expect(recipient().value).toBe("");
  expect(button("Send").disabled).toBe(true);
  expect(screen.queryByText(/can’t hear your voice/)).toBeNull();
  fireEvent.change(recipient(), { target: { value: "task" } });
  expect(screen.getByText(/gets 24 pictures with timestamps, your voice/)).toBeTruthy();
  expect(button("Send").disabled).toBe(false);
});

it("never offers to omit speech while waiting for the computer's first speech check", async () => {
  app.session.state.set(s => ({ ...s, readiness: null }));
  let answer!: () => void;
  vi.spyOn(app.session, "query").mockImplementationOnce(() => new Promise(resolve => {
    answer = () => resolve({ kind: "readiness", report: readiness });
  }));
  await review();
  expect(screen.queryByRole("checkbox", { name: /without a transcript/ })).toBeNull();
  expect(button("Send").disabled).toBe(true);
  await act(async () => answer());
  expect(button("Transcribe").disabled).toBe(false);
  expect(button("Send").disabled).toBe(true);
});

/** Someone goes to another computer, with a recorder that asks first. */
const leaving = () => {
  const guard: LeaveGuard = { current: null }, go = vi.fn(), stay = vi.fn();
  return { guard, go, stay, to: (to: string | null = "Laptop") => { let asked = false; act(() => { asked = guard.current!({ to, go, stay }); }); return asked; } };
};

it("asks before leaving this computer loses a recording, and leaves only on Discard", async () => {
  const { guard, go, stay, to } = leaving();
  render(wrapper({}, undefined, guard));
  // Nothing recorded, so nothing to ask.
  expect(to()).toBe(false);
  await click("Open Demo");
  await act(async () => finish(clip));
  await screen.findByRole("dialog", { name: "Review recording" });
  fireEvent.change(note(), { target: { value: "See the last tap" } });
  expect(to()).toBe(true);
  expect(screen.getByText("Going to Laptop discards this recording and note. It hasn’t been sent.")).toBeTruthy();
  await click("Keep reviewing");
  expect(stay).toHaveBeenCalledOnce();
  expect(note().value).toBe("See the last tap");
  expect(device.discard).not.toHaveBeenCalled();
  expect(to(null)).toBe(true);
  expect(screen.getByText("Leaving discards this recording and note. It hasn’t been sent.")).toBeTruthy();
  expect(go).not.toHaveBeenCalled();
  await click("Discard and go");
  expect(go).toHaveBeenCalledOnce();
  expect(device.discard).toHaveBeenCalledExactlyOnceWith(clip.id);
  expect(to()).toBe(false);
});

it("finishes a recording still being made before asking, and goes on when there was none to keep", async () => {
  let ended!: (recording: FeedbackRecording | Error) => void;
  vi.mocked(device.record).mockImplementation(() => new Promise((yes, no) => { ended = r => r instanceof Error ? no(r) : yes(r); }));
  vi.mocked(device.stop).mockResolvedValue(undefined);
  // Only a person's own tap may record, and no script can make one: this
  // calls what such a tap calls.
  const tapRecord = async () => {
    const el = button("Record video") as unknown as Record<string, { onClick(e: object): void }>;
    await act(async () => { el[Object.keys(el).find(k => k.startsWith("__reactProps"))!]!.onClick({ isTrusted: true, currentTarget: el }); });
  };
  const { guard, go, to } = leaving();
  render(wrapper({}, undefined, guard));
  await tapRecord();
  expect(device.record).toHaveBeenCalledOnce();
  expect(to()).toBe(true);
  expect(device.stop).toHaveBeenCalledOnce();
  await act(async () => ended(clip));
  expect(await screen.findByText(/^Going to Laptop discards this recording/)).toBeTruthy();
  expect(go).not.toHaveBeenCalled();
  await click("Discard and go");
  expect(go).toHaveBeenCalledOnce();
  // Cancelled before there was anything to lose.
  await tapRecord();
  expect(to()).toBe(true);
  await act(async () => ended(Object.assign(new Error("Cancelled"), { name: "AbortError" })));
  expect(go).toHaveBeenCalledTimes(2);
  expect(screen.queryByRole("dialog", { name: "Review recording" })).toBeNull();
});

it("waits for a message on its way, then leaves; one that failed is asked about", async () => {
  let sent!: () => void, failed!: (e: Error) => void;
  vi.mocked(sendFeedback).mockImplementation(() => new Promise((yes, no) => { sent = () => yes(undefined as never); failed = no; }));
  const { guard, go, to } = leaving();
  render(wrapper({}, undefined, guard));
  await click("Open Demo");
  await act(async () => finish({ ...clip, voiceBytes: 0 }));
  await screen.findByRole("dialog", { name: "Review recording" });
  await click("Send");
  expect(to()).toBe(true);
  expect(screen.getByText(/Laptop opens once it’s sent\./)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Discard and go" })).toBeNull();
  await act(async () => failed(new Error("Computer disconnected")));
  expect(screen.getByText("Computer disconnected")).toBeTruthy();
  expect(button("Discard and go")).toBeTruthy();
  expect(go).not.toHaveBeenCalled();
  await click("Keep reviewing");
  await click("Send");
  expect(to()).toBe(true);
  await act(async () => sent());
  expect(go).toHaveBeenCalledOnce();
});
