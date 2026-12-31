// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { allGrants } from "../../dev/sim/host";
import * as fx from "../../dev/sim/scenario";
import type { Platform } from "../../host/link";
import type { LiveMedia, LiveSample, LiveSource } from "../../host/liveMedia";
import { transcribePcm } from "../../host/sendFeedback";
import { HostSession, OutcomeUnknownError } from "../../host/session";
import { upload } from "../../host/transfer";
import type { SpeechSegment, Task, TimelineBody, TimelineItem } from "../../protocol/types";
import { PaneContext } from "../../shell/pane";
import { Live } from "./Live";
import { LiveSession } from "./LiveSession";
import { blocked, current, destination, sourceProblem } from "./destination";
import { attach, pcm, selectMedia, sound, wav } from "./media";
import { replyTo, spoken } from "./reply";

vi.mock("../../host/sendFeedback", () => ({ transcribePcm: vi.fn() }));
vi.mock("../../host/transfer", () => ({ upload: vi.fn(), sha256Hex: async () => "1".repeat(64) }));
const task: Task = { ...fx.tasks(100)[0]!, task_id: "chat", conversation: true, kind: "coding", current_run: "first", state: "completed",
  harness: "codex", model: "exact-model", attention_count: 0, revision: 4, title: "Test chat" };
const sent = { kind: "live_turn", run_id: "second", message_seq: 10 } as const;
const line = (seq: number, item: TimelineBody, run_id = "second"): TimelineItem => ({ seq, at: 0, run_id, item });
const user = line(10, { kind: "user_message", text: "Why?", bundle: null, delivery: "host_accepted" });
const delivered = line(12, { kind: "delivery", message_seq: 10, state: "native_delivered" });
const answer = line(14, { kind: "agent_message", text: "**The map is offline.**", partial: false });
const ended = line(20, { kind: "run_ended", run_id: "second", state: "completed" });
const segment: SpeechSegment = { segment_id: "x", revision: 1, is_final: true, start_ms: 0, end_ms: 500, text: "Why?" };
const picture = { jpeg: "/9j/2Q==", width: 32, height: 16, source: "screen" as const, ageMs: 500 };
let app: App, live: LiveSession, active: LiveSource[], speech: string | undefined, speaking: boolean;
const sample = (): LiveSample => ({ active: [...active], speaking, hearing: false });
const device = vi.fn<LiveMedia>();
const tick = () => vi.advanceTimersByTimeAsync(301);
function mount(split = false) {
  return <AppProvider app={app}><PaneContext.Provider value={{ active: true, visible: true, split, id: "one", width: 360, height: 720, root: null }}>
    <Live task={task} />
  </PaneContext.Provider></AppProvider>;
}

beforeEach(() => {
  vi.useFakeTimers();
  localStorage.clear();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const session = new HostSession("live", { connect() {}, disconnect() {}, send: () => false, listen: () => () => {} });
  session.link.set({ state: "online", since: 1 });
  vi.spyOn(session, "sameCommandHistory").mockReturnValue(true);
  vi.spyOn(session, "command").mockResolvedValue({ command_id: "id", status: "accepted", seq: 10, error: null, result: sent });
  const capabilities = fx.capabilities();
  capabilities.features.push("live_turns_v1");
  const h = fx.harnesses.find(h => h.kind === "codex")!;
  const harness = { ...h, models: [{ id: "exact-model", label: "Model", suggested_for_computer_use: false, is_default: true,
    input_modalities: ["text", "image"], details: { alias: false, default_effort: null, efforts: [] } }] };
  session.state.set(s => ({ ...s, capabilities, grants: allGrants, caughtUp: true, tasks: { chat: task }, harnesses: [harness],
    readiness: { checked_at: 1, checks: [{ area: "speech", status: "passed", label: "Speech", detail: null, remedy: null }] } }));
  active = []; speech = undefined; speaking = false;
  device.mockImplementation(async r => {
    if (r.action === "set") active = r.enabled ? [...active, r.source] : active.filter(s => s !== r.source);
    if (r.action === "speak") speaking = true;
    if (r.action === "silence") speaking = false;
    if (r.action === "poll" && speech) { const utterance = speech; speech = undefined; return { ...sample(), utterance }; }
    if (r.action === "snapshot") return { ...sample(), frames: [picture] };
    return sample();
  });
  app = { session, ui: new UiStore("live"), profiles: [], switchTo() {}, pairAnother() {}, async rename() {}, forget: async () => {},
    profile: { profileId: "live", hostId: "host", name: "Computer", deviceId: "phone", addresses: [], certSha256: "", pairedAt: 0 },
    platform: { kind: "native", liveMedia: device } as unknown as Platform };
  app.ui.selectTask(task.project_id, task.task_id);
  const d = current(app, "chat");
  if (typeof d === "string") throw new Error(d);
  live = new LiveSession(app, d);
  vi.mocked(transcribePcm).mockResolvedValue([segment]);
  vi.mocked(upload).mockResolvedValue({ transferId: "t", artifactId: "art", sha256: "1".repeat(64) });
});
afterEach(() => {
  cleanup(); live?.end(); app.session.stop(); app.ui.persistNow(); vi.restoreAllMocks(); vi.resetAllMocks(); vi.useRealTimers();
});

