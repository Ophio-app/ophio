// SPDX-License-Identifier: Apache-2.0
import type { App } from "../app/context";
import type { AgentChoice } from "../app/ui";
import { uuidv7 } from "../protocol/ids";
import type { AnnotationBundle, Command, HarnessKind, SpeechSegment, Task } from "../protocol/types";
import { CHAT_AGENT_SWITCH_FEATURE, turnAgent } from "../screens/talk/conversation";
import { commandResult } from "./commandResult";
import type { FeedbackDevice, FeedbackRecording } from "./feedback";
import { RECORDED_FEEDBACK_FEATURE } from "./requestPolicy";
import { CommandError, NotConnectedError } from "./session";
import { CHUNK_BYTES, sha256Hex, uploadRecording, type RecordingUpload } from "./transfer";

type Context = Pick<App, "platform" | "profile" | "session">;
interface Delivery {
  task: Task;
  choice?: AgentChoice;
  note: string;
  transcript: SpeechSegment[];
  audio: boolean;
  after: boolean;
  onProgress?(message: string): void;
}

export class FeedbackSendError extends Error {
  constructor(message: string, readonly accepted: boolean, readonly uncertain = false) { super(message); }
}

export function feedbackFrameCount(recording: FeedbackRecording, harness: HarnessKind): number {
  return Math.min(recording.frames.length, harness === "claude_code" ? 20 : 24);
}

function deviceFor({ platform, session }: Context): FeedbackDevice {
  if (!platform.feedback || !session.state.get().capabilities?.features.includes(RECORDED_FEEDBACK_FEATURE))
    throw new Error("Update Øphio on this computer to send a recording.");
  return platform.feedback;
}

/** Transcription is a separate, explicit action. The local speech recognizer
 * receives PCM, not the WAV header; it neither opens a mic nor retains audio. */
export async function transcribeFeedback(app: Context, recording: FeedbackRecording, signal?: AbortSignal): Promise<SpeechSegment[]> {
  const device = deviceFor(app);
  signal?.throwIfAborted();
  const { voiceBytes, durationMs, id } = recording;
  if (!app.platform.recordedSpeech || voiceBytes <= 44 || voiceBytes > 9_600_044 || voiceBytes % 2)
    throw new Error("This recording doesn’t have a readable voice track.");
  return transcribePcm(app, voiceBytes - 44, (offset, n) => device.read(id, "voice", 44 + offset, n), signal, durationMs);
}

/** The same local recognizer handles an in-memory Live utterance. No new
 * recording is started, no audio retained, and no agent is contacted here. */
