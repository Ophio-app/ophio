// SPDX-License-Identifier: Apache-2.0
import { AudioLines, Captions, MicOff, Play, RotateCcw, Send, Trash2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { describeError, shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { draftKey } from "../../app/ui";
import { Button } from "../../design/Button";
import { TextArea } from "../../design/Field";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { duration } from "../../design/time";
import { toast } from "../../design/Toast";
import { feedbackFrameCount, FeedbackSendError, sendFeedback, transcribeFeedback } from "../../host/sendFeedback";
import type { SpeechSegment } from "../../protocol/types";
import { clipTime } from "../annotate/derivatives";
import { amount } from "../talk/chatFiles";
import { destination } from "./destination";
import type { Leave, Recorded } from "./RecordVideo";
import "./feedback.css";

interface ReviewProps {
  source: Recorded;
  open: boolean;
  allowed: boolean;
  again?: () => Promise<void>;
  /** They are about to leave this computer, which loses what isn't sent. */
  leave?: Leave | null;
  done(): void;
}

export default function FeedbackReview(props: ReviewProps) {
  const { source } = props;
  // Retaking replaces only the film and its transcript, not a note or a
  // deliberate change of recipient. Cancelling a retake changes nothing.
  const [taskId, select] = useState(source.taskId ?? "");
  const [note, write] = useState("");
  return <Editor key={source.recording.id} {...props} taskId={taskId} select={select} note={note} write={write} />;
}

type Delivery = Parameters<typeof sendFeedback>[2];
function Editor({ source, open, allowed, again, leave, done, taskId, select, note, write }: ReviewProps & {
  taskId: string; select(id: string): void; note: string; write(note: string): void;
}) {
  const { projectId, recording, device } = source;
  const app = useApp(), { session, profile, ui } = app;
  const state = useHost(s => ({
    tasks: s.tasks, runs: s.runs, queues: s.queues, projects: s.projects, control: s.control, checkJobs: s.checkJobs,
    harnesses: s.harnesses, capabilities: s.capabilities, readiness: s.readiness, caughtUp: s.caughtUp,
  }), shallowEqual);
  const online = useLink().state === "online";
  const drafts = useUi(s => s.drafts);
  const settings = useUi(s => s.stacks[s.tab].at(-1)?.screen === "settings");
  const [showingSetup, setShowingSetup] = useState(false);
  const [transcript, setTranscript] = useState<SpeechSegment[]>([]);
  const [withoutVoice, setWithoutVoice] = useState(false);
  const [speechProblem, setSpeechProblem] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState("");
  const [busy, setBusy] = useState<"send" | "transcribe" | "play" | null>(null);
  const [asked, confirmClose] = useState(false);
  const [retry, setRetry] = useState<{ delivery: Delivery; accepted: boolean } | null>(null);
  const accepted = retry?.accepted;
  // A send on its way is waited for: then there is nothing left to ask.
  const closing = asked || (!!leave && busy !== "send");
  const abort = useRef<AbortController | null>(null);
  const project = state.projects[projectId];
  const voice = recording.voiceBytes > 0;
  const hasSpeech = !!app.platform.recordedSpeech && state.capabilities?.speech?.state === "available";
  const ready = hasSpeech && state.readiness?.checks.some(c => c.area === "speech" && c.status === "passed");
  const connected = online && state.caughtUp && allowed;
  const [checkFailed, setCheckFailed] = useState(false);
  const needsCheck = voice && hasSpeech && connected && !state.readiness;
  const checking = needsCheck && !checkFailed;
  useEffect(() => {
    if (!needsCheck) return;
    let cancelled = false;
    setCheckFailed(false);
    void session.query({ kind: "readiness" }).then(({ report }) => {
      if (!cancelled) session.state.set(s => s.readiness ? s : { ...s, readiness: report });
    }).catch(() => { if (!cancelled) setCheckFailed(true); });
    return () => { cancelled = true; };
  }, [session, needsCheck]);
  const locked = !!busy || !!retry;
  const options = useMemo(() => Object.values(state.tasks).filter(t => t.project_id === projectId && t.state !== "archived")
    .sort((a, b) => b.updated_at - a.updated_at)
    .map(task => destination(state, task, drafts[draftKey(projectId, task.task_id)]?.agent)), [state, projectId, drafts]);
  const picked = options.find(o => o.task.task_id === taskId);
  const audio = voice && !!picked?.audio;
  const count = picked && feedbackFrameCount(recording, picked.choice?.harness ?? picked.task.harness);
  const needsTranscript = voice && !audio && !transcript.length;
  const mayOmit = connected && !checking && (!!speechProblem || !ready);
  const reason = !connected ? !allowed ? "This phone needs permission for tasks and file transfers on a computer that supports recordings."
    : `Reconnect to ${profile.name} to send this recording.`
    : !project ? "The original project isn’t available."
    : !options.some(o => o.images) ? "No chat or task in this project can take pictures yet."
    : !picked && taskId ? "The original chat or task is no longer available. Choose another in this project."
    : picked?.reason;
  const canSend = connected && (!!retry || (!!picked && !reason && (!needsTranscript || (mayOmit && withoutVoice))));
  useEffect(() => () => abort.current?.abort(), []);
  useEffect(() => { if (!settings) setShowingSetup(false); }, [settings]);

  async function play() {
    setError(null); setBusy("play");
    try { await device.play(recording.id); }
    catch (e) { setError(e instanceof Error ? e.message : "The recording couldn’t play."); }
    finally { setBusy(null); }
  }
  async function transcribe() {
    if (!ready || !connected || locked) return;
    const controller = new AbortController();
    abort.current = controller;
    setBusy("transcribe"); setError(null); setSpeechProblem(null); setWithoutVoice(false);
    try {
      const words = await transcribeFeedback(app, recording, controller.signal);
      if (controller.signal.aborted) return;
      if (!words.some(s => s.text.trim())) setSpeechProblem("No speech was found. Try again or add a note instead.");
      else setTranscript(words);
    } catch (e) {
      if (!controller.signal.aborted) setSpeechProblem(e instanceof Error ? e.message : describeError(e, profile.name));
    } finally { setBusy(null); abort.current = null; }
  }
  async function send() {
    if (busy || !canSend) return;
    const delivery = retry?.delivery ?? { task: picked!.task, choice: picked!.choice, after: picked!.after,
      note: note.trim(), transcript, audio, onProgress: setProgress };
    setError(null); setBusy("send"); setProgress(accepted ? "Saving the video…" : "Sending…");
    try {
      await sendFeedback(app, recording, delivery);
      done();
      toast(accepted ? "Video saved" : `Sent to ${delivery.task.title}`);
    } catch (e) {
      // Even before the receipt arrives, the original command may have
      // taken effect. Only a definite refusal makes the message editable.
      if (e instanceof FeedbackSendError)
        setRetry(e.accepted || e.uncertain ? { delivery, accepted: e.accepted } : null);
      setError(e instanceof Error ? e.message : describeError(e, profile.name));
    } finally { setBusy(null); setProgress(""); }
  }

  const close = () => {
    if (leave && closing) return keep();
    if (busy) return;
    if (accepted) done();
    else confirmClose(!closing);
  };
  const keep = () => { confirmClose(false); leave?.stay(); };
  const Mic = voice ? AudioLines : MicOff;
  return <Sheet open={open && !(showingSetup && settings)} keepWhenHidden title="Review recording"
    subtitle={`${project?.name ?? "Project unavailable"} · ${profile.name}`} onClose={close}
    footer={closing ? <div className="feedback-stack">
      {leave && error && <Notice tone="stop" report={false}>{error}</Notice>}
      <strong>{leave && `${leave.to ? `Going to ${leave.to}` : "Leaving"} discards this recording${accepted ? "" : " and note"}. `}{accepted ? "Your message was sent, but the video isn’t saved yet."
        : retry ? `${leave ? "" : "Discard the phone’s copy? "}Your message may already have arrived.` : leave ? "It hasn’t been sent." : "Discard this recording and note?"}</strong>
      <div className="feedback-actions"><Button onClick={keep}>Keep reviewing</Button>
        <Button variant="stop-outline" icon={Trash2} onClick={done}>{leave ? "Discard and go" : "Discard"}</Button></div>
    </div> : <div className="feedback-stack">
      {busy === "send" && <p role="status">{progress}{leave && ` ${leave.to ? `${leave.to} opens` : "This closes"} once it’s sent.`}</p>}
      {busy === "transcribe" && <Button onClick={() => abort.current?.abort()}>Cancel transcription</Button>}
      {error && <Notice tone="stop" report={false}>{error}</Notice>}
      <div className="feedback-actions">
        <Button variant="quiet" disabled={!!busy} onClick={accepted ? done : () => confirmClose(true)}>{accepted ? "Close" : "Discard"}</Button>
        <Button variant="primary" pending={busy === "send"} icon={Send} disabled={!!busy || !canSend} onClick={() => void send()}>
          {accepted ? "Retry saving video" : retry ? "Retry original message" : "Send"}
        </Button>
      </div>
    </div>}>
    <div className="feedback-stack feedback-review">
      <div className="feedback-stack feedback-player">
        <div className="feedback-meta"><strong className="num">{duration(recording.durationMs)} · {amount(recording.videoBytes)}</strong>
          <span><Mic size={16} aria-hidden />{voice ? "With voice" : "Silent"}</span></div>
        <div className="feedback-actions">
          <Button size="sm" icon={Play} pending={busy === "play"} disabled={!!busy || closing} onClick={() => void play()}>Play recording</Button>
          {!retry && again && source.here() && <Button size="sm" variant="quiet" icon={RotateCcw} disabled={locked || closing}
            onClick={e => { if (e.isTrusted) void again(); }}>Record again</Button>}
        </div>
      </div>
      {accepted ? <Notice title="Message sent">The video still needs to be saved on {profile.name}. Retrying won’t send another message. Closing removes the copy on this phone.</Notice>
        : retry ? <Notice title="Waiting for confirmation">{profile.name} may already have received your message for {retry.delivery.task.title}. Retrying checks the original message without sending a second copy.</Notice> : <>
        <label className="field"><span className="field__label">Send to</span>
          <select className="field__input" value={picked?.task.task_id ?? ""} disabled={locked || closing}
            onChange={e => { select(e.currentTarget.value); setWithoutVoice(false); setError(null); }}>
            <option value="" disabled>Choose a chat or task</option>
            {options.filter(o => o.images || o === picked).map(({ task, images }) =>
              <option key={task.task_id} value={task.task_id} disabled={!images}>{task.conversation ? "Chat" : "Task"} · {task.title}</option>)}
          </select>
        </label>
        {reason && <Notice tone="warn" report={false}>{reason}</Notice>}
        {picked?.images && <div className="feedback-recipient" aria-live="polite">
          <p><strong>{picked.name}</strong> gets {count} {count === 1 ? "picture" : "pictures"} with timestamps{audio ? ", your voice" : ""}{transcript.length ? ", the transcript" : ""} and any note you add. {picked.after && !picked.now && "It will read your message after this turn."}</p>
          <p className="fine">{profile.name} saves the full video{voice ? " with sound" : ""}. The model won’t watch it.</p>
        </div>}
        {!reason && !picked && <p className="fine">Choose a chat or task to see what its model will receive.</p>}
        {voice && picked?.images && (transcript.length ? <details className="feedback-words" open>
          <summary>Transcript</summary>
          {transcript.map(s => <p key={s.segment_id}><span className="num">{clipTime(s.start_ms)}</span> {s.text}</p>)}
          <Button size="sm" variant="quiet" disabled={locked || closing} onClick={() => setTranscript([])}>Remove transcript</Button>
        </details> : <div className="feedback-stack">
          {speechProblem && <Notice tone="warn" report={false}>{speechProblem}</Notice>}
          {checking ? <p className="fine" role="status">Checking local speech on {profile.name}…</p> : ready ? <>
            <p className="fine">{audio ? "A transcript is optional." : "The model can’t hear your voice. Add a transcript so it can read what you said."} Transcribing sends the sound to {profile.name} for local speech recognition.</p>
            {busy !== "transcribe" && <Button icon={Captions} disabled={locked || !connected || closing} onClick={() => void transcribe()}>Transcribe</Button>}
          </> : <>
            <p>{audio ? "For a transcript, set up local speech." : "Local speech isn’t available. The model won’t hear or read what you said."}</p>
            <Button disabled={locked || closing} onClick={() => { setShowingSetup(true); ui.push({ screen: "settings", section: "settings-voice" }); }}>Set up local speech</Button>
          </>}
          {needsTranscript && mayOmit && <label className="feedback-check"><input type="checkbox" disabled={locked || closing}
            checked={withoutVoice} onChange={e => setWithoutVoice(e.currentTarget.checked)} />Send pictures and note without a transcript</label>}
        </div>)}
        <TextArea label="Note (optional)" placeholder="What should the agent look at?" value={note} onChange={write} disabled={locked || closing} maxRows={5} />
      </>}
    </div>
  </Sheet>;
}
