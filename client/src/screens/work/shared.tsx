// SPDX-License-Identifier: Apache-2.0
import { fromChatLine, useFromChat } from "../talk/fromChat";
import { unsentAnswers } from "../talk/previewAnswers";
import { HandBack } from "../talk/HandBack";
import { handBackReason, handBackTarget } from "../../state/handBack";
import { besideBadge, taskActivity, taskAttention, taskAttentionReason, taskStatus } from "./taskActivity";
import { MessagesSquare } from "lucide-react";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { memo, useState, type ReactNode } from "react";
import { useHandledWhenSeen } from "../../platform/handled";
import { useOnScreen } from "../../shell/Screen";
import { useConnectionWarning } from "../../shell/connectionWarning";
import {
  describeError,
  shallowEqual,
  useApp,
  useHost,
  useLink,
} from "../../app/context";
import { useLastHeard } from "../../app/lastHeard";
import { Age } from "../../design/Age";
import { Button } from "../../design/Button";
import { ApprovalQuickActions } from "../talk/ApprovalQuickActions";
import { useApprovalWayButtons } from "../talk/ApprovalWayButtons";
import { uuidv7 } from "../../protocol/ids";
import type { HostSession, PendingCommand } from "../../host/session";
import { commandResult } from "../../host/commandResult";
import { confirmHere } from "../settings/useAccounts";
import { ApprovalCard, ApprovalDetailText, FactsLine } from "../../design/ApprovalCard";
import { refusalWord } from "../../design/approvalWords";
import { ListRow } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { NotAllowed } from "../../shell/NotAllowed";
import { Sheet } from "../../design/Sheet";
import { StateLine } from "../../design/StateLine";
import { announce } from "../../design/Announcer";
import { toast } from "../../design/Toast";
import { useStore } from "../../state/store";
import { isActiveTask, isTaskRunning, openAttention, type HostState } from "../../state/projection";
import type {
  Approval,
  ApprovalDecision,
  AttentionItem,
  Command,
  Task,
} from "../../protocol/types";
import { StopTask, StopStatus, useStopIntent } from "../control/StopTask";
import { attentionGroups, isPrNeed, prsNeedYou, resultLabel } from "./attention";
import { useLocalText } from "./local";
import { needsYouIn, resultsToSee, useNeeds } from "./needsYou";
import { harnessLabel, latestRun, reportLabel } from "./logic";
import { HelpersMark } from "./HelpersMark";
import { startedLabel } from "../../app/launchers";
import { taskRowBadge } from "../talk/TaskBar";
import { StandingLine, useStanding } from "./Standing";
import { QuestionReply } from "./QuestionReply";
import { currentStep } from "./stand";
import { queueHold } from "./useQueue";
import { alertSaid, isGoAhead } from "./alerts";
import { ContinueCutOff } from "./ContinueCutOff";
import { cutOffTask, firstLine, HOLDER_TITLE, writerHoldState } from "../talk/intent";

/** Tasks the computer has from before those this device holds, read a page
 * at a time when the person reaches the end of a list. */
export function EarlierTasks({ projectId }: { projectId: string }) {
  const { session, profile } = useApp();
  const link = useLink();
  const more = useHost((s) => projectId in s.olderTasks);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!more) return null;
  const load = async () => {
    setBusy(true);
    setError(null);
    try {
      await session.loadOlderTasks(projectId);
    } catch (e) {
      setError(describeError(e, profile.name));
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      {error && <Notice tone="stop">{error}</Notice>}
      <Button variant="secondary" disabled={link.state !== "online" || busy} pending={busy} onClick={() => void load()}>
        Show earlier tasks
      </Button>
    </>
  );
}
export function ConnectionNote() {
  const link = useLink();
  const warning = useConnectionWarning(link);
  const visible = useOnScreen();
  const heard = useLastHeard(link.state !== "online");
  if (!visible || !warning) return null;
  return (
    <Notice
      tone={link.state === "failed" ? "stop" : "unknown"}
      title={
        link.state === "failed"
          ? "Access unavailable"
          : link.state === "offline"
            ? link.noTailscale ? "Tailscale off" : "Offline"
            : "Still trying to connect"
      }
    >
      {link.state === "failed"
        ? link.detail
        : link.state === "offline" && link.noTailscale
          ? link.reason
          : "The computer hasn’t confirmed any newer changes."}
      {heard !== null && (
        <>
          {" "}
          Last heard <Age at={heard} suffix=" ago" />.
        </>
      )}
    </Notice>
  );
}
export function useCanWork() {
  const link = useLink();
  const grant = useHost((s) => s.grants?.tasks);
  return link.state === "online" && grant === true;
}
export function TaskPermissionNote() {
  const granted = useHost((s) => s.grants?.tasks);
  return granted === false ? (
    <NotAllowed
      what="start, steer or stop tasks"
      permission="tasks"
      detail="It still shows the work the computer last reported."
    />
  ) : null;
}
export function useOpenTask() {
  const { ui } = useApp();
  return (task: Task) => {
    // A conversation is its chat, whatever its state; a task's receipt reads better once it ends.
    if (isActiveTask(task) || task.conversation) {
      ui.openTask(task.project_id, task.task_id);
    } else ui.push({ screen: "receipt", taskId: task.task_id, taskEntry: true });
  };
}
/** Where an item is, in All's lists: its computer, isolated so no name can
 * turn the text beside it around, and its project. */
