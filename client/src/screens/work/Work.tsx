// SPDX-License-Identifier: Apache-2.0
import { ChevronRight, Folder, Play, Workflow } from "lucide-react";
import { lazy, Suspense, useMemo, useState } from "react";
import { shallowEqual, useApp, useCommand, useHost, useUi } from "../../app/context";
import { Button } from "../../design/Button";
import { Empty, ListRow } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Screen, useRoute } from "../../shell/Screen";
import { isActiveTask, openAttention, projectTasks, type HostState } from "../../state/projection";
import { useStore } from "../../state/store";
import type { Command, QueueView, Run, Task } from "../../protocol/types";
import type { RouteProps } from "../types";
import { goesOn, hasEndedTask, latestRun } from "./logic";
import { needsYouFirst, taskAttentionReasons } from "./taskActivity";
import { projectAttention } from "./attention";
import { needsYouIn, useNeeds } from "./needsYou";
import { buildBrief, digestSentences } from "./brief";
import { inboxStore } from "./inbox";
import { useProjectPages, useProjectShown } from "./useProjectShown";
import { useVisitCutoff } from "./local";
import ProjectSheet from "./ProjectSheet";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { ConnectionNote, useCanWork, useOpenTask } from "./shared";
import { writerActivity, writerHold, writerHoldState, writerHoldText } from "../talk/intent";
import { cutOffHold, expectQueue, frontHeld, heldSaid, pendingQueueItems, projectWriter, queueHold, queueItemState, queueState, useQueue } from "./useQueue";
import "./work.css";
import { ContextHeader } from "../../shell/ContextHeader";
import { ProjectSheet as Projects } from "../../shell/ProjectSheet";
import { stillLeft, WorkRoot, type WorkView } from "./WorkRoot";
import { ScheduledRow } from "./ScheduledRow";
import { WaitingHandoffs } from "../contribute/Waiting";
import { ComputerNotices } from "./ComputerNotices";
import { StarPrompt } from "./StarPrompt";
// All's list loads only when All is chosen, so a project's Tasks stays as quick to open.
const AllWork = lazy(() => import("./AllWork").then((m) => ({ default: m.AllWork })));
import { useEveryProject } from "../../app/everyProject";

/** The runs of `tasks`, in the order the runs record lists them, found again
 * only when the runs or the tasks change rather than on every store update. */
function runsOf(tasks: Task[]): (s: HostState) => Run[] {
  const ids = new Set(tasks.map((t) => t.task_id));
  let found: { from: HostState["runs"]; runs: Run[] } | null = null;
  return (s) => {
    if (found?.from !== s.runs) found = { from: s.runs, runs: Object.values(s.runs).filter((r) => ids.has(r.task_id)) };
    return found.runs;
  };
}

