// SPDX-License-Identifier: Apache-2.0
import { RecordVideo } from "../feedback/RecordVideo";
import { Live } from "../live/Live";
import { carriedPlan, sentPlan, useCarryPlan, reviewPlan } from "../talk/carryPlan";
import { FromChatLink } from "../talk/FromChatLink";
import { ApprovalReason, settledText } from "../../design/ApprovalCard";
import { PlanFigure, Steps } from "../talk/Transcript";
import { ModeSwitch } from "../talk/ModeSwitch";
import { NOT_RUN, rows } from "../talk/timeline";
import { ReconcileButtons, ReconcileNote, useJustRecorded, type ReceiptParts } from "./Reconcile";
import { SummarizeButton, useSummarizable } from "./AskWhatHappened";
import { RepeatScheduleAction } from "./RepeatSchedule";
import {
  ChevronRight,
  ChevronLeft,
  CircleCheck,
  CircleHelp,
  CircleSlash,
  FileDiff,
  MessageSquare,
} from "lucide-react";
import { useBackLayer } from "../../design/back";
import { useEffect, useId, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import {
  describeError,
  shallowEqual,
  useApp,
  useCommand,
  useHost,
  useLink,
  useUi,
} from "../../app/context";
import { markSeen } from "../../app/putAway";
import { useNow } from "../../design/time";
import { Age } from "../../design/Age";
import { announce } from "../../design/Announcer";
import { Button } from "../../design/Button";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { Pill, Segmented } from "../../design/Chip";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { ExternalMarkdown } from "../../app/Markdown";
import { UnifiedDiff } from "../../design/DiffLines";
import { Notice } from "../../design/Notice";
import { PictureGroup, PicturePreview, type PicturePages } from "../../design/PictureViewer";
import { Sheet } from "../../design/Sheet";
import {
  annotationStore,
  blobs,
  type SourceDraft,
} from "../../state/annotations";
import { uuidv7 } from "../../protocol/ids";
import { isResult, pendingApprovals, taskRuns } from "../../state/projection";
import { SummaryToggle, useSummaryMode } from "../../app/SummaryMode";
import { SummaryText } from "../talk/SummaryText";
import type { ActivityStatus, AnnotationSource, CarriedPlan, ChangedFile, DeliveryState, ReceiptFact, Run, Task } from "../../protocol/types";
import { Screen, useRoute } from "../../shell/Screen";
import { NotAllowed } from "../../shell/NotAllowed";
import type { RouteProps } from "../types";
import {
  childProvenance,
  latestBundle,
  latestRun,
  displayModel,
  markEvidence,
  afterDone,
  receiptHeadline,
  followUpLine,
  openUnknowns,
  recordGaps,
  verificationLine,
  type MarkEvidence,
} from "./logic";
import { checkTitle } from "./checkNames";
import { runOutcome, runShown } from "./outcome";
import { OutcomeCard, SecondaryActions, SummaryShown } from "./OutcomeCard";
import { carryOn, carryOnHold } from "./carryOn";
import { observedWork, type ObservedWork } from "./observed";
import { MediaDownload } from "./MediaDownload";
import { acquirePicture, usePicture, type Picture } from "./pictures";
import {
  CommandFeedback,
  ConnectionNote,
  InlineApprovalDecision,
  useCanWork,
  useUnconfirmedCommand,
} from "./shared";
import { CheckMark, RequestedChecks } from "./RequestedChecks";
import PortableBrief from "./PortableBrief";
import { useTaskArtifacts } from "./useTaskArtifacts";
import { bundleSummary } from "../talk/timeline";
import { CHAT_CARRY_ON_FEATURE, cutOff, effortLabel, runAgent } from "../talk/intent";
import "./work.css";
import "./results.css";
import { recordedDuration, runningDuration } from "./runDuration";
import { StopFacts } from "./AgentFacts";
import { RunPicker } from "./RunPicker";
import { PutBack } from "./RetryRequest";
import { previewCaptureWords } from "../annotate/sources";
import { heldWithdrawnFact, receiptRequests } from "./receiptRequests";
import { stopFactWord, stopProgress, stopReceipt, stopUnknowns, type StopProgress } from "./stopProgress";
import { receiptTitle } from "./receiptTitle";
import { withdrawnByRevocation, withdrawnByStop } from "../../state/timeline";
import { continuationSelection } from "../talk/continuationSelection";
import { draftKey } from "../../app/ui";
import { Composer } from "../talk/Composer";
import { CommandError } from "../../host/session";
import { useWholeRun, withReportedDiffs } from "./wholeRun";
import { useViewingTask } from "../../app/viewing";
import { useMarkScheduleRunOpened } from "../../app/scheduleDigest";
import { ReportLine } from "./ReportTask";
import { useTaskChecks } from "./useTaskChecks";
import { OphioCheckResults } from "./OphioCheckResults";
import { SuggestedChecksCard } from "../checks/Checks";
import { taskBadge } from "../talk/TaskBar";
import { RunStruggle } from "../RunStruggle";
import { SavedScheduledBranch, savedBranchForRun, ScheduledRunSummary, SCHEDULED_CHAT_FEATURE } from "./ScheduledRunSummary";
import { WorkCard } from "../talk/WorkCard";

export default function Receipt({ route }: RouteProps<"receipt">) {
  const { session, profile } = useApp();
  const link = useLink();
  const task = useHost((s) => s.tasks[route.taskId]);
  const held = !!task;
  // A task older than those the computer's snapshot carries is read when its
  // receipt opens.
  const [reading, setReading] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    setReading(false);
    if (held || link.state !== "online" || !session.readsHistory) return;
    let alive = true;
    setReading(true);
    setFailure(null);
    session.loadTask(route.taskId).then(
      () => { if (alive) setReading(false); },
      (e) => {
        if (!alive) return;
        setReading(false);
        if (!(e instanceof CommandError && e.error.code === "not_found")) setFailure(describeError(e, profile.name));
      },
    );
    return () => { alive = false; };
  }, [held, link.state, route.taskId, session, profile.name]);
  return task ? (
    <TaskReceipt key={task.task_id} task={task} initialRunId={route.runId} fromSchedule={route.fromSchedule} section={route.section} />
  ) : (
    <Screen title="Task receipt" className="work-screen">
      <ConnectionNote />
      {reading ? (
        <p className="work-muted" role="status">Reading this task from the computer…</p>
      ) : (
        <Empty title="Task not available">
          {failure ?? "The computer hasn’t provided a record for this task."}
        </Empty>
      )}
    </Screen>
  );
}
function RunningTime({ admittedAt }: { admittedAt: number }) {
  return runningDuration(admittedAt, useNow());
}

const RETEST = "Please retest the changes in this task and report the checks you ran.";