function WhereLine({ projectId }: { projectId: string | undefined }) {
  const { profile } = useApp();
  const project = useHost((s) => (projectId ? s.projects[projectId]?.name : undefined));
  return <span className="work-row-line work-row-where"><bdi className="all-projects__computer">{profile.name}</bdi>{project ? <> · {project}</> : null}</span>;
}

/** A compact origin mark in a row's existing detail line; the task's own
 * heading still has the full, tappable link back to its chat. */
export function FromChatMark({ task }: { task: Task }) {
  const from = useFromChat(task);
  return from && <MessagesSquare className="work-row-from" role="img" aria-label={fromChatLine(from.title)} />;
}

/** How far a running task is through the steps its agent set out, and what
 * comes after the one it is on. */
function stepLine(s: HostState, task: Task): string | null {
  const p = task.progress;
  if (!p || p.run_id !== task.current_run || p.steps.length < 2 || !isTaskRunning(s, task)) return null;
  const now = currentStep(p.steps);
  return now && `Step ${now.at} of ${p.steps.length}${now.next ? ` · Next: ${firstLine(now.next.text)}` : ""}`;
}

/** A task in a list. `where` names its computer and project, as All does.
 * `why` is what it needs the person for, where its own state doesn't say. */
export const TaskRow = memo(function TaskRow({ task, where = false, why }: { task: Task; where?: boolean; why?: string | null }) {
  const stop = useStopIntent(task);
  const online = useLink().state === "online";
  const attentionCount = useHost(s => taskAttention(s, task.task_id)?.count ?? 0);
  const run = useHost((s) => latestRun(task, s.runs));
  const queue = useHost((s) => task.state === "accepted" ? s.queues[task.project_id] : undefined);
  const status = useHost(s => taskStatus(task, run, s.control[task.target_id ?? ""]));
  const reason = useHost(s => taskAttentionReason(s, task));
  const activityAt = useHost((s) => reason ? undefined : taskActivity(s, task)?.at);
  const standing = useStanding(task);
  const input = useHost((s) =>
    task.target_id ? s.control[task.target_id] : undefined,
  );
  const step = useHost((s) => stepLine(s, task));
  const open = useOpenTask();
  const badge = stop?.phase === "not_running"
    ? { label: "Not running · result being checked", tone: "neutral" as const }
    // A question left on purpose no longer needs the person.
    : standing?.kind !== "blocked" && standing && !standing.asking && reportLabel(task, run) === "Needs you" ? { label: "Finished", tone: "ok" as const }
    : taskRowBadge(task, run, queue, reason);
  const countLabel = `${attentionCount} ${attentionCount === 1 ? "needs" : "need"} attention`;
  const counted = badge.label === "Needs you" && attentionCount > 0;
  // Where it stands, without what its state word already says.
  const said = task.state === "working" && task.checking ? null : besideBadge(standing?.text ?? status, badge.label);
  const line = said === null ? null : standing ? { ...standing, text: said } : { kind: "now" as const, text: said, more: 0, asking: false };
  return (
    <ListRow
      title={task.title}
      chevron
      onClick={() => open(task)}
      subtitle={
        <>
          <span className="work-row-state">
            <FromChatMark task={task} />
            {counted ? <StatusMark kind="attention" label={countLabel} count={attentionCount} />
              : <StatusBadge {...badge} muted={!online && badge.tone === "accent"} />}
            {stop?.phase !== "not_running" && <HelpersMark task={task} run={run} beside={badge.label} muted={!online} />}{task.start ? ` · ${startedLabel(task.start)}` : ""} ·{" "}
            <Age at={activityAt ?? task.updated_at} suffix=" ago" />
            {attentionCount > 0 && !counted && <> <StatusMark kind="attention" count={attentionCount} label={countLabel} /></>}
          </span>
          {where && <WhereLine projectId={task.project_id} />}
          <StopStatus task={task} />
          {why && <span className="work-row-line">{why}</span>}
          {line && !why && <span className="work-row-line"><StandingLine standing={line} /></span>}
          {step && <span className="work-row-line work-row-step">{step}</span>}
          {input?.input_state === "agent" && (
            <span className="work-row-line">Agent is in control of the screen</span>
          )}
        </>
      }
    />
  );
});
/** A command is in doubt while it is on its way, or while its outcome can
 * still be learned. A computer that restarted can't say what it received
 * before; what it reports now is what the person acts on. */