export default function Work(_: RouteProps<"work">) {
  const id = useUi((s) => s.projectId);
  // With All computers, every project on every one, until one is chosen.
  const everywhere = useEveryProject(useRoute().tab);
  return everywhere ? <Suspense fallback={<Screen header={<ContextHeader heading inert />} className="work-screen work-root"><div className="screen__loading" aria-busy="true" /></Screen>}><AllWork /></Suspense> : <ProjectWork key={id ?? "none"} projectId={id} />;
}
function ProjectWork({ projectId }: { projectId: string | null }) {
  const { profile, session, ui } = useApp();
  const { active } = useRoute();
  const projects = useHost((s) => Object.values(s.projects), shallowEqual);
  const project = projects.find((p) => p.project_id === projectId);
  // Keep the sorted project list while live messages arrive. Conversations,
  // archived or not, are Chat's to show.
  const work = useHost(useMemo(() => {
    let from: HostState["tasks"] | undefined;
    let rows: Task[] = [];
    return (s: HostState) => {
      if (projectId && from !== s.tasks) {
        from = s.tasks;
        rows = projectTasks(s, projectId).filter((t) => !t.conversation);
      }
      return rows;
    };
  }, [projectId]), shallowEqual);
  const tasks = useMemo(() => work.filter((t) => t.state !== "archived"), [work]);
  const archived = useMemo(() => work.filter((t) => t.state === "archived"), [work]);
  const runs = useHost(useMemo(() => runsOf(tasks), [tasks]), shallowEqual);
  const attention = useHost((s) => openAttention(s).filter(a => a.task_id && s.tasks[a.task_id]?.project_id === projectId), shallowEqual);
  const acrossProjects = useNeeds(projectAttention, (a, b) => a.length === b.length && a.every((group, i) => shallowEqual(group, b[i])));
  const heard = useHost((s) => !!s.lastHeardAt);
  const gap = useHost((s) => s.gaps.length > 0);
  const [settings, setSettings] = useState(false);
  const [switcher, setSwitcher] = useState(false);
  const key = `${profile.profileId}.seen.${projectId}`;
  const since = useVisitCutoff(key, active && !!projectId, () => session.state.get().lastHeardAt);
  const { queue } = useQueue(projectId);
  const brief = useMemo(() => buildBrief(projectId ?? "", since, tasks, runs, queue), [projectId, since, tasks, runs, queue]);
  const digest = useMemo(() => digestSentences(brief), [brief]);
  const inboxCount = useStore(
    inboxStore(profile.profileId),
    (s) => s.items.length,
  );
  // What agents showed waits in the inbox beside what was shared here.
  const shown = useProjectShown(projectId);
  const pages = useProjectPages(projectId);
  const shownCount = shown.media.length + pages.length;
  // Each task shows in one place: one waiting on the person is under Needs
  // you alone, not Running, To check, Next up or Finished as well.
  const needsYou = useMemo(() => new Set(attention.flatMap((a) => a.task_id ?? [])), [attention]);
  const askIds = useNeeds((s) => {
    const n = projectId ? needsYouIn(s, projectId) : null;
    return n ? [...n.asks, ...n.older].map((a) => a.task.task_id) : [];
  }, shallowEqual);
  const asking = useMemo(() => new Set(askIds), [askIds]);
  // Between turns, one whose helpers still work or that checks back by itself
  // isn't finished: it goes on under Running.
  const goingOn = useMemo(() => {
    const byId = Object.fromEntries(runs.map((r) => [r.run_id, r]));
    return tasks.filter((t) => goesOn(t, latestRun(t, byId)));
  }, [tasks, runs]);
  const ended = useMemo(() => {
    const on = new Set(goingOn);
    return tasks.filter((t) => hasEndedTask(t) && !on.has(t) && !asking.has(t.task_id));
  }, [tasks, goingOn, asking]);
  const items = useMemo(() => pendingQueueItems(queue), [queue]);
  const going = useMemo(() => {
    const waiting = new Set(items.map((item) => item.task_id));
    return tasks.filter((t) => isActiveTask(t) && !waiting.has(t.task_id));
  }, [tasks, items]);
  const reasons = useHost((s) => taskAttentionReasons(s, going), shallowEqual);
  const elsewhere = (t: Task) => needsYou.has(t.task_id) || asking.has(t.task_id);
  const now = [...needsYouFirst(going.filter((t) => !elsewhere(t)), reasons), ...goingOn.filter((t) => !elsewhere(t))];
  const left = useHost((s) => stillLeft(s, goingOn.filter(elsewhere)));
  const older = useHost((s) => !!projectId && projectId in s.olderTasks);
  const queued = !!project && items.length > 0;
  // A run that ended without a known result keeps the project's writer, so
  // nothing is running and yet Work tasks can't start. Say which task it is.
  const held = useHost(
    (s) => writerHold(projectId ? projectWriter(s, projectId) : null, s),
    shallowEqual,
  );
  const openTask = useOpenTask();
  // Where Needs you already asks how it went, once is enough.
  const askedAbove = attention.some((a) => a.kind === "reconciliation_required" && a.task_id === held?.task?.task_id);
  const heldNotice = project && held?.unresolved && !askedAbove && (
    <Notice
      tone="warn"
      title="Waiting for you to check"
      action={
        held.task && (
          <Button size="sm" variant="secondary" trailingIcon={ChevronRight} onClick={() => openTask(held.task!)}>
            Check it
          </Button>
        )
      }
    >
      {writerHoldText(held, project.name)}
    </Notice>
  );
  const firstTask = project && !tasks.length && (
    <Empty icon={Folder} title="A clear place to begin">
      Tasks and their results will appear here. A new task stays a draft
      until you review it.
    </Empty>
  );
  const noProject = (
    <Empty
      icon={Folder}
      title={heard ? "Choose a project" : "Waiting for the computer"}
      action={
        projects.length ? (
          <Button onClick={() => setSwitcher(true)}>Choose project</Button>
        ) : (
          <Button onClick={() => setSettings(true)}>Add project</Button>
        )
      }
    >
      Projects are folders you choose on the computer.
    </Empty>
  );
  const view: WorkView | null = project ? {
    project,
    any: tasks.length > 0 || archived.length > 0 || older,
    older,
    running: now,
    waitingAbove: going.filter((t) => needsYou.has(t.task_id)).map((t) => t.title),
    leftRunning: held?.helpers ? `${writerActivity(held, project.name)}.` : left,
    open: tasks.length - ended.length,
    // Ended without a known result: the one holding the project has its notice.
    unsettled: tasks.filter((t) => t.state === "reconciliation_required" && t.task_id !== held?.task?.task_id && !needsYou.has(t.task_id)),
    finished: ended,
    archived,
    queued,
    nextUp: queued ? <QueuedWork queue={queue!} items={items} /> : <NothingNextUp queue={queue} />,
    nextUpNote: queue ? queue.paused ? "Paused · Empty" : "Empty" : "Not loaded yet",
    held: heldNotice || null,
    brief: { lead: digest.lead, more: digest.details, since, gap },
    inboxCount,
    shownCount,
    others: acrossProjects.filter((group) => group.project.project_id !== projectId),
    onSettings: () => setSettings(true),
    onSelect: (id) => ui.selectProject(id),
    empty: firstTask,
  } : null;
  return (
    <Screen header={<ContextHeader heading />} className="work-screen work-root">
      <ConnectionNote />
      {view ? <WorkRoot v={view} /> : <><WaitingHandoffs /><ComputerNotices />{noProject}</>}
      {project && <StarPrompt covered={settings || switcher} />}
      {settings && <ProjectSheet project={project} onClose={() => setSettings(false)} />}
      <Projects open={switcher} onClose={() => setSwitcher(false)} />
    </Screen>
  );
}

