// SPDX-License-Identifier: Apache-2.0
import { checkingLabel } from "../../app/checksFeature";
import { deviceTimeZone, scheduleTime } from "../../app/schedules";
import {
  ArrowDown,
  ArrowUp,
  CircleHelp,
  Clock,
  Ellipsis,
  ListOrdered,
  Pause,
  Play,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  shallowEqual,
  useApp,
  useCommand,
  useHost,
  useLink,
  useUi,
} from "../../app/context";
import { Button, IconButton } from "../../design/Button";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { Pill } from "../../design/Chip";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { Screen } from "../../shell/Screen";
import { useStore } from "../../state/store";
import { helpersFinishing, leftRunning } from "../../state/projection";
import type { Command, QueueAuthorization, QueueItem, QueueView, Run, Task } from "../../protocol/types";
import type { RouteProps } from "../types";
import { dependencyError } from "./logic";
import {
  CommandFeedback,
  ConnectionNote,
  FromChatMark,
  TaskPermissionNote,
  inDoubt,
  useCanWork,
  useOpenTask,
  useUnconfirmedCommand,
} from "./shared";
import { cutOffHold, expectQueue, frontHeld, GO_AHEAD, heldSaid, pendingQueueItems, projectWriter, queueItemState, queueOrder, queueState, startsItself, useMinute, useQueue, waitingOn, waitsItsTurn } from "./useQueue";
import { ContinueCutOff } from "./ContinueCutOff";
import { useLocalText } from "./local";
import { leftWords, writerActivity, writerHold } from "../talk/intent";
import "./work.css";
import { useWarning } from "../../app/warnings";

type Editing = {
  mode: "remove" | "dependencies" | "authorization";
  item: QueueItem;
  revision: number;
};
/** When a go-ahead runs out, with its day: a time alone read as already past. */
const lasts = (item: QueueItem, now: number) => scheduleTime(item.authorization_expires_at!, deviceTimeZone(), now);
type ForeignDependency = { item: QueueItem; title: string };

/** The holding task is named above this line, so only what it left is said here. */
function leftHere(run: Run): string {
  const left = leftRunning(run);
  if (!left.left) return "Its turn has ended, but helpers it started are still finishing. Nothing else can change files until they end.";
  const words = leftWords(left, null);
  return `Its turn has ended, but ${words.who} ${words.still}. Nothing else can change files until ${words.they}.`;
}

