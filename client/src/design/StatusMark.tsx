// SPDX-License-Identifier: Apache-2.0
// Small, non-interactive facts. Keep the exact words for assistive technology,
// the press hint and any enclosing row. Actions and explanations stay in words.
import {
  Archive, BadgeCheck, Ban, BellDot, Bot, CalendarClock, Check, CheckCheck, CircleAlert,
  CircleCheck, CircleDashed, CircleDot, CircleHelp, CircleSlash, CircleStop, CircleX, Clock,
  createLucideIcon, Eye, EyeOff, FilePen, FileText, GitMerge, GitPullRequest, Globe, HardDrive,
  ListOrdered, Lock, MessageCircleQuestion, MessageSquareDot, Monitor, OctagonAlert, Pause, Pencil, Play,
  Radio, Rocket, RotateCw, ScanSearch, Send, Smartphone, TimerOff, TriangleAlert,
  UserRound, UserRoundCheck, UserRoundMinus, Wifi, WifiOff, type LucideIcon,
} from "lucide-react";
import { createContext, use, useEffect, useRef, useState, type PointerEvent } from "react";
import { Pill, type Tone } from "./Chip";

// The endpoints on a live filament and the core inside the two chasing
// arrows also distinguish the two blue states without colour or animation.
const Pulse = createLucideIcon("WorkPulse", [
  ["path", { key: "line", d: "M3 13h4l3-9 4 16 3-9h4" }],
  ["circle", { key: "from", cx: 3, cy: 13, r: 1.9, fill: "currentColor", stroke: "none" }],
  ["circle", { key: "to", cx: 21, cy: 11, r: 1.9, fill: "currentColor", stroke: "none" }],
]);

// A little robot rather than another line, so it never reads as the pulse
// beside it. Its antenna's light is what comes and goes while helpers work.
const Helpers = createLucideIcon("HelpersAtWork", [
  ["path", { key: "head", d: "M8 8.5h8a4 4 0 0 1 4 4v4a4 4 0 0 1-4 4H8a4 4 0 0 1-4-4v-4a4 4 0 0 1 4-4zM12 8.5V5" }],
  ["path", { key: "eyes", d: "M9.3 13.6v1.8M14.7 13.6v1.8" }],
  ["circle", { key: "light", cx: 12, cy: 3.4, r: 2.2, fill: "currentColor", stroke: "none" }],
]);

// One connection signal per computer, including sheets and cached reports
// that would otherwise keep pulsing when the phone loses the connection.
export const WorkPulseLive = createContext(false);

// One observer for all live marks. Scrolling a row out of view releases its
// animation layer; coming back starts it again without a React render.
let pulses: IntersectionObserver | undefined;
function observePulse(el: HTMLSpanElement | null) {
  if (!el || typeof IntersectionObserver === "undefined") return;
  const observer = pulses ??= new IntersectionObserver(entries => {
    for (const entry of entries) entry.target.toggleAttribute("data-pulse-visible", entry.isIntersecting);
  });
  observer.observe(el);
  return () => {
    observer.unobserve(el);
    el.removeAttribute("data-pulse-visible");
  };
}

const Sync = createLucideIcon("SyncOrbit", [
  ["path", { key: "line", d: "M3 10a9.2 9.2 0 0 1 15.8-4.2L21 8m0-5v5h-5M21 14a9.2 9.2 0 0 1-15.8 4.2L3 16m0 5v-5h5" }],
  ["circle", { key: "core", cx: 12, cy: 12, r: 2, fill: "currentColor", stroke: "none" }],
]);
function priority(level: number) {
  return createLucideIcon(`Priority${level}`, [0, 1, 2].map(i => ["path", {
    key: i, d: `M${5 + i * 7} 19V${i < level ? 14 - i * 5 : 19}`, strokeWidth: 4,
  }]));
}

type Ink = "blue" | "gold" | "violet" | "green" | "coral" | "quiet";
const marks = {
  working: [Pulse, "blue"], helpers: [Helpers, "blue"], starting: [Rocket, "blue"], checking: [ScanSearch, "blue"],
  started: [Play, "blue"], syncing: [Sync, "blue"], connecting: [Radio, "blue"], retrying: [RotateCw, "blue"],
  online: [Wifi, "green"], offline: [WifiOff, "coral"], desktop: [Monitor, "blue"],
  paused: [Pause, "violet"], waiting: [Clock, "violet"], queued: [ListOrdered, "violet"],
  scheduled: [CalendarClock, "violet"], watching: [Eye, "blue"],
  attention: [BellDot, "gold"], question: [MessageCircleQuestion, "gold"], blocked: [Ban, "coral"],
  done: [CircleCheck, "green"], failed: [CircleX, "coral"], stopped: [CircleStop, "quiet"],
  stopping: [TimerOff, "gold"], unknown: [CircleHelp, "gold"], skipped: [CircleSlash, "quiet"],
  warning: [TriangleAlert, "gold"], unfinished: [CircleAlert, "gold"],
  draft: [FilePen, "violet"], unread: [MessageSquareDot, "blue"], archived: [Archive, "quiet"],
  plan: [FileText, "violet"], sending: [Send, "blue"], sent: [Check, "quiet"],
  delivered: [CheckCheck, "green"], saved: [HardDrive, "green"], local: [Smartphone, "quiet"],
  active: [CircleDot, "green"], inactive: [CircleDashed, "quiet"],
  agent: [Bot, "violet"], person: [UserRound, "gold"],
  low: [priority(1), "quiet"], medium: [priority(2), "gold"], high: [priority(3), "coral"],
  critical: [OctagonAlert, "coral"], private: [Lock, "quiet"], public: [Globe, "blue"],
  merged: [GitMerge, "violet"], closed: [CircleSlash, "quiet"], open: [GitPullRequest, "green"],
  approved: [BadgeCheck, "green"], rejected: [Ban, "coral"],
  readOnly: [Lock, "quiet"], writable: [Pencil, "blue"], visible: [Eye, "green"], hidden: [EyeOff, "quiet"],
  signedIn: [UserRoundCheck, "green"], signedOut: [UserRoundMinus, "quiet"],
} satisfies Record<string, [LucideIcon, Ink]>;