/** Next up while nothing waits in it. */
function NothingNextUp({ queue }: { queue: QueueView | null | undefined }) {
  const { ui } = useApp();
  return (
    <div className="group">
      <ListRow
        icon={queue?.paused ? undefined : Workflow}
        title={queue ? "No tasks lined up" : "Not loaded yet"}
        ariaLabel={`Open Next up: ${queue ? "No tasks lined up" : "Not loaded yet"}`}
        subtitle={queue ? queue.paused && <StatusMark kind="paused" label="Paused" /> : "Lined-up tasks show here once the computer sends them"}
        chevron
        onClick={() => ui.push({ screen: "next_up" })}
      />
      <ScheduledRow />
    </div>
  );
}

/**
 * The first task waiting in Next up and the one thing it waits for, said
 * once, since a paused queue starts nothing and is easy to forget. One
 * action: Resume while paused, otherwise open Next up. Resume shows at once,
 * and comes back with a stop toast if the computer refuses.
 */
function QueuedWork({ queue, items }: { queue: QueueView; items: QueueView["items"] }) {
  const { ui, session } = useApp();
  const front = items[0]!;
  const title = useHost((s) => s.tasks[front.task_id]?.title);
  const hold = useHost((s) => frontHeld(front, (s.tasks[front.task_id]?.mode ?? "work") !== "work",
    queueHold(s, queue.project_id, front.task_id), cutOffHold(s, queue.project_id)), shallowEqual);
  const can = useCanWork();
  const send = useCommand();
  const resuming = !queue.paused && session.state.base().queues[queue.project_id]?.paused;
  const state = queueState(queue, items, hold);
  const resume = () => {
    const body: Command = { command: "queue_resume", project_id: queue.project_id };
    const expected = expectQueue(session.state, queue.project_id, body, queue.revision);
    expected.sending(queue.revision);
    void send(body, { label: "Resume Next up", expectedRevision: queue.revision }).then((r) => expected.settled(!!r));
  };
  const why = state === "Blocked" && front.state.state === "blocked" ? heldSaid(front.state.reason)
    : state === "Paused" ? queueItemState(front, 0, hold)
    : hold ? writerHoldState(hold) : null;
  const row = (
    <ListRow
      title={title ?? "Task details not reported"}
      ariaLabel={`Open Next up: ${title ?? "first task"}`}
      subtitle={<>
        {resuming ? <StatusMark kind="syncing" label="Resuming…" />
          : state === "Waiting" ? <StatusMark kind="waiting" label={state} /> : <StatusBadge label={state} />} · {items.length} waiting
        {why && why !== "Waiting" && <> · {why}</>}
      </>}
      chevron
      onClick={() => ui.push({ screen: "next_up" })}
    />
  );
  const paused = queue.paused && (
    <>
      <p className="work-muted">{queue.pause_reason ?? "Next up is paused. Resume it to let tasks start."}</p>
      <Button variant="secondary" icon={Play} disabled={!can} onClick={resume}>
        Resume Next up
      </Button>
    </>
  );
  return <div className="group">{row}<ScheduledRow />{paused && <div className="work-paused">{paused}</div>}</div>;
}