export default function NextUp(_: RouteProps<"next_up">) {
  const { ui, session } = useApp();
  const projectId = useUi((s) => s.projectId);
  const { queue, error, allowed, reload } = useQueue(projectId);
  const tasks = useHost((s) => s.tasks);
  const projects = useHost((s) => s.projects);
  const queues = useHost((s) => s.queues);
  const foreignItems = useMemo(() => {
    const items = new Map<string, ForeignDependency>();
    for (const other of Object.values(queues)) {
      if (other.project_id === projectId) continue;
      const project = projects[other.project_id]?.name ?? "Another project";
      for (const item of other.items) {
        const title = tasks[item.task_id]?.title ?? "Task not reported";
        items.set(item.item_id, { item, title: `${title} (${project})` });
      }
    }
    return items;
  }, [projectId, projects, queues, tasks]);
  const missingQueues = useMemo(() => Object.keys(projects).filter(
    (id) => id !== projectId && !queues[id],
  ), [projectId, projects, queues]);
  const writerId = useHost((s) => projectId ? projectWriter(s, projectId) : null);
  const held = useHost((s) => writerHold(writerId, s), shallowEqual);
  const cut = useHost((s) => projectId ? cutOffHold(s, projectId) : null, shallowEqual);
  const writer = held?.task;
  const writerRun = useHost((s) => writerId ? s.runs[writerId] : undefined);
  const hasWriter = !!writerId;
  const openTask = useOpenTask();
  const online = useLink().state === "online";
  const writerDescription = !hasWriter
    ? null
    : writer && checkingLabel(writer)
      ? `${checkingLabel(writer)}. Nothing else can change files until Ophio finishes checking.`
    : held?.checkJob
      ? `${writerActivity(held, "this project")}. Nothing else can change files until these checks end.`
    : !writerRun
      ? null
      : writerRun.state === "reconciliation_required"
        ? "It stopped without saying whether it finished. Nothing else can change files until you look it over and say how it went."
        : writerRun.state === "stopping"
          ? "Stopping. The computer is checking what ended."
          : helpersFinishing(writerRun)
            ? leftHere(writerRun)
            : writer?.conversation && !["completed", "failed", "interrupted", "admitted", "dispatching"].includes(writerRun.state)
              ? writerRun.state === "awaiting_approval"
                ? "This chat is waiting for your approval before its reply can end. Work can start when its reply ends."
                : writerRun.state === "awaiting_input"
                  ? "This chat is waiting for your answer before its reply can end. Work can start when its reply ends."
                  : "This chat holds the project while it replies. Work can start when its reply ends."
              : ["completed", "failed", "interrupted"].includes(writerRun.state)
                ? `This ${writer?.conversation ? "reply" : "task"} has ended. The computer is checking that nothing is still changing this project.`
              : ["admitted", "dispatching"].includes(writerRun.state)
                ? `Starting. Other work can start when this ${writer?.conversation ? "reply" : "task"} finishes.`
                : writerRun.state === "awaiting_approval"
                  ? "Waiting for your approval. Other work can start when this task finishes."
                  : writerRun.state === "awaiting_input"
                    ? "Waiting for you to resume this task. Other work can start when it finishes."
                    : <StatusMark kind="working" label="Running. This task is changing files." muted={!online} />;
  const pendingItems = useMemo(() => pendingQueueItems(queue), [queue]);
  const order = useMemo(() => queueOrder(queue?.items ?? []), [queue?.items]);
  // Show the order the person chose, but don't claim the computer has changed
  // start permissions, or resumed, until it reports that change.
  const confirmed = projectId ? session.state.base().queues[projectId] : undefined;
  const changingOrder = confirmed?.items !== queue?.items;
  const resuming = confirmed?.paused && !queue?.paused;
  const holdOf = (item: QueueItem | undefined) => frontHeld(item, (tasks[item?.task_id ?? ""]?.mode ?? "work") !== "work", held, cut);
  const frontHold = holdOf(pendingItems[0]);
  const state = queue && queueState(queue, pendingItems, frontHold);
  // One lit action: clear what holds the project, then start the front task,
  // and only while neither can be done, let the rest start by themselves.
  const canStart = !!pendingItems[0] && pendingItems[0].state.state !== "blocked" && !frontHold;
  // Which tasks show the rest of what can be done with them.
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const toggle = (id: string) => setOpened((s) => { const next = new Set(s); if (!next.delete(id)) next.add(id); return next; });
  const [editing, setEditing] = useState<Editing | null>(null);
  const warn = useWarning("next_up.remove");
  const can = useCanWork();
  const send = useCommand();
  const [pending, setPending] = useState(false);
  const confirmedItems = useMemo(() => new Set(confirmed?.items.map((i) => i.item_id)), [confirmed?.items]);
  const matchesQueue = (body: Command) => body.command.startsWith("queue_") &&
    (("project_id" in body && body.project_id === projectId) || ("item_id" in body && !!body.item_id && confirmedItems.has(body.item_id)));
  const commands = useStore(session.commands, (all) => Object.values(all).filter((c) => matchesQueue(c.body)), shallowEqual);
  // A change still on its way isn't in doubt: the next one waits for it.
  // Only one whose outcome is unknown holds the list back.
  const uncertain = commands.some((c) => c.phase !== "sending" && inDoubt(session, online, c));
  const lastStopped = useStore(session.commands, (all) =>
    Object.values(all)
      .filter(
        (c) =>
          c.body.command === "stop_task" &&
          tasks[c.body.task_id]?.project_id === projectId,
      )
      .at(-1),
  );
  const stopped =
    lastStopped?.body.command === "stop_task"
      ? tasks[lastStopped.body.task_id]
      : undefined;
  // Pausing holds what's waiting; a task already running carries on.
  const running = hasWriter && !writer?.conversation && writerRun && ["admitted", "dispatching", "working", "awaiting_approval", "awaiting_input"].includes(writerRun.state) ? writer : undefined;
  // Next up's changes go one at a time. Each is made against the queue's
  // revision, so one tapped while another is on its way waits for it and
  // goes against the revision that one leaves; the buttons stay usable.
  const line = useRef<Promise<number | null> | null>(null);
  const sendQueue = (body: Command, label: string, revision: number) => {
    const pausing = body.command === "queue_pause" || body.command === "queue_resume";
    // A move, removal or resume shows at once. If the computer refuses it,
    // the queue goes back and the refusal is a toast, so it never changes
    // back silently. A pause waits for the computer: until it answers,
    // tasks may still start.
    const shown = body.command === "queue_move" || body.command === "queue_remove" || body.command === "queue_resume";
    const waits = pausing && !shown;
    if (waits) setPending(true);
    const before = line.current;
    const expected = projectId && shown ? expectQueue(session.state, projectId, body, revision, !!before) : null;
    const mine = (async () => {
      let at = before ? await before : revision;
      // A move made over one the computer refused goes back with it; a
      // pause or resume still goes, against the queue as it is.
      if (at === null && pausing && projectId) at = session.state.base().queues[projectId]?.revision ?? null;
      if (at === null) {
        expected?.settled(false);
        return null;
      }
      expected?.sending(at);
      const r = await send(body, {
        label,
        expectedRevision: at,
        toastErrors: !!expected,
      });
      expected?.settled(!!r);
      return r ? at + 1 : null;
    })();
    line.current = mine;
    void mine.finally(() => {
      if (line.current === mine) line.current = null;
      if (waits) setPending(false);
    });
    return mine;
  };
  const now = useMinute();
  const asking = pendingItems.filter((i) => !startsItself(i, now) && tasks[i.task_id]?.kind !== "computer_use");
  const linked = pendingItems.some((i) => i.depends_on.length > 0);
  const movable = pendingItems.some((i) => startsItself(i, now));
  const [allowing, setAllowing] = useState(false);
  // Last first: the front one may start the moment it's allowed, which
  // changes the queue under the ones still to go.
  const allowAll = async () => {
    if (!queue) return;
    setAllowing(true);
    try {
      let at = queue.revision;
      for (const item of [...asking].reverse()) {
        const body: Command = { command: "queue_set_authorization", item_id: item.item_id, authorization: "auto_start" };
        const allow = (revision: number) => sendQueue(body, `Let ${tasks[item.task_id]?.title ?? "this task"} start by itself`, revision);
        let next = await allow(at);
        if (next === null) {
          // Something started or moved meanwhile. Once more, against the queue as it is now.
          const current = session.state.base().queues[queue.project_id];
          if (!current || current.revision === at) return;
          if (!pendingQueueItems(current).some((i) => i.item_id === item.item_id)) { at = current.revision; continue; }
          next = await allow(current.revision);
          if (next === null) return;
        }
        at = next;
      }
    } finally {
      setAllowing(false);
    }
  };
  const safety = queue ? (
    <div className="work-safety">
      <Button
        size="lg"
        variant={queue.paused ? "secondary" : "warn"}
        icon={queue.paused ? Play : Pause}
        pending={pending}
        disabled={!can || pending || uncertain}
        onClick={() =>
          void sendQueue(
            {
              command: queue.paused ? "queue_resume" : "queue_pause",
              project_id: queue.project_id,
            },
            queue.paused ? "Resume Next up" : "Pause Next up",
            queue.revision,
          )
        }
      >
        {pending ? "Pausing…" : queue.paused ? "Resume Next up" : "Pause Next up"}
      </Button>
      {pending && !queue.paused && <p className="work-caption" role="status">Tasks may still start until the computer confirms the pause.</p>}
    </div>
  ) : undefined;
  return (
    <Screen title="Next up" className="work-screen" footer={safety}
      actions={state === "Running" && pendingItems.length > 0 && !resuming && !changingOrder && (
        <StatusMark kind="working" label="Next up running" muted={!online} />
      )}>
      <div className="work-stack">
        <ConnectionNote />
        <TaskPermissionNote />
        {error && (
          <Notice
            tone="stop"
            action={<Button onClick={reload}>Reload queue</Button>}
          >
            {error}
          </Notice>
        )}
        {!projectId ? (
          <Empty title="Choose a project">
            Open Tasks to choose the project whose queue you want to review.
          </Empty>
        ) : !queue ? (
          allowed && <Notice title="Queue not loaded">
            Connect to the computer to see the current queue.
          </Notice>
        ) : (
          <>
            {hasWriter && <Section title={held?.unresolved ? "Check this first" : "Changing files now"}>
              {/* The task that holds the project opens from here, as anywhere a task is named. */}
              {writer ? (
                <div className="group">
                  <ListRow title={writer.title} subtitle={writerDescription} chevron onClick={() => openTask(writer)} />
                </div>
              ) : (
                <div className="work-card">
                  <p className="work-card-title">
                    {held?.checkJob ? "Ophio checks" : "The computer hasn’t said what is using this project"}
                  </p>
                  {writerDescription && <p className="work-muted">{writerDescription}</p>}
                </div>
              )}
              {writer && (
                <CommandFeedback
                  match={(c) =>
                    c.command === "stop_task" && c.task_id === writer.task_id
                  }
                />
              )}
              {writer && held?.unresolved && <Button variant="primary" onClick={() => ui.push({ screen: "receipt", taskId: writer.task_id })}>Check how it went</Button>}
            </Section>}
            {cut?.task && <Section title="Cut off by a restart">
              <div className="group">
                <ListRow title={cut.task.title} subtitle="Its work so far is saved. Tasks that start by themselves wait until you continue it, mark how it ended or archive it." chevron onClick={() => openTask(cut.task!)} />
                <ContinueCutOff task={cut.task} />
              </div>
            </Section>}
            {stopped?.state === "reconciliation_required" && stopped.task_id !== writer?.task_id && stopped.task_id !== cut?.task?.task_id && (
              <Notice title="Stop receipt ready">
                <p>{stopped.title}</p>
                <Button
                  onClick={() =>
                    ui.push({ screen: "receipt", taskId: stopped.task_id })
                  }
                >
                  View stop receipt
                </Button>
              </Notice>
            )}
            {/* What it waits for, the person's go-ahead included, is said on the front one. */}
            {(!["Running", "Waiting", GO_AHEAD].includes(state ?? "") || resuming || changingOrder) && <div className="work-chips" role="status">
              {queue.paused && <StatusMark kind="paused" label="Paused" />}
              {resuming ? <StatusMark kind="syncing" label="Resuming…" />
                : changingOrder ? <StatusMark kind="syncing" label="Updating queue…" />
                : state && !queue.paused && <StatusBadge label={state} />}
              {queue.paused && <p>{queue.pause_reason ?? "Resume Next up to let tasks start."}</p>}
              {queue.paused && running && <p>“{running.title}” is already running, and pausing doesn’t stop it.</p>}
            </div>}
            <CommandFeedback limit={1} match={matchesQueue} />
            {(allowing || asking.length > 1) && (
              <Notice
                title={allowing ? "Setting them to start by themselves…" : `${asking.length} tasks here ask you before they start`}
                action={<Button variant={canStart || held?.unresolved || cut ? "secondary" : "primary"} pending={allowing} disabled={!can || allowing || uncertain || changingOrder} onClick={() => void allowAll()}>Let them all start by themselves</Button>}
              >
                If you allow it, they run in order without asking you again. Any that hasn’t started in a week asks you first.{queue.paused ? " None of them starts while Next up is paused." : ""}
              </Notice>
            )}
            {pendingItems.length > 1 && (linked || movable) && <p className="work-caption">
              {linked && "A task can’t move ahead of one it waits for. "}
              {movable && "If you move any task, all of them ask you again before they start."}
            </p>}
            {!pendingItems.length ? (
              <Empty icon={ListOrdered} title="Nothing lined up">
                In Tasks, choose New task, write a request and choose Add to Next up. You
                choose there whether it starts by itself or asks you first.
              </Empty>
            ) : (
              <ol className="work-queue" role="list">
                {pendingItems
                  .map((item, index) => {
                    const task = tasks[item.task_id];
                    const titleOf = (id: string) => {
                      const dependency = order.byId.get(id)?.item;
                      return dependency ? tasks[dependency.task_id]?.title : foreignItems.get(id)?.title;
                    };
                    // The line names the one task it waits for, so no pill repeats it.
                    const after = item.state.state === "blocked" && item.depends_on.length === 1 ? titleOf(item.depends_on[0]!) : null;
                    const itself = startsItself(item, now);
                    const until = itself && (changingOrder || !!item.authorization_expires_at);
                    // Said once: by its own line on the front one, or above for all of them.
                    const saysAsks = (index === 0 && !held && item.state.state === "awaiting_start") || (asking.length > 1 && asking.length === pendingItems.length);
                    const line = queueItemState(item, index, holdOf(item));
                    return (
                      <li className="work-card work-stack" key={item.item_id}>
                        <div className="work-queue-heading">
                          <span
                            className="work-position"
                            aria-label={`Position ${index + 1}`}
                          >
                            {index + 1}
                          </span>
                          <h2 className="work-card-title">
                            {task?.title ?? "Task details not reported"}
                          </h2>
                          <span className="work-queue-state">
                            {task && <FromChatMark task={task} />}
                            {item.state.state === "blocked" ? <><StatusMark kind={waitsItsTurn(item.state.reason) ? "queued" : "blocked"} label={waitsItsTurn(item.state.reason) ? "Waiting" : "Blocked"} /> {heldSaid(item.state.reason, after)}</>
                              : index > 0 ? <StatusMark kind="queued" label={line} />
                              : line === "Waiting" ? <StatusMark kind="waiting" label={line} /> : line}
                          </span>
                        </div>
                        <div className="work-chips">
                          {itself ? !until && <Pill icon={Play}>Starts by itself</Pill>
                            : !saysAsks && <Pill icon={CircleHelp}>Asks you first</Pill>}
                          {!after && item.depends_on.map((id) => {
                            const dependency = order.byId.get(id)?.item;
                            return (
                              <Pill key={id} icon={Clock}>
                                After:{" "}
                                {dependency
                                  ? (titleOf(id) ?? "Task not reported")
                                  : titleOf(id) ?? (missingQueues.length
                                    ? "May be in a queue that hasn’t loaded"
                                    : "Item no longer in queue")}
                              </Pill>
                            );
                          })}
                        </div>
                        {until && (
                          <p className="work-caption">
                            {changingOrder
                              ? "This task may still start by itself until the computer confirms the change."
                              : `Starts by itself until ${lasts(item, now)}. If it hasn’t started by then, it asks you first.`}
                          </p>
                        )}
                        <div className="work-queue-actions">
                          {task && (
                            <Button
                              variant={index === 0 && canStart && !cut ? "primary" : "secondary"}
                              onClick={() =>
                                ui.push({
                                  screen: "review",
                                  projectId: queue.project_id,
                                  taskId: item.task_id,
                                  queueItemId: item.item_id,
                                })
                              }
                            >
                              {index === 0 && item.state.state !== "blocked" && !frontHold?.unresolved ? "Review and start" : "Review"}
                            </Button>
                          )}
                          {([-1, 1] as const).map((step) => {
                            const position = pendingItems[index + step]?.position ?? -1;
                            const direction = step < 0 ? "up" : "down";
                            return <IconButton
                              key={step}
                              icon={step < 0 ? ArrowUp : ArrowDown}
                              label={`Move ${direction}`}
                              disabled={!can || uncertain || !!order.moveError(item.item_id, position)}
                              onClick={() => void sendQueue(
                                { command: "queue_move", item_id: item.item_id, position },
                                `Move ${task?.title ?? "item"} ${direction}`,
                                queue.revision,
                              )}
                            />;
                          })}
                          <IconButton icon={Ellipsis} label="More" aria-expanded={opened.has(item.item_id)} onClick={() => toggle(item.item_id)} />
                        </div>
                        {opened.has(item.item_id) && <div className="work-actions">
                          <Button
                            variant="quiet"
                            disabled={!can || uncertain || changingOrder}
                            onClick={() =>
                              setEditing({
                                item,
                                revision: queue.revision,
                                mode: "dependencies",
                              })
                            }
                          >
                            What it waits for
                          </Button>
                          <Button
                            variant="quiet"
                            disabled={!can || uncertain || changingOrder}
                            onClick={() =>
                              setEditing({
                                item,
                                revision: queue.revision,
                                mode: "authorization",
                              })
                            }
                          >
                            How it starts
                          </Button>
                          <Button
                            variant="quiet"
                            disabled={!can || uncertain}
                            onClick={() => warn.ask(
                              () => setEditing({
                                item,
                                revision: queue.revision,
                                mode: "remove",
                              }),
                              () => void sendQueue(
                                { command: "queue_remove", item_id: item.item_id },
                                `Remove ${tasks[item.task_id]?.title ?? "item"} from queue`,
                                queue.revision,
                              ),
                            )}
                          >
                            Remove{warn.more}
                          </Button>
                        </div>}
                      </li>
                    );
                  })}
              </ol>
            )}
            {editing && (
              <QueueEdit
                key={`${editing.item.item_id}.${editing.mode}`}
                editing={editing}
                queue={queue}
                tasks={tasks}
                foreignItems={foreignItems}
                missingQueues={missingQueues}
                safety={safety}
                warn={warn}
                remove={sendQueue}
                onClose={() => setEditing((current) => current === editing ? null : current)}
              />
            )}
          </>
        )}
      </div>
    </Screen>
  );
}

