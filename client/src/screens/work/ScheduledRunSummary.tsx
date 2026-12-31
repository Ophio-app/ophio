// SPDX-License-Identifier: Apache-2.0
import { CalendarClock, CircleCheck } from "lucide-react";
import { useHost } from "../../app/context";
import { InlineCode } from "../../design/InlineCode";
import { ExternalMarkdown } from "../../app/Markdown";
import { SummaryText } from "../talk/SummaryText";
import type { Run, ScheduledSaved, Task } from "../../protocol/types";
import { CLEANUP_ACTIONS_FEATURE, CleanupReview } from "./CleanupReview";
import type { Outcome } from "./outcome";
import "./scheduledSummary.css";

export const SCHEDULED_CHAT_FEATURE = "scheduled_summary_chat_v1";

export function savedBranchForRun(task: Task, runId: string) {
  return task.github?.scheduled?.saved?.find(entry => entry.run_id === runId);
}

export function ScheduledRunSummary({ run, task, taskTitle, status, outcome, brief }: {
  run: Run; task: Task; taskTitle: string; status: string; outcome: Outcome | null; brief?: boolean;
}) {
  const report = run.outcome?.report;
  const summary = report?.scheduled;
  const canReviewCleanup = useHost(s => s.grants?.admin === true && !!s.capabilities?.features.includes(CLEANUP_ACTIONS_FEATURE));
  const cleanup = canReviewCleanup ? summary?.cleanup : undefined;
  const saved = savedBranchForRun(task, run.run_id);
  const quiet = !!summary?.nothing_new && !cleanup?.candidates.length && !saved;
  const ended = run.ended_at ?? run.admitted_at;
  const date = new Date(ended);
  const attention = outcome && outcome.kind !== "done" && outcome.kind !== "needs_you";
  const questions = report?.questions.length ? <SummaryPart title="Needs you" lines={report.questions} needsYou />
    : report?.status === "needs_you" ? <SummaryPart title="Needs you" lines={["The agent needs your answer or action to go on."]} needsYou /> : null;
  return <div className={`scheduled-summary${quiet ? " scheduled-summary--quiet" : ""}`}>
    <header className="scheduled-summary__head">
      <p className="scheduled-summary__schedule"><CalendarClock aria-hidden />{taskTitle}</p>
      <h1>{quiet ? <><CircleCheck aria-hidden />Nothing new</> : summary?.headline ?? outcome?.title ?? status}</h1>
      <p className="scheduled-summary__meta"><time dateTime={date.toISOString()}>{date.toLocaleDateString([], { month: "short", day: "numeric" })} at {date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}</time>{quiet ? " · Nothing needed from you" : summary && ` · ${status}`}</p>
    </header>
    {!quiet && <>
      {brief && questions}
      {summary ? <>
        <SummaryPart title="What it found" lines={summary.findings} />
        <SummaryPart title="What it did" lines={summary.actions} />
      </> : run.outcome?.summary ? <div className="scheduled-summary__fallback">
        {brief ? <SummaryText text={run.outcome.summary} taskId={task.task_id} questions={report?.questions} /> : <>
          <p className="work-caption">Reported by the agent</p>
          <ExternalMarkdown text={run.outcome.summary} />
        </>}
      </div> : <p className="work-muted">The agent didn’t leave a summary for this run.</p>}
    </>}
    {saved && <SavedScheduledBranch saved={saved} local={task.github?.scheduled?.local} />}
    {!quiet && <>
      {cleanup && <CleanupReview key={run.run_id} review={cleanup} runId={run.run_id} />}
      {!brief && questions}
      {attention && !summary && outcome.detail && <p className="work-muted">{outcome.detail}</p>}
    </>}
  </div>;
}

export function SavedScheduledBranch({ saved, local }: { saved: ScheduledSaved; local?: boolean }) {
  return <section className="scheduled-summary__part scheduled-summary__part--saved">
    <h2>Saved on this computer</h2>
    <p>This run saved {saved.commits} {saved.commits === 1 ? "commit" : "commits"} on the branch <InlineCode>{saved.branch}</InlineCode> on this computer. Øphio uploaded nothing for this run.</p>
    {local && <p>GitHub couldn’t be reached, so the run started from the default branch on this computer.</p>}
  </section>;
}

function SummaryPart({ title, lines, needsYou }: { title: string; lines: string[]; needsYou?: boolean }) {
  if (!lines.length) return null;
  return <section className={`scheduled-summary__part${needsYou ? " scheduled-summary__part--ask" : ""}`}>
    <h2>{title}</h2>
    {lines.length === 1 ? <p>{lines[0]}</p> : <ul>{lines.map((line, i) => <li key={i}>{line}</li>)}</ul>}
  </section>;
}