export function inDoubt(session: HostSession, online: boolean, c: PendingCommand): boolean {
  return c.phase === "sending" || c.error?.code === "outcome_unknown"
    || (c.phase === "unknown" && (!online || session.sameCommandHistory(c.historyId)));
}
/** The computer refused this command, so it did nothing. */
const refused = (c: PendingCommand) => c.phase === "rejected" && c.error?.code !== "outcome_unknown";
/** `runEnded`: the run these commands were for ended before any was recorded
 * as taking effect. One the computer refused, or failed to hand on, was not
 * applied; one its agent took as the run ended may have been. */
export function CommandFeedback({ match, limit = 3, hideAccepted = false, runEnded = false }: { match: (c: Command, pending: PendingCommand) => boolean; limit?: number; hideAccepted?: boolean; runEnded?: boolean }) {
  const { session } = useApp();
  const commands = useStore(
    session.commands,
    (all) =>
      Object.values(all)
        .filter((c) => match(c.body, c) && (!hideAccepted || (c.phase !== "accepted" && c.phase !== "duplicate")))
        .sort((a, b) => b.issuedAt - a.issuedAt)
        .slice(0, limit),
    shallowEqual,
  );
  return (
    <div className="work-feedback">
      {commands.map((c) => <CommandLine key={c.id} command={c} runEnded={runEnded} />)}
    </div>
  );
}
function CommandLine({ command: c, runEnded }: { command: PendingCommand; runEnded: boolean }) {
  const { session, profile } = useApp();
  const online = useLink().state === "online";
  const effect = useHost((s) => s.commandStages[c.id]);
  const late = runEnded && (refused(c) || (effect?.stage === "failed" && effect.error?.code !== "outcome_unknown"));
  const overtaken = runEnded && !late && (c.phase === "accepted" || c.phase === "duplicate");
  return (
    <div>
      <p className="work-caption">{c.label}</p>
      <StateLine
        phase={
          late
            ? "arrived_late"
            : overtaken || c.phase === "unknown"
            ? "unknown"
            : c.phase === "accepted" || c.phase === "duplicate"
              ? "host_accepted"
              : c.phase === "rejected"
                ? c.error?.code === "outcome_unknown"
                  ? "unknown"
                  : "rejected"
                : c.phase === "not_delivered"
                  ? "not_delivered"
                  : "sending"
        }
        reportDetails={{ command: c.body.command, error: effect?.error ?? c.error ?? { code: c.phase } }}
        computer={profile.name}
        detail={
          late
            ? null
            : overtaken
            ? effect?.error?.message ?? "The run ended as this arrived; check what the agent did"
            : c.phase === "unknown"
            ? inDoubt(session, online, c)
              ? "The computer hasn’t confirmed the result. Reconnect to reconcile it."
              : `${profile.name} restarted, so it can’t say whether this happened. Check the result before doing it again.`
            : c.error?.message
        }
      />
    </div>
  );
}
/** Unknown effects must reconcile before the person can repeat an action. */
export function useUnconfirmedCommand(match: (command: Command, pending: PendingCommand) => boolean) {
  const { session } = useApp();
  const online = useLink().state === "online";
  return useStore(session.commands, (all) =>
    Object.values(all).some((c) => match(c.body, c) && inDoubt(session, online, c)),
  );
}
/** What a project, or with `null` every project, lists under Needs you, or
 * with `review` under To look at, approvals first, as the attention list
 * shows them. */
