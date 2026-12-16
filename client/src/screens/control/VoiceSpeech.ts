// SPDX-License-Identifier: Apache-2.0
import type { Platform, SpeechLink } from "../../host/link";

export const SHORT_HOLD = "Hold the button while you speak";
const NOTHING_HEARD = "I didn't hear anything. Hold the button while you speak, then let go.";
const STILL_CONNECTING = "Still connecting, try again";
export const STILL_WORKING = "Still working on your last command";
export const INTERRUPTED = "The phone interrupted your hold, so nothing was sent. Hold the button again while you speak.";
export const MICROPHONE_DENIED = "Microphone access is off. To speak, allow Microphone for Øphio in your phone’s Settings, then start voice control again. You can still type commands.";
const TAIL_MS = 300;

// Permission belongs to this phone, not the computer or its voice session.
const microphoneAccess = new WeakMap<Platform, boolean>();
export async function prepareVoiceMicrophone(platform: Platform) {
  if (!platform.requestSpeechMicrophone) return;
  // Only the person's answer counts: a request the phone couldn't show
  // (another one open, the app covered) leaves the answer unknown.
  try { microphoneAccess.set(platform, await platform.requestSpeechMicrophone()); } catch { microphoneAccess.delete(platform); }
}
export function voiceMicrophoneDenied(platform: Platform) {
  return microphoneAccess.get(platform) === false;
}

export interface VoiceCapture { finish(): void; cancel(): void }

/** Own one microphone stream, including connection and finish races. */
export function captureVoice(
  link: SpeechLink,
  sessionId: string,
  transcript: (text: string, final: boolean) => void,
  error: (message: string) => void,
  ended: () => void,
): VoiceCapture {
  let closed = false;
  let started = false;
  let finishing = false;
  let finishSent = false;
  const parts = new Map<string, string>();
  let text = "";
  let unlisten = () => {};
  let timer: ReturnType<typeof setTimeout>;
  let tail: ReturnType<typeof setTimeout> | undefined;
  const close = (cancel: boolean) => {
    if (closed) return;
    closed = true;
    clearTimeout(timer);
    clearTimeout(tail);
    unlisten();
    if (cancel && started) link.send({ type: "cancel" });
    link.close();
    ended();
  };
  const fail = (message: string) => { error(message); close(true); };
  /** The computer's own words, as a sentence, with the next step. */
  const refused = (message: string) => {
    const text = message.trim().replace(/^./, (c) => c.toUpperCase());
    fail(`${text ? (/[.!?]$/.test(text) ? text : `${text}.`) : "Local speech stopped."} Try the typed command box, or retry speech after resolving this.`);
  };
  timer = setTimeout(() => fail("The computer did not connect to local speech. Try the typed command box."), 10000);
  unlisten = link.listen(event => {
    if (closed) return;
    if (event.type === "state") {
      if (event.state.state === "online" && !started) {
        started = link.send({ type: "start", session_id: sessionId, language: null, keep_audio: false });
        if (!started) fail("The computer could not start local speech. Try the typed command box.");
      } else if (event.state.state === "offline" || event.state.state === "failed") {
        const reason = event.state.state === "offline" ? event.state.reason : event.state.detail;
        fail(`${reason} Try the typed command box, or retry speech after resolving this.`);
      }
      return;
    }
    if (event.type !== "text") return;
    const frame = event.frame;
    if (frame.type === "ready" && frame.session_id === sessionId && !finishing) clearTimeout(timer);
    else if (frame.type === "segment") {
      parts.set(frame.segment.segment_id, frame.segment.text);
      text = [...parts.values()].join(" ").trim();
      transcript(text, false);
    } else if (frame.type === "finished" && frame.session_id === sessionId && finishSent) {
      // Finished without any words is the computer's explicit empty result.
      if (text) transcript(text, true);
      else error(NOTHING_HEARD);
      close(false);
    } else if (frame.type === "error") refused(frame.message);
  });
  if (closed) unlisten();
  return {
    finish() {
      if (closed || finishing) return;
      // The phone's microphone starts only after sign-in. No audio exists to
      // submit yet, and starting it after release would record the wrong sound.
      if (!started) { fail(STILL_CONNECTING); return; }
      finishing = true;
      clearTimeout(timer);
      tail = setTimeout(() => {
        finishSent = true;
        timer = setTimeout(() => fail("The computer did not finish the transcript. Try the typed command box."), 10000);
        if (!link.send({ type: "finish" })) fail("The computer could not finish local speech. Try the typed command box.");
      }, TAIL_MS);
    },
    cancel: () => close(true),
  };
}
