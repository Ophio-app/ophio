// SPDX-License-Identifier: Apache-2.0
import { useCallback, useEffect, useRef, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import type { AppPresence } from "../../host/link";
import { commandResult } from "../../host/commandResult";
import { uuidv7 } from "../../protocol/ids";
import type { VoiceOperation, VoiceSessionView } from "../../protocol/types";
import { captureVoice, INTERRUPTED, SHORT_HOLD, STILL_WORKING, voiceMicrophoneDenied, type VoiceCapture } from "./VoiceSpeech";
import { useVoice } from "./VoiceState";
import { dropVoice, holdVoice } from "./voiceHold";

const MIN_HOLD_MS = 400;
// Android may pause the activity or briefly hide its WebView for a dialog.
// This grace preserves the recording, never sends input or renews while
// covered, and is shorter than the computer's three-second lease window.
const COVER_GRACE_MS = 1500;

type SpeechPhase = "idle" | "listening" | "finishing";
type Hold = { startedAt: number; capture?: VoiceCapture; finishing: boolean };

/** One voice session as a screen shows it: its state, commands, speech and the
 * heartbeat that keeps its lease while `active`. No session: all inert. */
export function useVoiceSession(sessionId: string | undefined, active: boolean) {
  const { session, platform, profile } = useApp();
  const { view, error: queryError, reload } = useVoice(sessionId, active && !!sessionId);
  const online = useLink().state === "online";
  const grants = useHost(s => s.grants);
  const [override, setOverride] = useState<VoiceSessionView | null>(null);
  const value = (sessionId && view?.session?.session_id === sessionId ? view.session : null) ?? (override?.session_id === sessionId ? override : null);
  const control = useHost(s => value ? s.control[value.target_id] : undefined);
  const draftKey = `voice-command.${profile.profileId}.${sessionId ?? "none"}`;
  const [draft, setDraft] = useState(() => ({ key: draftKey, text: localStorage.getItem(draftKey) ?? "" }));
  const text = draft.key === draftKey ? draft.text : localStorage.getItem(draftKey) ?? "";
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [speechPhase, setSpeechPhase] = useState<SpeechPhase>("idle");
  const [heard, setHeard] = useState("");
  const [speechFeedback, setSpeechFeedback] = useState<string | null>(null);
  const speech = useRef<Hold | null>(null);
  const pendingTranscript = useRef<(() => void) | null>(null);
  const presence = useRef<AppPresence>("foreground");
  const watching = () => !document.hidden && presence.current === "foreground";
  const microphoneDenied = voiceMicrophoneDenied(platform);
  const usable = online && !value?.ended && !!value && !!grants?.control_input && (control?.lease?.lease_id === value.lease.lease_id ? control.lease.state === "active" : true);
  const save = (value: string) => { setDraft({ key: draftKey, text: value }); try { localStorage.setItem(draftKey, value); } catch { setError("Not saved on this device. Keep this screen open to preserve your command."); } };
  // Every view of the display must know this lease is voice control's.
  const target = value?.target_id, lease = value?.lease.lease_id, ended = !!value?.ended;
  useEffect(() => {
    if (!sessionId || !target || !lease) return;
    if (ended) dropVoice(session, profile.profileId, target, sessionId);
    else holdVoice(session, profile.profileId, target, { sessionId, leaseId: lease });
  }, [session, profile.profileId, sessionId, target, lease, ended]);
  const send = async (operation: VoiceOperation, background = false): Promise<boolean> => {
    if (!online || (operation.operation !== "stop" && !watching())) return false;
    if (!background) { setBusy(true); setError(null); }
    try {
      // A late command is refused, but never a late Stop: the computer checks the
      // deadline by its own clock, which may be ahead of this phone's.
      const stop = operation.operation === "stop";
      const receipt = await session.command({ command: "voice", operation }, { label: stop ? "Stop voice control" : "Voice command", ...(stop ? {} : { expiresInMs: 10000 }) });
      const result = await commandResult(session, receipt);
      if (result?.kind === "voice_session") setOverride(result.session);
      reload();
      return true;
    } catch (e) {
      if (!background) setError(describeError(e, profile.name));
      return false;
    } finally { if (!background) setBusy(false); }
  };
  /** A command the computer took is no longer a draft, unless it was edited meanwhile. */
  const sendTyped = async () => {
    if (!sessionId) return;
    const typed = text, key = draftKey;
    if (await send({ operation: "transcript", session_id: sessionId, utterance_id: uuidv7(Date.now()), revision: 1, text: typed, final_segment: true })) {
      setDraft(current => current.key === key && current.text === typed ? { key, text: "" } : current);
      try { if (localStorage.getItem(key) === typed) localStorage.removeItem(key); } catch { /* The draft stays; it is only text. */ }
    }
  };
  const sendRef = useRef(send); sendRef.current = send;
  const closeSpeech = useCallback(() => {
    const hold = speech.current;
    speech.current = null;
    pendingTranscript.current = null;
    hold?.capture?.cancel();
    setSpeechPhase("idle");
  }, []);
  useEffect(() => () => closeSpeech(), [active, usable, sessionId, closeSpeech]);
  useEffect(() => active && usable ? session.holdOpen() : undefined, [active, usable, session]);
  const leaseGeneration = value?.lease.generation;
  const renewalWindow = value?.lease.renewal_window_ms;
  useEffect(() => {
    if (!active || !usable || !lease || leaseGeneration === undefined || !renewalWindow || stopping) return;
    let hiddenAt: number | undefined;
    let cutoff: ReturnType<typeof setTimeout> | undefined;
    const renew = () => {
      if (!document.hidden && presence.current === "foreground") session.renewLease(lease, leaseGeneration);
    };
    const visibility = () => {
      if (presence.current === "background") {
        clearTimeout(cutoff);
        closeSpeech();
        return;
      }
      if (document.hidden || presence.current === "covered") {
        if (hiddenAt === undefined) {
          hiddenAt = performance.now();
          cutoff = setTimeout(closeSpeech, COVER_GRACE_MS);
        }
        return;
      }
      clearTimeout(cutoff);
      // The WebView might have suspended timers while the phone was away.
      if (hiddenAt !== undefined && performance.now() - hiddenAt >= COVER_GRACE_MS) closeSpeech();
      hiddenAt = undefined;
      renew();
      const submit = pendingTranscript.current;
      if (submit) { pendingTranscript.current = null; setSpeechPhase("idle"); submit(); }
    };
    document.addEventListener("visibilitychange", visibility);
    const unsubscribe = platform.onAppPresence?.(state => { presence.current = state; visibility(); });
    if (!unsubscribe) visibility();
    const timer = setInterval(renew, Math.min(1000, renewalWindow / 3));
    return () => { clearTimeout(cutoff); clearInterval(timer); unsubscribe?.(); document.removeEventListener("visibilitychange", visibility); };
  }, [session, platform, active, usable, lease, leaseGeneration, renewalWindow, stopping, closeSpeech]);
  const startSpeech = () => {
    if (!sessionId || !active || !usable || stopping || !watching() || microphoneDenied || view?.speech.state !== "available") return false;
    if (speech.current?.finishing || pendingTranscript.current) { setSpeechFeedback(STILL_WORKING); return false; }
    if (speech.current) return false;
    const hold: Hold = { startedAt: performance.now(), finishing: false };
    speech.current = hold;
    const link = platform.speech(profile.profileId);
    const utterance = uuidv7(Date.now());
    setHeard(""); setSpeechPhase("listening"); setSpeechFeedback(null); setError(null);
    // Only a finished command can act, once. If a dialog covers the app as
    // the result comes in, wait until the person is watching again.
    hold.capture = captureVoice(link, utterance, (text, final) => {
      setHeard(text);
      if (!final) return;
      const submit = () => {
        setSpeechFeedback(null);
        void sendRef.current({ operation: "transcript", session_id: sessionId, utterance_id: utterance, revision: 1, text, final_segment: true });
      };
      if (watching()) submit();
      else pendingTranscript.current = submit;
    }, setSpeechFeedback, () => {
      if (speech.current !== hold) return;
      speech.current = null;
      if (!pendingTranscript.current) setSpeechPhase("idle");
    });
    return true;
  };
  const finishSpeech = (pointer = false) => {
    const hold = speech.current;
    if (!hold || hold.finishing) return;
    if (pointer && performance.now() - hold.startedAt < MIN_HOLD_MS) {
      closeSpeech(); setHeard(""); setSpeechFeedback(SHORT_HOLD);
      return;
    }
    hold.finishing = true;
    setSpeechPhase("finishing");
    hold.capture?.finish();
  };
  /** The phone took the hold away (a system dialog, a call, palm
   * rejection): the person didn't choose to finish, so nothing is sent. */
  const cancelSpeech = () => {
    const hold = speech.current;
    if (!hold || hold.finishing) return;
    closeSpeech(); setHeard(""); setSpeechFeedback(INTERRUPTED);
  };
  const stop = async (): Promise<boolean> => {
    if (!sessionId) return false;
    closeSpeech(); setStopping(true);
    const stopped = await send({ operation: "stop", session_id: sessionId });
    setStopping(false);
    return stopped;
  };
  return { view, value, queryError, error, online, usable, busy, stopping, speechPhase, speechFeedback, microphoneDenied, heard, text, save, send, sendTyped, startSpeech, finishSpeech, cancelSpeech, stop };
}
export type VoiceSessionState = ReturnType<typeof useVoiceSession>;
