// SPDX-License-Identifier: Apache-2.0
import { AudioLines, Camera, Mic, MonitorSmartphone, Smartphone, Square, SwitchCamera, VolumeX } from "lucide-react";
import { useContext, useLayoutEffect, useState, type ComponentProps } from "react";
import { SurfaceActive } from "../../design/surface";
import { usePane } from "../../shell/pane";
import { useApp, useHost, useLink, useUi } from "../../app/context";
import { draftKey } from "../../app/ui";
import { Button, IconButton } from "../../design/Button";
import { Sheet } from "../../design/Sheet";
import { onIPhone } from "../../design/formFactor";
import { liveSources, type LiveSource } from "../../host/liveMedia";
import { LIVE_TURNS_FEATURE } from "../../host/requestPolicy";
import { useKeepAwake } from "../../platform/awake";
import type { Task } from "../../protocol/types";
import { useOnScreen } from "../../shell/Screen";
import { useStore } from "../../state/store";
import { askChat, useChatAsk } from "../talk/chatRequests";
import { blocked, current, sourceProblem } from "./destination";
import { LiveSession } from "./LiveSession";
import "./live.css";

const inputs = {
  mic: [Mic, "Microphone"], phone: [Smartphone, "Phone audio"], screen: [MonitorSmartphone, "Screen"],
  front: [SwitchCamera, "Front camera"], back: [Camera, "Rear camera"],
} as const;

const LIVE = ["live"] as const;

type LiveProps = {
  task: Task;
  onStart?(): void;
  /** A chat's message box has the button (`LiveButton`): until Live starts,
   * nothing of it shows here. */
  asked?: boolean;
};

/** Whether `task` can go Live on this screen now. */
function useLiveHere(task: Task | null | undefined): boolean {
  const { platform } = useApp();
  const visible = useOnScreen(), surface = useContext(SurfaceActive), pane = usePane();
  const supported = useHost(s => s.capabilities?.features.includes(LIVE_TURNS_FEATURE));
  return !!task && visible && surface && !pane?.split && !!platform.liveMedia && !!supported && task.kind === "coding" && !!task.current_run &&
    !task.checking && !task.github && !task.asked_by && !task.report && task.state !== "archived";
}

export function Live({ task, onStart, asked }: LiveProps) {
  const { profile } = useApp();
  if (!useLiveHere(task)) return null;
  return <Entry key={`${profile.profileId}:${task.task_id}`} task={task} onStart={onStart} asked={asked} />;
}

/** Opens the chat's Live from its message box, as a chat app's call button. */
export function LiveButton({ task, className, ...rest }: { task: Task } & Pick<ComponentProps<typeof IconButton>, "className" | "inert" | "aria-hidden">) {
  const { ui } = useApp();
  if (!useLiveHere(task)) return null;
  return <IconButton icon={AudioLines} label="Open Live" className={className} aria-haspopup="dialog" onClick={() => askChat(ui, task.task_id, "live")} {...rest} />;
}

function Entry({ task, onStart, asked }: LiveProps) {
  const [open, show] = useState(false);
  const [live, setLive] = useState<LiveSession>();
  const app = useApp();
  useChatAsk(asked ? task.task_id : undefined, LIVE, () => show(true));
  // The shell retains hidden tabs. Ownership follows the visible screen, not
  // just the lifetime of the tab or the supplied task object.
  useLayoutEffect(() => () => live?.end(), [live, app.session, app.ui]);
  if (live) return <Controls live={live} open={open} show={show} close={() => { live.end(); setLive(undefined); show(false); }} />;
  return <>
    {!asked && <button type="button" className="live-entry" onClick={() => show(true)} aria-label="Open Live" aria-haspopup="dialog">
      <AudioLines size={18} aria-hidden />Live
    </button>}
    {open && <Setup task={task} close={() => show(false)} start={session => { onStart?.(); setLive(session); }} />}
  </>;
}

function Setup({ task, close, start }: { task: Task; close(): void; start(live: LiveSession): void }) {
  const app = useApp();
  const [confirmed, confirm] = useState(false);
  useLink();
  useHost(s => s.harnesses);
  useHost(s => task.current_run && s.runs[task.current_run]);
  useHost(s => s.grants);
  useUi(s => s.drafts[draftKey(task.project_id, task.task_id)]?.agent);
  const d = current(app, task.task_id);
  const problem = typeof d === "string" ? d : blocked(d, []);
  function begin() {
    if (!confirmed || typeof d === "string" || problem) return;
    const live = new LiveSession(app, d);
    start(live);
    void live.open(confirmed);
  }
  return <Sheet open onClose={close} title="Go Live" subtitle={task.title}
    footer={<Button block variant="primary" disabled={!confirmed || !!problem} onClick={e => { if (e.isTrusted) begin(); }}>Start Live</Button>}>
    <div className="live-panel">
      {typeof d !== "string" && <p><strong>{d.label}</strong> on {app.profile.name} can speak and work with the same permissions. {d.alias && "Live uses the last reply’s exact model, not a moving version."}</p>}
      {problem ? <p role="status">{problem}</p> : <>
        <p>All inputs start off. Speech is transcribed on your computer. {typeof d !== "string" && d.transfers && <>
          {d.images && "Each question can include up to four recent pictures. "}
          {onIPhone() ? "Only Øphio’s window can be shared, not phone audio." : "Phone audio samples up to eight seconds."} Uploaded samples can stay on your computer.
        </>}</p>
        <p>Questions use your plan. Øphio can’t verify every billing setting.</p>
        <label className="live-check"><input type="checkbox" checked={confirmed} onChange={e => confirm(e.currentTarget.checked)} />
          I’m using my subscription with paid overages and automatic credit purchases turned off.
        </label>
      </>}
    </div>
  </Sheet>;
}

