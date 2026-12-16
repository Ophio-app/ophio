// SPDX-License-Identifier: Apache-2.0
import { SquareArrowOutUpRight } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { shallowEqual, useApp, useHost, useLink } from "../../app/context";
import { readOnlyLink } from "../../app/github";
import { Button } from "../../design/Button";
import { useScreenSeen } from "../../platform/handled";
import type { ReportedRun } from "../../protocol/generated/ReportedRun";
import type { Approval, Run, Task } from "../../protocol/types";
import { useOnScreen } from "../../shell/Screen";
import { isActiveTask, pendingApprovals } from "../../state/projection";
import { runOutcome, type Outcome } from "../work/outcome";
import { OutcomeCard } from "../work/OutcomeCard";
import { InlineApprovalDecision } from "../work/shared";
import type { ChatResultHistory } from "./resultItems";

/** The results a chat's agent was asked to report, with the original work attached. */
export function TaskReportCard({ reported, history }: { reported: ReportedRun[]; history: ChatResultHistory }) {
  const { platform, session } = useApp();
  const allowed = useHost(s => s.grants?.tasks === true);
  const online = useLink().state === "online";
  const seen = useScreenSeen(platform);
  const active = useOnScreen() && seen && online && allowed;
  const [card, inView] = useInView();
  const read = active && (inView || typeof IntersectionObserver === "undefined");
  const heading = useId();
  const tasks = useHost(s => reported.map(r => s.tasks[r.task_id]), shallowEqual);
  const runs = useHost(s => reported.map(r => s.runs[r.run_id]), shallowEqual);
  const approvals = useHost(s => pendingApprovals(s).filter(a => reported.some(r => r.task_id === a.task_id)), shallowEqual);

  useEffect(() => {
    if (!read || !session.readsHistory) return;
    let active = true;
    for (const taskId of new Set(reported.map(r => r.task_id))) {
      void (async () => {
        if (!session.state.get().tasks[taskId]) await session.loadTask(taskId).catch(() => undefined);
        if (!active) return;
        for (const r of reported) {
          if (r.task_id === taskId && !session.state.get().runs[r.run_id]) {
            void session.loadRun(r.run_id).catch(() => undefined);
          }
        }
      })();
    }
    return () => { active = false; };
  }, [read, reported, session]);

  // If a task has gone on to another turn and is now waiting for the person,
  // show that current request with the newest result for this task in this card.
  const newest = new Map<string, number>();
  for (const [i, r] of reported.entries()) {
    const last = newest.get(r.task_id);
    if (last === undefined || (runs[i]?.admitted_at ?? 0) >= (runs[last]?.admitted_at ?? 0)) newest.set(r.task_id, i);
  }
  const entries = reported.map((ref, i) => {
    const task = tasks[i];
    const run = runs[i]?.task_id === ref.task_id ? runs[i] : undefined;
    const requests = approvals.filter(a => a.task_id === ref.task_id && (a.run_id === ref.run_id
      || (a.run_id === task?.current_run && i === newest.get(ref.task_id)
        && !reported.some(r => r.task_id === a.task_id && r.run_id === a.run_id))));
    const outcome = task ? runOutcome(task, run) : null;
    const fallback = fallbackResult(task, ref.run_id, run);
    // The agent's turn can be done long before the change is ready. Use
    // live review state only for the current turn, never for an old receipt.
    const review = task?.current_run === ref.run_id && task.state === "completed"
      && (!outcome || (outcome.kind === "done" && !outcome.doubts.length)) ? reviewStatus(task) : null;
    const status = review?.title ?? outcome?.title ?? fallback.title;
    const priority = requests.length ? 0 : review?.priority ?? (outcome ? outcomePriority(outcome) : fallback.priority);
    return { ref, task, run, outcome, requests, status, priority, history };
  }).sort((a, b) => a.priority - b.priority);

  return (
    <section ref={card} className="task-report" aria-labelledby={heading}>
      <h2 id={heading}>Results from Tasks</h2>
      <ol className="task-report__list">
        {entries.map(entry => <ReportedTask key={`${entry.ref.task_id}/${entry.ref.run_id}`} entry={entry} active={active} />)}
      </ol>
    </section>
  );
}

type Entry = {
  ref: ReportedRun;
  history: ChatResultHistory;
  task?: Task;
  run?: Run;
  outcome: Outcome | null;
  requests: Approval[];
  status: string | null;
  priority: number;
};