export async function transcribePcm(app: Pick<App, "platform" | "profile">, lengthBytes: number,
  read: (offset: number, length: number) => Promise<Uint8Array>, signal?: AbortSignal,
  durationMs = Math.ceil(lengthBytes / 32)): Promise<SpeechSegment[]> {
  signal?.throwIfAborted();
  if (!app.platform.recordedSpeech || lengthBytes < 2 || lengthBytes % 2 || lengthBytes > 9_600_000)
    throw new Error("This device can’t transcribe the audio.");
  const link = app.platform.recordedSpeech(app.profile.profileId);
  const session_id = uuidv7();
  const words = new Map<string, SpeechSegment>();
  let closed = false, started = false, ready = false, finishing = false;
  let timer: ReturnType<typeof setTimeout>;
  let unsubscribe: () => void = () => {};
  let cancel: () => void = () => {};
  try {
    return await new Promise<SpeechSegment[]>((resolve, reject) => {
      const timeout = () => {
        clearTimeout(timer);
        timer = setTimeout(() => reject(new Error("The computer stopped responding. Try transcribing again.")), 120_000);
      };
      const lost = () => reject(new Error("Reconnect to the computer and try transcribing again."));
      cancel = () => reject(new DOMException("Cancelled", "AbortError"));
      signal?.addEventListener("abort", cancel, { once: true });
      timeout();
      async function pump() {
        for (let offset = 0; offset < lengthBytes; offset += 32_000) {
          if (closed) return;
          const length = Math.min(32_000, lengthBytes - offset);
          const bytes = await read(offset, length);
          if (closed) return;
          if (bytes.length !== length || !await link.chunk(bytes)) return lost();
          if (closed) return;
          timeout();
        }
        finishing = true;
        if (!link.send({ type: "finish" })) lost();
      }
      unsubscribe = link.listen(event => {
        if (event.type === "state") {
          if (event.state.state === "online" && !started) {
            started = true;
            if (!link.send({ type: "start", session_id, language: null, keep_audio: false })) lost();
          } else if (["offline", "failed"].includes(event.state.state)) lost();
        }
        if (event.type !== "text") return;
        const f = event.frame;
        timeout();
        if (f.type === "error") reject(new Error(f.message));
        else if (f.type === "ready" && f.session_id === session_id && !ready) {
          ready = true;
          void pump().catch(reject);
        } else if (f.type === "segment" && ready) {
          const s = f.segment, last = words.get(s.segment_id);
          if (!last || s.revision >= last.revision) words.set(s.segment_id, s);
        } else if (f.type === "finished" && f.session_id === session_id && finishing) {
          closed = true;
          resolve([...words.values()].filter(s => s.is_final && s.text.trim() && s.start_ms <= durationMs)
            .map(s => ({ ...s, end_ms: Math.min(durationMs, s.end_ms) })).sort((a, b) => a.start_ms - b.start_ms));
        }
      });
    });
  } finally {
    clearTimeout(timer!);
    signal?.removeEventListener("abort", cancel);
    unsubscribe();
    if (!closed && started) link.send({ type: "cancel" });
    closed = true;
    link.close();
  }
}

interface Part {
  commandId: string;
  transferId?: string;
  artifactId?: string;
  sha256?: string;
}
interface Attempt {
  profileId: string;
  history: string;
  parts: Map<string | number, Part>;
  message?: { body: Command; revision?: number; commandId: string; intent: string };
  accepted: boolean;
  busy: boolean;
}
// Only as long as the private native handle is under review. Keep offsets on
// the host, and identifiers (never media bytes) across a reconnect or retry.
const attempts = new WeakMap<FeedbackRecording, Attempt>();

function checkDestination(app: Context, attempt: Attempt) {
  if (attempt.profileId !== app.profile.profileId || !app.session.sameCommandHistory(attempt.history))
    throw new Error("The computer’s history changed. Check the chat or task before sending another recording.");
  const { grants, capabilities } = app.session.state.get();
  if (!grants?.tasks || !grants.transfers || !capabilities?.features.includes(RECORDED_FEEDBACK_FEATURE))
    throw new Error("This phone needs permission for tasks and file transfers on a computer that supports recordings.");
}

function confirmedRefusal(e: unknown) {
  return e instanceof CommandError && e.error.code !== "outcome_unknown" &&
    (e.command?.receipt?.status === "rejected" || !!e.command?.receipt?.error);
}

// Before message admission only. A failed transfer still holds upload space;
// cancel it before replacing it. Never replace an unconfirmed declaration.
async function declare(app: Context, attempt: Attempt, part: Part, name: string, size: number, sha256: string): Promise<string> {
  checkDestination(app, attempt);
  if (part.transferId) {
    const state = app.session.state.get().transfers[part.transferId]?.state.state;
    if (state !== "failed" && state !== "cancelled") return part.transferId;
    if (state === "failed") {
      const cancelled = await app.session.command({ command: "cancel_transfer", transfer_id: part.transferId }, { label: "Cancel failed recording upload" });
      await commandResult(app.session, cancelled);
      checkDestination(app, attempt);
    }
    part.transferId = undefined;
    part.commandId = uuidv7();
  }
  try {
    const receipt = await app.session.command({ command: "create_upload", name, size, sha256, destination: { kind: "artifact" } },
      { label: "Send recording", commandId: part.commandId });
    const result = await commandResult(app.session, receipt);
    if (result?.kind !== "transfer") throw new Error("The computer hasn’t confirmed the transfer.");
    return part.transferId = result.transfer.transfer_id;
  } catch (e) {
    // The host replays refusals as well as successes for the same command id.
    if (confirmedRefusal(e)) part.commandId = uuidv7();
    throw e;
  }
}