const phases = { opening: "Starting…", ready: "Ready", recognizing: "Transcribing…", sharing: "Preparing question…", sending: "Sending…", waiting: "Waiting for a reply…", ended: "Live ended" };

function Controls({ live, open, show, close }: { live: LiveSession; open: boolean; show(value: boolean): void; close(): void }) {
  const s = useStore(live, state => state);
  const task = live.target.task;
  const ended = s.phase === "ended";
  useKeepAwake(live.app.platform, !ended);
  useHost(state => state.tasks[task.task_id]);
  useHost(state => state.grants);
  useHost(state => state.readiness);
  useHost(state => { const run = state.tasks[task.task_id]?.current_run; return run && state.runs[run]; });
  const currentTarget = current(live.app, task.task_id, live.target);
  const d = typeof currentTarget === "string" ? live.target : currentTarget;
  const problem = blocked(d, s.active);
  const status = s.speaking ? "Speaking" : s.phase === "ready" && s.hearing ? "Listening…" : phases[s.phase];
  const active = s.active.map(source => inputs[source][1]).join(", ");
  const barLabel = ended ? "Live ended" : `Live · ${s.notice ? "Check Live" : status}`;
  const hide = () => ended ? close() : show(false);
  const end = <Button variant="stop" size="sm" onClick={close}>{ended ? "Close" : "End Live"}</Button>;
  const silence = s.speaking && <IconButton icon={VolumeX} label="Stop speaking" onClick={() => live.silence()} />;
  function unavailable(source: LiveSource) {
    return sourceProblem(d, source) ?? s.unavailable?.[source];
  }
  return <>
    <div className="live-bar">
      <button type="button" onClick={() => show(true)} className="live-entry" aria-label={barLabel} aria-haspopup="dialog">
        <AudioLines size={18} aria-hidden /><span className="live-full-status">{barLabel}</span>
        <span className="live-short-status" aria-hidden>{ended ? "Ended" : s.notice ? "Check Live" : status.split(" ")[0]}</span>
      </button>
      {!ended && <span className="live-inputs">
        <span className="live-input-names">{active || "All inputs off"}</span>
        <span className="live-input-count" aria-hidden>{s.active.length ? `${s.active.length} on` : "Off"}</span>
      </span>}
      {silence}
      <IconButton icon={Square} variant={ended ? "plain" : "stop"} label={ended ? "Dismiss Live" : "End Live"} onClick={close} />
    </div>
    <Sheet open={open} onClose={hide} closeLabel={ended ? "Close" : "Minimize Live"} title={ended ? "Live ended" : "Live"} subtitle={`${d.label} · ${task.title}`}
      footer={<div className="live-footer">{!ended && <Button size="sm" variant="quiet" onClick={hide}>Minimize</Button>}{silence}{end}</div>}>
      <div className="live-panel">
        {!ended && <p className="live-status" role="status">{status}{s.active.length === 0 && s.phase === "ready" && " · All inputs off"}</p>}
        {s.notice && <p className="live-notice" role="alert">{s.notice}</p>}
        {!ended && <>
          {s.answer && <p className="live-answer">{s.answer}</p>}
          {s.phase === "waiting" ? <div><p>{s.question}</p><Button variant="quiet" size="sm" onClick={() => live.dismissReply()}>Leave reply in conversation</Button></div> :
            <form className="live-ask" onSubmit={e => { e.preventDefault(); void live.ask(); }}>
              <textarea rows={2} maxLength={4000} aria-label="Live question" placeholder="Ask a question…" value={s.draft} disabled={s.phase !== "ready"} onChange={e => live.setDraft(e.target.value)} />
              <Button type="submit" variant="primary" disabled={s.phase !== "ready" || !!s.changing || !s.draft.trim() || !!problem}>Ask</Button>
            </form>}
          {s.phase === "ready" && problem && <p>{problem}</p>}
          <div className="live-sources" role="group" aria-label="Inputs shared with each question">
            {liveSources.map(source => {
              const [Icon, name] = inputs[source];
              const on = s.active.includes(source);
              const reason = unavailable(source);
              return <button key={source} type="button" role="switch" aria-label={name} aria-checked={on}
                disabled={!on && (!!s.changing || !!sourceProblem(d, source) || source === "phone" && onIPhone() || s.phase === "opening")}
                onClick={e => { if (on || e.isTrusted) void live.toggle(source); }}>
                <Icon size={21} aria-hidden />{name}
                <small>{s.changing === source ? "Waiting…" : on ? "On" : reason ? "Unavailable" : "Off"}</small>
              </button>;
            })}
          </div>
          {[...new Set(liveSources.map(unavailable))].map(message => message && <p key={message}>{message}</p>)}
          {s.warning && <p>{s.warning}</p>}
          {onIPhone() && <p>Screen shares only Øphio. Use one camera at a time.</p>}
          {s.active.includes("phone") && !d.audio && <p>This model gets sound levels{d.speech && " and locally recognized words"}, not the audio itself.</p>}
          {s.active.includes("mic") && <label className="live-check"><input type="checkbox" checked={s.handsFree} onChange={e => { if (e.isTrusted || !e.currentTarget.checked) live.setHandsFree(e.currentTarget.checked); }} />
            <span><strong>Hands-free</strong><br />Send speech after a pause, including nearby voices. Leave off to review each question.</span>
          </label>}
          {s.unavailable?.voice ? <p>{s.unavailable.voice}</p> : <label className="live-check"><input type="checkbox" checked={s.readAloud} onChange={e => live.setReadAloud(e.currentTarget.checked)} />Read replies aloud</label>}
          <p>End Live stops sharing and speech. It doesn’t stop work already sent.</p>
        </>}
      </div>
    </Sheet>
  </>;
}