export function listedAttention(s: HostState, projectId: string | null, review = false): AttentionItem[] {
  return (review
    ? resultsToSee(s).filter((a) => { const t = a.task_id ? s.tasks[a.task_id] : undefined; return !!t && (projectId === null ? !!s.projects[t.project_id] : t.project_id === projectId); })
    : [...needsYouIn(s, projectId).requests])
    .sort((a, b) => Number(!!b.approval_id) - Number(!!a.approval_id) || b.priority - a.priority);
}

/** What a request says of itself where its title and kind don't tell the
 * person what to do: a task waiting for its go-ahead, or one that stopped
 * with nobody knowing how it ended. */
function askLine(s: HostState, a: AttentionItem): string | null {
  const task = a.task_id ? s.tasks[a.task_id] : undefined;
  if (!task) return null;
  if (isGoAhead(a, task)) {
    const hold = queueHold(s, task.project_id, task.task_id);
    return hold ? `Can’t start yet · ${writerHoldState(hold)}` : "Next in line · Waits for your OK to start";
  }
  if (a.kind !== "reconciliation_required") return null;
  const said = alertSaid(s, a, task);
  return `${said.title}. ${said.note}`;
}

/** `lead` sets the first of the list's groups apart, outlined, as the one to
 * answer first; `quiet` says nothing when the list is empty, for a list that
 * says it once elsewhere; `unfold` starts the pull requests open, where they
 * are all there is. */
