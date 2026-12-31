// SPDX-License-Identifier: Apache-2.0
//
// Talk's root while no conversation is open, as a messaging app's chats
// (D-065): New conversation and the project's checklist, then its conversations, the latest
// activity first, each saying where it stands: the question it asks, what it
// is doing, or what it came to, and whether a reply waits unread. Archived
// ones are a tab of their own, kept to read. Tasks live in Work, one row away at the end. The tabs are up and
// the project's name heads it, opening the other projects.

import { Archive, ListTodo, MessageSquarePlus, Target } from "lucide-react";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTalkAll } from "../../app/talkScope";
import { ProjectSheet } from "../../shell/ProjectSheet";
import { shallowEqual, useApp, useHost, useLink, useUi } from "../../app/context";
import { Age } from "../../design/Age";
import { Button, IconButton } from "../../design/Button";
import { Segmented } from "../../design/Chip";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import type { Project, Task } from "../../protocol/types";
import { isActiveTask, isTaskRunning, projectTasks, replyAttention, stillFinishing, type HostState } from "../../state/projection";
import { ContextHeader } from "../../shell/ContextHeader";
import { ChecklistRow } from "../checklist/RequestChecklist";
import { Screen, useOnScreen } from "../../shell/Screen";
import { HelpersMark } from "../work/HelpersMark";
import { latestRun } from "../work/logic";
import { needsYouIn, useNeeds } from "../work/needsYou";
import { StandingLine, useStanding } from "../work/Standing";
import { taskAttentionReason } from "../work/taskActivity";
import { useArchive } from "../work/archive";
import { CHAT_GOAL_FEATURE } from "./goal";
import { CONVERSATIONS_FEATURE, CONVERSATIONS_UPDATE, conversationBadge } from "./conversation";
import { OutsideRow, outsideRows } from "./OutsideRows";
import { OUTSIDE_WEEK } from "./outside";
import { useOutsideList, useOutsidePull } from "./useOutside";
import "./outside.css";

export interface ConversationListPosition { part: "open" | "archived"; top: number }

/** The conversations here, sorted again only when a task or project changed:
 * this is asked on every event, most of them words arriving somewhere. */
function newestFirst(pid: string | null) {
  let from: Pick<HostState, "tasks" | "projects"> | undefined, list: Task[] = [];
  return (s: HostState) => {
    if (from?.tasks === s.tasks && from.projects === s.projects) return list;
    from = { tasks: s.tasks, projects: s.projects };
    return list = Object.values(s.tasks)
      .filter((t) => t.conversation && (pid ? t.project_id === pid : !!s.projects[t.project_id]))
      .sort((a, b) => b.updated_at - a.updated_at);
  };
}

