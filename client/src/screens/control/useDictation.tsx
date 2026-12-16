// SPDX-License-Identifier: Apache-2.0
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Mic, X } from "lucide-react";
import { useApp, useHost, useLink } from "../../app/context";
import { useBackLayer } from "../../design/back";
import { Button, IconButton } from "../../design/Button";
import { uuidv7 } from "../../protocol/ids";
import { usePane } from "../../shell/pane";
import type { HostState } from "../../state/projection";
import { useOnScreen } from "./useControl";
import { captureVoice, type VoiceCapture } from "./VoiceSpeech";
import "./dictation.css";

export function appendDictation(existing: string, words: string): string {
  return words ? existing + (existing && !/\s$/.test(existing) ? " " : "") + words : existing;
}

interface Recording { capture?: VoiceCapture }

function speechReady(s: HostState) {
  return s.caughtUp && s.grants?.tasks && s.capabilities?.speech.state === "available" &&
    !s.readiness?.checks.some(c => c.area === "speech" && c.status !== "passed");
}

/** Local speech only, never a voice-control session. Show partial words as a
 * preview; only the person's Done and a finished transcript may edit a draft. */
export function useDictation({ label, disabled, onText, canRecord }: {
  label: string;
  disabled: boolean;
  onText(text: string): void;
  canRecord?(): boolean;
}) {
  const { session, profile, platform } = useApp();
  const online = useLink().state === "online";
  const enabled = useHost(speechReady);
  const visible = useOnScreen();
  const pane = usePane();
  const available = !disabled && online && visible && pane?.active !== false;
  const [phase, setPhase] = useState<"idle" | "explain" | "asking" | "recording" | "finishing">("idle");
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState("");
  const current = useRef<Recording | null>(null);
  const controls = useRef<HTMLDivElement>(null);
  // Show me records inside its own dialog. A *different* dialog, a closed
  // sheet or a covered pane must still stop recording and late transcripts.
  const covered = useCallback(() => {
    const el = controls.current;
    if (!el?.isConnected || el.closest("[inert], dialog:not([open])")) return true;
    return Array.from(document.querySelectorAll("dialog[open]")).some(dialog => !dialog.contains(el));
  }, []);
  const latest = useRef({ onText, canRecord });
  useLayoutEffect(() => { latest.current = { onText, canRecord }; });
  const busy = phase === "asking" || phase === "recording" || phase === "finishing";
  const cancel = useCallback(() => {
    const recording = current.current;
    current.current = null;
    recording?.capture?.cancel();
    setPhase("idle");
    setPreview("");
    setError(null);
  }, []);
  useBackLayer(busy || phase === "explain", cancel);
  // Invalidate even an unanswered permission prompt. A late permission or
  // transcript must never open the mic or fill another screen's field.
  useLayoutEffect(() => {
    if (!available || !enabled) cancel();
    return cancel;
  }, [available, enabled, session, cancel]);
  useEffect(() => {
    if (!busy) return;
    const hidden = () => { if (document.hidden) cancel(); };
    const layers = new MutationObserver(() => { if (covered()) cancel(); });
    layers.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open", "inert"] });
    document.addEventListener("visibilitychange", hidden);
    window.addEventListener("pagehide", cancel);
    return () => {
      layers.disconnect();
      document.removeEventListener("visibilitychange", hidden);
      window.removeEventListener("pagehide", cancel);
    };
  }, [busy, cancel, covered]);

  const record = async () => {
    const safe = () => available && speechReady(session.state.get()) && session.online && !document.hidden &&
      !covered() && (latest.current.canRecord?.() ?? true);
    if (current.current || !safe()) return;
    const recording: Recording = {};
    current.current = recording;
    setPhase("asking");
    const granted = !platform.requestSpeechMicrophone || await platform.requestSpeechMicrophone().catch(() => false);
    if (current.current !== recording) return;
    if (!granted || !safe()) {
      cancel();
      if (!granted) setError("Microphone access is off. Allow it in Settings or keep typing.");
      return;
    }
    setPhase("recording");
    try {
      recording.capture = captureVoice(platform.speech(profile.profileId), uuidv7(), (text, final) => {
        if (current.current !== recording) return;
        if (!safe()) { cancel(); return; }
        if (final) latest.current.onText(text);
        else setPreview(text);
      }, () => {
        if (current.current === recording) setError("No finished transcript. Try again or keep typing.");
      }, () => {
        if (current.current !== recording) return;
        current.current = null;
        setPhase("idle");
        setPreview("");
      });
    } catch {
      cancel();
      setError("Couldn’t start dictation. You can still type.");
    }
  };

  const button = <IconButton icon={Mic} label={label} disabled={disabled || busy} pressed={phase !== "idle"}
    onClick={() => {
      if (phase === "explain") { cancel(); return; }
      if (available && enabled) { setError(null); setPhase("explain"); }
      else setError("Local speech isn’t ready. You can still type.");
    }} />;
  const status = phase === "idle" && !error ? null : <div ref={controls} className="local-dictation">
    <span role="status">{error ?? (phase === "explain" ? `Transcribe on ${profile.name}? Audio isn’t saved.`
      : phase === "asking" ? "Waiting for microphone access…" : phase === "recording" ? "Recording…" : "Finishing transcript…")}</span>
    {phase === "explain" && <Button size="sm" onClick={() => void record()}>Record</Button>}
    {phase === "recording" && <Button size="sm" onClick={() => {
      setPhase("finishing");
      current.current?.capture?.finish();
    }}>Done</Button>}
    <IconButton icon={X} label={error ? "Dismiss dictation message" : "Cancel dictation"} onClick={cancel} />
  </div>;
  return { button, status, preview, busy, active: () => current.current !== null };
}
