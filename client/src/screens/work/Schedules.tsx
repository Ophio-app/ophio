// SPDX-License-Identifier: Apache-2.0
import { CalendarClock, Clock, Pause, Pencil, Play, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { useApp, useHost, useUi } from "../../app/context";
import { useScheduleDigestSupported } from "../../app/scheduleDigest";
import { SCHEDULE_OUTCOME, SCHEDULE_UPDATE, scheduleTime, useSchedule, useSchedules } from "../../app/schedules";
import { useScheduleTemplates, type ShownTemplate } from "../../app/scheduleTemplates";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { Button, IconButton } from "../../design/Button";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { toast } from "../../design/Toast";
import type { AttentionItem, Schedule, ScheduleAction, ScheduleRun, SchedulesView } from "../../protocol/types";
import { Screen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { effortLabel } from "../talk/intent";
import { modeLabel } from "../talk/ModePicker";
import { displayModel, harnessLabel } from "./logic";
import { NextUpPausedNotice } from "./NextUpPausedNotice";
import { useQueue } from "./useQueue";
import { TemplateGallery } from "./TemplateGallery";
import "./schedules.css";
import "./work.css";

function nextWords(schedule: Schedule, view: SchedulesView | undefined) {
  if (schedule.paused) return "Paused";
  const at = schedule.next_run_at;
  if (at !== undefined && view) return `Next run ${scheduleTime(at, view.time_zone)}`;
  return "The computer hasn’t reported the next run yet.";
}

function LoadNotice({ supported, allowed, online, error, reload }: {
  supported: boolean; allowed: boolean; online: boolean; error: string | null; reload: () => void;
}) {
  if (!supported) return <Notice>{SCHEDULE_UPDATE}</Notice>;
  if (!allowed) return <Notice tone="warn" report={false}>This phone needs Tasks permission to see schedules.</Notice>;
  if (!online) return <Notice tone="unknown" report={false}>Schedules update when this computer is back online.</Notice>;
  if (error) return <Notice tone="warn" report={false} action={<Button size="sm" onClick={reload}>Try again</Button>}>{error}</Notice>;
  return null;
}

/** The templates a new schedule can start from, or why they aren't shown. */
function Templates({ templates, onSetUp, canSetUp, title }: {
  templates: ReturnType<typeof useScheduleTemplates>; onSetUp: (t: ShownTemplate) => void; canSetUp: boolean; title?: string;
}) {
  const { view, error, reload, online } = templates;
  if (error) return <Notice tone="warn" report={false} action={<Button size="sm" onClick={reload}>Try again</Button>}>{error}</Notice>;
  if (!view) return online ? <p className="work-muted" role="status">Reading templates…</p> : null;
  return <TemplateGallery view={view} onSetUp={onSetUp} canSetUp={canSetUp} title={title} />;
}

export function Schedules(_: RouteProps<"schedules">) {
  const { ui } = useApp();
  const projectId = useUi((s) => s.projectId);
  const data = useSchedules();
  const digestSupported = useScheduleDigestSupported();
  const digest = useHost(s => {
    if (!digestSupported || !s.grants?.tasks) return undefined;
    let latest: AttentionItem | undefined;
    for (const item of Object.values(s.attention)) {
      if (item.schedule_digest && !item.task_id && (!latest || item.created_at > latest.created_at)) latest = item;
    }
    return latest;
  });
  const templates = useScheduleTemplates();
  const [choosing, setChoosing] = useState(false);
  const { view, supported, allowed, canChange, online, error } = data;
  const scratch = () => { setChoosing(false); ui.push({ screen: "schedule_editor", projectId: projectId ?? undefined }); };
  const setUp = (t: ShownTemplate) => {
    setChoosing(false);
    ui.push({ screen: "schedule_editor", templateId: t.template_id, projectId: projectId ?? undefined });
  };
  const add = () => templates.supported ? setChoosing(true) : scratch();
  return <Screen title="Scheduled" subtitle={view?.computer} className="work-screen schedule-screen"
    actions={canChange && <IconButton icon={Plus} label="New schedule" onClick={add} />}>
    <LoadNotice {...data} />
    {digestSupported && allowed && online && digest && <div className="group">
      <ListRow icon={CalendarClock} title={digest.title} subtitle="Review grouped results" chevron
        onClick={() => ui.push({ screen: "schedule_digest", attentionId: digest.attention_id })} />
    </div>}
    {supported && allowed && online && !canChange && <Notice>This phone needs Approvals permission to change schedules.</Notice>}
    {supported && allowed && !view && online && !error && <p className="work-muted" role="status">Reading schedules…</p>}
    {view && (view.schedules.length ? <div className="group" aria-label="Schedules">
      {view.schedules.map((schedule) => <ListRow key={schedule.schedule_id} icon={schedule.paused ? undefined : CalendarClock}
        title={schedule.name} ariaLabel={schedule.name} subtitle={<>
          <span>{schedule.when}</span>
          <span className="schedule-row__line">{schedule.paused ? <StatusMark kind="paused" label="Paused" /> : nextWords(schedule, view)}{schedule.last_run && <> · Last run: <StatusBadge label={SCHEDULE_OUTCOME[schedule.last_run.outcome]} /></>}</span>
        </>} chevron onClick={() => ui.push({ screen: "schedule_detail", scheduleId: schedule.schedule_id })} />)}
    </div> : <>
      <Empty icon={CalendarClock} title="No scheduled tasks yet"
        action={canChange && templates.supported ? <Button icon={Plus} onClick={scratch}>Start from scratch</Button> : undefined}>
        Schedule a task to run regularly while this computer is awake.
      </Empty>
      {templates.supported && <Templates templates={templates} onSetUp={setUp} canSetUp={canChange} />}
    </>)}
    <Sheet open={choosing} onClose={() => setChoosing(false)} title="New schedule" subtitle={view?.computer} size="tall">
      <div className="work-stack">
        <div className="group">
          <ListRow icon={Plus} title="Start from scratch" subtitle="Write the instructions and choose when and where it runs" chevron onClick={scratch} />
        </div>
        <Templates templates={templates} onSetUp={setUp} canSetUp={canChange} title="Or start from a template" />
      </div>
    </Sheet>
  </Screen>;
}

function RunRow({ run, timeZone, open }: { run: ScheduleRun; timeZone?: string; open: (id: string, runId?: string) => void }) {
  const id = run.task_id;
  const at = timeZone && scheduleTime(run.fired_at, timeZone);
  return <ListRow icon={Clock} title={SCHEDULE_OUTCOME[run.outcome]} subtitle={<>
    {at && <span>{at.charAt(0).toUpperCase() + at.slice(1)}</span>}{run.manual && <>{at ? " · " : ""}{run.outcome === "skipped" ? "Requested manually" : "Started manually"}</>}
    {run.note && <span className="schedule-row__line">{run.note}</span>}
  </>} chevron={!!id} onClick={id ? () => open(id, run.run_id) : undefined} />;
}

export function ScheduleDetails({ route }: RouteProps<"schedule_detail">) {
  const { ui } = useApp();
  const data = useSchedules();
  const { view, canChange, send } = data;
  const { detail, error, reload, pending, sending } = useSchedule(route.scheduleId);
  const schedule = detail?.schedule;
  const [confirm, setConfirm] = useState(false);
  const projects = useHost((s) => s.projects);
  const harness = useHost((s) => s.harnesses.find((h) => h.kind === schedule?.work.harness));
  // The project its runs start in: Home for the whole computer, whose Next
  // up may not be loaded yet.
  const homeId = Object.values(projects).find((p) => p.home)?.project_id;
  const runsIn = schedule?.target.kind === "project" ? schedule.target.project_id
    : schedule?.target.kind === "computer" ? homeId : undefined;
  useQueue(schedule?.target.kind === "computer" ? homeId ?? null : null);
  const running = schedule?.last_run?.outcome === "running" || schedule?.last_run?.outcome === "waiting";
  const disabled = !canChange || !!pending;
  const act = async (action: Exclude<ScheduleAction, { action: "save" }>, label: string) => {
    try {
      const result = await send(action, label);
      if (result?.kind === "schedule_start_waiting") toast(result.message);
      if (action.action === "delete") {
        const state = ui.get();
        const current = state.stacks[state.tab].at(-1);
        if (current?.screen === "schedule_detail" && current.scheduleId === route.scheduleId) ui.back();
      }
    } catch (e) {
      toast(e instanceof Error ? e.message : "The computer could not change the schedule.", { tone: "stop" });
    }
  };
  const doDelete = () => {
    setConfirm(false);
    void act({ action: "delete", schedule_id: route.scheduleId }, "Delete schedule");
  };
  const warning = error ?? data.error;
  return <Screen title="Schedule" bodyHeading={!!schedule} className="work-screen schedule-screen"
    actions={schedule && canChange && <IconButton icon={Pencil} label="Edit schedule" disabled={disabled}
      onClick={() => ui.push({ screen: "schedule_editor", scheduleId: route.scheduleId })} />}>
    <LoadNotice {...data} error={warning} reload={error ? reload : data.reload} />
    {!schedule ? (pending === "delete" && sending ? <p className="work-muted" role="status">Deleting schedule…</p>
      : detail === null ? <Empty icon={CalendarClock} title="This schedule has been removed" />
      : data.supported && data.online && data.allowed && !warning && <p className="work-muted" role="status">Reading schedule…</p>) : <div className="work-stack schedule-detail">
      <div className="schedule-heading">
        <h1>{schedule.name}</h1>
        <p>{schedule.when}</p>
        <p className="schedule-heading__next" role="status">{nextWords(schedule, view)}</p>
      </div>
      {schedule.paused && schedule.pause_reason && <Notice tone="warn" report={false}>{schedule.pause_reason}</Notice>}
      {!schedule.paused && <NextUpPausedNotice projectId={runsIn} />}
      {view && <p className="work-muted">Runs on <bdi>{view.computer}</bdi>, only while it’s awake. Times are in its time zone ({view.time_zone}).</p>}
      <div className="work-actions">
        <Button icon={schedule.paused ? Play : Pause} disabled={disabled}
          onClick={() => void act({ action: "set_paused", schedule_id: route.scheduleId, paused: !schedule.paused }, schedule.paused ? "Resume schedule" : "Pause schedule")}>
          {schedule.paused ? "Resume" : "Pause"}
        </Button>
        <Button icon={Play} disabled={disabled || running}
          onClick={() => void act({ action: "run_now", schedule_id: route.scheduleId }, "Run schedule now")}>Run now</Button>
      </div>
      {running && <p className="work-muted">You can run it again when the last run ends.</p>}
      {data.online && !canChange && <Notice>This phone needs Approvals permission to change schedules.</Notice>}
      <Section title="What it does">
        <div className="schedule-work">
          <p className="schedule-work__prompt">{schedule.work.prompt}</p>
          {schedule.suggested && <p className="work-muted">{schedule.template ? "Suggested in a chat, from a template."
            : schedule.instructions_from_person ? "Suggested in a chat, from your own words there."
              : "Suggested in a chat. Its agent wrote the first version of these instructions."}</p>}
          <dl className="schedule-work__facts">
            <dt>Project</dt><dd>{schedule.target.kind === "project" ? projects[schedule.target.project_id]?.name ?? "Project not reported"
              : schedule.target.kind === "projects" ? schedule.target.project_ids.map((id) => projects[id]?.name ?? "Project not reported").join(", ") : "This computer"}</dd>
            <dt>Tool</dt><dd>{harness?.display_name || harnessLabel(schedule.work.harness)}</dd>
            <dt>Model</dt><dd>{schedule.work.model ? displayModel(schedule.work.model, harness, schedule.work.model) : "Tool default"}</dd>
            <dt>Effort</dt><dd>{schedule.work.effort ? effortLabel(schedule.work.effort) : "Tool default"}</dd>
            <dt>Mode</dt><dd>{modeLabel(schedule.work.mode)}</dd>
          </dl>
        </div>
      </Section>
      <Section title="Recent runs">
        {detail?.runs.length ? <div className="group">{detail.runs.map((run, index) => <RunRow key={`${run.fired_at}/${run.task_id ?? index}`}
          run={run} timeZone={view?.time_zone} open={(taskId, runId) => ui.push({ screen: "receipt", taskId, runId, fromSchedule: true })} />)}</div>
          : <p className="work-muted">It hasn’t run yet.</p>}
      </Section>
      <Button className="schedule-detail__delete" variant="stop-outline" icon={Trash2} disabled={disabled} onClick={() => setConfirm(true)}>Delete schedule</Button>
      <Sheet open={confirm} onClose={() => setConfirm(false)} title="Delete schedule?" subtitle={schedule.name}
        footer={<><Button onClick={() => setConfirm(false)}>Cancel</Button><Button variant="stop" disabled={disabled} onClick={doDelete}>Delete schedule</Button></>}>
        <p>It won’t run again on its own. Tasks it already started and their receipts stay on the computer.</p>
      </Sheet>
    </div>}
  </Screen>;
}
