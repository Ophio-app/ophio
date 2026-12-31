// SPDX-License-Identifier: Apache-2.0
import { expect, it, vi } from "vitest";
import type { Command, SpeechClientFrame, SpeechSegment, Task } from "../protocol/types";
import type { FeedbackRecording } from "./feedback";
import type { SpeechEvent, TransferEvent, TransferLink } from "./link";
import { RECORDED_FEEDBACK_FEATURE } from "./requestPolicy";
import { sendFeedback, transcribeFeedback } from "./sendFeedback";
import { CommandError, NotConnectedError, OutcomeUnknownError, type PendingCommand } from "./session";
import { CHUNK_BYTES, sha256Hex } from "./transfer";

const segment: SpeechSegment = { segment_id: "a", text: "Pause here", start_ms: 100, end_ms: 200, revision: 2, is_final: true };
const task = { task_id: "a", harness: "codex", model: "speaker", state: "completed", revision: 8, conversation: true } as Task;
const options = { note: "Fix the jump", transcript: [segment], task, audio: true, after: false };

async function fixture() {
  const movie = new Uint8Array(CHUNK_BYTES + 14).fill(6);
  const voice = new Uint8Array(32_052).fill(8);
  voice.fill(11, 0, 44);
  const recording: FeedbackRecording = { id: "take", startedAtMs: 123456, durationMs: 3000, width: 480, height: 960,
    frames: Array.from({ length: 24 }, (_, i) => ({ atMs: i*120, width: 480, height: 960, bytes: 2 })),
    videoBytes: movie.length, videoSha256: await sha256Hex(new Blob([movie])), voiceBytes: voice.length };
  const files = new Map<string, { name: string; hash: string; received: Uint8Array<ArrayBuffer>[] }>();
  const read = vi.fn(async (_id: string, key: number | "video" | "voice", offset: number, length: number) => {
    if (length > CHUNK_BYTES) throw new Error("Oversize native read");
    const source = key === "video" ? movie : key === "voice" ? voice : Uint8Array.of(11, key);
    return source.slice(offset, offset + length);
  });
  const failed = new Set<string>();
  const transfers: Record<string, { state: { state: string } }> = {};
  let currentVideo = "";
  const switches = { failMovie: false, loseRetry: false, offline: false, unknown: false, dropMovie: false, old: false, corrupt: false, reset: false, revoke: false, failPart: "", refuse: "", lose: "", changeHistory: false };
  const messages: { body: Command; commandId: string; expectedRevision?: number }[] = [];
  const command = vi.fn(async (body: Command, opts: { commandId: string; expectedRevision?: number }) => {
    if (body.command === "cancel_transfer") {
      transfers[body.transfer_id] = { state: { state: "cancelled" } };
      return { status: "accepted", result: { kind: "cancelled" } };
    }
    if (body.command === "create_upload") {
      if (body.name === switches.refuse)
        throw new CommandError({ code: "limit_exceeded", message: "No space" }, { receipt: { status: "rejected" } } as PendingCommand);
      if (body.name === switches.lose) throw new OutcomeUnknownError(opts.commandId);
      if (body.name === "Feedback.mp4" && switches.changeHistory) switches.reset = true;
      files.set(opts.commandId, { name: body.name, hash: body.sha256, received: [] });
      return { status: "accepted", result: { kind: "transfer", transfer: { transfer_id: opts.commandId } } };
    }
    if (body.command === "retry_feedback_video") {
      const original = files.get(body.video_transfer)!;
      expect(original.name).toBe("Feedback.mp4");
      expect(body.sha256).toBe(original.hash);
      expect(body.size).toBe(movie.length);
      currentVideo ||= body.video_transfer;
      if (failed.has(currentVideo)) {
        currentVideo = opts.commandId;
        files.set(currentVideo, { ...original, received: [] });
      }
      if (switches.loseRetry) throw new OutcomeUnknownError(opts.commandId);
      return { status: "accepted", result: { kind: "transfer", transfer: { transfer_id: currentVideo } } };
    }
    if (switches.offline) throw new NotConnectedError();
    messages.push({ ...opts, body });
    if (switches.unknown) throw new OutcomeUnknownError(opts.commandId);
    return { status: "accepted" };
  });
  const transfer = vi.fn((): TransferLink => {
    let seen = false, active = "";
    let emit: (e: TransferEvent) => void;
    return {
      close() {},
      listen(listener) {
        emit = listener;
        if (!seen) queueMicrotask(() => listener({ type: "state", state: { state: "online", since: 1 } }));
        seen = true;
        return () => {};
      },
      send(frame) {
        const transfer_id = frame.transfer_id;
        const file = files.get(transfer_id)!;
        if (failed.has(transfer_id) || (frame.type === "finish" && (file.name === switches.failPart || (switches.failMovie && file.name === "Feedback.mp4")))) {
          failed.add(transfer_id);
          transfers[transfer_id] = { state: { state: "failed" } };
          emit({ type: "text", frame: { type: "failed", transfer_id, reason: "Cannot accept bytes" } });
        } else if (frame.type === "upload" || frame.type === "feedback_part") {
          active = transfer_id;
          if (file.name === "Feedback.mp4") expect(messages.length).toBeGreaterThan(0);
          const offset = file.received.reduce((sum, part) => sum + part.length, 0);
          emit({ type: "text", frame: { type: "resume_at", transfer_id, offset } });
        } else if (frame.type === "finish") {
          void sha256Hex(new Blob(file.received)).then(hash => emit({ type: "text", frame: {
            type: "completed", transfer_id, artifact_id: `saved-${transfer_id}`, sha256: switches.corrupt ? "wrong" : hash,
          } }));
        }
        return true;
      },
      async chunk(bytes) {
        const file = files.get(active)!;
        file.received.push(bytes.slice());
        return !(switches.dropMovie && file.name === "Feedback.mp4");
      },
    };
  });
  const features = [RECORDED_FEEDBACK_FEATURE, "chat_agent_switch_v1"];
  const session = { command, holdOpen: () => () => {}, commandHistory: "known", sameCommandHistory: () => !switches.reset,
    state: { get: () => ({ capabilities: { features: switches.old ? [] : features }, harnesses: [], transfers,
      grants: { tasks: !switches.revoke, transfers: true } }) } };
  const app = { profile: { profileId: "phone" }, session, platform: { transfer, feedback: { read } } } as unknown as Parameters<typeof sendFeedback>[0];
  return { app, recording, switches, messages, transfer, read, files, command, transfers };
}