function QueueEdit({
  editing,
  queue,
  tasks,
  foreignItems,
  missingQueues,
  safety,
  warn,
  remove,
  onClose,
}: {
  editing: Editing;
  queue: QueueView;
  tasks: Record<string, Task>;
  foreignItems: Map<string, ForeignDependency>;
  missingQueues: string[];
  /** Remove's warning. */
  warn: ReturnType<typeof useWarning>;
  safety: React.ReactNode;
  /** Sends a removal after any change still on its way. */
  remove: (body: Command, label: string, revision: number) => unknown;
  onClose: () => void;
}) {
  const { profile, session } = useApp();
  const online = useLink().state === "online";
  const send = useCommand();
  const can = useCanWork();
  const { mode } = editing;
  // How it starts is about this one task, so it follows the queue as it is
  // now; an order or a link chosen here was chosen against the queue then.
  const starts = mode === "authorization";
  const live = pendingQueueItems(queue).find((i) => i.item_id === editing.item.item_id);
  const item = (starts && live) || editing.item;
  const revision = starts ? queue.revision : editing.revision;
  const now = useMinute();
  const uncertain = useUnconfirmedCommand(
    (c) => "item_id" in c && c.item_id === item.item_id,
  );
  const task = tasks[item.task_id];
  const [raw, setRaw] = useLocalText(
    `${profile.profileId}.dependencies.${item.item_id}.${revision}`,
    JSON.stringify(item.depends_on),
  );
  let dependencies: string[] = item.depends_on;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (Array.isArray(parsed) && parsed.every((x) => typeof x === "string"))
      dependencies = parsed;
  } catch {
    /* Use the last computer-confirmed links. */
  }
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [removed, setRemoved] = useState<string[]>([]);
  const stale = starts ? !live : queue.revision !== revision;
  const earlier = queue.items.filter((i) => i.position < item.position);
  const existingForeign = item.depends_on.filter((id) => foreignItems.has(id));
  const localChoices = new Set(earlier.map((i) => i.item_id));
  // An older draft may omit a link it could not see. Removing anything outside
  // the local choices requires an explicit action in this sheet.
  dependencies = [...dependencies, ...item.depends_on.filter((id) =>
    !localChoices.has(id) && !dependencies.includes(id),
  )].filter((id) => !removed.includes(id));
  const available = new Set([...localChoices, ...existingForeign]);
  const hasUnavailable = dependencies.some((id) => !available.has(id));
  const needsLookup = mode === "dependencies" && missingQueues.length > 0 &&
    [...item.depends_on, ...dependencies].some((id) =>
      !foreignItems.has(id) && !queue.items.some((i) => i.item_id === id),
    );
  const requestedQueues = useRef(new Set<string>());
  const [failedQueues, setFailedQueues] = useState<string[]>([]);
  const checkingQueues = !stale && online && missingQueues.some((id) => !failedQueues.includes(id));
  useEffect(() => {
    if (!needsLookup || !online || stale) return;
    for (const id of missingQueues) {
      if (requestedQueues.current.has(id)) continue;
      requestedQueues.current.add(id);
      void session.query({ kind: "queue", project_id: id }).then(({ queue: found }) => {
        session.state.set((s) =>
          (s.queues[id]?.revision ?? -1) >= found.revision
            ? s
            : { ...s, queues: { ...s.queues, [id]: found } },
        );
      }).catch(() => setFailedQueues((ids) => [...ids, id]));
    }
  }, [missingQueues, needsLookup, online, session, stale]);
  const submit = async (authorization?: QueueAuthorization) => {
    if (needsLookup) return;
    const issue = mode === "dependencies"
      ? dependencyError(
          [...queue.items, ...Array.from(foreignItems.values(), ({ item }) => item)],
          item.item_id,
          dependencies,
        ) ?? (hasUnavailable ? "Choose dependencies earlier in this queue." : null)
      : null;
    setError(issue);
    if (issue) return;
    // A removal leaves the list and this sheet at once; if the computer
    // refuses it, the item comes back and the refusal is a toast.
    if (mode === "remove") {
      onClose();
      remove({ command: "queue_remove", item_id: item.item_id }, `Remove ${task?.title ?? "item"} from queue`, revision);
      return;
    }
    setPending(true);
    const command: Command = authorization
      ? { command: "queue_set_authorization", item_id: item.item_id, authorization }
      : { command: "queue_set_dependencies", item_id: item.item_id, depends_on: dependencies };
    const result = await send(command, {
      label: !authorization ? "Save what it waits for" : authorization === "auto_start" ? "Let it start by itself" : "Ask me before it starts",
      expectedRevision: revision,
    });
    setPending(false);
    if (result) onClose();
  };
  // The mark stays on what the computer last confirmed until it takes the change.
  const own = startsItself(item, now);
  const choose = (auto: boolean) => {
    if (auto === own) onClose();
    else void submit(auto ? "auto_start" : "ask_before_start");
  };
  // What will ask again because it waits, directly or through others, on this one.
  const followers = useMemo(() => {
    const waiting = waitingOn(queue.items, [item.item_id]);
    return pendingQueueItems(queue).filter((i) => i.item_id !== item.item_id && waiting.has(i.item_id) && i.authorization === "auto_start").length;
  }, [queue, item.item_id]);
  return (
    <Sheet
      open
      onClose={onClose}
      className="work-sheet"
      title={
        mode === "remove"
          ? "Remove from Next up"
          : mode === "dependencies"
            ? "What it waits for"
            : "How it starts"
      }
      subtitle={task?.title}
      footer={safety}
    >
      <div className="work-stack">
        {stale && (
          <Notice tone="unknown">
            {starts
              ? "This task has left Next up, so there is nothing to change here."
              : "The queue changed. Close this sheet and review the current order before editing."}
          </Notice>
        )}
        {mode === "remove" ? (
          <>
            <p>
              Remove <strong>{task?.title ?? "this item"}</strong> from Next up?
              This only removes it from the queue. Task history stays on the
              computer.
              {followers > 0 && ` ${followers === 1 ? "A task that waits" : `${followers} tasks that wait`} for it will ask you before starting.`}
            </p>
            {warn.check}
          </>
        ) : mode === "authorization" ? (
          <div className="group" role="radiogroup" aria-label="When its turn comes">
            <ListRow icon={Play} title="Start by itself" checked={own} disabled={!can || stale || uncertain || pending}
              subtitle={own && item.authorization_expires_at
                ? `It starts without asking you. This lasts until ${lasts(item, now)}, then it asks you first.`
                : "It starts without asking you, once the tasks before it finish. This lasts a week."}
              onClick={() => choose(true)} />
            <ListRow icon={CircleHelp} title="Ask me first" checked={!own} disabled={!can || stale || uncertain || pending}
              subtitle="You get a request when its turn comes, and it waits until you start it."
              onClick={() => choose(false)} />
          </div>
        ) : (
          <>
            <p className="work-muted">
              It starts only after the tasks you choose finish. If one of them
              fails, or nobody knows how it ended, this one keeps waiting.
            </p>
            {!earlier.length && <p>No earlier task in this project to wait for.</p>}
            {existingForeign.map((id) => (
              <label key={id} className="work-check">
                <input
                  type="checkbox"
                  checked={!removed.includes(id)}
                  disabled={stale || needsLookup || pending}
                  onChange={(e) => {
                    setRemoved(e.target.checked ? removed.filter((link) => link !== id) : [...removed, id]);
                  }}
                />
                <span>{foreignItems.get(id)?.title}</span>
              </label>
            ))}
            {earlier.map((i) => (
              <label key={i.item_id} className="work-check">
                <input
                  type="checkbox"
                  checked={dependencies.includes(i.item_id)}
                  disabled={stale || pending}
                  onChange={(e) =>
                    setRaw(
                      JSON.stringify(
                        e.target.checked
                          ? [...dependencies, i.item_id]
                          : dependencies.filter((id) => id !== i.item_id),
                      ),
                    )
                  }
                />
                <span>{tasks[i.task_id]?.title ?? "Task not reported"}</span>
              </label>
            ))}
            {needsLookup && (
              <Notice tone="unknown">
                {checkingQueues
                  ? "Checking other project queues for existing dependencies…"
                  : "Couldn’t check all project queues. Open this again once connected."}
              </Notice>
            )}
            {!needsLookup && hasUnavailable && (
              <Notice tone="unknown">
                An existing dependency is no longer earlier in the queue.{" "}
                <Button
                  onClick={() => {
                    setRemoved([...removed, ...dependencies.filter((id) => !available.has(id))]);
                    setRaw(JSON.stringify(dependencies.filter((id) => available.has(id))));
                    setError(null);
                  }}
                >
                  Remove unavailable dependencies
                </Button>
              </Notice>
            )}
            {(own || followers > 0) && (
              <Notice>
                {!own
                  ? `If you save, ${followers === 1 ? "a task that waits" : `${followers} tasks that wait`} for this one will ask you before starting.`
                  : followers
                    ? `If you save, this task and ${followers === 1 ? "the one that waits" : `the ${followers} that wait`} for it will ask you before starting.`
                    : "If you save, this task will ask you before it starts."}
              </Notice>
            )}
          </>
        )}
        {error && <Notice tone="stop">{error}</Notice>}
        {pending && <p role="status" className="work-muted">
          {mode === "dependencies" ? "Saving dependencies…" : "Changing it on the computer…"}
        </p>}
        {!starts && <Button
          variant={mode === "remove" ? "stop-outline" : "primary"}
          disabled={!can || stale || uncertain || needsLookup}
          pending={pending}
          onClick={() => { if (mode === "remove") warn.agreed(); void submit(); }}
        >
          {mode === "remove" ? `Remove ${task?.title ?? "item"}` : "Save"}
        </Button>}
        {/* An earlier change that went through would only repeat what the mark above shows. */}
        <CommandFeedback
          hideAccepted={starts}
          match={(c) => "item_id" in c && c.item_id === item.item_id}
        />
      </div>
    </Sheet>
  );
}