it("starts with explicit consent, no inputs and no requests while silent, even with sharing on", async () => {
  await live.open(true);
  expect(live.get().active).toEqual([]);
  await live.toggle("screen");
  await vi.advanceTimersByTimeAsync(30000);
  expect(device.mock.calls.filter(([r]) => r.action === "poll")).toHaveLength(100);
  expect(device.mock.calls.some(([r]) => r.action === "snapshot")).toBe(false);
  expect(app.session.command).not.toHaveBeenCalled();
  expect(upload).not.toHaveBeenCalled();
  live.end(); await tick();
  expect(device).toHaveBeenLastCalledWith(expect.objectContaining({ action: "close" }));
});

it("guards the entry point, rejects scripted starts, and hides it when split or on old computers", async () => {
  const view = render(mount());
  fireEvent.click(screen.getByRole("button", { name: "Open Live" }));
  const start = screen.getByRole<HTMLButtonElement>("button", { name: "Start Live" });
  expect(start.disabled).toBe(true);
  fireEvent.click(screen.getByRole("checkbox"));
  expect(start.disabled).toBe(false);
  fireEvent.click(start);
  expect(device).not.toHaveBeenCalled();
  view.rerender(mount(true));
  expect(screen.queryByRole("button", { name: "Open Live" })).toBeNull();
  act(() => app.session.state.set(s => ({ ...s, capabilities: fx.capabilities() })));
  view.rerender(mount());
  expect(screen.queryByRole("button", { name: "Open Live" })).toBeNull();
  await live.open(false);
  expect(device).not.toHaveBeenCalled();
});

it("keeps permission requests alive, transcribes only mic, and waits for review until hands-free is enabled", async () => {
  await live.open(true);
  let grant!: () => void;
  device.mockImplementationOnce(() => new Promise(resolve => { grant = () => { active = ["mic"]; resolve(sample()); }; }));
  const pending = live.toggle("mic");
  await tick(); expect(device).toHaveBeenLastCalledWith(expect.objectContaining({ action: "poll" }));
  grant(); await pending;
  speech = "AQI="; await tick();
  expect(live.get().draft).toBe("Why?");
  expect(app.session.command).not.toHaveBeenCalled();
  live.setDraft(""); live.setHandsFree(true);
  speech = "AQI="; await tick();
  expect(app.session.command).toHaveBeenCalledWith({ command: "live_turn", task_id: "chat", text: "Why?", bundle: null,
    harness: "codex", model: "exact-model", extras_disabled: true }, { expectedRevision: 4, label: "Send Live question", expiresInMs: 15000 });
  expect(live.get().phase).toBe("waiting");
  speech = "AQI="; await tick();
  expect(app.session.command).toHaveBeenCalledTimes(1);
});

it("allows stopping the microphone without losing the pending camera permission guard", async () => {
  await live.open(true); await live.toggle("mic");
  let grant!: () => void;
  device.mockImplementationOnce(() => new Promise(resolve => { grant = () => { active = ["front"]; resolve(sample()); }; }));
  const pending = live.toggle("front");
  await live.toggle("mic");
  expect(live.get()).toMatchObject({ active: [], changing: "front" });
  live.setDraft("Wait for my choice"); await live.ask();
  expect(app.session.command).not.toHaveBeenCalled();
  grant(); await pending;
  expect(live.get()).toMatchObject({ active: ["front"], changing: undefined });
});