export function TalkConversations({ project, positions }: { project: Project; positions?: Map<string, ConversationListPosition> }) {
  const { ui, session } = useApp();
  const across = useTalkAll();
  const pid = across ? null : project.project_id;
  const projects = useHost((s) => s.projects);
  const chosen = useUi((s) => s.projectId);
  const destination = (chosen ? projects[chosen] : undefined) ?? Object.values(projects).find((p) => p.home);
  const scope = pid ?? "all";
  const body = useRef<HTMLDivElement>(null);
  const outside = useOutsideList(pid);
  useOutsidePull(body, outside.supported && outside.online, outside.refresh);
  const recentOutside = outsideRows(outside.view?.conversations ?? [], pid, Date.now() - OUTSIDE_WEEK);
  // Until the computer has said which ones it has, there may be some to carry on.
  const looking = outside.supported && outside.online && !outside.view && !outside.error;
  const moreOutside = outsideRows(outside.view?.conversations ?? [], pid).length > Math.min(3, recentOutside.length)
    || (across && !!outside.view?.other_projects?.length);
  const [picking, setPicking] = useState<"conversation" | "goal" | null>(null);
  const all = useHost(useMemo(() => newestFirst(pid), [pid]), shallowEqual);
  const open = all.filter((t) => t.state !== "archived");
  const archived = all.filter((t) => t.state === "archived");
  const [part, setPart] = useState<"open" | "archived">(() => positions?.get(scope)?.part ?? "open");
  useLayoutEffect(() => {
    const el = body.current;
    if (!el) return;
    el.scrollTop = positions?.get(scope)?.top ?? 0;
    return () => { positions?.set(scope, { part, top: el.scrollTop }); };
  }, [scope, positions, part]);
  const conversations = part === "archived" && archived.length ? archived : open;
  const unread = useHost((s) => replyAttention(s).map((a) => a.task_id ?? ""), shallowEqual);
  // The next one opened is most often a new reply, or else near the top.
  const near = conversations.slice(0, 8).map((t) => t.task_id);
  const likely = [...near.filter((id) => unread.includes(id)), ...near.filter((id) => !unread.includes(id))].join();
  const active = useOnScreen();
  useEffect(() => active && likely ? session.readAhead(likely.split(",")) : undefined, [session, active, likely]);
  const drafts = useUi((s) => s.drafts);
  const online = useLink().state === "online";
  const supported = useHost((s) => !!s.capabilities?.features.includes(CONVERSATIONS_FEATURE));
  const goals = useHost((s) => !!s.capabilities?.features.includes(CHAT_GOAL_FEATURE));
  const archive = useArchive();
  const openNew = (projectId: string, kind: "conversation" | "goal") => {
    if (kind === "conversation") ui.newConversation(projectId);
    else if (goals) ui.newGoal(projectId);
  };
  const start = (kind: "conversation" | "goal") => {
    const target = across ? destination : project;
    if (target) openNew(target.project_id, kind);
    else setPicking(kind);
  };
  const destinationLabel = across && destination ? <span className="talk-conversation-destination">In {destination.name}</span> : undefined;

  // The same function each time, so a row is drawn again only for its own news.
  const ask = useRef(archive.ask);
  ask.current = archive.ask;
  const onArchive = useCallback((t: Task) => ask.current([t], () => toast(`Archived “${t.title}”`)), []);
  const row = (t: Task) => <ChatRow key={t.task_id} task={t} online={online} project={across ? projects[t.project_id]?.name : undefined}
    unread={unread.includes(t.task_id)} draft={!!drafts[`${t.project_id}/${t.task_id}`]?.text.trim()} canArchive={archive.can} onArchive={onArchive} />;

  return (
    <Screen header={<ContextHeader heading conversations />} className="talk-tasks" bodyRef={body}>
      {!supported && <Notice tone="unknown">{CONVERSATIONS_UPDATE}</Notice>}
      <Section>
        <div className="group">
          <ListRow icon={MessageSquarePlus} title="New conversation" subtitle={destinationLabel} disabled={!supported} onClick={() => start("conversation")} />
          {goals && <ListRow icon={Target} title="New goal" subtitle={destinationLabel} onClick={() => start("goal")} />}
          {!across && <ChecklistRow project={project} />}
        </div>
      </Section>
      {archived.length > 0 && (
        <Segmented<"open" | "archived">
          label="Show"
          value={part}
          onChange={setPart}
          options={[
            { value: "open", label: open.length ? `Open ${open.length}` : "Open" },
            { value: "archived", label: `Archived ${archived.length}` },
          ]}
        />
      )}
      <Section title="Conversations">
        {conversations.length > 0
          ? <div className="group">{conversations.map(row)}</div>
          : <p className="talk-muted">{archived.length ? "No open conversations." : recentOutside.length ? "None here yet. Start one, or carry on one from your computer below." : looking ? "None here yet." : "No conversations yet."}</p>}
      </Section>
      {recentOutside.length > 0 && <Section title="On your computer" action={moreOutside &&
        <Button size="sm" variant="quiet" onClick={() => ui.push({ screen: "outside_chats", ...(pid ? { projectId: pid } : {}) })}>See all</Button>}>
        <div className="group">{recentOutside.slice(0, 3).map(c => <OutsideRow key={`${c.harness}:${c.native_session}`} conversation={c} showProject={across} />)}</div>
      </Section>}
      {archive.sheet}
      <ProjectSheet open={picking === "conversation" || (picking === "goal" && goals)} conversations onClose={() => setPicking(null)}
        onChooseProject={(p) => { if (picking) openNew(p.project_id, picking); }} />
      <Section>
        <div className="group">
          <WorkDoor projectId={pid} online={online} />
        </div>
      </Section>
    </Screen>
  );
}