export function AttentionList({ projectId, review = false, lead = false, quiet = false, where = false, unfold = false }: { projectId: string | null; review?: boolean; lead?: boolean; quiet?: boolean; where?: boolean; unfold?: boolean }) {
  const { session, ui } = useApp();
  const attention = useNeeds((s) => listedAttention(s, projectId, review), shallowEqual);
  const approvalDetails = useHost(s => s.approvals);
  const results = useHost(s => Object.fromEntries(attention.filter(a => a.kind === "completed" || a.kind === "failure").map(a => [a.attention_id, resultLabel(s, a)])), shallowEqual);
  const lines = useHost(s => Object.fromEntries(attention.map(a => [a.attention_id, askLine(s, a)])), shallowEqual);
  const [chosen, setChosen] = useState<string | null>(null);
  const [handBackId, setHandBackId] = useState<string | null>(null);
  const handBackTask = useHost(s => handBackId ? s.tasks[handBackId] : undefined);
  const approval = useHost((s) => (chosen ? s.approvals[chosen] : undefined));
  const approvalsGranted = useHost((s) => s.grants?.approvals !== false);
  const task = useHost((s) =>
    approval ? s.tasks[approval.task_id] : undefined,
  );
  const open = useOpenTask();
  const groups = attentionGroups(attention, session.state.get().tasks);
  const shown = (group: AttentionItem[]) => {
    const a = group[0];
    if (!a) return null;
    const state = session.state.get();
    const waitingTask = a.task_id ? state.tasks[a.task_id] : undefined;
    const queueGoAhead = isGoAhead(a, waitingTask);
    const waitingTarget = waitingTask && a.kind === "waiting_for_you" ? handBackTarget(state, waitingTask) : undefined;
    const cut = a.kind === "reconciliation_required" && !a.child_id && waitingTask && cutOffTask(waitingTask, state.runs[waitingTask.current_run ?? ""]) ? waitingTask : undefined;
    if (group.length > 1 && isPrNeed(a)) return <details className="work-attention-group" key={`pr/${waitingTask?.project_id}`} open={(unfold && groups.length === 1) || undefined}>
      <summary>{prsNeedYou(group.length)}{where && <WhereLine projectId={waitingTask?.project_id} />}</summary>
      {group.map(item => {
        const t = state.tasks[item.task_id!];
        // The line above already says they need the person.
        const pr = item.title.replace(/ needs you$/, "");
        return <SeenRow key={item.attention_id} ids={[item.attention_id]}><ListRow title={t ? `${pr} · ${t.title}` : pr}
          subtitle={item.body} chevron onClick={() => { const now = session.state.get().tasks[item.task_id!]; if (now) open(now); }} /></SeenRow>;
      })}
    </details>;
    if (group.length > 1) return <details className="work-attention-group" key={a.attention_id}>
      <summary>{group.length} {a.kind === "approval" ? "approvals" : "requests"} · {a.task_id ? session.state.get().tasks[a.task_id]?.title : a.title}
        {where && <WhereLine projectId={waitingTask?.project_id} />}</summary>
      {group.map(item => {
        const asked = item.approval_id ? approvalDetails[item.approval_id] : undefined;
        return <SeenRow key={item.attention_id} ids={[item.attention_id]}><ListRow title={asked?.headline || item.title}
          subtitle={asked ? (asked.facts?.length ? <FactsLine facts={asked.facts} /> : <ApprovalDetailText approval={asked} brief />) : item.body}
          chevron onClick={() => item.approval_id ? setChosen(item.approval_id) : ui.push({ screen: "attention", attentionId: item.attention_id })} /></SeenRow>;
      })}
    </details>;
    return <SeenRow key={a.attention_id} ids={[a.attention_id]} className="work-attention-item">
    <ListRow
      title={a.title}
      subtitle={
        <>
          {queueGoAhead ? lines[a.attention_id] : waitingTarget ? handBackReason(waitingTarget) : a.kind === "reconciliation_required"
            ? <StatusBadge label={cut ? "Cut off" : "Outcome unknown"} />
            : results[a.attention_id] ? <StatusBadge label={results[a.attention_id]!} />
            : a.kind === "question" ? <StatusMark kind="question" label="question" />
            : a.kind === "approval" ? <StatusMark kind="attention" label="Approval needed" />
            : a.kind === "waiting_for_you" ? <StatusMark kind="waiting" label="waiting for you" />
            : a.kind.replaceAll("_", " ")} · <Age at={a.created_at} suffix=" ago" />
          {where && <WhereLine projectId={waitingTask?.project_id} />}
          {a.kind === "reconciliation_required" && lines[a.attention_id] && <span className="work-row-line">{lines[a.attention_id]}</span>}
          {a.approval_id && approvalDetails[a.approval_id]?.kind === "question" && <span className="work-row-line">{approvalDetails[a.approval_id]?.detail}</span>}
          {isPrNeed(a) && a.body && <span className="work-row-line">{a.body}</span>}
          {/* Answers to a preview's questions, left here to send later. */}
          {a.task_id && unsentAnswers(a.task_id, state.runs[waitingTask?.current_run ?? ""]?.admitted_at) && <span className="work-row-line">Your answers about its preview aren’t sent yet</span>}
        </>
      }
      chevron
      onClick={() => {
        if (queueGoAhead) ui.push({ screen: "attention", attentionId: a.attention_id });
        else if (waitingTarget && waitingTask) setHandBackId(waitingTask.task_id);
        else if (a.approval_id) setChosen(a.approval_id);
        else if (a.task_id) {
          const t = session.state.get().tasks[a.task_id];
          if (t && (a.kind === "completed" || a.kind === "failure")) ui.push({ screen: "receipt", taskId: t.task_id, taskEntry: true, ...(a.run_id ? { runId: a.run_id } : {}) });
          else if (t) open(t);
        }
      }}
    />
    {a.approval_id && <ApprovalQuickActions approvalId={a.approval_id} />}
    {cut && <ContinueCutOff task={cut} />}
    </SeenRow>;
  };
  return (
    <>
      {lead && groups[0] && <div className="group work-lead">{shown(groups[0])}</div>}
      <div className="group">{(lead ? groups.slice(1) : groups).map(shown)}</div>
      {!attention.length && !quiet && (
        <p className="work-muted">{review ? "Nothing ready to review in this project." : "Nothing needs you right now."}</p>
      )}
      {handBackTask && <HandBack task={handBackTask} reviewOnly onClose={() => setHandBackId(null)} />}
      <Sheet
        className="work-sheet"
        open={chosen !== null}
        onClose={() => setChosen(null)}
        title="Review request"
        urgentExcept={task ? { taskId: task.task_id } : undefined}
        footer={
          task && isActiveTask(task) ? <StopTask task={task} /> : undefined
        }
      >
        {approval ? (
          <WorkApproval
            key={`${approval.approval_id}/${approval.requested_at}`}
            approval={approval}
            task={task}
            onOpenTask={() => {
              if (!task) return;
              setChosen(null);
              ui.openTask(task.project_id, task.task_id);
            }}
          />
        ) : (
          <Notice tone="unknown">
            {approvalsGranted ? "This request isn’t available in the computer’s current state." : APPROVALS_NOT_GRANTED}
          </Notice>
        )}
      </Sheet>
    </>
  );
}
/**
 * A list's row of `ids`, which count as seen, their notifications done with,
 * once the person has looked at it for a moment while using the app
 * (`useHandledWhenSeen`). Folded away in a closed group, it isn't seen.
 */