it("closes the native session when transfer access is withdrawn during a camera prompt", async () => {
  await live.open(true);
  let grant!: () => void;
  device.mockImplementationOnce(() => new Promise(resolve => { grant = () => resolve({ ...sample(), active: ["front"] }); }));
  const pending = live.toggle("front");
  app.session.state.set(s => ({ ...s, grants: { ...allGrants, transfers: false } }));
  expect(device).toHaveBeenLastCalledWith(expect.objectContaining({ action: "close" }));
  grant(); await pending;
  expect(live.get()).toMatchObject({ phase: "ended", active: [] });
  expect(app.session.command).not.toHaveBeenCalled();
});

it("requires review instead of sending a hands-free question after a picture source drops out", async () => {
  await live.open(true); await live.toggle("mic"); await live.toggle("screen"); live.setHandsFree(true);
  active = ["mic"]; speech = "AQI="; await tick();
  expect(live.get()).toMatchObject({ handsFree: false, draft: "Why?", active: ["mic"] });
  expect(app.session.command).not.toHaveBeenCalled();
});

it("cancels a stalled upload and never sends its late result", async () => {
  await live.open(true); await live.toggle("screen"); live.setDraft("Look");
  let finish!: () => void;
  vi.mocked(upload).mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve({ artifactId: "a", sha256: "1".repeat(64), transferId: "t" }); }));
  const pending = live.ask(); await vi.advanceTimersByTimeAsync(30001);
  expect(live.get()).toMatchObject({ phase: "ready", draft: "Look", notice: expect.stringContaining("too long") });
  expect(vi.mocked(upload).mock.calls[0]![1].signal?.aborted).toBe(true);
  finish(); await pending;
  expect(app.session.command).not.toHaveBeenCalled();
});

it("speaks only the delivered turn once, not partial text, tool history, or its own voice", async () => {
  await live.open(true); await live.toggle("mic"); live.setHandsFree(true);
  live.setDraft("Why?"); await live.ask();
  const show = (items: TimelineItem[]) => app.session.state.set(s => ({ ...s, timelines: { chat: { items, hasMore: false, loaded: true } } }));
  show([user, answer]); expect(speaking).toBe(false);
  show([user, delivered, line(13, { kind: "agent_message", text: "not yet", partial: true })]); expect(speaking).toBe(false);
  const update = line(13, { kind: "agent_message", text: "I’ll check.", partial: false });
  show([user, delivered, update]); show([user, delivered, update, answer]);
  expect(device.mock.calls.some(([r]) => r.action === "speak")).toBe(false);
  show([user, delivered, update, answer, ended]); show([user, delivered, update, answer, ended]);
  expect(device.mock.calls.filter(([r]) => r.action === "speak").map(([r]) => r)).toEqual([expect.objectContaining({ text: "The map is offline." })]);
  speech = "AQI="; await tick(); live.silence(); await tick();
  expect(speaking).toBe(false);
  expect(transcribePcm).not.toHaveBeenCalled();
  expect(app.session.command).toHaveBeenCalledTimes(1);
});

it("will not read another turn, a superseded request or pre-delivery steering output", () => {
  const earlier = line(11, answer.item);
  expect(replyTo(sent, [user, earlier, delivered], true)).toBeUndefined();
  expect(replyTo(sent, [user, earlier, delivered, answer, ended], true)).toEqual({ text: "**The map is offline.**" });
  expect(replyTo(sent, [user, earlier, delivered, ended], true)).toHaveProperty("notice");
  expect(replyTo(sent, [user, answer, ended], false)).toHaveProperty("notice");
  expect(replyTo(sent, [user, delivered, { ...answer, run_id: "other" }], false)).toBeUndefined();
  expect(replyTo(sent, [user, delivered, answer, line(15, user.item, "other")], false)).toHaveProperty("notice");
  expect(replyTo(sent, [user, line(12, { kind: "delivery", message_seq: 10, state: "unknown" }), answer], false)).toHaveProperty("notice");
  expect(spoken("See [result](https://example.test). ```some code```" + " A short sentence.".repeat(60))).not.toMatch(/https|some code/);
});

