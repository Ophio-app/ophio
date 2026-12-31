// SPDX-License-Identifier: Apache-2.0
// One recorder per connected view. The viewer can close while Android is
// finishing the file, so the review belongs to the view, not its opener.
import { Video } from "lucide-react";
import { createContext, lazy, Suspense, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { useApp, useHost, useUi, type App } from "../../app/context";
import { taskOnScreen } from "../../app/taskOnScreen";
import { Button, IconButton } from "../../design/Button";
import { SurfaceActive } from "../../design/surface";
import { toast } from "../../design/Toast";
import type { FeedbackDevice, FeedbackRecording } from "../../host/feedback";
import { RECORDED_FEEDBACK_FEATURE } from "../../host/requestPolicy";
import { usePane } from "../../shell/pane";
import type { HostState } from "../../state/projection";

const Review = lazy(() => import("./FeedbackReview"));
const permitted = (state: HostState) => !!(state.grants?.tasks && state.grants.transfers &&
  state.capabilities?.features.includes(RECORDED_FEEDBACK_FEATURE));

interface Origin { projectId?: string | null; taskId?: string | null }
interface Source {
  projectId: string;
  taskId: string | null;
  here(): boolean;
  reopen?: () => Promise<void>;
}
export interface Recorded extends Source {
  device: FeedbackDevice;
  recording: FeedbackRecording;
}
interface Recorder {
  app: App;
  busy: boolean;
  start(origin: Origin, opener: HTMLElement | null): void;
  preview(origin: Origin, visible: () => boolean, reopen: () => Promise<void>): ((result: FeedbackRecording | Error) => void) | undefined;
}
const Context = createContext<Recorder | null>(null);

/** Someone about to leave this computer with a recording that wasn't sent. */
export interface Leave { to: string | null; go(): void; stay(): void }
/** Asks first when something would be lost: then `go` or `stay` follows. False when there is nothing to ask. */
export type LeaveGuard = { current: ((leave: Leave) => boolean) | null };

/** Resolve the recipient once, at the person's tap. Never substitute a new
 * project, a new running task, or a different computer at Stop. */
function bind(app: App, origin: Origin, visible: () => boolean): Source | null {
  const state = app.session.state.get(), ui = app.ui.get();
  const task = origin.taskId ? state.tasks[origin.taskId] : taskOnScreen(state, ui);
  const projectId = origin.projectId ?? task?.project_id ?? ui.projectId;
  if (!permitted(state) || !projectId || !state.projects[projectId]) return null;
  const taskId = origin.taskId ?? (task?.project_id === projectId ? task.task_id : ui.taskByProject[projectId] ?? null);
  const here = () => {
    const next = app.ui.get();
    return next.tab === ui.tab && next.stacks[next.tab].at(-1) === ui.stacks[ui.tab].at(-1) &&
      next.projectId === ui.projectId && next.taskByProject[projectId] === ui.taskByProject[projectId] &&
      next.taskList === ui.taskList && visible();
  };
  return { projectId, taskId, here };
}

async function dispose(device: FeedbackDevice, id: string) {
  try { await device.discard(id); }
  catch { toast("The phone couldn’t remove the temporary recording.", { tone: "stop" }); }
}

export function FeedbackProvider({ children, locked = false, guard }: { children: ReactNode; locked?: boolean; guard?: LeaveGuard }) {
  const app = useApp(), pane = usePane();
  const device = app.platform.feedback;
  const allowed = useHost(permitted);
  // A nested picture or clip viewer can also be opened from a private
  // hand-back review. Block its action as well as the parent's.
  const privateStep = useUi(s => {
    const route = s.stacks[s.tab].at(-1);
    return route?.screen === "terminal" || !!(route && "handBack" in route && route.handBack);
  });
  const enabled = !!device && allowed && !locked && !privateStep && !pane?.split && (pane?.visible ?? true);
  const [review, setReview] = useState<Recorded | null>(null);
  const [busy, setBusy] = useState(false);
  const active = useRef<(() => void) | null>(null);
  const current = useRef<Recorded | null>(null);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      active.current?.();
      if (current.current) void dispose(current.current.device, current.current.recording.id);
    };
  }, []);
  useLayoutEffect(() => { if (!enabled) active.current?.(); }, [enabled]);
  const [leave, setLeave] = useState<Leave | null>(null);
  useLayoutEffect(() => {
    if (!guard) return;
    guard.current = (next) => {
      if (!active.current && !current.current) return false;
      setLeave(next);
      // One still being made is finished first, then asked about.
      active.current?.();
      return true;
    };
    return () => { guard.current = null; };
  }, [guard]);
  // Opening the app never completes an interrupted confirmation.
  useLayoutEffect(() => { if (locked) setLeave(null); }, [locked]);
  // Sent, discarded or cancelled: nothing is left to lose.
  useEffect(() => { if (leave && !busy && !review) { setLeave(null); leave.go(); } }, [leave, busy, review]);

  function receive(source: Source, result: FeedbackRecording | Error) {
    if (!device) return;
    if (result instanceof Error) {
      if (mounted.current && result.name !== "AbortError") toast(result.message || "The recording couldn’t be saved.", { tone: "stop" });
      return;
    }
    if (!mounted.current) { void dispose(device, result.id); return; }
    const previous = current.current;
    if (previous && previous.recording.id !== result.id) void dispose(previous.device, previous.recording.id);
    current.current = { ...source, recording: result, device };
    setReview(current.current);
  }

  async function record(source: Source) {
    if (!device || active.current || !enabled || !source.here() || !permitted(app.session.state.get())) return;
    setBusy(true);
    let stopping = false;
    const stop = () => {
      if (stopping) return;
      stopping = true;
      void device.stop().catch(() => toast("Use Stop on the recording bar to finish.", { tone: "stop" }));
    };
    active.current = stop;
    // Also stop on a sheet's Back (no route change), another sheet opening,
    // or an inline viewer being replaced. A pending prompt is cancelled.
    const opened = new Set(document.querySelectorAll("dialog[open]"));
    const check = () => {
      if (!source.here() || [...document.querySelectorAll("dialog[open]")].some(d => !opened.has(d))) stop();
    };
    const unlisten = app.ui.subscribe(check);
    const observer = new MutationObserver(check);
    observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["open"] });
    try { receive(source, await device.record()); }
    catch (e) { receive(source, e instanceof Error ? e : new Error("Recording failed. Try again.")); }
    finally {
      observer.disconnect();
      unlisten();
      active.current = null;
      if (mounted.current) setBusy(false);
    }
  }

  const recorder: Recorder | null = !enabled ? null : {
    app, busy: busy || !!review,
    start(origin, opener) {
      if (current.current) return;
      const source = bind(app, origin, () => !opener || (opener.isConnected && !opener.closest("dialog:not([open]), [inert]")));
      if (!source) { toast("Open a project with a chat or task first."); return; }
      void record(source);
    },
    preview(origin, visible, reopen) {
      const source = bind(app, origin, visible);
      if (!source || !source.here() || active.current) return undefined;
      return (result) => receive({ ...source, reopen }, result);
    },
  };
  async function again() {
    if (!review || !enabled || busy || !review.here()) return;
    if (!review.reopen) return record(review);
    setBusy(true);
    try { await review.reopen(); }
    finally { setBusy(false); }
  }
  return <Context.Provider value={recorder}>
    {children}
    {review && <Suspense fallback={null}><Review source={review} open={!locked && !busy} allowed={allowed}
      again={enabled ? again : undefined} leave={leave && { ...leave, stay: () => { setLeave(null); leave.stay(); } }} done={() => {
        current.current = null;
        setReview(null);
        void dispose(review.device, review.recording.id);
      }} /></Suspense>}
  </Context.Provider>;
}

