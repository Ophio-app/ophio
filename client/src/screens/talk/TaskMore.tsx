// SPDX-License-Identifier: Apache-2.0
//
// The ⋯ in a chat's header: everything about the chat that isn't the
// conversation itself, so the screen is its name, the messages and the
// message box. What changes the chat comes first, then what it holds, and
// last the other tasks running on the computer, each with its own Stop: two
// taps from any chat (D-054).

import { BellRing, FileText, Hammer, Images, MessageSquareReply, Pencil, ReceiptText, ScanText, ShieldCheck, Target, type LucideIcon } from "lucide-react";
import { useId } from "react";
import { shallowEqual, useApp, useHost } from "../../app/context";
import { toggleSummary, useSummaryMode } from "../../app/SummaryMode";
import { useTaskBell } from "../../app/taskBell";
import type { UiStore } from "../../app/ui";
import { ListRow } from "../../design/ListRow";
import { Sheet } from "../../design/Sheet";
import type { Task } from "../../protocol/types";
import { runningTasks } from "../../state/projection";
import { StopTask } from "../control/StopTask";
import { RecordVideo } from "../feedback/RecordVideo";
import { useFromChat } from "./fromChat";
import { AccessRow } from "./AccessBar";
import { governedByAccess } from "./mayDo";
import { openMayDo, useMayDo } from "./MayDoLine";
import { switchLabel, useSwitchToWork } from "./SwitchToWorkChip";
import "./taskMore.css";

interface TaskMoreProps {
  onClose: () => void;
  task: Task;
  /** Its pictures and videos, where this device may see them. */
  onMedia?: () => void;
  onRename: () => void;
  /** An ended chat's "Turn into a task", which asks what to do. */
  onIntoTask?: () => void;
  onGoal?: () => void;
}

export function TaskMoreSheet({ open, ...rest }: TaskMoreProps & { open: boolean }) {
  const { task, onClose } = rest;
  return (
    <Sheet open={open} onClose={onClose} title={`This ${task.conversation ? "conversation" : "task"}`} subtitle={task.title}
      urgentExcept={{ listsAllBut: task.task_id }}>
      <TaskMore {...rest} />
    </Sheet>
  );
}

function TaskMore({ onClose, task, onMedia, onRename, onIntoTask, onGoal }: TaskMoreProps) {
  const { ui } = useApp();
  const summary = useSummaryMode(task);
  const bell = useTaskBell(task);
  const work = useSwitchToWork(task);
  const mayDo = useMayDo(task);
  const from = useFromChat(task);
  const go = (route: Parameters<UiStore["push"]>[0]) => { onClose(); ui.push(route); };
  const noun = task.conversation ? "conversation" : "task";
  const into = onIntoTask ?? (task.conversation && work.offered ? () => { onClose(); void work.go(); } : undefined);
  return <>
    <div className="group">
      {from?.title && from.projectId && <ListRow icon={MessageSquareReply} title="Back to its chat" subtitle={from.title} chevron onClick={() => { onClose(); ui.openTask(from.projectId!, from.chatId); }} />}
      {onGoal && <ListRow icon={Target} title="Goal details" subtitle={task.goal && task.goal.text !== task.title && <span className="task-more__line">{task.goal.text}</span>} chevron onClick={onGoal} />}
      {into && <ListRow icon={Hammer} title={switchLabel(task)} subtitle="Carry this on as a task that can change files" chevron={!!onIntoTask} disabled={!onIntoTask && !work.can} onClick={into} />}
      {governedByAccess(task) ? <AccessRow task={task} onOpen={onClose} />
        : <ListRow icon={ShieldCheck} title="What it may do" subtitle={mayDo} chevron onClick={() => { onClose(); openMayDo(ui, task); }} />}
      <SwitchRow icon={ScanText} title="Summary" subtitle="Only results, questions and files" checked={summary} onChange={() => toggleSummary(task)} />
      {bell.shown && <SwitchRow icon={BellRing} title="Tell me when it’s done" checked={bell.on} disabled={!bell.can} onChange={(on) => void bell.set(on)} />}
    </div>
    <div className="group">
      <ListRow icon={Pencil} title="Rename" chevron onClick={onRename} />
      {onMedia && <RecordVideo variant="row" projectId={task.project_id} taskId={task.task_id} closeMenu={onClose} />}
      {onMedia && <ListRow icon={Images} title="Pictures and videos" chevron onClick={onMedia} />}
      <ListRow icon={FileText} title="Instructions" subtitle="The files its agent was told to follow" chevron onClick={() => go({ screen: "instructions", taskId: task.task_id })} />
      <ListRow icon={ReceiptText} title={`What happened in this ${noun}`} subtitle="Runs, changes, checks and stops" chevron onClick={() => go({ screen: "receipt", taskId: task.task_id })} />
    </div>
    <AlsoRunning task={task} onClose={onClose} />
  </>;
}

/** A setting of this chat's that a tap turns over in place. */
function SwitchRow({ icon: Icon, title, subtitle, checked, disabled, onChange }: {
  icon: LucideIcon; title: string; subtitle?: string; checked: boolean; disabled?: boolean; onChange: (on: boolean) => void;
}) {
  const id = useId();
  return (
    <label className="row task-more__switch">
      <span className="row__icon" aria-hidden><Icon strokeWidth={2} /></span>
      <span className="row__main">
        <span className="row__text">
          <span className="row__title" id={`${id}-title`}>{title}</span>
          {subtitle && <span className="row__subtitle" id={`${id}-hint`}>{subtitle}</span>}
        </span>
      </span>
      <input type="checkbox" role="switch" checked={checked} disabled={disabled} aria-labelledby={`${id}-title`} aria-describedby={subtitle && `${id}-hint`}
        onChange={(e) => onChange(e.target.checked)} />
    </label>
  );
}

/** Every other running task on this computer: tap to open it, or stop it here. */
function AlsoRunning({ task, onClose }: { task: Task; onClose: () => void }) {
  const others = useHost((s) => runningTasks(s).filter((t) => t.task_id !== task.task_id), shallowEqual);
  const title = useId();
  if (others.length === 0) return null;
  return (
    <section className="section task-more__others" aria-labelledby={title}>
      <h3 className="section__title" id={title}>Also running</h3>
      <div className="group">
        {others.map((other) => <OtherTask key={other.task_id} task={other} onClose={onClose} />)}
      </div>
    </section>
  );
}

function OtherTask({ task, onClose }: { task: Task; onClose: () => void }) {
  const { ui } = useApp();
  const project = useHost((s) => s.projects[task.project_id]?.name);
  return (
    <div className="task-more__other">
      <ListRow title={task.title} subtitle={project} onClick={() => { onClose(); ui.openTask(task.project_id, task.task_id); }} />
      <StopTask task={task} iconOnly />
    </div>
  );
}
