// SPDX-License-Identifier: Apache-2.0
import { checkingLabel } from "../../app/checksFeature";
import {
  ArrowDown,
  ArrowUp,
  CircleHelp,
  Clock,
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
import { Button } from "../../design/Button";
import { Pill } from "../../design/Chip";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { Screen } from "../../shell/Screen";
import { useStore } from "../../state/store";
import { helpersFinishing } from "../../state/projection";
import type { Command, QueueItem, QueueView, Task } from "../../protocol/types";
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
import { expectQueue, pendingQueueItems, queueItemState, queueMoveError, queueState, useQueue } from "./useQueue";
import { useLocalText } from "./local";
import { writerActivity, writerHold } from "../talk/intent";
import "./work.css";
import { useWarning } from "../../app/warnings";

type Editing = {
  mode: "remove" | "dependencies" | "authorization";
  item: QueueItem;
  revision: number;
};
type ForeignDependency = { item: QueueItem; title: string };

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
  const writer = useHost((s) =>
    queue?.writer ? s.tasks[s.runs[queue.writer]?.task_id ?? ""] ?? Object.values(s.tasks).find(t => t.checking?.job_id === queue.writer) : undefined,
  );
  const writerRun = useHost((s) => queue?.writer ? s.runs[queue.writer] : undefined);
  const hasWriter = !!queue?.writer && (!writerRun || writerRun.holds_writer || !!writer?.checking);
  const openTask = useOpenTask();
  const held = useHost((s) => hasWriter ? writerHold(queue?.writer, s) : null, shallowEqual);
  const writerDescription = !hasWriter
    ? "This project is available for work."
    : writer && checkingLabel(writer)
      ? `${checkingLabel(writer)}. Nothing else can change files until Ophio finishes checking.`
    : held?.checkJob
      ? `${writerActivity(held, "this project")}. Nothing else can change files until these checks end.`
    : !writerRun
      ? "Waiting for the computer to report what is using this project."
      : writerRun.state === "reconciliation_required"
        ? "Stopped and waiting for your decision. Nothing else can change files until you decide."
        : writerRun.state === "stopping"
          ? "Stopping. The computer is checking what ended."
          : helpersFinishing(writerRun)
            ? "Its turn has ended, but helpers it started are still finishing. Nothing else can change files until they end."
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
                    : "Running. This task is changing files.";
  const pendingItems = pendingQueueItems(queue);
  const [editing, setEditing] = useState<Editing | null>(null);
  const warn = useWarning("next_up.remove");
  const [localError, setLocalError] = useState<string | null>(null);
  const can = useCanWork();
  const send = useCommand();
  const [pending, setPending] = useState(false);
  const [pauseAfter, setPauseAfter] = useState<number | null>(null);
  const commands = useStore(
    session.commands,
    (all) =>
      Object.values(all).filter(
        (c) =>
          c.body.command.startsWith("queue_") &&
          (("project_id" in c.body && c.body.project_id === projectId) ||
            ("item_id" in c.body &&
              queue?.items.some(
                (i) => "item_id" in c.body && i.item_id === c.body.item_id,
              ))),
      ),
    shallowEqual,
  );
  const online = useLink().state === "online";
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
  const pause = commands.filter((c) => c.body.command === "queue_pause").at(-1);
  const receipt = useHost((s) =>
    pause
      ? s.interventions
          .filter(
            (i) =>
              i.receipt.kind === "pause_queue" &&
              pauseAfter !== null &&
              i.seq > pauseAfter &&
              (i.taskId
                ? s.tasks[i.taskId]?.project_id === projectId
                : i.seq === pause.receipt?.seq),
          )
          .at(-1)
      : undefined,
  );
  const runTask = receipt?.taskId ? tasks[receipt.taskId] : undefined;
  // Next up's changes go one at a time. Each is made against the queue's
  // revision, so one tapped while another is on its way waits for it and
  // goes against the revision that one leaves; the buttons stay usable.
  const line = useRef<Promise<number | null> | null>(null);
  const sendQueue = (body: Command, label: string, revision: number) => {
    const pausing = body.command === "queue_pause" || body.command === "queue_resume";
    if (body.command === "queue_pause")
      setPauseAfter(session.state.get().journalHead);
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
            queue.paused ? "Resume queue" : "Pause queue",
            queue.revision,
          )
        }
      >
        {queue.paused ? "Resume queue" : "Pause queue"}
      </Button>
    </div>
  ) : undefined;
  return (
    <Screen title="Next up" className="work-screen" footer={safety}>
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
            <Section title="Changing files now">
              {/* The task that holds the project opens from here, as anywhere a task is named. */}
              {hasWriter && writer ? (
                <div className="group">
                  <ListRow title={writer.title} subtitle={writerDescription} chevron onClick={() => openTask(writer)} />
                </div>
              ) : (
                <div className="work-card">
                  <p className="work-card-title">
                    {held?.checkJob ? "Ophio checks" : hasWriter ? "The computer hasn’t reported what holds this project" : "No task is changing files"}
                  </p>
                  <p className="work-muted">
                    {writerDescription}
                  </p>
                </div>
              )}
              {hasWriter && writer && (
                <CommandFeedback
                  match={(c) =>
                    c.command === "stop_task" && c.task_id === writer.task_id
                  }
                />
              )}
                {hasWriter && writer && writerRun?.state === "reconciliation_required" && <Button onClick={() => ui.push({ screen: "receipt", taskId: writer.task_id })}>Decide what happened</Button>}
            </Section>
            {stopped?.state === "reconciliation_required" && (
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
            {queue.paused && <p>{queue.pause_reason ?? "Next up is paused. Resume it to let tasks start."}</p>}
            <div className="work-chips">
              <Pill icon={{ Paused: Pause, "Needs your go-ahead": CircleHelp, Blocked: Clock, Running: Play }[queueState(queue)]}>
                {queueState(queue)}
              </Pill>
            </div>
            <CommandFeedback
              limit={1}
              match={(c) =>
                c.command.startsWith("queue_") &&
                (("project_id" in c && c.project_id === projectId) ||
                  ("item_id" in c &&
                    queue.items.some((i) => i.item_id === c.item_id)))
              }
            />
            {receipt && (
              <Notice title="Queue pause receipt">
                <p>{receipt.receipt.summary}</p>
                {receipt.receipt.facts.map((f, i) => (
                  <p key={i}>
                    {f.label}: {f.status.replaceAll("_", " ")}
                    {f.detail ? ` · ${f.detail}` : ""}
                  </p>
                ))}
                {runTask && (
                  <div className="work-stack">
                    <p>
                      Already admitted: <strong>{runTask.title}</strong>
                    </p>
                  </div>
                )}
              </Notice>
            )}
            <p className="work-caption">Each task must stay after the tasks it waits for. Moves that break that order are refused.</p>
            {localError && <Notice tone="stop">{localError}</Notice>}
            {!pendingItems.length ? (
              <Empty icon={ListOrdered} title="Nothing lined up">
                In Tasks, choose New task, write a request and choose Add to Next up. Each item
                keeps the start permission you choose during review.
              </Empty>
            ) : (
              <ol className="work-queue" role="list">
                {pendingItems
                  .map((item, index) => {
                    const task = tasks[item.task_id];
                    const started = item.state.state === "started";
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
                        </div>
                        <p className="work-queue-state">
                          {task && <FromChatMark task={task} />}
                          {queueItemState(item, index, (task?.mode ?? "work") === "work" ? held : null)}
                        </p>
                        {item.authorization_expires_at && <p className="work-caption">Permission expires {new Date(item.authorization_expires_at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}. One start only.</p>}
                        <div className="work-chips">
                          <Pill
                            icon={
                              item.authorization === "auto_start"
                                ? Play
                                : CircleHelp
                            }
                          >
                            {item.authorization === "auto_start"
                              ? "Starts by itself"
                              : "Asks before starting"}
                          </Pill>
                          {item.depends_on.map((id) => {
                            const dependency = queue.items.find(
                              (i) => i.item_id === id,
                            );
                            return (
                              <Pill key={id} icon={Clock}>
                                After:{" "}
                                {dependency
                                  ? (tasks[dependency.task_id]?.title ??
                                    "Task not reported")
                                  : foreignItems.get(id)?.title ?? (missingQueues.length
                                    ? "May be in a queue that hasn’t loaded"
                                    : "Item no longer in queue")}
                              </Pill>
                            );
                          })}
                        </div>
                        {task && (
                          <Button
                            variant="primary"
                            onClick={() =>
                              ui.push({
                                screen: "review",
                                projectId: queue.project_id,
                                taskId: item.task_id,
                                queueItemId: item.item_id,
                              })
                            }
                          >
                            {index === 0 ? "Review and start" : "Review"}
                          </Button>
                        )}
                        {!started && (
                          <>
                            {item.authorization === "auto_start" && (
                              <p className="work-caption">
                                Moving or editing this item revokes its earlier
                                permission to start by itself.
                              </p>
                            )}
                            <div className="work-actions">
                              <Button
                                icon={ArrowUp}
                                disabled={
                                  !can ||
                                  uncertain ||
                                  !!queueMoveError(
                                    queue,
                                    item.item_id,
                                    (pendingItems[index - 1]?.position ?? -1),
                                  )
                                }
                                onClick={() => {
                                  const error = queueMoveError(
                                    queue,
                                    item.item_id,
                                    (pendingItems[index - 1]?.position ?? -1),
                                  );
                                  setLocalError(error);
                                  if (!error)
                                    void sendQueue(
                                      {
                                        command: "queue_move",
                                        item_id: item.item_id,
                                        position: (pendingItems[index - 1]?.position ?? -1),
                                      },
                                      `Move ${task?.title ?? "item"} up`,
                                      queue.revision,
                                    );
                                }}
                              >
                                Move up
                              </Button>
                              <Button
                                icon={ArrowDown}
                                disabled={
                                  !can ||
                                  uncertain ||
                                  !!queueMoveError(
                                    queue,
                                    item.item_id,
                                    (pendingItems[index + 1]?.position ?? -1),
                                  )
                                }
                                onClick={() => {
                                  const error = queueMoveError(
                                    queue,
                                    item.item_id,
                                    (pendingItems[index + 1]?.position ?? -1),
                                  );
                                  setLocalError(error);
                                  if (!error)
                                    void sendQueue(
                                      {
                                        command: "queue_move",
                                        item_id: item.item_id,
                                        position: (pendingItems[index + 1]?.position ?? -1),
                                      },
                                      `Move ${task?.title ?? "item"} down`,
                                      queue.revision,
                                    );
                                }}
                              >
                                Move down
                              </Button>
                            </div>
                            <div className="work-actions">
                              <Button
                                variant="quiet"
                                disabled={!can || uncertain}
                                onClick={() =>
                                  setEditing({
                                    item,
                                    revision: queue.revision,
                                    mode: "dependencies",
                                  })
                                }
                              >
                                Dependencies
                              </Button>
                              <Button
                                variant="quiet"
                                disabled={!can || uncertain}
                                onClick={() =>
                                  setEditing({
                                    item,
                                    revision: queue.revision,
                                    mode: "authorization",
                                  })
                                }
                              >
                                Start permission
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
                            </div>
                          </>
                        )}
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
                onClose={() => setEditing(null)}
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
  const { item, mode, revision } = editing;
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
  const stale = queue.revision !== revision;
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
  const submit = async () => {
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
    const command: Command =
      mode === "dependencies"
        ? {
            command: "queue_set_dependencies",
            item_id: item.item_id,
            depends_on: dependencies,
          }
        : {
            command: "queue_set_authorization",
            item_id: item.item_id,
            authorization:
              item.authorization === "auto_start"
                ? "ask_before_start"
                : "auto_start",
          };
    const result = await send(command, {
      label: mode === "dependencies" ? "Save dependencies" : "Change start permission",
      expectedRevision: revision,
    });
    setPending(false);
    if (result) onClose();
  };
  return (
    <Sheet
      open
      onClose={onClose}
      className="work-sheet"
      title={
        mode === "remove"
          ? "Remove from Next up"
          : mode === "dependencies"
            ? "Dependencies"
            : "Start permission"
      }
      subtitle={task?.title}
      footer={safety}
    >
      <div className="work-stack">
        {stale && (
          <Notice tone="unknown">
            The queue changed. Close this sheet and review the current order
            before editing.
          </Notice>
        )}
        {mode === "remove" ? (
          <>
            <p>
              Remove <strong>{task?.title ?? "this item"}</strong> from Next up?
              This only removes it from the queue. Task history stays on the
              computer.
              {pendingQueueItems(queue).some((i) => i.item_id !== item.item_id && i.authorization === "auto_start") &&
                " Items set to start by themselves will then ask before they start."}
            </p>
            {warn.check}
          </>
        ) : mode === "authorization" ? (
          <p>
            {item.authorization === "auto_start"
              ? "Require a fresh review and Start before this item runs."
              : "Allow this item to start by itself when earlier tasks finish and no other task is changing files. Permission lasts a day and covers one start. Editing or reordering requires permission again."}
          </p>
        ) : (
          <>
            <p className="work-muted">
              Wait for the selected tasks to finish successfully. Unknown or
              failed results keep dependent work blocked.
            </p>
            {!earlier.length && <p>No earlier items in this project to depend on.</p>}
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
                  disabled={stale}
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
                  : "Couldn’t check all project queues. Reopen Dependencies when connected to try again."}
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
            {item.authorization === "auto_start" && (
              <Notice>
                Saving dependencies changes this item to Ask before start.
              </Notice>
            )}
          </>
        )}
        {error && <Notice tone="stop">{error}</Notice>}
        <Button
          variant={mode === "remove" ? "stop-outline" : "primary"}
          disabled={!can || stale || uncertain || needsLookup}
          pending={pending}
          onClick={() => { if (mode === "remove") warn.agreed(); void submit(); }}
        >
          {mode === "remove"
            ? `Remove ${task?.title ?? "item"}`
            : mode === "dependencies"
              ? "Save dependencies"
              : item.authorization === "auto_start"
                ? "Ask before starting"
                : "Allow this item to start by itself"}
        </Button>
        <CommandFeedback
          match={(c) => "item_id" in c && c.item_id === item.item_id}
        />
      </div>
    </Sheet>
  );
}
