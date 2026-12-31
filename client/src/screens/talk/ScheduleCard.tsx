// SPDX-License-Identifier: Apache-2.0
//
// A schedule a chat suggested, or its change to one of the project's
// schedules, as a card under the turn. A new schedule says in words what it
// is, when it runs, where, its mode and access, and that it runs on this
// computer while it's awake; Review and save opens the schedule editor with
// all of it filled in, and nothing is set up until the person saves there.
// A pause, resume, new time or stop applies with one tap (a stop asks once
// more), through the same commands as Schedules, and only to the schedule
// as the chat's agent saw it: one that has changed or gone since says so.

import { CalendarClock, CalendarPlus, Pause, Play, Trash2 } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import { PRODUCT_NAME } from "../../brand";
import { appliedHere, changeDone, CHAT_SCHEDULES_FEATURE, markApplied, OWN_TEMPLATE_NEEDS_LIBRARY, sameSuggestion, suggestedTemplate, type ChangeSuggestion, type NewSuggestion } from "../../app/chatSchedules";
import { useApp, useHost } from "../../app/context";
import { useSchedule, useSchedules } from "../../app/schedules";
import { factsNeedManage, useScheduleTemplates } from "../../app/scheduleTemplates";
import { buildScheduleDraft } from "../../app/scheduleDraft";
import { Button } from "../../design/Button";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { Sheet } from "../../design/Sheet";
import { toast } from "../../design/Toast";
import type { Project, Run, SuggestedIn, Task } from "../../protocol/types";
import { MODES } from "./ModePicker";
import { markSettled, suggestionKey } from "./pathState";
import type { Suggestion } from "./workCards";

const NO_FEATURES: string[] = [];
const COMPUTER_UPDATE = `Update ${PRODUCT_NAME} on this computer to set up schedules from a chat.`;
const QUOTE = 160;

/** The words for a mode, as the card says them. */
function modeWords(mode: NewSuggestion["mode"]) {
  const m = MODES.find((x) => x.mode === mode)!;
  return `${m.label}: ${m.does.charAt(0).toLowerCase()}${m.does.slice(1)}`;
}

const quote = (text: string) => {
  const one = text.replace(/\s+/g, " ").trim();
  if (one.length <= QUOTE) return one;
  // Cut at a word, so the quote never ends inside one.
  const cut = one.slice(0, QUOTE);
  const space = cut.lastIndexOf(" ");
  return `${(space > QUOTE / 2 ? cut.slice(0, space) : cut).replace(/[\s.,;:]+$/, "")}…`;
};

export function ScheduleCard({ chat, run, project, index }: { chat: Task; run: Run; project: Project; index: number }) {
  const w = (run.outcome?.report?.new_work?.[index] ?? null) as Suggestion | null;
  const supported = useHost((s) => (s.capabilities?.features ?? NO_FEATURES).includes(CHAT_SCHEDULES_FEATURE));
  const s = w?.schedule;
  if (!w || !s || chat.state === "archived") return null;
  const at: SuggestedIn = { chat: chat.task_id, run: run.run_id, index };
  // The computer no longer says it sets these up (an older version after a
  // rollback): it is the computer that needs updating, not this phone.
  if (!supported) return <Shell label="Suggested schedule" title={w.title} lines={[]} why={COMPUTER_UPDATE} />;
  return s.action === "new"
    ? <NewCard title={w.title} s={s} at={at} project={project} />
    : <ChangeCard title={w.title} s={s} at={at} />;
}

/** Set up or changed, it leaves the steps Summary mode shows. */
function useSettled(at: SuggestedIn, done: boolean) {
  const key = suggestionKey(at.run, at.index);
  useEffect(() => { if (done) markSettled(key); }, [done, key]);
}

function Shell({ label, title, lines, why, children }: { label: string; title: string; lines: string[]; why?: string | null; children?: ReactNode }) {
  return (
    <section className="work-cards schedule-card" aria-label={label}>
      <div className="work-card-item">
        <div className="work-card-item__text">
          <h4 className="work-card-item__title">{title}</h4>
          {lines.map((line) => <p key={line} className="work-card-item__line">{line}</p>)}
          {why && <p className="work-card-item__why">{why}</p>}
        </div>
        {children}
      </div>
    </section>
  );
}