it("sends all 24 frames and audio on one link, then resumes the movie without another turn", async () => {
  const f = await fixture();
  f.switches.dropMovie = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: true });
  expect(f.transfer).toHaveBeenCalledTimes(2);
  expect(f.messages[0]).toMatchObject({ expectedRevision: 8, body: { command: "resume_task", text: options.note,
    bundle: { feedback: { duration_ms: 3000, has_voice: true }, files: [{ name: "Voice.wav" }], speech: { segments: [segment] } } } });
  const body = f.messages[0]!.body;
  if (body.command !== "resume_task") throw new Error("Wrong command");
  expect(body.bundle!.sources.map(s => s.captured_at)).toEqual(f.recording.frames.map(s => 123456 + s.atMs));
  expect(body.bundle!.sources.map(s => s.derivation)).toEqual(f.recording.frames.map(s => ({ kind: "frame_from_clip", at_ms: s.atMs })));
  expect(body.bundle!.speech!.audio_artifact).toEqual(body.bundle!.files![0]!.artifact_id);
  f.switches.dropMovie = false;
  await sendFeedback(f.app, f.recording, options);
  expect(f.messages).toHaveLength(1);
  expect(f.transfer).toHaveBeenCalledTimes(3);
  expect(f.read.mock.calls.filter(c => c[1] === "video")).toEqual([["take", "video", 0, CHUNK_BYTES], ["take", "video", CHUNK_BYTES, 14]]);
});