it("assembles the last complete UTF-8 message and never reads a pre-steer or broken stream", () => {
  const part = (seq: number, text: string, text_offset: number, partial = true) => line(seq, { kind: "agent_message", message_key: "reply", text_offset, text, partial });
  const first = part(15, "Café", 0), next = part(16, " open.", 5), done = part(17, "", 11, false);
  expect(replyTo(sent, [user, delivered, answer, first, next, done, ended], false)).toEqual({ text: "Café open." });
  expect(replyTo(sent, [user, delivered, answer, next, done, ended], false)).toHaveProperty("notice");
  expect(replyTo(sent, [user, part(11, "Café", 0), delivered, next, done, ended], true)).toHaveProperty("notice");
  expect(replyTo(sent, [user, part(11, "Café", 0), delivered, part(14, "Old turn", 0, false), ended], true)).toHaveProperty("notice");
  expect(replyTo(sent, [user, delivered, answer, line(20, { kind: "run_ended", state: "failed", run_id: "second" })], false)).toHaveProperty("notice");
});

it("accepts advertised dictation without an administrator report, but respects a failed check", () => {
  const s = app.session.state.base();
  const noReport = { ...s, grants: { ...allGrants, admin: false }, readiness: null };
  expect(destination(noReport, "chat")).toMatchObject({ speech: true });
  expect(destination({ ...s, readiness: { checked_at: 1, checks: [{ ...s.readiness!.checks[0]!, status: "failed" }] } }, "chat")).toMatchObject({ speech: false });
});

it.each(["end", "input off", "navigation", "offline", "model change", "grant withdrawn", "history replaced"])("never sends after %s during an upload", async action => {
  await live.open(true); await live.toggle("screen"); live.setDraft("Look");
  let finish!: () => void;
  vi.mocked(upload).mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve({ artifactId: "a", sha256: "1".repeat(64), transferId: "t" }); }));
  const pending = live.ask(); await tick();
  const { session } = app;
  if (action === "input off") await live.toggle("screen");
  if (action === "end") live.end();
  if (action === "navigation") app.ui.push({ screen: "receipt", taskId: "another" });
  if (action === "offline") session.link.set({ state: "idle" });
  if (action === "model change") session.state.set(s => ({ ...s, tasks: { chat: { ...task, model: "different" } } }));
  if (action === "grant withdrawn") session.state.set(s => ({ ...s, grants: { ...allGrants, transfers: false } }));
  if (action === "history replaced") vi.mocked(session.sameCommandHistory).mockReturnValue(false);
  finish(); await pending;
  expect(session.command).not.toHaveBeenCalled();
  expect(live.get().draft).toBe("Look");
  expect(vi.mocked(upload).mock.calls[0]![1].signal?.aborted || action === "history replaced").toBe(true);
});

it("preserves words after an uncertain result without replaying, even hands-free", async () => {
  await live.open(true); await live.toggle("mic"); live.setHandsFree(true);
  vi.mocked(app.session.command).mockRejectedValueOnce(new OutcomeUnknownError("unknown"));
  speech = "AQI="; await tick(); speech = "AQI="; await tick();
  expect(live.get()).toMatchObject({ draft: "Why?", handsFree: false, phase: "ready" });
  expect(app.session.command).toHaveBeenCalledTimes(1);
});

it("pins agent choice, rejects aliases and limits and keeps text usable without file transfer", () => {
  const s = app.session.state.base(), h = s.harnesses[0]!;
  expect(destination(s, "chat", { harness: "codex", model: "next", effort: null })).toMatch(/model change/);
  expect(destination({ ...s, harnesses: [{ ...h, usage_limit: { reached_at: 0, resets_at: null } }] }, "chat")).toMatch(/resets/);
  expect(destination({ ...s, harnesses: [{ ...h, models: h.models.map(m => ({ ...m, details: { ...m.details!, alias: true } })) }] }, "chat")).toMatch(/specific/);
  expect(sourceProblem({ ...live.target, images: false }, "front")).toMatch(/pictures/);
  expect(sourceProblem({ ...live.target, transfers: false }, "screen")).toMatch(/transfer/);
  expect(blocked({ ...live.target, transfers: false }, [])).toBeNull();
  expect(blocked({ ...live.target, task: { ...task, state: "working" }, steering: true }, ["mic"])).toBeNull();
  expect(blocked({ ...live.target, task: { ...task, state: "working" }, steering: true }, ["screen"])).toMatch(/won’t queue/);
});