function ReportedTask({ entry, active }: { entry: Entry; active: boolean }) {
  const { ref, task, run, outcome, requests, status } = entry;
  const { session, ui } = useApp();
  const [row, inView, element] = useInView();
  const project = useHost(s => task ? s.projects[task.project_id] : undefined);
  const queued = useHost(s => !!task && (s.queues[task.project_id]?.items.some(i => i.task_id === task.task_id && i.state.state !== "started") ?? false));
  const completions = useHost(s => Object.values(s.attention).filter(a =>
    a.task_id === ref.task_id && a.run_id === ref.run_id && a.resolved_at === null && !a.approval_id
    && (a.kind === "completed" || a.kind === "failure")), shallowEqual);
  const sent = useRef(new Set<string>());
  useEffect(() => {
    if (!active || !inView) return;
    // Like opening a receipt, this clears result notifications, not questions or approvals.
    for (const a of completions) {
      if (sent.current.has(a.attention_id)) continue;
      sent.current.add(a.attention_id);
      void session.command({ command: "acknowledge_attention", attention_id: a.attention_id }, { label: "Mark result reviewed" })
        .catch(() => { sent.current.delete(a.attention_id); });
    }
  }, [active, inView, completions, session]);

  const conversation = () => { if (task) ui.openTask(task.project_id, task.task_id); };
  const open = () => {
    if (task && isActiveTask(task)) conversation();
    else ui.push({ screen: "receipt", taskId: ref.task_id, runId: ref.run_id });
  };
  const pending = requests.map(approval => <ReportRequest key={`${approval.approval_id}/${approval.requested_at}`} approval={approval}
    focusFallback={() => element instanceof HTMLElement ? element : null} />);
  const requestStatus = requests.length ? (requests.every(a => a.kind === "question") ? "Question waiting" : "Approval needed") : null;
  const statusLine = requestStatus ?? status;
  const compact = ref.followed;
  return (
    <li ref={row}>
      {!compact && task && run && outcome && project ? <OutcomeCard task={task} run={run} outcome={{ ...outcome, title: statusLine ?? outcome.title }}
        project={project} plan={null} writing={false} compact
        onWrite={outcome.kind === "needs_you" && task.current_run === run.run_id && !requests.length && task.state !== "archived" ? conversation : undefined}
        chatReport={{
          history: entry.history,
          visible: active && (inView || typeof IntersectionObserver === "undefined"),
          canContinue: task.current_run === run.run_id && !isActiveTask(task) && task.state !== "archived" && !queued && !requests.length,
          queued,
          requests: pending,
          onOpenTask: open,
        }} /> : (
        <div className={`work-card task-report__brief${entry.priority === 0 ? " task-report__brief--needs-look" : ""}`}>
          <div className="task-report__line">
            <div>
              <h3>{task?.title ?? (completions[0]?.title || "Task result")}</h3>
              {compact ? <p className="fine">{statusLine && `${statusLine} · `}You followed this in Tasks</p>
                : statusLine && <p className="task-report__status">{statusLine}</p>}
            </div>
            <Button size="sm" icon={SquareArrowOutUpRight} onClick={open}>Open task</Button>
          </div>
          {!compact && pending}
        </div>
      )}
    </li>
  );
}

function ReportRequest({ approval, focusFallback }: { approval: Approval; focusFallback: () => HTMLElement | null }) {
  const agent = useHost(s => {
    const kind = s.runs[approval.run_id]?.harness ?? s.tasks[approval.task_id]?.harness;
    return s.harnesses.find(h => h.kind === kind)?.display_name ?? "The agent";
  });
  return <InlineApprovalDecision approval={approval} agent={agent} focusFallback={focusFallback} />;
}

function reviewStatus(task: Task) {
  const g = task.github;
  if (!g?.pr || g.pr.state !== "open" || readOnlyLink(g.link)) return null;
  if (g.pr.conflict) return { title: "Merge conflict", priority: 0 };
  if (g.pr.failed) return { title: "GitHub checks failed", priority: 0 };
  if (g.review?.escalated) return { title: "Review needs you", priority: 0 };
  switch (g.stage) {
    case "not_reproduced": return { title: "Couldn’t reproduce the issue", priority: 0 };
    case "checking": case "babysitting": return { title: "Still being checked", priority: 1 };
    case "merging": return { title: "Waiting to merge", priority: 1 };
    case "capped": return { title: "Review needs you", priority: 0 };
    case "ready": return g.approval ? { title: "Approval needed to merge", priority: 0 } : null;
    default: return null;
  }
}

function outcomePriority(outcome: Outcome): number {
  if (outcome.doubts.length) return 0;
  switch (outcome.kind) {
    case "waiting": case "needs_you": case "failed": return 0;
    case "stopped": case "unfinished": return 2;
    default: return 1;
  }
}

/** Only infer a missing run's outcome from the task when both refer to the same turn. */
function fallbackResult(task: Task | undefined, runId: string, run: Run | undefined): { title: string | null; priority: number } {
  const state = run?.state ?? (task?.current_run === runId ? task?.state : undefined);
  switch (state) {
    case "completed": return { title: task?.checking && task.current_run === runId ? "Checking its work" : "Finished", priority: 1 };
    case "failed": return { title: "Didn’t finish", priority: 0 };
    case "interrupted": return { title: "Stopped before it finished", priority: 2 };
    case "reconciliation_required": return { title: "Needs a look", priority: 0 };
    case "awaiting_decision": case "awaiting_approval": case "awaiting_input": return { title: "Waiting for you", priority: 0 };
    default: return { title: null, priority: 1 };
  }
}

function useInView() {
  const [el, ref] = useState<Element | null>(null);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    if (!el || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(entries => setVisible(entries.at(-1)?.isIntersecting ?? false));
    observer.observe(el);
    return () => observer.disconnect();
  }, [el]);
  return [ref, visible, el] as const;
}
