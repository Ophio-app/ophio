// SPDX-License-Identifier: Apache-2.0
import { useEffect, useState } from "react";
import { ScrollText } from "lucide-react";
import { useApp, useCommand, useHost } from "../../app/context";
import { taskOnScreen } from "../../app/taskOnScreen";
import { announce } from "../../design/Announcer";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import type { Reconciliation, Run, Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import type { Store } from "../../state/store";
import { conversationSummary } from "../talk/conversation";
import { send } from "../talk/send";
import { summaryRequest } from "../talk/summarize";
import { SummaryText } from "../talk/SummaryText";
import { useSummarizable } from "./AskWhatHappened";
import { projectWriter } from "./useQueue";
import { CommandFeedback, useCanWork, useUnconfirmedCommand } from "./shared";

/** Recording what happened to a run whose outcome the computer couldn't confirm. */
function useReconcile(task: Task, onDone?: () => void) {
  const send = useCommand();
  const can = useCanWork();
  const uncertain = useUnconfirmedCommand((c) => c.command === "reconcile_task" && c.task_id === task.task_id);
  const current = useHost((s) => s.tasks[task.task_id]);
  const [pending, setPending] = useState(false);
  const reconcile = async (resolution: Reconciliation) => {
    setPending(true);
    const r = await send(
      { command: "reconcile_task", task_id: task.task_id, resolution },
      { toastErrors: false, label: `Reconcile ${task.title}`, expectedRevision: task.revision },
    );
    setPending(false);
    if (r) {
      announce(resolution === "mark_completed" ? `Recorded “${task.title}” as completed.` : `Recorded “${task.title}” as failed.`);
      onDone?.();
    }
    return !!r;
  };
  return { reconcile, pending, disabled: !can || uncertain || current?.revision !== task.revision };
}

/** How long the note that a decision was recorded holds the place of what
 * the run came to, so a second tap on Mark failed or Mark completed can't land
 * on Archive or Try again. */
const RECORDED_MS = 2000;

/** The decision recorded on `run` while it was on screen, until its note has shown. */
export function useJustRecorded(run: Run | undefined): Run["human_resolution"] {
  const decided = !!run?.human_resolution;
  const [seen, setSeen] = useState({ run: run?.run_id, decided });
  const [recorded, setRecorded] = useState(false);
  if (seen.run !== run?.run_id || seen.decided !== decided) {
    setSeen({ run: run?.run_id, decided });
    setRecorded(seen.run === run?.run_id && decided);
  }
  useEffect(() => {
    if (!recorded) return;
    const timer = setTimeout(() => setRecorded(false), RECORDED_MS);
    return () => clearTimeout(timer);
  }, [recorded]);
  return recorded ? run?.human_resolution : undefined;
}

/** What the receipt holds about the run: where to look before deciding, and
 * how much is there. */
export interface ReceiptParts {
  changes: number; steps: boolean; helpers: number;
  /** Everything recorded has been read, so having nothing means there is nothing. */
  read: boolean;
}

/** Records the run as failed, then asks its own agent, read-only, what
 * happened: the computer can't ask while the outcome is unknown. */
function useAskAfter(task: Task, run: Run, onAsked: () => void) {
  const app = useApp();
  const { session, ui } = app;
  const { reconcile, disabled } = useReconcile(task);
  const can = useSummarizable({ ...task, state: "failed" }, run);
  const [asking, setAsking] = useState(false);
  const ask = async () => {
    setAsking(true);
    try {
      if (!await reconcile("mark_failed")) return;
      const now = await settled(session.state, task.task_id);
      const out = now && await send(app, now.conversation ? conversationSummary(now.project_id, now) : summaryRequest(now.project_id, now), () => {});
      if (!out || !out.ok) toast(`It’s marked failed, but the agent wasn’t asked. ${(out && out.attempt.detail) || "Ask it in Chat."}`, { tone: "stop" });
      else if (taskOnScreen(session.state.get(), ui.get())?.task_id === task.task_id) onAsked();
      else toast(`Asked what happened in “${task.title}”`);
    } finally {
      setAsking(false);
    }
  };
  return { can, ask, asking, disabled };
}

/** The task once its unknown outcome is settled, or null if that isn't heard. */
function settled(state: Store<HostState>, taskId: string, within = 10_000): Promise<Task | null> {
  return new Promise((resolve) => {
    const check = () => {
      const task = state.get().tasks[taskId];
      if (task && task.state !== "reconciliation_required") finish(task);
    };
    const finish = (task: Task | null) => { unsubscribe(); clearTimeout(timer); resolve(task); };
    const unsubscribe = state.subscribe(check);
    const timer = setTimeout(() => finish(null), within);
    check();
  });
}

/**
 * Why a run waits for the person's decision: the computer lost track of it.
 * It leads with the way to find out, asking the agent, then what was
 * recorded to look at, and says so where nothing was.
 */
export function ReconcileNote({ task, run, parts, said, onSee, onAsked }: {
  task: Task; run: Run; parts: ReceiptParts;
  /** The last thing the agent said before the computer lost track of it. */
  said: string | null;
  onSee: (part: Exclude<keyof ReceiptParts, "read">) => void;
  onAsked: () => void;
}) {
  const holds = useHost((s) => { const w = projectWriter(s, task.project_id); return !!w && s.runs[w]?.task_id === task.task_id; });
  const { can, ask, asking, disabled } = useAskAfter(task, run, onAsked);
  const some = parts.changes > 0 || parts.steps || parts.helpers > 0;
  return (
    <>
      <Notice tone="unknown" title="It stopped without saying whether it finished">
        <p>
          The computer lost track of this work before it reported back.
          {!some && !said && parts.read && " Nothing was recorded to check."}
          {holds && " Nothing else can change files in this project until you settle it."}
        </p>
        {task.status_line && <p>Last progress: {task.status_line}</p>}
        {said && <>
          <p>The last thing it said:</p>
          <SummaryText text={said} taskId={task.task_id} />
        </>}
        {can && <div className="work-actions">
          <Button variant="primary" icon={ScrollText} pending={asking} disabled={disabled || asking} onClick={() => void ask()}>Ask the agent what happened</Button>
        </div>}
        {can && <p className="fine">This is marked failed first, so the agent can be asked. It then looks at what was done, without changing anything, and tells you in Chat.</p>}
        {some && <div className="work-actions">
          {parts.changes > 0 && <Button size="sm" onClick={() => onSee("changes")}>{`Changed files · ${parts.changes}`}</Button>}
          {parts.steps && <Button size="sm" onClick={() => onSee("steps")}>Steps</Button>}
          {parts.helpers > 0 && <Button size="sm" onClick={() => onSee("helpers")}>{`Helpers · ${parts.helpers}`}</Button>}
        </div>}
      </Notice>
      <p className="work-muted">
        Already know how it went? Mark it yourself. The computer doesn’t check the work either way, and you can carry on in Chat afterwards.
      </p>
      <CommandFeedback match={(c) => c.command === "reconcile_task" && c.task_id === task.task_id} />
    </>
  );
}

export function ReconcileButtons({ task, onDone }: { task: Task; onDone?: () => void }) {
  const { reconcile, pending, disabled } = useReconcile(task, onDone);
  return (
    <>
      <Button variant="secondary" disabled={disabled} pending={pending} onClick={() => void reconcile("mark_failed")}>
        Mark failed
      </Button>
      <Button variant="secondary" disabled={disabled} pending={pending} onClick={() => void reconcile("mark_completed")}>
        Mark completed
      </Button>
    </>
  );
}
