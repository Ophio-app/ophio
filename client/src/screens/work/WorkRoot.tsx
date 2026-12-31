// SPDX-License-Identifier: Apache-2.0
//
// Work's root (D-056, D-065): New first, then Open, Finished and Archived as
// tabs, one on screen at a time, so what is still going is never mixed with
// what has ended. Open leads with what needs the person, the first of it
// outlined as the one to answer first, then what runs and Next up. Finished is
// where tasks are archived, one at a time or all at once; Archived keeps them
// to read. Work holds the tasks; Talk holds conversations. The project's name
// is the header's, so the body never repeats it, and the project's own doors
// are gathered at the end.

import { ReportNeedsYou } from "../../reports/Questions";
import { Archive, Bot, Inbox as InboxIcon, Settings, Workflow } from "lucide-react";
import { useState, type ReactNode } from "react";
import { shallowEqual, useApp, useHost } from "../../app/context";
import { Age } from "../../design/Age";
import { Button, IconButton } from "../../design/Button";
import { Segmented } from "../../design/Chip";
import { TextField } from "../../design/Field";
import { ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import type { Project, Task } from "../../protocol/types";
import { leftRunning, reviewAttention, type HostState } from "../../state/projection";
import { ChecklistRow, useShortScreen } from "../checklist/RequestChecklist";
import { WaitingHandoffs } from "../contribute/Waiting";
import { GithubDoors } from "../github/GithubDoors";
import { NewWork } from "./NewWork";
import { useArchive } from "./archive";
import { firstLine, HOLDER_TITLE, leftWords } from "../talk/intent";
import { isPrNeed, prsNeedYou } from "./attention";
import { helpersWorking, latestRun, taskMatches } from "./logic";
import { NeedsYouSection } from "./NeedsYouSection";
import { needsCount, needsYou, needsYouIn, useNeeds } from "./needsYou";
import { ProblemReportsLine } from "./ProblemReports";
import { QuestionsForYou } from "./QuestionsForYou";
import { AttentionList, EarlierTasks, listedAttention, SeenRow, TaskRow } from "./shared";
import { StageRow } from "./StageRow";
import { ScheduledRow } from "./ScheduledRow";
import { SetupChecksOffer } from "./SetupChecksOffer";
import { BillingNotices, ComputerNotices } from "./ComputerNotices";

export interface WorkView {
  project: Project;
  /** The project has any tasks at all, here or still on the computer. */
  any: boolean;
  /** The computer holds earlier tasks this device hasn't read yet. */
  older: boolean;
  /** Running now, queued ones and ones listed under Needs you aside. */
  running: Task[];
  /** The names of running ones listed under Needs you instead. */
  waitingAbove: string[];
  /** What a finished task left running, as a sentence. */
  leftRunning: string | null;
  /** Tasks that haven't ended: running, waiting in Next up or on the person. */
  open: number;
  /** Tasks whose run ended without a known result, to check. */
  unsettled: Task[];
  /** Ended tasks not yet archived, newest first. */
  finished: Task[];
  /** Archived tasks, newest first. */
  archived: Task[];
  /** Something waits in Next up. */
  queued: boolean;
  /** Next up as a row: what waits, or that nothing does. */
  nextUp: ReactNode;
  /** What Next up's door says while nothing waits. */
  nextUpNote: string;
  /** Why no work task can start, while that needs the person. */
  held: ReactNode;
  brief: { lead: string; more: string[]; since: number; gap: boolean };
  inboxCount: number;
  /** The pictures, videos and pages agents showed in the project. */
  shownCount: number;
  others: { project: Project; count: number; reason: string }[];
  onSettings: () => void;
  onSelect: (projectId: string) => void;
  /** Shown in place of everything else for a project with no tasks yet. */
  empty: ReactNode;
}

type Part = "open" | "finished" | "archived";

/** What an ended task listed elsewhere still has running, as a sentence. */
export function stillLeft(s: Pick<HostState, "runs">, tasks: readonly Task[]): string | null {
  const going = tasks.filter((t) => helpersWorking(t, latestRun(t, s.runs)) > 0);
  if (!going.length) return null;
  if (going.length > 1) return `Helpers from ${going.length} tasks are still running.`;
  const words = leftWords(leftRunning(latestRun(going[0]!, s.runs)!), `“${firstLine(going[0]!.title, HOLDER_TITLE)}”`);
  return `${words.Who} ${words.still}.`;
}

/** What Running says while it lists nothing: which tasks wait for the person
 * instead, above, and what an ended one left going. One project's list names
 * the project, since work in another can be going at the same time. */
export function runningElsewhere(waiting: readonly string[], left: string | null = null, project?: string): string {
  const first = left ?? `Nothing is running${project ? ` in ${project}` : ""} right now.`;
  if (!waiting.length) return first;
  return `${first} ${waiting.length === 1 ? `“${firstLine(waiting[0]!, HOLDER_TITLE)}” waits` : `${waiting.length} tasks wait`} for you above.`;
}

export function WorkRoot({ v }: { v: WorkView }) {
  const id = v.project.project_id;
  const needs = useNeeds((s) => needsCount(needsYouIn(s, id)) + needsYou(s).billing.length);
  // Opens on Open while anything is, here or waiting in another project.
  const [part, setPart] = useState<Part>(() => (needs || v.others.length || v.open || !v.finished.length ? "open" : "finished"));
  // A short screen has room for little above the fold: what agents ask right
  // now comes first there, and the checklist follows it.
  const short = useShortScreen();
  const checklist = short && <div className="group"><ChecklistRow project={v.project} /></div>;
  // A project with nothing yet still points to what waits in another.
  if (!v.any) return <><NewWork project={v.project} checklist={!short} /><WaitingHandoffs /><ComputerNotices /><ReportNeedsYou /><NeedsYouSection projectId={id} /><OtherProjects v={v} />{checklist}{v.empty}<ProjectDoors v={v} bare /></>;
  return (
    <>
      <NewWork project={v.project} checklist={!short} />
      <Segmented<Part>
        label="Show"
        className="work-parts"
        value={part}
        onChange={setPart}
        options={[
          { value: "open", label: v.open ? `Open ${v.open}` : "Open" },
          { value: "finished", label: v.finished.length ? `Finished ${v.finished.length}` : "Finished" },
          { value: "archived", label: "Archived" },
        ]}
      />
      {part === "open" ? (
        <div className="work-part">
          <WaitingHandoffs />
          <ComputerNotices />
          <ReportNeedsYou />
          <NeedsYouSection projectId={id} />
          <OtherProjects v={v} />
          <ProblemReportsLine />
          {checklist}
          <Section title="Running">
            {v.held}
            {!v.running.length && !v.held && <p className="work-muted">{runningElsewhere(v.waitingAbove, v.leftRunning, v.project.name)}</p>}
            <div className="group">
              {v.running.map((t) => <TaskRow key={t.task_id} task={t} />)}
              <LiveAgents />
            </div>
          </Section>
          {v.unsettled.length > 0 && (
            <Section title="To check">
              <div className="group">{v.unsettled.map((t) => <TaskRow key={t.task_id} task={t} />)}</div>
            </Section>
          )}
          <Section title="Next up">{v.nextUp}</Section>
        </div>
      ) : part === "finished" ? (
        <>{checklist}<Finished v={v} /></>
      ) : (
        <>{checklist}<Archived v={v} /></>
      )}
      <ProjectDoors v={v} showScheduled={part !== "open"} />
    </>
  );
}

/** Ended tasks, newest first: Unread, those not opened since they ended,
 * then Read. Each task has Archive, and each part its own Archive all. */
function Finished({ v }: { v: WorkView }) {
  const id = v.project.project_id;
  // Each Unread task's results, which count as seen once its row has been
  // looked at: their notifications have done their job.
  const results = useHost((s) => {
    const by: Record<string, string> = {};
    for (const a of reviewAttention(s)) if (a.task_id && s.tasks[a.task_id]?.project_id === id) by[a.task_id] = by[a.task_id] ? `${by[a.task_id]} ${a.attention_id}` : a.attention_id;
    return by;
  }, shallowEqual);
  const archive = useArchive();
  const parts = [
    { title: "Unread", tasks: v.finished.filter((t) => !!results[t.task_id]) },
    { title: "Read", tasks: v.finished.filter((t) => !results[t.task_id]) },
  ];
  // Several pull requests that need the person are one line that opens.
  const waiting = useHost((s) => Object.fromEntries(reviewAttention(s)
    .filter((a) => isPrNeed(a) && s.tasks[a.task_id!]?.project_id === id).map((a) => [a.task_id!, a.body ?? ""])), shallowEqual);
  const stuck = v.finished.filter((t) => t.task_id in waiting);
  const pulled = (t: Task) => stuck.length > 1 && t.task_id in waiting;
  const row = (t: Task) => (
    <SeenRow as="li" key={t.task_id} className="work-task-row" ids={results[t.task_id]?.split(" ") ?? NONE}>
      <TaskRow task={t} why={waiting[t.task_id]} />
      <IconButton icon={Archive} label={`Archive ${t.title}`} disabled={!archive.can}
        onClick={() => archive.ask([t])} />
      <SetupChecksOffer task={t} />
    </SeenRow>
  );
  return (
    <div className="work-part">
      <BriefRow brief={v.brief} />
      {parts.map(({ title, tasks }) => tasks.length > 0 && (
        <Section key={title} title={title} action={tasks.length > 1 && (
          <Button size="sm" variant="secondary" icon={Archive} disabled={!archive.can}
            aria-label={`Archive all ${tasks.length} ${title.toLowerCase()}`}
            onClick={() => archive.ask(tasks)}>Archive all {tasks.length}</Button>
        )}>
          <ul className="group" role="list">
            {tasks.some(pulled) && <li>
              <details className="work-attention-group">
                <summary>{prsNeedYou(tasks.filter(pulled).length)}</summary>
                <ul role="list">{tasks.filter(pulled).map(row)}</ul>
              </details>
            </li>}
            {tasks.filter((t) => !pulled(t)).map(row)}
          </ul>
        </Section>
      ))}
      {!v.finished.length && !v.older && <p className="work-muted">Tasks move here when they finish, fail or are stopped.</p>}
      <EarlierTasks projectId={id} />
      {archive.sheet}
    </div>
  );
}

const NONE: string[] = [];

/** Archived tasks, kept to read, and a search once there are a few. */
function Archived({ v }: { v: WorkView }) {
  const [search, setSearch] = useState("");
  const shown = v.archived.filter((t) => taskMatches(t, search));
  return (
    <div className="work-part">
      {v.archived.length > 5 && <TextField label="Find an archived task" placeholder="Title or request" value={search} onChange={setSearch} type="search" />}
      {shown.length > 0
        ? <div className="group">{shown.map((t) => <TaskRow key={t.task_id} task={t} />)}</div>
        : !v.older && <p className="work-muted">{search.trim() ? "No archived task matches." : "Tasks you archive from Finished stay here, with their history, to read."}</p>}
      <EarlierTasks projectId={v.project.project_id} />
    </div>
  );
}

/** Everything the project alerted about and nobody has looked at yet: what
 * waits for the person first, then, unless `results` is false, results to look at. */
export function NeedsYouList({ projectId, results: withResults = true }: { projectId: string; results?: boolean }) {
  const results = useNeeds((s) => withResults && listedAttention(s, projectId, true).length > 0);
  const needs = useNeeds((s) => { const n = needsYouIn(s, projectId); return needsCount(n) + n.older.length + needsYou(s).billing.length; });
  return <>
    <BillingNotices />
    <ReportNeedsYou />
    <AttentionList projectId={projectId} lead quiet />
    <QuestionsForYou projectId={projectId} first />
    {!needs && <p className="work-muted">Nothing needs you right now.</p>}
    {results && <Section title="To look at"><AttentionList projectId={projectId} review quiet unfold={!needs} /></Section>}
  </>;
}

/** What happened since the person last looked, in a line that opens. */
function BriefRow({ brief }: { brief: WorkView["brief"] }) {
  if (!brief.more.length && !brief.since && !brief.gap) return <p className="work-brief-row work-brief-row--flat">{brief.lead}</p>;
  return (
    <details className="work-brief-row">
      <summary>{brief.lead}</summary>
      {brief.more.length > 0 && <ul>{brief.more.map((s) => <li key={s}>{s}</li>)}</ul>}
      {brief.since > 0 && <p className="work-caption">Last looked <Age at={brief.since} suffix=" ago" /></p>}
      {brief.gap && (
        <Notice tone="unknown">
          You were away longer than the computer keeps every step, so this may leave something out. Each task still shows where it stands.
        </Notice>
      )}
    </details>
  );
}

/** Other projects waiting on the person, one row each that goes there; the
 * name stands out, as a project that isn't the one shown. */
function OtherProjects({ v }: { v: WorkView }) {
  if (!v.others.length) return null;
  return (
    <Section title="Other projects">
      <div className="group">
        {v.others.map((g) => (
          <ListRow key={g.project.project_id} title={<>{g.count} in <strong className="work-other">{g.project.name}</strong></>} subtitle={g.reason} chevron
            onClick={() => v.onSelect(g.project.project_id)} />
        ))}
      </div>
    </Section>
  );
}

function inboxNote(v: WorkView) {
  const here = `${v.inboxCount} on this device`;
  return v.shownCount ? `${v.shownCount} from agents · ${here}` : `${here} · none from agents yet`;
}

/** Every agent at work on the computer, in any project, after this one's. */
function LiveAgents() {
  const { ui } = useApp();
  return <ListRow icon={Bot} title="Live agents" chevron onClick={() => ui.push({ screen: "agents" })} />;
}

/** Everything about the project that isn't today's work, behind one door
 * each. `bare` is a project with nothing yet, whose body has no Running or
 * Next up, so their doors join these. */
function ProjectDoors({ v, bare = false, showScheduled = false }: { v: WorkView; bare?: boolean; showScheduled?: boolean }) {
  const { ui } = useApp();
  const p = v.project;
  const where = [p.vcs?.branch, p.vcs?.dirty_files != null ? `${p.vcs.dirty_files} changed ${p.vcs.dirty_files === 1 ? "file" : "files"}` : null]
    .filter(Boolean).join(" · ");
  return (
    <Section title="Project">
      <div className="group">
        <GithubDoors project={p} />
        {bare && <ListRow icon={Workflow} title="Next up" subtitle={v.nextUpNote} chevron onClick={() => ui.push({ screen: "next_up" })} />}
        {(bare || showScheduled) && <ScheduledRow />}
        {bare && <LiveAgents />}
        <ListRow icon={InboxIcon} title="Capture inbox" subtitle={inboxNote(v)} chevron onClick={() => ui.push({ screen: "inbox" })} />
        <StageRow project={p} />
        <ListRow icon={Settings} title="Project settings" subtitle={where || undefined} chevron onClick={v.onSettings} />
      </div>
    </Section>
  );
}