async function prepare(app: Context, device: FeedbackDevice, recording: FeedbackRecording, options: Delivery, attempt: Attempt): Promise<AnnotationBundle> {
  const { task, choice, transcript } = options;
  const count = feedbackFrameCount(recording, choice?.harness ?? task.harness);
  const indices = Array.from({ length: count }, (_, i) => Math.round(i * (recording.frames.length - 1) / Math.max(1, count - 1)));
  const audio = options.audio && recording.voiceBytes > 0;
  const part = (key: string | number) => {
    if (!attempt.parts.has(key)) attempt.parts.set(key, { commandId: uuidv7() });
    return attempt.parts.get(key)!;
  };
  const keys: (number | "voice")[] = audio ? [...indices, "voice"] : indices;
  async function stage(key: number | "voice"): Promise<RecordingUpload> {
    const p = part(key);
    const size = key === "voice" ? recording.voiceBytes : recording.frames[key]!.bytes;
    if (size <= 0 || size > (key === "voice" ? 9_600_044 : 180 * 1024)) throw new Error("The recording has an invalid part.");
    const chunks: BlobPart[] = [];
    for (let i = 0; i < size; i += CHUNK_BYTES) {
      checkDestination(app, attempt);
      const bytes = await device.read(recording.id, key, i, Math.min(CHUNK_BYTES, size - i));
      chunks.push(bytes as Uint8Array<ArrayBuffer>);
    }
    const blob = new Blob(chunks);
    if (blob.size !== size) throw new Error("The recording changed. Record it again.");
    const sha256 = p.sha256 ??= await sha256Hex(blob);
    const transferId = await declare(app, attempt, p, key === "voice" ? "Voice.wav" : `Frame-${key + 1}.jpg`, size, sha256);
    return { size, transferId, sha256, read: async (offset, n) => {
      checkDestination(app, attempt);
      return new Uint8Array(await blob.slice(offset, offset + n).arrayBuffer());
    },
      complete: result => { p.artifactId = result.artifactId!; } };
  }
  const pending = keys.filter(key => !part(key).artifactId).map(key => () => stage(key));
  await uploadRecording({ ...app, profileId: app.profile.profileId }, pending);
  const video_transfer = await declare(app, attempt, part("video"), "Feedback.mp4", recording.videoBytes, recording.videoSha256);
  const audio_artifact = audio ? part("voice").artifactId! : null;
  return {
    bundle_id: uuidv7(), revision: 1, marks: [], steps: [], comments: [], general_note: null,
    feedback: { video_transfer, duration_ms: recording.durationMs, has_voice: recording.voiceBytes > 0 },
    sources: indices.map((key, i) => {
      const frame = recording.frames[key]!;
      return { key: `S${i + 1}`, artifact_id: part(key).artifactId!, sha256: part(key).sha256!, media_type: "image/jpeg",
        width: frame.width, height: frame.height, captured_at: recording.startedAtMs + frame.atMs,
        origin: { kind: "clip", duration_ms: recording.durationMs, target_id: null },
        derived_from: null, derivation: { kind: "frame_from_clip", at_ms: frame.atMs } };
    }),
    files: audio_artifact ? [{ name: "Voice.wav", size: recording.voiceBytes, media_type: "audio/wav", sha256: part("voice").sha256!, artifact_id: audio_artifact }] : [],
    speech: audio || transcript.length ? { session_id: uuidv7(), audio_artifact, segments: transcript, transcript_revision: 1 } : null,
  };
}

