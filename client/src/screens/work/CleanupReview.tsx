// SPDX-License-Identifier: Apache-2.0
import { useEffect, useId, useRef, useState } from "react";
import { Trash2 } from "lucide-react";
import { useApp, useCommand, useHost, useLink } from "../../app/context";
import { Button } from "../../design/Button";
import type { CleanupActionResult, CleanupKind, CleanupReviewItem, CleanupRunReview, Command, RunId } from "../../protocol/types";
import { useRoute } from "../../shell/Screen";
import { bytes } from "../control/systemFormat";
import { CommandFeedback, useUnconfirmedCommand } from "./shared";

export const CLEANUP_ACTIONS_FEATURE = "cleanup_actions_v1";

const labels: Record<CleanupKind, string> = {
  task_scratch: "Temporary task folder",
  transfer_staging: "Temporary file transfer folder",
  sandbox_folder: "Temporary sandbox folder",
  credential_copy: "Temporary sign-in files",
  finished_preview: "Finished preview",
  run_folder: "Finished run folder",
  git_worktree: "Git worktree",
  build_folder: "Build folder",
  merged_local_branch: "Merged local branch",
  leftover_process: "Leftover program",
  old_waiting_task: "Waiting task",
  uncommitted_work: "Uncommitted changes",
  unpushed_work: "Unpushed commits",
};

export function CleanupReview({ review, runId }: { review: CleanupRunReview; runId: RunId }) {
  const { session } = useApp();
  const { active } = useRoute();
  const online = useLink().state === "online";
  const caughtUp = useHost(s => s.caughtUp);
  const canApprove = useHost(s => s.grants?.approvals === true);
  const send = useCommand();
  const title = useId();
  const match = (c: Command) => c.command === "approve_cleanup" && c.run_id === runId;
  const unconfirmed = useUnconfirmedCommand(match);
  const [requested, setRequested] = useState<string[]>([]);
  const [readResults, setReadResults] = useState<CleanupActionResult[]>([]);
  const sending = useRef(false);
  const feedback = useRef<HTMLParagraphElement>(null);
  const results = new Map([...readResults, ...review.results].map(result => [result.id, result]));
  const working = requested.some(id => !results.has(id));
  const justFinished = requested.length > 0 && !working;
  useEffect(() => {
    if (!active || !justFinished) return;
    feedback.current?.scrollIntoView?.({ block: "nearest" });
    setRequested([]);
  }, [active, justFinished]);

  const ready: Array<CleanupReviewItem & { id: string }> = [];
  const settled: Array<{ item: CleanupReviewItem; result: CleanupActionResult }> = [];
  const left: CleanupReviewItem[] = [];
  for (const item of review.candidates) {
    const result = item.id === null ? undefined : results.get(item.id);
    if (result) settled.push({ item, result });
    else if (item.id !== null && item.class === "project_approval") ready.push({ ...item, id: item.id });
    else left.push(item);
  }
  if (!review.candidates.length) return null;

  async function remove() {
    if (sending.current || working || unconfirmed || !canApprove || !online || !caughtUp || !ready.length) return;
    sending.current = true;
    const candidate_ids = ready.map(item => item.id);
    setRequested(candidate_ids);
    try {
      const receipt = await send({ command: "approve_cleanup", run_id: runId, candidate_ids }, { label: "Remove Clean-up items" });
      if (!receipt) {
        setRequested([]);
        return;
      }
      // Normally the run update is on the journal by the time we get the
      // receipt. A whole-run read also finds results if that update is late.
      const recorded = session.state.get().runs[runId]?.outcome?.report?.scheduled?.cleanup?.results ?? [];
      if (session.readsHistory && candidate_ids.some(id => !recorded.some(result => result.id === id))) {
        const refreshed = await session.loadRun(runId).catch(() => null);
        const latest = refreshed?.outcome?.report?.scheduled?.cleanup?.results;
        if (latest) setReadResults(latest);
      }
    } finally {
      sending.current = false;
    }
  }

  return <section className="cleanup-review" aria-labelledby={title}>
    <h2 id={title}>Clean-up review</h2>
    {settled.length > 0 && <section>
      <h3>Removal results</h3>
      <p className="cleanup-review__summary" role="status" ref={feedback}>{resultSummary(settled.map(({ result }) => result))}</p>
      <ul>{settled.map(({ item, result }) => <CleanupRow key={result.id} item={item}
        label={result.status === "skipped" ? "Skipped" : item.class === "ophio_leftover" ? "Removed automatically" : "Removed"}
        size={result.status === "removed" ? result.bytes : null} estimated reason={result.reason} />)}</ul>
    </section>}
    {ready.length > 0 && <section>
      <h3>Ready to remove</h3>
      <p className="cleanup-review__summary">Ophio checks these items again before removing them.</p>
      <ul>{ready.map(item => <CleanupRow key={item.id} item={item} size={item.bytes} estimated reason={item.reason} />)}</ul>
      {canApprove ? <>
        <Button block icon={Trash2} variant="stop-outline" pending={working} disabled={!online || !caughtUp || unconfirmed} onClick={() => void remove()}>
          {working ? "Removing items…" : `Remove ${ready.length} ${ready.length === 1 ? "item" : "items"}`}
        </Button>
        {working && <p className="cleanup-review__summary" role="status">{online
          ? "Waiting for the computer to report what it removed or skipped."
          : "The connection dropped. Reconnect to see what the computer recorded."}</p>}
        {!working && !unconfirmed && (!online || !caughtUp) && <p className="cleanup-review__summary">{online ? "Checking for updates from the computer…" : "Connect to the computer to remove these items."}</p>}
      </> : <p className="cleanup-review__summary">This device can review these items, but it can’t approve removals.</p>}
    </section>}
    {left.length > 0 && <section>
      <h3>Left alone</h3>
      <ul>{left.map((item, i) => <CleanupRow key={i} item={item}
        label={item.kind === "uncommitted_work" || item.kind === "unpushed_work" ? "Save this work first" : "Not offered for removal"}
        size={item.bytes} estimated reason={item.reason} />)}</ul>
    </section>}
    {canApprove && unconfirmed && !working && <CommandFeedback match={match} limit={1} hideAccepted />}
  </section>;
}

function resultSummary(results: CleanupActionResult[]): string {
  const removed = results.filter(result => result.status === "removed").length;
  const skipped = results.length - removed;
  const itemCount = (count: number) => `${count} ${count === 1 ? "item" : "items"}`;
  const actions = [removed ? `removed ${itemCount(removed)}` : "", skipped ? `skipped ${itemCount(skipped)}` : ""].filter(Boolean);
  return `Ophio ${actions.join(" and ")}.`;
}

function CleanupRow({ item, label, size, estimated, reason }: {
  item: CleanupReviewItem; label?: string; size: number | null; estimated?: boolean; reason: string | null;
}) {
  return <li className="cleanup-review__row">
    <p className="cleanup-review__kind">{labels[item.kind]}</p>
    <p className="cleanup-review__location"><bdi>{item.location}</bdi></p>
    {(label || size !== null) && <p className="cleanup-review__state">{label}{label && size !== null && " · "}{size !== null && `${estimated ? "About " : ""}${bytes(size)}`}</p>}
    {reason && <p className="cleanup-review__reason">{reason}</p>}
  </li>;
}