function NewCard({ title, s, at, project }: { title: string; s: NewSuggestion; at: SuggestedIn; project: Project }) {
  const { ui, profile, platform } = useApp();
  const schedules = useSchedules();
  const templates = useScheduleTemplates();
  const projects = useHost((h) => h.projects);
  const manage = useHost((h) => h.grants?.admin === true);
  const library = useHost((h) => h.grants?.library_read === true);
  const computer = schedules.view?.computer ?? profile.name;
  const template = suggestedTemplate(templates.view, s);
  const made = schedules.view?.schedules.find((x) => sameSuggestion(x.suggested, at));
  useSettled(at, !!made);
  const where = s.target.kind === "computer" ? "On the whole computer: each run is a task in Home."
    : `In ${(s.target.kind === "project" && projects[s.target.project_id]?.name) || project.name}.`;
  const what = s.template
    ? `From the ${template?.name ?? "chosen"} template. ${PRODUCT_NAME} wrote its instructions; this chat’s agent chose it and its timing.`
    : `${s.instructions_from_person ? "Your own words from this chat" : "Instructions written by this chat’s agent"}: “${quote(s.prompt ?? "")}”`;
  const lines = [
    what,
    s.when,
    where,
    `${modeWords(s.mode)} ${s.internet ? "It may use the internet." : "It’s kept off the internet, except its AI service."}`,
    `Runs on ${computer} while it’s awake. Nothing is set up until you save it.`,
  ];
  const why = !schedules.online ? "Your computer is offline."
    : !schedules.allowed ? "This phone can’t read schedules on this computer."
    : !schedules.canChange ? "This phone needs Approvals permission to set up schedules."
    : s.template && s.template_source === "own" && !library ? OWN_TEMPLATE_NEEDS_LIBRARY
    : s.template && templates.view && !template ? "That template is no longer on this computer."
    : template?.facts && factsNeedManage(template.facts) && !manage ? "Setting this up needs Manage permission on this phone, because each run checks this computer."
    : null;
  if (made) {
    return <Shell label="Suggested schedule" title={title} lines={[made.when]}>
      <div className="work-card-item__go">
        <StatusMark kind="scheduled" label="Set up" />
        <Button size="sm" variant="secondary" icon={CalendarClock} onClick={() => ui.push({ screen: "schedule_detail", scheduleId: made.schedule_id })}>Open schedule</Button>
      </div>
    </Shell>;
  }
  return <Shell label="Suggested schedule" title={title} lines={lines} why={why}>
    <Button size="sm" variant="primary" icon={CalendarPlus} disabled={!!why} onClick={() => {
      platform.haptic?.("tap");
      ui.push({ screen: "schedule_editor", suggestion: at, projectId: project.project_id });
    }}>Review and save</Button>
  </Shell>;
}

const APPLY = {
  pause: { label: "Pause", icon: Pause, doing: "Pausing…", done: "Paused", command: "Pause schedule" },
  resume: { label: "Resume", icon: Play, doing: "Resuming…", done: "Running again", command: "Resume schedule" },
  change_time: { label: "Change the time", icon: CalendarClock, doing: "Changing the time…", done: "Time changed", command: "Change schedule time" },
  delete: { label: "Delete…", icon: Trash2, doing: "Deleting…", done: "Deleted", command: "Delete schedule" },
} as const;