export type StatusKind = keyof typeof marks;
interface MarkProps {
  /** Full original wording, including any number or last-reported qualifier. */
  label: string;
  className?: string;
  muted?: boolean;
}

// Touch has no hover. Only a stationary hold on the mark reveals its words;
// a tap still belongs to the row and a scroll cancels the hold. Use the top
// layer so neither a sheet nor a truncated row clips the explanation.
function showHint(el: HTMLSpanElement | null) {
  el?.showPopover?.();
}

export function StatusMark({ kind, label, className, muted, count, showLabel }: MarkProps & {
  kind: StatusKind; count?: number | string; showLabel?: boolean;
}) {
  const [Icon, ink] = marks[kind];
  const pulse = (kind === "working" || kind === "helpers") && !muted && use(WorkPulseLive);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const start = useRef<{ x: number; y: number } | null>(null);
  const [hint, setHint] = useState<"above" | "below" | null>(null);
  useEffect(() => () => clearTimeout(timer.current), []);

  function begin(e: PointerEvent) {
    clearTimeout(timer.current);
    setHint(null);
    if (showLabel || e.pointerType !== "touch" || !e.isPrimary) return;
    const { clientX: x, clientY: y } = e;
    start.current = { x, y };
    timer.current = setTimeout(() => setHint(y > window.innerHeight / 2 ? "above" : "below"), 450);
  }
  function cancel() {
    start.current = null;
    clearTimeout(timer.current);
    setHint(null);
  }
  function move(e: PointerEvent) {
    const p = start.current;
    if (p && Math.hypot(e.clientX - p.x, e.clientY - p.y) > 10) cancel();
  }
  function end() {
    start.current = null;
    clearTimeout(timer.current);
    if (hint) timer.current = setTimeout(() => setHint(null), 1500);
  }
  return <>
    <span className={["status-mark", `status-mark--${muted ? "quiet" : ink}`, className].filter(Boolean).join(" ")}
      data-status={kind} title={label} aria-hidden={showLabel || undefined}
      ref={pulse ? observePulse : undefined}
      onPointerDown={begin} onPointerMove={move} onPointerUp={end} onPointerCancel={cancel}
      onContextMenu={e => { if (start.current || hint) e.preventDefault(); }}
      onClick={e => { if (hint && e.detail) { e.preventDefault(); e.stopPropagation(); } }}>
      <Icon aria-hidden strokeWidth={2.25} />
      {count !== undefined && <span aria-hidden>{count}</span>}
      {!showLabel && <span className="visually-hidden">{label}</span>}
      {hint && <span className={`status-hint status-hint--${hint}`} popover="manual" ref={showHint} aria-hidden>{label}</span>}
    </span>
    {showLabel && <span>{label}</span>}
  </>;
}

// Only for the shared, app-authored task vocabulary. Never shorten arbitrary
// reports, provider text, new states or qualified outcomes by prefix or tone.
const taskMarks = new Map<string, StatusKind>([
  ["Working", "working"], ["Running", "working"], ["Replying…", "working"],
  ["Starting", "starting"], ["Started", "started"], ["Checking…", "checking"], ["Checking", "checking"],
  ["Needs you", "attention"], ["Waiting", "waiting"], ["Waiting to start", "waiting"],
  ["In Next up", "queued"], ["Queued", "queued"], ["Watching", "watching"],
  ["Finished", "done"], ["Completed", "done"], ["Done", "done"], ["Failed", "failed"],
  ["Not finished", "unfinished"], ["Stopping", "stopping"], ["Stopped", "stopped"],
  ["Working on the goal", "working"], ["Checking whether it’s done", "checking"],
  ["Paused", "paused"], ["Blocked", "blocked"], ["Archived", "archived"],
  ["Outcome unknown", "unknown"], ["Status unknown", "unknown"], ["Plan proposed", "plan"],
]);
export function StatusBadge({ label, tone, className, muted }: MarkProps & { tone?: Tone }) {
  const progress = /^Checking… · (\d+ of \d+)$/.exec(label);
  if (progress) return <StatusMark kind="checking" label={label} count={progress[1]} className={className} muted={muted} />;
  const helpers = /^(\d+) helpers? working$/.exec(label);
  if (helpers) return <StatusMark kind="helpers" label={label} count={helpers[1]} className={className} muted={muted} />;
  const kind = taskMarks.get(label);
  return kind ? <StatusMark kind={kind} label={label} className={className} muted={muted} />
    : <Pill className={className} tone={muted ? "neutral" : tone}>{label}</Pill>;
}