/** A native preview has its own trusted Record button and Stop bar. */
export function usePreviewFeedback() {
  const app = useApp(), recorder = useContext(Context);
  return recorder?.app.session === app.session ? recorder.preview : undefined;
}

type RecordProps = Origin & { variant?: "icon" | "overlay" | "row"; closeMenu?: () => void };
export function RecordVideo(props: RecordProps) {
  const recorder = useContext(Context), visible = useContext(SurfaceActive);
  return recorder && visible ? <Action {...props} recorder={recorder} /> : null;
}
function Action({ recorder, variant, closeMenu, projectId, taskId }: RecordProps & { recorder: Recorder }) {
  const app = useApp();
  const selected = useUi(s => s.projectId);
  const hint = useId();
  if (recorder.app.session !== app.session || (!projectId && !taskId && !selected)) return null;
  const label = "Record video";
  const onClick = (event: MouseEvent<HTMLButtonElement>) => {
    if (!event.isTrusted || recorder.busy) return;
    closeMenu?.();
    recorder.start({ projectId, taskId }, closeMenu ? null : event.currentTarget);
  };
  const action = { onClick, disabled: recorder.busy };
  if (variant === "icon") return <IconButton icon={Video} label={label} {...action} />;
  if (variant === "overlay") return <button type="button" className="full-tool" aria-label={label} title={label} {...action}>
    <Video aria-hidden /><span className="full-tool__label" aria-hidden>Record</span>
  </button>;
  if (variant === "row") return <button type="button" className="row row--action" {...action} aria-label={label} aria-describedby={hint}>
    <span className="row__icon" aria-hidden><Video strokeWidth={2} /></span>
    <span className="row__main"><span className="row__text"><span className="row__title">{label}</span>
      <span className="row__subtitle" id={hint}>Show what happens in Ophio, with or without your voice</span></span></span>
  </button>;
  return <Button icon={Video} size="sm" {...action}>{label}</Button>;
}