function ChangeCard({ title, s, at }: { title: string; s: ChangeSuggestion; at: SuggestedIn }) {
  const { ui, platform, profile } = useApp();
  const schedules = useSchedules();
  const { detail, pending } = useSchedule(s.schedule_id);
  const manage = useHost((h) => h.grants?.admin === true);
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [applied, setApplied] = useState(() => appliedHere(profile.profileId, at));
  const schedule = detail?.schedule;
  const apply = APPLY[s.action];
  const done = detail !== undefined && changeDone(s, schedule ? { paused: schedule.paused, cron: schedule.cron } : null, applied);
  useSettled(at, done && !busy);
  // Until it's applied, a card says what applying it would do; after, how the schedule stands.
  const missed = "Times missed while it was paused don’t run.";
  const kept = "Tasks it already started and their receipts stay on the computer.";
  const lines = s.action === "change_time" ? (done ? [`Runs ${lower(s.when)}.`] : [`Now: ${s.was}.`, `New: ${s.when}.`])
    : s.action === "pause" ? [done ? "It doesn’t run until you resume it." : `Runs ${lower(s.when)}. If you pause it, it doesn’t run until you resume it.`]
    : s.action === "resume" ? [done ? `Runs ${lower(s.when)}. ${missed}` : `Paused now. If you resume it, it runs ${lower(s.when)} again. ${missed}`]
    : [done ? `It won’t run again on its own. ${kept}` : `If you delete it, it won’t run again on its own. ${kept}`];
  const open = () => ui.push({ screen: "schedule_detail", scheduleId: s.schedule_id });

  const why = detail === null && !done ? "This schedule is no longer on the computer, so there is nothing to change."
    : !schedules.online ? "Your computer is offline."
    : !schedules.allowed ? "This phone can’t read schedules on this computer."
    : detail === undefined ? null
    : done ? null
    : schedule && schedule.revision !== s.revision ? "This schedule changed after the chat suggested this, so it can’t be applied from here. Open it to see how it stands."
    : !schedules.canChange ? "This phone needs Approvals permission to change schedules."
    : s.action === "change_time" && factsNeedManage(schedule?.work.facts) && !manage ? "Changing this needs Manage permission on this phone, because each run checks this computer."
    : null;

  const send = async () => {
    if (busy || !schedule) return;
    setConfirm(false);
    setBusy(true);
    platform.haptic?.("tap");
    // Noted first, so the schedule's new state reads as this card's doing.
    const note = (yes: boolean) => { markApplied(profile.profileId, at, yes); setApplied(yes); };
    note(true);
    try {
      const action = s.action === "change_time"
        ? { action: "save" as const, schedule: buildScheduleDraft({ name: schedule.name, target: schedule.target, cron: s.cron, work: schedule.work }, schedule) }
        : s.action === "delete" ? { action: "delete" as const, schedule_id: s.schedule_id }
        : { action: "set_paused" as const, schedule_id: s.schedule_id, paused: s.action === "pause" };
      await schedules.send(action, apply.command, s.revision);
    } catch (e) {
      note(false);
      toast(e instanceof Error ? e.message : "The computer could not change the schedule.", { tone: "stop" });
    } finally {
      setBusy(false);
    }
  };

  const stale = !!why && !!schedule && schedule.revision !== s.revision && !done;
  return <Shell label="Suggested schedule change" title={title} lines={lines} why={why}>
    {done ? <div className="work-card-item__go">
      {busy ? <StatusMark kind="syncing" label={apply.doing} /> : s.action === "resume" ? <StatusMark kind="started" label={apply.done} /> : <StatusBadge label={apply.done} tone="ok" />}
      {s.action !== "delete" && <Button size="sm" variant="secondary" icon={CalendarClock} onClick={open}>Open schedule</Button>}
    </div>
      : stale ? <Button size="sm" variant="secondary" icon={CalendarClock} onClick={open}>Open schedule</Button>
        : detail !== null && <Button size="sm" variant={s.action === "delete" ? "stop-outline" : "primary"} icon={apply.icon}
          disabled={!!why || detail === undefined || busy || !!pending} pending={busy}
          onClick={() => s.action === "delete" ? setConfirm(true) : void send()}>{apply.label}</Button>}
    {s.action === "delete" && <Sheet open={confirm} onClose={() => setConfirm(false)} title="Delete schedule?" subtitle={s.name}
      footer={<><Button onClick={() => setConfirm(false)}>Keep it</Button><Button variant="stop" disabled={busy} onClick={() => void send()}>Delete schedule</Button></>}>
      <p>It won’t run again on its own. Tasks it already started and their receipts stay on the computer.</p>
    </Sheet>}
  </Shell>;
}

const lower = (when: string) => when.charAt(0).toLowerCase() + when.slice(1);