it("restarts a failed movie even when the fresh declaration receipt is lost, without another message", async () => {
  const f = await fixture();
  f.switches.failMovie = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: true });
  f.switches.failMovie = false;
  f.switches.loseRetry = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: true });
  f.switches.loseRetry = false;
  await sendFeedback(f.app, f.recording, options);
  expect(f.messages).toHaveLength(1);
  const videos = [...f.files.values()].filter(file => file.name === "Feedback.mp4");
  expect(videos).toHaveLength(2);
  for (const video of videos) expect(await sha256Hex(new Blob(video.received))).toBe(f.recording.videoSha256);
  expect(f.read.mock.calls.filter(c => c[1] === "video").map(c => c[2])).toEqual([0, CHUNK_BYTES, 0, CHUNK_BYTES]);
});

it("starts uploading pictures before reading the rest of the take", async () => {
  const f = await fixture();
  await sendFeedback(f.app, f.recording, options);
  const firstConnection = f.transfer.mock.invocationCallOrder[0]!;
  const fetched = f.read.mock.invocationCallOrder.filter(order => order < firstConnection).length;
  expect(fetched).toBeGreaterThan(0);
  expect(fetched).toBeLessThanOrEqual(4);
});

it("pins a running chat’s choice and samples both endpoints without uploading the WAV for a transcript reader", async () => {
  const f = await fixture();
  await sendFeedback(f.app, f.recording, { ...options, task: { ...task, state: "working" }, audio: false, after: true,
    choice: { harness: "claude_code", model: "reader", effort: null } });
  const request = f.messages[0]!.body;
  expect(request).toMatchObject({ command: "send_message", delivery: "next_turn", harness: "claude_code", model: "reader",
    bundle: { files: [], speech: { audio_artifact: null, segments: [segment] } } });
  if (request.command !== "send_message") throw new Error("Wrong command");
  const frames = request.bundle!.sources;
  expect(frames).toHaveLength(20);
  expect(frames[0]!.derivation).toMatchObject({ at_ms: 0 });
  expect(frames.at(-1)!.derivation).toMatchObject({ at_ms: 23 * 120 });
  expect(f.read.mock.calls.some(c => c[1] === "voice")).toBe(false);
});

it("cannot redirect an unconfirmed send and retries only the original id in the same history", async () => {
  const f = await fixture();
  f.switches.unknown = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: false, uncertain: true });
  f.switches.unknown = false;
  // A later retry that does not leave this phone says nothing about the
  // earlier request, so its id must not be lost.
  f.switches.offline = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("Not connected");
  f.switches.offline = false;
  await expect(sendFeedback(f.app, f.recording, { ...options, task: { ...task, task_id: "different" } })).rejects.toThrow("without changes");
  f.switches.reset = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("history changed");
  f.switches.reset = false;
  await sendFeedback(f.app, f.recording, options);
  expect(f.messages).toHaveLength(2);
  expect(f.messages[1]).toEqual(f.messages[0]);
  expect(f.files.size).toBe(26);
});

it("replaces a refused declaration but reuses an unconfirmed declaration", async () => {
  for (const failure of ["refuse", "lose"] as const) {
    const f = await fixture();
    f.switches[failure] = "Frame-2.jpg";
    await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: false, uncertain: false });
    f.switches[failure] = "";
    await sendFeedback(f.app, f.recording, options);
    const ids = f.command.mock.calls.filter(([c]) => c.command === "create_upload" && c.name === "Frame-2.jpg").map(([, o]) => o.commandId);
    expect(ids).toHaveLength(2);
    expect(ids[0] === ids[1]).toBe(failure === "lose");
    expect(f.messages).toHaveLength(1);
  }
});

