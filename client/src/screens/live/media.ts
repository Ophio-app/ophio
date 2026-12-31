// SPDX-License-Identifier: Apache-2.0
import type { LiveFrame, LiveSample, LiveSource, PictureSource } from "../../host/liveMedia";
import { transcribePcm } from "../../host/sendFeedback";
import { sha256Hex, upload } from "../../host/transfer";
import { uuidv7 } from "../../protocol/ids";
import type { AnnotationBundle } from "../../protocol/types";
import type { Destination, LiveApp } from "./destination";

const names: Record<PictureSource, string> = { front: "Front camera", back: "Rear camera", screen: "Screen" };
const invalid = () => new Error("Couldn’t read the Live sample. Try again or turn that input off.");

function decode(data: string, max: number): Uint8Array<ArrayBuffer> {
  if (!data || data.length > 4 * Math.ceil(max / 3) || data.length % 4) throw invalid();
  let raw: string;
  try { raw = atob(data); } catch { throw invalid(); }
  if (!raw.length || raw.length > max) throw invalid();
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  return bytes;
}

export function pcm(data: string, seconds: number) {
  const bytes = decode(data, seconds * 32000);
  if (bytes.length % 2) throw invalid();
  return bytes;
}

export function wav(bytes: Uint8Array<ArrayBuffer>) {
  const header = new DataView(new ArrayBuffer(44));
  header.setUint32(0, 0x52494646); // RIFF
  header.setUint32(4, 36 + bytes.length, true);
  header.setUint32(8, 0x57415645); // WAVE
  header.setUint32(12, 0x666d7420); // fmt
  header.setUint32(16, 16, true);
  header.setUint16(20, 1, true);
  header.setUint16(22, 1, true);
  header.setUint32(24, 16000, true);
  header.setUint32(28, 32000, true);
  header.setUint16(32, 2, true);
  header.setUint16(34, 16, true);
  header.setUint32(36, 0x64617461); // data
  header.setUint32(40, bytes.length, true);
  return new Blob([header.buffer, bytes], { type: "audio/wav" });
}

export async function words(app: LiveApp, bytes: Uint8Array, signal: AbortSignal) {
  const segments = await transcribePcm(app, bytes.length, async (offset, n) => bytes.subarray(offset, offset + n), signal);
  return segments.map(s => s.text.trim()).join(" ").trim();
}

/** Describe the sound even when the selected model accepts no audio and the
 * local recognizer found no words. A quiet sample is not a question. */
export function sound(bytes: Uint8Array) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let peak = 0, quiet = 0;
  for (let i = 0; i < bytes.length; i += 2) {
    const level = Math.abs(view.getInt16(i, true));
    peak = Math.max(peak, level);
    if (level < 128) quiet++;
  }
  return `Last ${(bytes.length / 32000).toFixed(1)} seconds of phone audio: ${peak < 128 ? "no audible signal" : `peak ${Math.round(peak * 100 / 32768)}%, ${Math.round(quiet * 200 / bytes.length)}% nearly silent`}.`;
}

function picture(frame: LiveFrame) {
  if (!Object.hasOwn(names, frame.source) || !Number.isInteger(frame.ageMs) || frame.ageMs < 0 || frame.ageMs > 31000 ||
    ![frame.width, frame.height].every(n => Number.isInteger(n) && n > 0 && n <= 960)) throw invalid();
  const bytes = decode(frame.jpeg, 180 * 1024);
  if (bytes[0] !== 255 || bytes[1] !== 216) throw invalid();
  const name = `${names[frame.source]} - ${(frame.ageMs / 1000).toFixed(1)}s ago.jpg`;
  return { frame, name, blob: new Blob([bytes], { type: "image/jpeg" }) };
}

export function selectMedia(sample: LiveSample, active: LiveSource[], d: Destination) {
  const frames = sample.frames ?? [];
  if (frames.length > 4 || frames.some(f => !d.images || !active.includes(f.source) || !sample.active.includes(f.source)) ||
      sample.playback && !active.includes("phone")) throw invalid();
  for (const source of active) {
    if (source === "mic") continue;
    if (!d.transfers || !sample.active.includes(source)) throw invalid();
    if (source === "phone" ? !sample.playback : !frames.some(f => f.source === source))
      throw new Error(`No ${source === "phone" ? "phone audio" : names[source].toLowerCase() + " picture"} yet. Try again or turn it off.`);
  }
  return { stills: frames.map(picture), playback: sample.playback ? pcm(sample.playback, 8) : undefined };
}

/** No retry or persistent references. Check ownership between every part,
 * including after hashing and before creating a transfer on the computer. */
export async function attach(app: LiveApp, d: Destination, active: LiveSource[], sample: LiveSample, at: number, signal: AbortSignal) {
  const { stills, playback } = selectMedia(sample, active, d);
  const bundle: AnnotationBundle = { bundle_id: uuidv7(), revision: 1, marks: [], comments: [], steps: [], sources: [], files: [], general_note: null, speech: null };
  async function send(name: string, blob: Blob) {
    signal.throwIfAborted();
    const sha256 = await sha256Hex(blob);
    signal.throwIfAborted();
    const sent = await upload({ platform: app.platform, session: app.session, profileId: app.profile.profileId },
      { name, blob, sha256, destination: { kind: "artifact" }, label: "Share Live sample", signal, onDeclared: () => signal.throwIfAborted() });
    signal.throwIfAborted();
    if (!sent.artifactId) throw invalid();
    return { artifact_id: sent.artifactId, sha256, media_type: blob.type };
  }
  let playback_text: string | undefined;
  if (playback) {
    if (d.audio) {
      const blob = wav(playback), name = "Playback.wav";
      bundle.files = [{ name, size: blob.size, ...await send(name, blob) }];
    } else {
      playback_text = sound(playback);
      if (d.speech && !playback_text.endsWith("no audible signal.")) {
        const transcript = await words(app, playback, signal);
        if (transcript) playback_text += ` Local transcript: ${Array.from(transcript).slice(0, 450).join("")}`;
      }
    }
  }
  for (const { frame, name, blob } of stills) {
    bundle.sources.push({ key: `S${bundle.sources.length + 1}`, ...await send(name, blob), width: frame.width, height: frame.height,
      captured_at: at - frame.ageMs, origin: { kind: "phone_import", original_name: name }, derived_from: null, derivation: null });
  }
  return { bundle: bundle.sources.length || bundle.files?.length ? bundle : null, ...(playback_text ? { playback_text } : {}) };
}