it("keeps a Claude latest selection on the last verified exact model, including across launch", () => {
  const base = app.session.state.base(), h = fx.harnesses.find(h => h.kind === "claude_code")!;
  const exact = "claude-opus-5-5", alias = "opus";
  const selected = { ...task, harness: h.kind, model: alias };
  const model = { ...h.models[0]!, id: exact, details: { alias: false, default_effort: null, efforts: [] } };
  const harnesses = [{ ...h, models: [model, { ...model, id: alias, details: { ...model.details, alias: true } }] }];
  const run = { ...fx.runs(20)[0]!, run_id: "first", task_id: "chat", harness: h.kind, requested_model: alias, actual_model: exact, state: "working" as const };
  const state = { ...base, tasks: { chat: selected }, harnesses, runs: { first: run } };
  const d = destination(state, "chat");
  expect(d).toMatchObject({ model: exact, alias, steering: false });
  if (typeof d === "string") throw new Error(d);
  const withRun = (fields: Partial<typeof run>) => ({ ...state, runs: { first: { ...run, ...fields } } });
  expect(destination(withRun({ requested_model: exact }), "chat")).toMatchObject({ model: exact, steering: true });
  expect(destination(withRun({ requested_model: "different" }), "chat")).toMatch(/specific/);
  expect(destination(withRun({ actual_model: "claude-unknown" }), "chat")).toMatch(/specific/);
  const starting = { ...state, runs: { first: { ...run, state: "dispatching" as const, requested_model: exact, actual_model: null } } };
  expect(destination(starting, "chat")).toMatch(/specific/);
  expect(destination(starting, "chat", null, d)).toMatchObject({ model: exact, steering: false });
  expect(destination({ ...state, harnesses: [{ ...harnesses[0]!, model_identities: { [exact]: { key: "key", maker_tool: h.kind, hidden_by_default: true, show_route: null } } }] }, "chat")).toMatch(/specific/);
});

it("labels bounded pictures and separates playback from instructions with a local fallback or canonical WAV", async () => {
  const signal = new AbortController().signal;
  const data: LiveSample = { ...sample(), active: ["screen", "phone"], frames: [picture], playback: "AQI=" };
  const parts = await attach(app, live.target, data.active, data, 1000, signal);
  expect(parts.bundle?.sources[0]).toMatchObject({ media_type: "image/jpeg", captured_at: 500, origin: { kind: "phone_import", original_name: "Screen - 0.5s ago.jpg" } });
  expect(parts.bundle?.files).toEqual([]);
  expect(parts.playback_text).toContain("Local transcript: Why?");
  const audio = await attach(app, { ...live.target, audio: true }, data.active, data, 1000, signal);
  expect(audio.playback_text).toBeUndefined();
  expect(audio.bundle?.files?.[0]).toMatchObject({ name: "Playback.wav", size: 46, media_type: "audio/wav" });
  expect(transcribePcm).toHaveBeenCalledTimes(1);
  const bytes = new DataView(await wav(pcm("AQI=", 1)).arrayBuffer());
  expect([bytes.getUint32(0), bytes.getUint32(24, true), bytes.getUint32(40, true), bytes.getUint16(44, true)]).toEqual([0x52494646, 16000, 2, 513]);
  expect(sound(new Uint8Array(200))).toMatch(/no audible signal/);
  expect(() => selectMedia(data, ["phone"], live.target)).toThrow();
  expect(() => selectMedia({ ...data, frames: Array(5).fill(picture) }, data.active, live.target)).toThrow();
  expect(() => selectMedia({ ...data, frames: [{ ...picture, width: 961 }] }, data.active, live.target)).toThrow();
  expect(() => pcm("AA==", 1)).toThrow();
  expect(() => pcm("AAAA".repeat(11000), 1)).toThrow();
});