/** One conversation: its title, when it last moved, and where it stands. */
const ChatRow = memo(function ChatRow({ task: t, project, online, unread, draft, canArchive, onArchive }: {
  task: Task; project: string | undefined; online: boolean; unread: boolean; draft: boolean; canArchive: boolean; onArchive: (t: Task) => void;
}) {
  const { ui, session } = useApp();
  const run = useHost((s) => latestRun(t, s.runs));
  const reason = useHost((s) => taskAttentionReason(s, t));
  const standing = useStanding(t);
  const st = conversationBadge(t, run, undefined, reason);
  // One mark goes in front of what it says, as a question's does; a state
  // from before the connection dropped keeps its words and its own line.
  const inline = online && !!st && !!standing?.text && !standing.asking;
  return (
    <div className="talk-task-row">
      <ListRow
        title={t.title}
        subtitle={(project || standing) && <StandingLine standing={standing} where={project} mark={inline && st ? <><StatusBadge {...st} /><HelpersMark task={t} run={run} beside={st.label} /></> : null} />}
        meta={<Age at={t.updated_at} suffix=" ago" />}
        trailing={
          <span className="row__pills">
            {unread && <StatusMark kind="unread" label="New reply" />}
            {draft && <StatusMark kind="draft" label="Draft" />}
            {st && !inline && <span className={online ? "talk-conversation-state" : "talk-conversation-state row__reported"}>
              {!online && "Last reported "}<StatusBadge {...st} muted={!online} />
              <HelpersMark task={t} run={run} beside={st.label} muted={!online} />
            </span>}
          </span>
        }
        onTouch={() => session.touched(t.task_id)}
        onClick={() => ui.selectTask(t.project_id, t.task_id)}
      />
      {/* The computer keeps a chat open while what it started still runs. */}
      {!isActiveTask(t) && t.state !== "archived" && !(run && stillFinishing(run)) && (
        <IconButton icon={Archive} label={`Archive ${t.title}`} disabled={!canArchive} onClick={() => onArchive(t)} />
      )}
    </div>
  );
});

/** Tasks are Work's: a row saying what runs and waits there, which goes to it. */
function WorkDoor({ projectId: pid, online }: { projectId: string | null; online: boolean }) {
  const { ui } = useApp();
  const running = useHost((s) => (pid ? projectTasks(s, pid) : Object.values(s.tasks)).filter((t) => !t.conversation && isTaskRunning(s, t)).length);
  // The chats' own questions are on their rows above.
  const needs = useNeeds((s) => {
    const n = needsYouIn(s, pid);
    return n.requests.filter((a) => !s.tasks[a.task_id!]?.conversation).length + n.asks.filter((a) => !a.task.conversation).length;
  });
  const counts = (running > 0 || needs > 0) && <span className="talk-task-counts">
    {!online && "Last reported "}
    {running > 0 && <StatusMark kind="working" label={`${running} running`} count={running} muted={!online} />}
    {needs > 0 && <StatusMark kind="attention" label={`${needs} ${needs === 1 ? "needs" : "need"} you`} count={needs} muted={!online} />}
  </span>;
  return (
    <ListRow icon={ListTodo} title="Go to Tasks" subtitle={counts || "Start tasks, see results and fix issues"} chevron onClick={() => ui.selectTab("work")} />
  );
}