export function SeenRow({ ids, className, as: Tag = "div", children }: { ids: readonly string[]; className?: string; as?: "div" | "li"; children: ReactNode }) {
  const { platform, profile } = useApp();
  const ref = useHandledWhenSeen(platform, profile.profileId, ids, useOnScreen());
  return <Tag ref={ref} className={className}>{children}</Tag>;
}

/** The computer sends a device without the approvals grant no approval records. */
export const APPROVALS_NOT_GRANTED = "This device was not granted approvals, so it can’t show or answer this request. Answer it on the computer or from a device that can.";

/**
 * What a card needs to answer one approval, wherever it appears: the reason
 * or answer kept on the device until the computer accepts it, and decisions
 * held while offline or while an earlier decision is unconfirmed.
 */
// The host request time is an identity, not a clock to compare with this device.
const approvalInstances = new WeakMap<HostSession, Map<string, string>>();

/** @param listed the request is answered in a list, which it leaves at once:
 * what comes of the answer is then shown, with a way to the task. In a chat
 * or on its own screen the request stays and shows that itself. */
export function useApprovalDecision(approval: Approval, listed = false) {
  const { session, profile, platform } = useApp();
  const open = useOpenTask();
  const tell = (said: string, plain: string, without = false) => {
    const s = session.state.get(), task = s.tasks[approval.task_id];
    if (!listed || !task) return announce(plain);
    const name = `“${firstLine(task.title, HOLDER_TITLE)}”`;
    const more = openAttention(s).filter((a) => a.task_id === task.task_id && a.approval_id && a.approval_id !== approval.approval_id).length;
    toast(`${said} ${more ? `${name} waits for ${more} more ${more === 1 ? "answer" : "answers"}.` : `${name} carries on${without ? " without it" : ""}.`}`,
      { passing: true, action: { label: "Open", run: () => open(session.state.get().tasks[task.task_id] ?? task) } });
  };
  const online = useLink().state === "online";
  // Caught up, so the request shown is the computer's current one.
  const caughtUp = useHost((s) => s.caughtUp);
  const current = online && caughtUp;
  const [text, setText, saved] = useLocalText(
    // Not the revision: a failed hand-off reopens the same request at a new one.
    `${profile.profileId}.approval.${approval.approval_id}.${approval.requested_at}`,
  );
  let instances = approvalInstances.get(session);
  if (!instances) { instances = new Map(); approvalInstances.set(session, instances); }
  const instance = `${approval.approval_id}/${approval.requested_at}`;
  const match = (c: Command, pending: PendingCommand) =>
    (c.command === "resolve_approval" ? c.approval_id === approval.approval_id
      : c.command === "agent_login" && c.action.action === "answer_code" && c.action.approval_id === approval.approval_id)
    && instances.get(pending.id) === instance;
  const uncertain = useUnconfirmedCommand(match);
  const send = async (body: Command, label: string, expectedRevision?: number) => {
    try {
      const commandId = uuidv7(Date.now());
      instances.set(commandId, instance);
      const receipt = await session.command(body, { commandId, label, expectedRevision });
      await commandResult(session, receipt);
    } catch (error) {
      const unconfirmed = Object.values(session.commands.get()).some(
        (c) =>
          match(c.body, c) &&
          (c.phase === "unknown" || c.error?.code === "outcome_unknown"),
      );
      if (unconfirmed)
        throw {
          error: {
            code: "outcome_unknown",
            message:
              "The computer hasn’t confirmed your decision. Reconnect to reconcile it.",
          },
        };
      throw error;
    }
  };
  const onDecide = async (decision: ApprovalDecision) => {
    // Letting an agent sign in or post on GitHub as the owner asks for this
    // phone's unlock.
    if ((approval.kind === "login_use" || approval.kind === "github_post") && decision.decision === "allow") await confirmHere(platform, approval.title);
    const no = refusalWord(approval);
    await send({ command: "resolve_approval", approval_id: approval.approval_id, decision }, decision.decision === "deny" ? no : DECISION_LABEL[decision.decision], approval.revision);
    setText("");
    if (decision.decision === "deny") tell(`${REFUSED[no]}.`, `${REFUSED[no]}. The agent carries on without it.`, true);
    else tell(DECIDED[decision.decision], DECIDED[decision.decision]);
  };
  const onCode = async (code: string) => {
    await send({ command: "agent_login", action: { action: "answer_code", approval_id: approval.approval_id, code } }, "Code");
    announce("Code sent.");
  };
  // The ways forward the computer says it takes, in place of Reject and
  // Allow where they differ (Switch to Work, Turn into a task, Not now).
  const actions = useApprovalWayButtons(approval);
  return {
    /** Spread onto ApprovalCard. */
    card: {
      ...(actions ? { actions } : {}),
      draft: { text, onChange: setText },
      disabled: !current || uncertain,
      disabledReason: uncertain
        ? "The computer hasn’t confirmed your decision. Reconnect to reconcile it."
        : online ? "Checking this request is still current…" : "Connect to the computer to answer this request.",
      onDecide,
      onCode,
    },
    saved,
    match,
  };
}
/** A decision shown where the work is, in a transcript or a chat report. */
export function InlineApprovalDecision({ approval, agent, focusFallback }: { approval: Approval; agent: string; focusFallback?: () => HTMLElement | null }) {
  const { profile } = useApp();
  const canDecide = useHost((s) => s.grants?.approvals ?? false);
  const { card, saved } = useApprovalDecision(approval);
  return (
    <>
      <ApprovalCard approval={approval} agent={agent} myDeviceId={profile.deviceId} canDecide={canDecide} focusFallback={focusFallback} {...card} />
      {!saved && <UnsavedAnswer />}
    </>
  );
}