function TaskReceipt({ task, initialRunId, fromSchedule, section }: { task: Task; initialRunId?: string; fromSchedule?: boolean; section?: "changes" }) {
  const app = useApp();
  const { session, profile, ui } = app;
  const send = useCommand();
  const { active } = useRoute();
  const link = useLink();
  const plan = useCarryPlan(task);
  const summary = useSummaryMode(task);
  const latest = useHost((s) => latestRun(task, s.runs));
  const carriesOn = useHost((s) => !!s.capabilities?.features.includes(CHAT_CARRY_ON_FEATURE));
  const taskHistory = useHost(s => taskRuns(s, task.task_id), shallowEqual);
  const runs = useMemo(() => [...taskHistory].sort((a, b) => b.admitted_at - a.admitted_at), [taskHistory]);
  const [selectedRun, selectRun] = useState<string | null>(initialRunId ?? null);
  useEffect(() => { selectRun(initialRunId ?? null); }, [initialRunId]);
  const run = selectedRun ? runs.find(r => r.run_id === selectedRun) : latest;
  const [readingRun, setReadingRun] = useState(false);
  useEffect(() => {
    if (!selectedRun || run || !active || link.state !== "online" || !session.readsHistory) return;
    let alive = true;
    setReadingRun(true);
    void session.loadRun(selectedRun).catch(() => undefined).finally(() => { if (alive) setReadingRun(false); });
    // An unfinished read is dropped: going offline mustn't leave it spinning.
    return () => { alive = false; setReadingRun(false); };
  }, [selectedRun, run, active, link.state, session]);
  const checkEvidence = useTaskChecks(task, active);
  const checkJobs = checkEvidence.data?.jobs.filter(job => job.purpose.kind === "after_run" && !!run && job.run_id === run.run_id) ?? [];
  const whole = useWholeRun(run, active);
  // A long task's earlier runs are not in the computer's lists; its
  // conversation names them, and they are read by id.
  const timeline = useHost((s) => s.timelines[task.task_id]);
  const historyIds = useMemo(() => {
    const ids = new Set<string>();
    for (const item of timeline?.items ?? []) if (item.run_id) ids.add(item.run_id);
    return [...ids];
  }, [timeline?.items]);
  const unheld = useHost((s) => historyIds.filter(id => !(id in s.runs)).join(" "));
  useEffect(() => {
    if (!unheld || !active || link.state !== "online" || !session.readsHistory) return;
    // One that can't be read stays out of the list, and is not asked for
    // again until the runs to read change.
    for (const runId of unheld.split(" ")) void session.loadRun(runId).catch(() => undefined);
  }, [unheld, active, link.state, session]);
  const changedFiles = withReportedDiffs(run?.outcome?.changed_files ?? [], whole);
  // Opened to see a finished task's changes, it starts at them.
  const changesId = useId();
  const details = useRef<HTMLDetailsElement>(null);
  const seeChanges = () => {
    if (details.current) details.current.open = true;
    document.getElementById(changesId)?.scrollIntoView?.({ block: "start" });
  };
  // The list is on this screen already, so the button opens what changed
  // inside the files, one after the other. Without that there is none.
  const diffs = changedFiles.filter((f) => f.diff);
  const stepsId = useId(), helpersId = useId();
  const [showSteps, setShowSteps] = useState(false);
  const see = (part: keyof ReceiptParts) => {
    if (details.current) details.current.open = true;
    if (summary && part === "steps" && !showSteps) {
      setShowSteps(true);
      return;
    }
    document.getElementById(part === "changes" ? changesId : part === "steps" ? stepsId : helpersId)?.scrollIntoView?.({ block: "start" });
  };
  useEffect(() => {
    if (showSteps) document.getElementById(stepsId)?.scrollIntoView?.({ block: "start" });
  }, [showSteps, stepsId]);
  useEffect(() => { setShowSteps(false); }, [summary, selectedRun]);
  // A link to changes is an explicit request for that run's file list. Wait
  // for its record; never substitute the latest run or change the preference.
  const linkedChanges = section === "changes" && !!run && (!initialRunId || run.run_id === initialRunId);
  const [allFilesFor, showAllFilesFor] = useState<string>();
  const files = summary && !linkedChanges && allFilesFor !== run?.run_id ? changedFiles.slice(0, 3) : changedFiles;
  useEffect(() => {
    if (linkedChanges) seeChanges();
  }, [linkedChanges, changesId, initialRunId]);
  useViewingTask(task.task_id);
  const canWork = useCanWork();
  const uncheckedCommand = useUnconfirmedCommand(c => c.command === "check_helpers" && c.run_id === run?.run_id);
  const checking = task.state === "working" && !!task.checking && run?.run_id === task.current_run;
  const working = checking || !!run && ["admitted", "dispatching", "working", "awaiting_approval", "awaiting_input", "stopping"].includes(run.state);
  const current = run ? run.run_id === latest?.run_id : !selectedRun;
  const earlier = !current && !!run;
  // The task can already have moved on while an old notification is open.
  // Only a live request from this exact turn may offer an inline decision.
  const pending = useHost(s => summary && current && working && run && run.run_id === task.current_run && s.grants?.approvals
    ? pendingApprovals(s, task.task_id).filter(a => a.run_id === run.run_id) : [], shallowEqual);
  const cut = cutOff(task, run ?? null) && (carriesOn || !task.conversation);
  // The agent ending its turn is not the task ending while Ophio checks it.
  const outcome = current && !checking ? runOutcome(task, run) : null;
  const scheduled = !!run && !working && run.ended_at != null &&
    (!!run.outcome?.report?.scheduled || (!!fromSchedule && selectedRun === (initialRunId ?? null)));
  // A scheduled failure may have no structured summary and may have been
  // opened straight from its own notification. Only a task generated by
  // Ophio or an agent can be a candidate; the computer checks the launch ID.
  const showResult = !!run && (run.ended_at != null || run.state === "awaiting_approval" || run.state === "awaiting_input");
  const mayBeScheduled = !!fromSchedule || (!task.instructions_from_person && !task.conversation);
  useMarkScheduleRunOpened(task.task_id, scheduled || (mayBeScheduled && showResult) ? run?.run_id : undefined);
  const scheduledChat = useHost((s) => !!s.capabilities?.features.includes(SCHEDULED_CHAT_FEATURE));
  const savedBranch = run && savedBranchForRun(task, run.run_id);
  // A "Nothing new" run stays quiet: its failed steps wait in the details.
  const quietSchedule = scheduled && !!run?.outcome?.report?.scheduled?.nothing_new && !savedBranch;
  const recorded = useJustRecorded(run);
  const artifacts = useHost(
    (s) => Object.values(s.artifacts).filter((a) => a.task_id === task.task_id || a.links?.some((l) => l.task_id === task.task_id)),
    shallowEqual,
  );
  const root = useHost((s) => s.libraryRoots.find((r) => r.project_id === task.project_id && r.kind === "project"));
  const harness = useHost((s) => s.harnesses.find((h) => h.kind === (run?.harness ?? task.harness)));
  const taskHarness = useHost((s) => s.harnesses.find((h) => h.kind === task.harness));
  const project = useHost((s) => s.projects[task.project_id]);
  const completions = useHost(
    (s) =>
      Object.values(s.attention).filter(
        (a) =>
          a.task_id === task.task_id &&
          isResult(s, a) &&
          a.resolved_at === null,
      ),
    shallowEqual,
  );
  const decisions = useHost(s => Object.values(s.approvals).filter(a => a.task_id === task.task_id && a.run_id === run?.run_id && a.state !== "pending"), shallowEqual);
  const { stop, progress, requests, withdrawn, revoked, held, bundle } = useMemo(() => {
    const items = timeline?.items ?? [];
    const runId = run?.run_id;
    const stop = runId ? stopReceipt(items, runId) : undefined;
    const progress = stop && runId ? stopProgress(items, runId) : null;
    const requests = receiptRequests(items, runId);
    const withdrawn = withdrawnByStop(items);
    const revoked = withdrawnByRevocation(items);
    const held = requests.filter(r => withdrawn.has(r.seq)).length;
    const bundle = latestBundle(requests.filter(r => r.item.delivery === "native_delivered"));
    return { stop, progress, requests, withdrawn, revoked, held, bundle };
  }, [timeline?.items, run?.run_id]);
  // Summary still needs the observed edits, even when Steps is folded away.
  const { steps, observed } = useMemo(() => {
    const items = (timeline?.items ?? []).filter(item => item.run_id === run?.run_id);
    const steps = rows(items, run ? [run] : []).filter(row => row.kind === "steps");
    return { steps, observed: observedWork(steps) };
  }, [timeline?.items, run]);
  const allRead = !!timeline?.loaded && !timeline.hasMore;
  const parts: ReceiptParts = {
    changes: changedFiles.length || observed.edits.count,
    steps: steps.length > 0,
    helpers: run?.children.filter((c) => c.state === "active" || c.state === "unknown").length ?? 0,
    read: allRead,
  };
  const summarize = useSummarizable(task, run ?? null);
  // Helpers that ended with the agent, or with the run's processes after a
  // restart: one line for each way of ending, however many there were.
  const ended = (["Ended with the agent process", "Ended with the run's processes"] as const).map(reason => ({
    reason: reason.replace("'", "’"),
    labels: [...(run?.children ?? []).filter(c => c.provenance === "observed" && c.stop?.state === "unsupported" && c.stop.reason === reason)
      .reduce((n, c) => n.set(c.label, (n.get(c.label) ?? 0) + 1), new Map<string, number>())],
  })).filter(group => group.labels.length > 0);
  const [error, setError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const [busy, setBusy] = useState(false);
  const [diff, setDiff] = useState<ChangedFile | null>(null);
  const diffAt = diffs.findIndex((f) => f.path === diff?.path);
  const [brief, setBrief] = useState(false);
  const evidence = useTaskArtifacts(task.task_id, active, retry);
  const [readingHistory, setReadingHistory] = useState(false);
  const [readingEarlier, setReadingEarlier] = useState(false);
  const loadingEarlier = readingHistory || readingEarlier;
  useEffect(() => {
    if (!active || link.state !== "online") {
      setReadingHistory(false);
      return;
    }
    let alive = true;
    setError(null);
    setReadingHistory(!!session.state.get().timelines[task.task_id]?.hasMore);
    void (async () => {
      await session.loadTimeline(task.task_id);
      while (alive) {
        const page = session.state.get().timelines[task.task_id];
        if (!page?.hasMore) break;
        setReadingHistory(true);
        await session.loadTimeline(task.task_id, true);
        if (
          session.state.get().timelines[task.task_id]?.items.length ===
          page.items.length
        )
          break;
      }
    })().catch((e) => {
      if (alive) setError(describeError(e, profile.name));
    }).finally(() => {
      if (alive) setReadingHistory(false);
    });
    return () => {
      alive = false;
    };
  }, [active, link.state, task.task_id, session, profile.name, retry]);
  const acknowledged = useRef(new Set<string>());
  const [attentionError, setAttentionError] = useState(false);
  useEffect(() => {
    if (!active || link.state !== "online" || !run) return;
    // Opening a receipt settles notifications, never approvals or the run outcome.
    for (const a of completions) {
      if (acknowledged.current.has(a.attention_id)) continue;
      acknowledged.current.add(a.attention_id);
      // Not the person's tap: no tap haptic. A refusal shows the notice below.
      markSeen(session, a.attention_id, "Mark result reviewed")
        .catch(() => setAttentionError(true));
    }
  }, [active, link.state, run, completions, session, retry]);
  const carried = (item: { text: string; carried_plan?: CarriedPlan }) =>
    timeline ? carriedPlan(item.text, sentPlan(item.text, item.carried_plan?.text, runs, timeline)) : null;
  const marks = run && bundle ? markEvidence(bundle, run, artifacts) : [];
  const fileRoute = (f: ChangedFile) => root && /\.md$/i.test(f.path) && !/^(?:[\/\\]|[a-z]:)/i.test(f.path) && !f.path.split(/[\/\\]/).includes("..")
    ? { screen: "file" as const, rootId: root.root_id, path: f.path } : null;
  // The composer below continues this task. Closed, it is one button, so the
  // result is what the screen is about; the button opens it here,
  // Back closes it again with the draft kept, and a message sent from it is
  // followed in Talk.
  const [writing, setWriting] = useState(false);
  useBackLayer(writing && active, () => setWriting(false));
  const drafted = useUi((s) => !!s.drafts[draftKey(task.project_id, task.task_id)]?.text.trim());
  const write = () => {
    continuationSelection(ui).set({ taskId: task.task_id });
    setWriting(true);
  };
  const followInTalk = () => {
    ui.openTask(task.project_id, task.task_id);
  };
  // Retest is sent as it's tapped, and followed in Talk. One that wasn't
  // opens the message below, where what happened to it is kept.
  const hold = useHost((s) => carryOnHold(s, task), shallowEqual);
  const inDoubt = useUi((s) => {
    const phase = s.drafts[draftKey(task.project_id, task.task_id)]?.attempt?.phase;
    return phase === "sending" || phase === "unknown";
  });
  const [retesting, setRetesting] = useState(false);
  const [retestError, setRetestError] = useState<string | null>(null);
  const retest = async () => {
    setRetesting(true);
    setRetestError(null);
    try {
      const sent = await carryOn(app, task, RETEST, hold !== null);
      if (sent.ok) followInTalk();
      else {
        setRetestError(sent.attempt.detail ?? "It wasn’t sent.");
        write();
      }
    } finally {
      setRetesting(false);
    }
  };
  const correct = async (mark?: MarkEvidence) => {
    setBusy(true);
    setError(null);
    try {
      const store = annotationStore(profile.profileId);
      let source: SourceDraft | undefined;
      if (mark?.after) {
        const handle = acquirePicture(
          { platform: app.platform, session, profileId: profile.profileId },
          mark.after.artifact_id,
          mark.after.sha256,
        );
        try {
          const image = await handle.promise;
          source = {
            key: "S1",
            blobKey: await blobs.put(image.blob),
            artifactId: mark.after.artifact_id,
            sha256: image.sha256,
            mediaType: mark.after.media_type,
            width: image.width,
            height: image.height,
            durationMs: null,
            origin: {
              kind: "phone_import",
              original_name: `Receipt picture: ${mark.after.label ?? "after"}`,
            },
            capturedAt: mark.after.created_at,
            derivedFrom: null,
            derivation: null,
          };
        } finally {
          handle.release();
        }
      } else if (mark?.before) {
        const s = mark.before;
        source = {
          key: "S1",
          blobKey: null,
          artifactId: s.artifact_id,
          sha256: s.sha256,
          mediaType: s.media_type,
          width: s.width,
          height: s.height,
          durationMs: null,
          origin: s.origin,
          capturedAt: s.captured_at,
          derivedFrom: null,
          derivation: null,
        };
      }
      const draft = store.create(task.project_id, task.task_id);
      const reference = mark
        ? `Correction to ${mark.mark.label}: ${mark.comments.map((c) => c.text).join(" ") || "Original mark"}\n\nNot quite: `
        : `Correction to “${task.title}”:\n\nNot quite: `;
      store.update(draft.id, (d) => ({
        ...d,
        sources: source ? [source] : [],
        nextSource: source ? 2 : 1,
        comments: [
          {
            comment_id: uuidv7(Date.now()),
            text: reference,
            mark_ids: [],
            origin: { kind: "typed" },
            link_origins: [],
          },
        ],
        generalNote: mark?.after
          ? "Reviewing a picture returned with the task receipt. Its desktop target and capture geometry were not reported."
          : null,
      }));
      ui.push({ screen: "annotate", annotationId: draft.id });
      announce("Correction draft saved on the device.");
    } catch (e) {
      setError(describeError(e, profile.name));
    } finally {
      setBusy(false);
    }
  };
  const reconcile = current && task.state === "reconciliation_required" && !cut;
  const showCard = !reconcile && !recorded && current && !!project && !pending.length && task.state !== "archived" && !!outcome &&
    (!scheduled || outcome.kind === "waiting" || outcome.kind === "failed" || outcome.kind === "stopped" || outcome.kind === "cut_off" || outcome.kind === "unfinished" || outcome.doubts.length > 0);
  // A failed run says what stayed unsettled in its verdict, in both views.
  // Keep separate helper and Stop facts, but don't repeat the same warning.
  const unknown = showCard && outcome?.kind === "failed" && run?.state === "failed" && !run.human_resolution || !run ? [] : openUnknowns(run);
  const stopped = stopUnknowns(stop);
  const unsure = stopped.length > 0 || parts.helpers > 0 || unknown.length > 0 ||
    (run?.outcome ? run.outcome.still_active.length > 0 : !!run?.ended_at && !reconcile && !cut);
  const answering = summary && showCard && outcome?.kind === "needs_you";
  // The computer lost track of this run: the last thing the agent said is
  // the best word there is on how far it got.
  const lastSaid = useMemo(() => reconcile && !run?.outcome?.summary
    ? (timeline?.items ?? []).reduce<string | null>((last, it) => it.run_id === run?.run_id && it.item.kind === "agent_message" && it.item.text.trim() ? it.item.text.trim() : last, null)
    : null, [reconcile, timeline?.items, run]);
  const result = summary && !scheduled && run && !working && (run.outcome?.summary
    ? <SummaryText key={run.run_id} taskId={task.task_id} text={showCard && outcome?.kind === "done" ? afterDone(run.outcome.summary) : run.outcome.summary}
      questions={showCard && outcome?.kind === "needs_you" ? outcome.items : undefined} />
    : !reconcile && !cut && <p className="work-muted">{run.failure ? "It left no message." : "It ended without saying what it did."}</p>);
  // An older, scheduled or still-running turn may have deliverables but no
  // outcome card. Historical requests are not new instructions to the person.
  const shown = summary && !showCard && run ? runShown(timeline?.items ?? [], run.run_id).filter(({ shown }) =>
    !earlier || shown.what === "media" || shown.what === "preview") : [];
  const moreActions = <div className="work-actions">
    {project && task.state !== "archived" && (!summary || current) && (
      <Button icon={MessageSquare} pending={retesting} disabled={!canWork || inDoubt} onClick={() => void retest()}>
        {hold ? "Retest in Next up" : "Retest"}
      </Button>
    )}
    <Button onClick={() => ui.push({ screen: "reusable", taskId: task.task_id })}>Make reusable…</Button>
    <RepeatScheduleAction task={task} />
    <Button onClick={() => setBrief(true)}>Hand off to a new task…</Button>
  </div>;
  const fileList = <Section title="Changed files" id={changesId}>
    {files.length ? <div className="group">
      {files.map((f) => (
        <ListRow
          key={f.path}
          icon={FileDiff}
          title={<span className="mono">{f.path}</span>}
          subtitle={<>{!summary && <>{f.change} · +{f.added ?? "?"} / −{f.removed ?? "?"}<br />
            {f.provenance === "native" ? "Observed from the agent’s tools" : "The computer didn’t record how this file change was identified"}<br /></>}
            {f.diff ? "See what changed" : fileRoute(f) ? "Open the current file" : "What changed inside it wasn’t recorded"}</>}
          chevron={!!f.diff || !!fileRoute(f)}
          onClick={f.diff ? () => setDiff(f) : fileRoute(f) ? () => { const route = fileRoute(f); if (route) ui.push(route); } : undefined}
        />
      ))}
    </div> : observed.edits.count ? <ObservedEdits edits={observed.edits} />
      : <p className="work-muted">No changed files reported.</p>}
    {files.length < changedFiles.length && <Button size="sm" onClick={() => showAllFilesFor(run?.run_id)}>Show all {changedFiles.length} files</Button>}
  </Section>;
  const showHeadline = !scheduled && (!summary || (!showCard || !!plan) && !pending.length && (!selectedRun || !!run));
  const headline = checking ? taskBadge(task).label : receiptHeadline(task, run);
  const checkStatus = <>
    <OphioCheckResults jobs={checkJobs} summary={summary} progressShown={checking && showHeadline ? task.checking : undefined} />
    {checkEvidence.error && <Notice tone="stop" action={<Button onClick={checkEvidence.refresh}>Reload check results</Button>}>{checkEvidence.error}</Notice>}
    {checking && checkEvidence.reading && !checkEvidence.data && <p role="status">Loading check results…</p>}
  </>;
  const checksSection = (
    <Section title="Checks">
      {checkStatus}
      {checkJobs.length > 0 && <h3>Agent-run commands</h3>}
      {run && verificationLine(run) && <p className="work-caption">{verificationLine(run)}</p>}
      {run?.outcome?.checks.length ? (
        run.outcome.checks.map((c, i) => (
          <div
            key={i}
            className={`work-check-result work-card ${c.provenance === "observed" ? "is-observed" : ""}`}
          >
            <div className="work-check-title">
              <CheckMark status={c.status} />
              <h3>{checkTitle(c)}</h3>
            </div>
            {c.command && <code className="work-command">{c.command}</code>}
            <p className="work-caption">
              {c.provenance === "observed"
                ? "Run by the computer"
                : c.provenance === "native"
                  ? "Reported by the agent"
                  : "Inferred, not confirmed"}
            </p>
            {c.after_last_change === false && <p className="work-caption">Ran before its last change</p>}
            {c.detail && <p className="work-muted">{c.detail}</p>}
            {c.output !== undefined && <details className="work-check-output"><summary>Output</summary><pre>{c.output}</pre></details>}
          </div>
        ))
      ) : observed.commands.length ? (
        <ObservedCommands commands={observed.commands} />
      ) : (
        <p className="work-muted">No checks reported.</p>
      )}
    </Section>
  );
  return (
    <Screen
      title={scheduled ? "Scheduled run" : "Task receipt"}
      bodyHeading
      toolbar={<>
        <SummaryToggle task={task} />
        {/* A notification can pin this run. Follow Live's next turn once it starts. */}
        {!scheduled && current && <Live task={task} onStart={() => selectRun(null)} />}
        <RecordVideo variant="icon" projectId={task.project_id} taskId={task.task_id} />
      </>}
      className={summary ? "work-screen receipt-summary" : "work-screen"}
      stepBack={writing ? () => setWriting(false) : null}
      footer={
        scheduled ? (project && run && scheduledChat && task.state !== "archived" ? <div className="talk-foot">
          <Composer project={project} task={task} run={run} harness={harness ?? null} agent={null}
            scheduledSummary={{ taskId: task.task_id, runId: run.run_id }} />
        </div> : null) : project && task.state !== "archived" && !pending.length && (!summary || !selectedRun || !!run) ? (
          writing || answering ? <div className="talk-foot">
            <Composer project={project} task={task} run={latest ?? null} harness={taskHarness ?? null} agent={null} onSent={followInTalk} />
          </div> : <div className="receipt-continue">
            <Button block icon={MessageSquare} onClick={write}>{summary && earlier ? "Continue the latest run" : drafted ? "Continue your draft" : cut ? "Write a message" : "Continue this task"}</Button>
          </div>
        ) : undefined
      }
    >
      <div className="work-stack">
        <ConnectionNote />
        {working && !pending.length && outcome?.kind !== "waiting" && <Notice>{checking ? "Ophio is checking the agent’s work. Stop still stops this task." : "This run is still working. You can review its result when it ends."}</Notice>}
        {summary && earlier && <p className="work-caption">Earlier run</p>}
        {scheduled && run ? <>
          <ScheduledRunSummary run={run} task={task} taskTitle={receiptTitle(task.title, timeline?.items ?? [])}
            status={receiptHeadline(task, run)} outcome={runOutcome(task, run)} brief={summary} />
          {!summary && !quietSchedule && run.outcome?.struggle && <RunStruggle key={run.run_id} struggle={run.outcome.struggle} />}
        </> : <header className="work-receipt-head">
          <div className="work-receipt-title">
            <h1>{receiptTitle(task.title, timeline?.items ?? [])}</h1>
            {showHeadline &&
              <p className="work-receipt-state"><StatusBadge label={headline} /></p>}
          </div>
          <FromChatLink task={task} className="work-receipt-from" short={summary} />
          {task.report && <ReportLine task={task} />}
          {(!summary || !showCard) && run && followUpLine(run) && <p className="work-caption">{followUpLine(run)}</p>}
          {run?.carried_on && <p className="work-caption">Cut off, then carried on {run.carried_on.by.kind === "device" && run.carried_on.by.device_id === profile.deviceId ? "by you" : "by a person"} in the next reply · {new Date(run.carried_on.at).toLocaleString([], { dateStyle: "short", timeStyle: "short" })} · its result isn’t known</p>}
          {current && cut && task.conversation && <p className="work-caption">The agent and what it started have stopped, so your next message carries on from there.</p>}
          {run?.human_resolution && <p className="work-caption">Marked {run.human_resolution.resolution === "mark_failed" ? "failed" : "completed"} {run.human_resolution.by.kind === "device" && run.human_resolution.by.device_id === profile.deviceId ? "by you" : "by a person"} · {new Date(run.human_resolution.at).toLocaleString([], { dateStyle: "short", timeStyle: "short" })} · not verified by the computer</p>}
          {!summary && !working && run?.ended_at != null && run.outcome?.struggle && <RunStruggle key={run.run_id} struggle={run.outcome.struggle} />}
        </header>}
        {pending.map(approval => <InlineApprovalDecision key={`${approval.approval_id}/${approval.requested_at}`}
          approval={approval} agent={harness?.display_name ?? "The agent"} />)}
        {/* Ordinary receipts can show a local save even if the agent left no structured summary. */}
        {!scheduled && savedBranch &&
          <SavedScheduledBranch saved={savedBranch} local={task.github?.scheduled?.local} />}
        {reconcile ? <>
          {run && <ReconcileNote task={task} run={run} parts={parts} said={lastSaid} onSee={see} onAsked={followInTalk} />}
          <div className="work-review">
            <ReconcileButtons task={task} />
          </div>
        </> : recorded ? (
          <div className="work-review">
            <p className="work-review-recorded">
              Marked {recorded.resolution === "mark_failed" ? "failed" : "completed"}. The computer hasn’t verified it.
            </p>
          </div>
        ) : showCard && outcome && run && project && (
          <OutcomeCard task={task} run={run} project={project} outcome={outcome} plan={plan} onSeeChanges={diffs.length ? () => setDiff(diffs[0]!) : summary ? null : seeChanges}
            summary={summary} receiptResult={result} moreActions={(summary || outcome.kind === "cut_off") && <>
              {/* Looked over and found done, or not worth going on with, it needn't be continued to be settled. */}
              {outcome.kind === "cut_off" && <div className="work-actions"><ReconcileButtons task={task} /></div>}
              {summary && moreActions}
            </>}
            writing={writing || answering} onWrite={write} onSent={followInTalk} onFollow={followInTalk}
            onCorrect={() => void correct(marks.find((m) => m.status === "Not verified") ?? marks[0])} />
        )}
        {!showCard && result}
        <SummaryShown items={shown} run={run ?? undefined} taskId={task.task_id} />
        {summary && checkStatus}
        {summary && (files.length > 0 || linkedChanges || (reconcile && observed.edits.count > 0)) && fileList}
        {run?.helpers_checked && <p className="work-caption">Helpers checked {run.helpers_checked.by.kind === "device" && run.helpers_checked.by.device_id === profile.deviceId ? "by you" : "by a person"} · {new Date(run.helpers_checked.at).toLocaleString([], { dateStyle: "short", timeStyle: "short" })} · not verified by the computer</p>}
        {run?.ended_at && !run.helpers_checked && !run.human_resolution && run.children.some(c => c.state === "unknown") && <Notice tone="unknown" title="Check the helpers">
          <p>{run.children.filter(c => c.state === "unknown").map(c => c.label).join(" · ")}</p>
          <p>
            The work ended before the computer heard how {run.children.filter(c => c.state === "unknown").length === 1 ? "this helper" : "these helpers"} finished.
            {summarize ? " Summarize asks the agent what they did." : ""} Tap Helpers checked once you’ve looked, and the alert goes away.
          </p>
          <div className="work-actions">
            {current && summarize && <SummarizeButton task={task} onSent={followInTalk} />}
            <Button size="sm" onClick={() => see("helpers")}>See the helpers</Button>
            <Button pending={busy} disabled={!canWork || uncheckedCommand} onClick={async () => {
              setBusy(true);
              await send({ command: "check_helpers", run_id: run.run_id }, { expectedRevision: task.revision, label: "Helpers checked" });
              setBusy(false);
            }}>Helpers checked</Button>
          </div>
          <CommandFeedback match={c => c.command === "check_helpers" && c.run_id === run.run_id} />
        </Notice>}
        {scheduled && run && project && scheduledChat && task.state !== "archived" &&
          run.outcome?.report?.new_work.some((item) => !item.all_issues) && <Section title="Suggested follow-ups">
          <WorkCard chat={task} run={run} project={project} scheduled />
        </Section>}
        {(runs.length > 1 || (selectedRun && (!fromSchedule || !run))) && <RunPicker task={task} runs={runs} latest={latest} selectedId={selectedRun} compact={summary} onChange={id => { selectRun(id); setDiff(null); }} />}
        {selectedRun && !run && (readingRun ? <p role="status" className="work-muted">Reading this run…</p>
          : <Notice tone="unknown">{link.state === "online" ? "This run isn’t in the computer’s available records." : "Connect to load this run."}</Notice>)}
        {attentionError && <Notice tone="unknown" action={<Button onClick={() => { acknowledged.current.clear(); setAttentionError(false); setRetry(n => n + 1); }}>Try clearing updates again</Button>}>Completion updates haven’t been cleared on the computer.</Notice>}
        <ReceiptDetails condensed={scheduled && !summary} detailsRef={details} initialOpen={section === "changes"}>
        {!summary && quietSchedule && run?.outcome?.struggle && <RunStruggle key={run.run_id} struggle={run.outcome.struggle} />}
        {evidence.missingGrants.length > 0 && <NotAllowed
          what="load task pictures and files"
          permission={evidence.missingGrants.join(" ")}
          detail={`Missing ${evidence.missingGrants.join(" and ")} permission. The rest of this receipt remains available.`}
        />}
        {(error || evidence.error) && !evidence.missingGrants.includes("tasks") && (
          <Notice
            tone="stop"
            action={
              <Button onClick={() => setRetry((n) => n + 1)}>
                Reload evidence
              </Button>
            }
          >
            {error ?? evidence.error}
          </Notice>
        )}
        {task.state === "archived" && <Section title="Saved request">
          <p className="work-muted">Archived on the computer. The request and its attachments are kept.</p>
          {!summary && (timeline?.items ?? []).filter(i => i.item.kind === "user_message").map(i => i.item.kind === "user_message" && <div className="work-card work-stack" key={i.seq}>
            {i.item.text && <RequestText text={i.item.text} carried={carried(i.item)} taskId={task.task_id} />}
            {i.item.bundle && <p>{bundleSummary(i.item.bundle)}</p>}
          </div>)}
          <Button onClick={() => ui.openTask(task.project_id, task.task_id)}>Open conversation and attachments</Button>
        </Section>}
        {!summary && checkJobs.length > 0 && checksSection}
        {checkEvidence.data && current && <SuggestedChecksCard projectId={task.project_id} drafts={checkEvidence.data.drafts} onChanged={checkEvidence.refresh} />}
        {!summary && (!scheduled || !!run?.outcome?.report?.scheduled && !!run?.outcome?.summary && !run.outcome.report.scheduled.nothing_new) && <Section title="Result">
          <div className="work-card work-stack">
            <p className="work-caption">Reported by the agent</p>
            {run?.outcome?.summary ? (
              <ExternalMarkdown text={run.outcome.summary} />
            ) : (
              <p>The computer hasn’t provided a result summary.</p>
            )}
          </div>
        </Section>}
        {/* Done, the plan is the first thing the outcome above offers. */}
        {current && plan && outcome?.kind !== "done" && <Section title="Carry out this plan">
          <ModeSwitch from={task.mode ?? "work"} to="work" who="It"
            flags={task.launch_policy ? { harness: task.harness, launchPolicy: task.launch_policy } : null} />
          <Button variant="primary" pending={busy} disabled={link.state !== "online" || !canWork} onClick={async () => {
            setBusy(true); setError(null);
            try { await reviewPlan(app, task, undefined, { send: true }); } catch (e) { setError(describeError(e, profile.name)); } finally { setBusy(false); }
          }}>Carry out this plan</Button>
        </Section>}
        {stop && (
          <Section title="Stop receipt">
            <Notice className="agent-stop-summary" title={stop.summary}>
              {!summary && progress && <StopProgressLines progress={progress} />}
              <StopFacts facts={held ? [...stop.facts, heldWithdrawnFact(held)] : stop.facts} />
            </Notice>
          </Section>
        )}
        {/* Short receipts keep recovery for undelivered messages, and actual
            returned pictures. An input screenshot is not a result. */}
        {summary && run && requests.map(request => {
          const { bundle, delivery } = request.item;
          if (delivery === "native_delivered") return bundle && markEvidence(bundle, run, artifacts)
            .filter(m => m.after).map(m => <MarkResult key={`${request.seq}:${m.mark.mark_id}`} summary
              evidence={m} received onCorrect={() => void correct(m)} busy={busy} />);
          return <div key={request.seq} className="work-stack receipt-request">
            <p role="status">{withdrawn.has(request.seq) ? "Withdrawn by Stop · not sent" : revoked.has(request.seq) ? "Withdrawn when its chat lost access · not sent" : requestDelivery(delivery, run)}</p>
            {request.item.text && <details className="work-details"><summary>Show message</summary>
              <RequestText text={request.item.text} carried={carried(request.item)} taskId={task.task_id} />
            </details>}
            {["failed", "cancelled", "unknown"].includes(delivery) && !revoked.has(request.seq) && <PutBack task={task} request={request} noteClassName="work-caption" />}
          </div>;
        })}
        {/* Left out when there is nothing of yours in it and nothing more to load. */}
        {!summary && (!timeline?.loaded || requests.length > 0 || timeline.hasMore) && <Section title="Your messages in this run">
          {!timeline?.loaded ? (
            <Notice>
              {link.state === "online"
                ? "Loading your messages…"
                : "Connect to load your messages."}
            </Notice>
          ) : requests.length ? requests.map(request => <div className="work-stack receipt-request" key={request.seq}>
            <p className="work-caption" role="status">{withdrawn.has(request.seq) ? "Withdrawn by Stop · not sent" : revoked.has(request.seq) ? "Withdrawn when its chat lost access · not sent" : requestDelivery(request.item.delivery, run)}</p>
            {request.item.text && <RequestText text={request.item.text} carried={carried(request.item)} taskId={task.task_id} />}
            {["failed", "cancelled", "unknown"].includes(request.item.delivery) && !revoked.has(request.seq) && <PutBack task={task} request={request} noteClassName="work-caption" />}
            {request.item.bundle && <>
              <p className="work-caption">{bundleSummary(request.item.bundle)}</p>
              {request.item.bundle.general_note && <p>{request.item.bundle.general_note}</p>}
              {request.item.bundle.comments.filter(c => !c.mark_ids.some(id => request.item.bundle!.marks.some(m => m.mark_id === id)))
                .map(c => <p className="work-original" key={c.comment_id}>{c.text}</p>)}
              {request.item.bundle.steps.length > 0 && <ol>{request.item.bundle.steps.map(step =>
                <li key={step.index}>{step.source_key}: {step.text}</li>)}</ol>}
              {run && markEvidence(request.item.bundle, run, artifacts).map(m => <MarkResult key={m.mark.mark_id}
                evidence={m} received={request.item.delivery === "native_delivered"} onCorrect={() => void correct(m)} busy={busy} />)}
              <PictureGroup order={request.item.bundle.sources.map(s => s.key)}>
                {request.item.bundle.sources.filter(s => !request.item.bundle!.marks.some(m => m.source_key === s.key))
                  .map(s => <ReceiptSource key={s.key} source={s} />)}
              </PictureGroup>
            </>}
          </div>) : (
            <p className="work-muted">No message from you in the loaded history.</p>
          )}
          {timeline?.hasMore && (
            <Button pending={loadingEarlier} disabled={link.state !== "online"}
              onClick={async () => {
                setReadingEarlier(true);
                setError(null);
                try {
                  await session.loadTimeline(task.task_id, true);
                } catch (e) {
                  setError(describeError(e, profile.name));
                } finally {
                  setReadingEarlier(false);
                }
              }}
            >
              {loadingEarlier ? "Loading earlier messages…" : "Load earlier messages"}
            </Button>
          )}
        </Section>}
        {(!summary || showSteps) && timeline && <Section title="Steps" id={stepsId}>
          {steps.length ? steps.map(row => <Steps key={row.key} taskId={task.task_id} steps={row.steps} ended={row.ended} stopped={row.stopped} />)
            : <p className="work-muted">{!timeline.loaded ? (link.state === "online" ? "Loading the steps…" : "Connect to load the steps.")
              : timeline.hasMore ? "No steps in the loaded history." : "No steps reported."}</p>}
        </Section>}
        {!summary && decisions.length > 0 && <Section title="Approval decisions">
          {decisions.map(approval => {
            const decision = settledText(approval, profile.deviceId);
            return <div className="work-card work-stack" key={approval.approval_id}>
              <h3>{decision.title} · {approval.title}</h3>
              <p className="work-caption">{decision.meta}</p>
              <ApprovalReason approval={approval} />
            </div>;
          })}
        </Section>}
        {!summary && fileList}
        {!summary && <RequestedChecks requests={task.mission?.completion_checks ?? []} checks={run?.outcome?.checks ?? []} />}
        {!summary && checkJobs.length === 0 && checksSection}
        {unsure && <Section title="May not be finished" id={helpersId}>
          <Remaining run={run} stopped={stopped} unknown={unknown} />
        </Section>}
        {!summary && run && <details className="work-details">
          <summary>{scheduled ? "Agent details" : "Run details"}</summary>
          <dl className="work-facts">
            {recordGaps(run).length > 0 && <div>
              <dt>Missing from the record</dt>
              <dd>{recordGaps(run).join(" ")}</dd>
            </div>}
            <div>
              <dt>Requested</dt>
              <dd>
                {displayModel(run.requested_model, harness, "Agent default")} ·{" "}
                {run.requested_effort ? effortLabel(run.requested_effort) : "Default effort"}
              </dd>
            </div>
            <div>
              <dt>Actual{runAgent(harness ? [harness] : [], run).differs && <span className="work-row-line">Different from requested</span>}</dt>
              <dd>
                {displayModel(run.actual_model, harness, "Not reported")} ·{" "}
                {run.actual_effort ? effortLabel(run.actual_effort) : "Effort not reported"}
              </dd>
            </div>
            <div>
              <dt>Account</dt>
              <dd>{run.account_label ?? "Not reported"}</dd>
            </div>
            <div>
              <dt>Elapsed time</dt>
              <dd>
                {recordedDuration(run, timeline?.items ?? []) ?? <RunningTime admittedAt={run.admitted_at} />}
              </dd>
            </div>
            {run.outcome?.usage && <div>
              <dt>Usage<span className="work-row-line">Reported by the agent</span></dt>
              <dd>{run.outcome.usage.reported_cost ?? "No cost reported"}</dd>
            </div>}
          </dl>
          {ended.map(group => <p key={group.reason} className="work-caption">{group.labels.map(([label, n]) => n > 1 ? `${label} ×${n}` : label).join(", ")} · {group.reason} · Observed on the computer</p>)}
        </details>}
        {!summary ? <Section title="Continue from this result">{moreActions}</Section>
          : !showCard && (run || !selectedRun) && <SecondaryActions fold>{moreActions}</SecondaryActions>}
        {retestError && <Notice tone="stop">{retestError}</Notice>}
        </ReceiptDetails>
        <CommandFeedback
          match={(c) =>
            c.command === "acknowledge_attention" &&
            completions.some((a) => a.attention_id === c.attention_id)
          }
        />
        {brief && <PortableBrief task={task} evidenceComplete={!evidence.loading && !evidence.error && !evidence.missingGrants.length && link.state === "online"} onClose={() => setBrief(false)} />}
        <Sheet
          className="work-sheet"
          size="tall"
          open={diff !== null}
          onClose={() => setDiff(null)}
          title="What changed"
          subtitle={diff?.path}
        >
          <div className="work-stack">
            {diffs.length > 1 && diffAt >= 0 && <div className="work-actions work-diff-nav">
              <span className="work-caption" role="status">File {diffAt + 1} of {diffs.length}</span>
              <Button size="sm" icon={ChevronLeft} aria-label="Previous file" disabled={diffAt === 0} onClick={() => setDiff(diffs[diffAt - 1]!)}>Previous</Button>
              <Button size="sm" trailingIcon={ChevronRight} aria-label="Next file" disabled={diffAt === diffs.length - 1} onClick={() => setDiff(diffs[diffAt + 1]!)}>Next</Button>
            </div>}
            <p className="work-muted">What the agent changed in this run. The file may have changed again since.</p>
            {diff?.diff?.truncated && <Notice>Only the beginning of this diff was retained.</Notice>}
            {diff?.diff && <UnifiedDiff text={diff.diff.text} label="Recorded file changes" />}
          </div>
        </Sheet>
      </div>
    </Screen>
  );
}
function ReceiptDetails({ condensed, detailsRef, initialOpen, children }: {
  condensed: boolean; detailsRef: RefObject<HTMLDetailsElement | null>; initialOpen: boolean; children: ReactNode;
}) {
  if (!condensed) return children;
  return <details ref={detailsRef} className="work-details scheduled-summary__details" open={initialOpen || undefined}>
    <summary>Run details</summary>
    <div className="work-stack">{children}</div>
  </details>;
}

function ObservedEdits({ edits }: { edits: ObservedWork["edits"] }) {
  const files = edits.files.length;
  const lead = edits.unnamed.length
    ? `${edits.count} ${edits.count === 1 ? "edit" : "edits"}`
    : `edits to ${files} ${files === 1 ? "file" : "files"}`;
  return (
    <div className="work-observed">
      <p className="work-muted">The agent hasn’t reported changed files. Steps show {lead}:</p>
      <ul>
        {edits.files.map(path => <li key={path} className="mono">{path}</li>)}
        {edits.unnamed.map((line, i) => <li key={i}>{line}</li>)}
      </ul>
    </div>
  );
}
function ObservedCommands({ commands }: { commands: ObservedWork["commands"] }) {
  const failed = commands.filter(c => c.status === "failed" && !c.notRun).length;
  const ran = commands.filter(c => !c.notRun).length;
  const notRun = (["denied", "stopped"] as const).flatMap(why => {
    const n = commands.filter(c => c.notRun === why).length;
    return n ? `${n} ${NOT_RUN[why].counted}` : [];
  }).join(", ");
  return (
    <div className="work-observed">
      <p className="work-muted">
        The agent didn’t say how it checked this work. It ran {ran || "no"} {ran === 1 ? "command" : "commands"}
        {failed > 0 && `, ${failed} failed`}
        {notRun && `; ${notRun}`}:
      </p>
      <ul role="list">
        {commands.map(c => (
          <li key={c.key} className="work-observed__command">
            {c.notRun ? <CircleSlash aria-hidden /> : <StatusMark kind={COMMAND_KIND[c.status]} label={COMMAND_STATUS[c.status]} />}
            <code className="work-command">{c.text}</code>
            {c.notRun && <span className="work-caption">{NOT_RUN[c.notRun].label}</span>}
          </li>
        ))}
      </ul>
    </div>
  );
}
const COMMAND_KIND = { running: "working", succeeded: "done", failed: "failed", unknown: "unknown" } as const;
const COMMAND_STATUS: Record<ActivityStatus, string> = {
  running: "Running",
  succeeded: "Succeeded",
  failed: "Failed",
  unknown: "Result unknown",
};
function Remaining({ run, stopped, unknown }: { run: Run | undefined; stopped: ReceiptFact[]; unknown: string[] }) {
  const children =
    run?.children.filter(
      (c) => c.state === "active" || c.state === "unknown",
    ) ?? [];
  const active = run?.outcome?.still_active ?? [];
  // A helper already listed from the run keeps one row; Stop adds what only it knows.
  const fromStop = stopped.filter((f) => !children.some((c) => f.label === `Child: ${c.label}`));
  return (
    <>
      {(run?.human_resolution || run?.helpers_checked) && children.length > 0 && <p className="work-caption">This is the last the computer saw of its helpers. What you marked covers them too; the computer hasn’t checked their work.</p>}
      {children.map((c) => (
        <Notice
          key={c.child_id}
          tone="unknown"
          title={`${c.label} · ${c.state === "active" ? "Still running" : "Didn’t say how it ended"}`}
        >
          {run && childProvenance(c, run)} ·{" "}
          <Age at={c.started_at} suffix=" ago" />
          {c.stop && "reason" in c.stop && <p>{c.stop.reason}</p>}
        </Notice>
      ))}
      {active.map((s, i) => (
        <Notice key={`a${i}`} tone="unknown" title="Still running">
          {s}
        </Notice>
      ))}
      {unknown.map((s, i) => (
        <Notice key={`u${i}`} tone="unknown" title="Not confirmed">
          {s}
        </Notice>
      ))}
      {fromStop.map((f, i) => (
        <Notice key={`s${i}`} tone="unknown" title={`${f.label.replace(/^Child: /, "")} · ${stopFactWord(f)}`}>
          <p className="work-caption">From when you stopped it</p>
          {f.detail && <p>{f.detail}</p>}
        </Notice>
      ))}
      {!children.length && !active.length && !unknown.length && !fromStop.length && (
        <p className="work-muted">
          {run?.outcome
            ? "Nothing it knows of is still running."
            : "The computer didn’t hear how it ended."}
        </p>
      )}
    </>
  );
}
/** A request's words, with a plan it carried quoted as Talk quotes it, never as the person's words. */
function RequestText({ text, carried, taskId }: { text: string; carried: { message: string; number: number; plan: string } | null; taskId: string }) {
  const words = carried ? carried.message : text;
  return <>
    {words && <p className="work-original">{words}</p>}
    {carried && <PlanFigure carried={carried} taskId={taskId} />}
  </>;
}
function MarkResult({
  evidence: e,
  onCorrect,
  busy,
  received,
  summary,
}: {
  summary?: boolean;
  received: boolean;
  evidence: MarkEvidence;
  onCorrect: () => void;
  busy: boolean;
}) {
  const before = usePicture(e.before?.artifact_id, e.before?.sha256);
  const after = usePicture(e.after?.artifact_id, e.after?.sha256);
  const [side, setSide] = useState<"before" | "after">("after");
  const picture = side === "before" ? before : after;
  const status =
    e.after && (before.error || after.error) ? "Not verified" : e.status;
  const different =
    before.picture &&
    after.picture &&
    (before.picture.width !== after.picture.width ||
      before.picture.height !== after.picture.height);
  if (!received) return <article className="work-card work-mark work-stack">
    <h3 className="work-mark-label">{e.mark.label}</h3>
    {e.comments.map(c => <p className="work-original" key={c.comment_id}>{c.text}</p>)}
    {e.before && <ReceiptSource source={e.before} />}
  </article>;
  return (
    <article className="work-card work-mark work-stack">
      <div className="work-mark-head">
        <h3 className="work-mark-label">{e.mark.label}</h3>
        <Pill icon={status === "Evidence found" ? CircleCheck : CircleHelp}>
          {status}
        </Pill>
      </div>
      {!summary && e.comments.map((c) => (
        <p className="work-original" key={c.comment_id}>
          {c.text}
        </p>
      ))}
      {!summary && !e.comments.length && (
        <p className="work-muted">No comment attached to this mark.</p>
      )}
      {(!summary || e.status !== "Evidence found") && <p className="work-caption">{e.reason}</p>}
      {!summary && e.before && (
        <p className="work-caption">
          {previewCaptureWords(e.before.origin) ?? `Original ${e.before.key}`} · {e.before.width} × {e.before.height} ·{" "}
          <Age at={e.before.captured_at} suffix=" ago" />
        </p>
      )}
      <Segmented
        label={`Picture for ${e.mark.label}`}
        value={side}
        onChange={setSide}
        options={[
          { value: "before", label: "Before" },
          { value: "after", label: "After" },
        ]}
      />
      {side === "after" && !e.after ? (
        <div className="work-picture-empty">
          No after picture from the computer
        </div>
      ) : picture.picture ? (
        <PictureView
          picture={picture.picture}
          pages={before.picture && after.picture ? {
            index: side === "before" ? 0 : 1, count: 2, onSelect: i => setSide(i === 0 ? "before" : "after"),
          } : undefined}
          label={`${side === "before" ? "Original" : "Returned"} picture for mark ${e.mark.label}`}
        />
      ) : picture.error ? (
        <Notice
          tone="unknown"
          action={<Button onClick={picture.retry}>Load picture again</Button>}
        >
          {picture.error}
        </Notice>
      ) : (
        <div className="work-picture-empty">{picture.waiting ?? "Loading picture…"}</div>
      )}
      {different && (
        <Notice>
          Different picture dimensions. These views are shown separately; their
          marks are not aligned.
        </Notice>
      )}
      {e.after && (
        <p className="work-caption">
          {e.after.label ?? "Returned picture"} ·{" "}
          <Age at={e.after.created_at} suffix=" ago" />
        </p>
      )}
      <Button onClick={onCorrect} disabled={busy}>
        Not quite — {e.mark.label}
      </Button>
    </article>
  );
}
function PictureView({ picture, label, pictureKey, pages }: { picture: Picture; label: string; pictureKey?: string; pages?: PicturePages }) {
  return (
    <figure className="work-picture">
      <PicturePreview pictureKey={pictureKey} pages={pages} src={picture.url} alt={label} imageClassName="work-picture__image" action={<>
        <MediaDownload key={picture.url} name={label} type={picture.blob.type} read={() => picture.blob} />
        <RecordVideo variant="icon" />
      </>} />
      <figcaption>
        {picture.width} × {picture.height}
      </figcaption>
    </figure>
  );
}

/** Where the run had got to when it was stopped, as its own timeline shows. */
function StopProgressLines({ progress: { said, finished, failed, last } }: { progress: StopProgress }) {
  const steps = finished === 1 ? "1 step" : `${finished} steps`;
  return <div className="stop-progress work-stack">
    {said && <p>The agent’s last message before Stop: “{said}”</p>}
    {last && <p>{steps} finished before Stop{failed ? `, ${failed} failed` : ""}. Last step: {last.name}{last.input && <> <code>{last.input}</code></>} · {last.ended}</p>}
  </div>;
}

function requestDelivery(state: DeliveryState, run?: Run): ReactNode {
  switch (state) {
    case "native_delivered": return <StatusMark kind="delivered" label="Delivered to the agent" />;
    case "failed": return run?.state === "interrupted" ? "Not delivered · task stopped" : "Not delivered · delivery failed";
    case "cancelled": return "Not delivered · cancelled";
    case "queued_for_boundary": return "Waiting to send · held until the turn ends";
    case "host_accepted": return "Sent to the computer · delivery to the agent is unconfirmed";
    case "unknown": return "Delivery to the agent is unconfirmed";
  }
}
function ReceiptSource({ source }: { source: AnnotationSource }) {
  const { picture, error, waiting, retry } = usePicture(source.artifact_id, source.sha256);
  return <div className="work-stack">
    <p className="work-caption">{previewCaptureWords(source.origin) ?? `Original ${source.key} · ${new Date(source.captured_at).toLocaleString()}`}</p>
    {picture ? <PictureView pictureKey={source.key} picture={picture} label={`Original picture ${source.key}`} />
      : error ? <Notice action={<Button onClick={retry}>Load picture again</Button>}>{error}</Notice>
      : <p className="work-caption">{waiting ?? "Loading picture…"}</p>}
  </div>;
}