export async function sendFeedback(app: Context, recording: FeedbackRecording, options: Delivery): Promise<void> {
  const device = deviceFor(app);
  const { session, profile: { profileId } } = app;
  const { task, note, transcript, audio, choice, onProgress } = options;
  const attempt: Attempt = attempts.get(recording) ?? { profileId, history: session.commandHistory, parts: new Map(), accepted: false, busy: false };
  if (attempt.busy) throw new Error("Already sending this recording.");
  checkDestination(app, attempt);
  attempts.set(recording, attempt);
  attempt.busy = true;
  const allowPark = session.holdOpen();
  try {
    const retryVideo = attempt.accepted;
    if (!attempt.accepted) {
      const uncertain = !!attempt.message;
      const intent = JSON.stringify([task.task_id, choice, note, transcript, audio]);
      if (attempt.message && intent !== attempt.message.intent)
        throw new Error("The previous send hasn’t been confirmed. Retry it without changes or check that chat or task first.");
      if (!attempt.message) {
        onProgress?.(audio ? "Sending pictures and voice…" : "Sending pictures…");
        const bundle = await prepare(app, device, recording, options, attempt);
        checkDestination(app, attempt);
        const state = session.state.get();
        const agent = task.conversation ? turnAgent(task, state.harnesses, choice, !!state.capabilities?.features.includes(CHAT_AGENT_SWITCH_FEATURE)) : {};
        const common = { task_id: task.task_id, text: note || "Please review my recorded feedback.", bundle, ...agent };
        const body: Command = options.after ? { command: "send_message", delivery: "next_turn", ...common } : { command: "resume_task", ...common };
        attempt.message = { intent, body, revision: options.after ? undefined : task.revision, commandId: uuidv7() };
      }
      const message = attempt.message;
      try {
        await session.command(message.body, { label: "Send recorded feedback", commandId: message.commandId, expectedRevision: message.revision });
        attempt.accepted = true;
      } catch (e) {
        // Only a definitive refusal of the original command clears an
        // uncertain attempt. An offline retry cannot undo earlier delivery.
        const refused = confirmedRefusal(e) || (!uncertain && e instanceof CommandError && e.error.code !== "outcome_unknown");
        if (refused || (!uncertain && e instanceof NotConnectedError)) attempt.message = undefined;
        throw e;
      }
    }
    onProgress?.("Message sent. Saving the video…");
    // The message keeps its original declaration. Ask the computer for the
    // current writer: it can resume an interruption, replay a receipt, or
    // give a failed upload a new start, even after a lost retry receipt.
    let transferId = attempt.parts.get("video")!.transferId!;
    if (retryVideo) {
      const receipt = await session.command({ command: "retry_feedback_video", video_transfer: transferId,
        size: recording.videoBytes, sha256: recording.videoSha256 }, { label: "Retry saving video", commandId: uuidv7() });
      const result = await commandResult(session, receipt);
      if (result?.kind !== "transfer") throw new Error("The computer hasn’t confirmed the transfer.");
      transferId = result.transfer.transfer_id;
    }
    checkDestination(app, attempt);
    await uploadRecording({ ...app, profileId }, [async () => ({ transferId, size: recording.videoBytes, sha256: recording.videoSha256,
      read: async (offset, length) => {
        const bytes = await device.read(recording.id, "video", offset, length);
        checkDestination(app, attempt);
        return bytes;
      },
      onProgress: (at, size) => onProgress?.(`Message sent. Saving the video… ${Math.floor(100 * at / size)}%`),
    })]);
  } catch (e) {
    throw new FeedbackSendError(e instanceof Error ? e.message : "The recording couldn’t be sent. Try again.", attempt.accepted, !attempt.accepted && !!attempt.message);
  } finally {
    attempt.busy = false;
    allowPark();
  }
}