/** Said once a decision is sent: what it means for the work. */
const DECIDED: Record<Exclude<ApprovalDecision["decision"], "deny">, string> = {
  allow: "Allowed.",
  answer: "Answer sent.",
};
/** Said once no is sent, in the word its button used. */
const REFUSED: Record<ReturnType<typeof refusalWord>, string> = {
  Reject: "Rejected",
  Decline: "Declined",
  "Not now": "Not now",
};
const DECISION_LABEL: Record<Exclude<ApprovalDecision["decision"], "deny">, string> = {
  allow: "Allow",
  answer: "Answer",
};

function WorkApproval({
  approval,
  task,
  onOpenTask,
}: {
  approval: Approval;
  task: Task | undefined;
  onOpenTask: () => void;
}) {
  const { profile } = useApp();
  const grant = useHost((s) => s.grants?.approvals === true);
  const { card, saved, match } = useApprovalDecision(approval);
  return (
    <div className="work-stack">
      <ApprovalCard
        approval={approval}
        agent={task ? harnessLabel(task.harness) : "Agent"}
        myDeviceId={profile.deviceId}
        canDecide={grant}
        {...card}
        onOpenTask={task ? onOpenTask : undefined}
      />
      {!saved && <UnsavedAnswer />}
      <CommandFeedback match={match} hideAccepted={approval.state === "pending"} runEnded={approval.state === "cancelled"} />
      <QuestionReply approval={approval} onOpenTask={task ? onOpenTask : undefined} />
    </div>
  );
}

export function UnsavedAnswer() {
  return (
    <Notice tone="stop">
      Your answer hasn’t been saved on the device. Keep this screen open.
    </Notice>
  );
}