it("restarts only failed or cancelled parts before the message is submitted", async () => {
  for (const name of ["Voice.wav", "Frame-2.jpg"]) {
    const f = await fixture();
    f.switches.failPart = name;
    await expect(sendFeedback(f.app, f.recording, options)).rejects.toMatchObject({ accepted: false });
    const [old] = Object.keys(f.transfers);
    if (name === "Voice.wav") f.transfers[old!]!.state.state = "cancelled";
    f.switches.failPart = "";
    await sendFeedback(f.app, f.recording, options);
    expect(f.transfers[old!]!.state.state).toBe("cancelled");
    expect(f.messages).toHaveLength(1);
    expect([...f.files.values()].filter(file => file.name === name)).toHaveLength(2);
    expect([...f.files.values()].filter(file => file.name === "Frame-1.jpg")).toHaveLength(1);
  }
});

it("rechecks the computer's history after the last declaration, before submitting the message", async () => {
  const f = await fixture();
  f.switches.changeHistory = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("history changed");
  expect(f.messages).toHaveLength(0);
  expect(f.read.mock.calls.some(c => c[1] === "video")).toBe(false);
});

it("stops preparing more pictures after the task permission is withdrawn", async () => {
  const f = await fixture();
  f.read.mockImplementationOnce(async () => { f.switches.revoke = true; return Uint8Array.of(11, 0); });
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("permission");
  expect(f.command).not.toHaveBeenCalled();
});

it("uses the reviewed action even for an ended chat whose helpers still run", async () => {
  const f = await fixture();
  await sendFeedback(f.app, f.recording, { ...options, after: true });
  expect(f.messages[0]).toMatchObject({ body: { command: "send_message", delivery: "next_turn" } });
});

it("checks capability before reading private bytes and a bad digest before sending the message", async () => {
  const f = await fixture();
  f.switches.old = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("Update");
  expect(f.read).not.toHaveBeenCalled();
  expect(f.command).not.toHaveBeenCalled();
  f.switches.old = false; f.switches.corrupt = true;
  await expect(sendFeedback(f.app, f.recording, options)).rejects.toThrow("different bytes");
  expect(f.messages).toHaveLength(0);
});

it("waits for the recognizer and sends only PCM, then keeps the latest finalized words in time order", async () => {
  const f = await fixture();
  const chunk = vi.fn(async (_bytes: Uint8Array) => true);
  let emit: (event: SpeechEvent) => void;
  let session_id = "";
  const close = vi.fn();
  const send = vi.fn((frame: SpeechClientFrame) => {
    if (frame.type === "start") { session_id = frame.session_id; expect(frame.keep_audio).toBe(false); }
    if (frame.type === "finish") {
      for (const s of [{ ...segment, segment_id: "b", start_ms: 300, end_ms: 301 }, segment, { ...segment, text: "old", revision: 1 },
        { ...segment, segment_id: "partial", is_final: false }]) emit({ type: "text", frame: { type: "segment", segment: s } });
      emit({ type: "text", frame: { type: "finished", session_id, audio_artifact: null } });
    }
    return true;
  });
  f.app.platform.recordedSpeech = () => ({ send, close, chunk, listen(listener) {
    emit = listener;
    emit({ type: "state", state: { state: "online", since: 1 } });
    return () => {};
  } });
  const result = transcribeFeedback(f.app, f.recording);
  expect(f.read).not.toHaveBeenCalled();
  emit!({ type: "text", frame: { type: "ready", session_id, engine: "local" } });
  expect(await result).toEqual([segment, { ...segment, segment_id: "b", start_ms: 300, end_ms: 301 }]);
  expect(chunk.mock.calls.map(([bytes]) => [bytes.length, bytes[0]])).toEqual([[32_000, 8], [8, 8]]);
  expect(close).toHaveBeenCalledOnce();
  const controller = new AbortController();
  const cancelled = transcribeFeedback(f.app, f.recording, controller.signal);
  controller.abort();
  await expect(cancelled).rejects.toMatchObject({ name: "AbortError" });
  expect(send).toHaveBeenLastCalledWith({ type: "cancel" });
  expect(close).toHaveBeenCalledTimes(2);
});
