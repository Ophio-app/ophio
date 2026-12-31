// SPDX-License-Identifier: Apache-2.0
import { ChevronRight } from "lucide-react";
import { StatusMark } from "../../design/StatusMark";
import { Notice } from "../../design/Notice";
import "./OphioCheckResults.css";
import type { Task } from "../../protocol/types";
import type { CheckJob } from "../../protocol/generated/CheckJob";
import type { OphioCheckResult } from "../../protocol/generated/OphioCheckResult";

const WENT_WRONG: Partial<Record<OphioCheckResult["outcome"]["kind"], string>> = { failed: "failed", timed_out: "reached its time limit", could_not_run: "could not run" };
function checkOutcomeLabel(result: OphioCheckResult): string {
  switch (result.outcome.kind) {
    case "passed": return "Passed";
    case "failed": return "Failed";
    case "timed_out": return "Time limit reached";
    case "could_not_run": return "Could not run";
    case "skipped_paths": return "Not needed for these changes";
    case "off": return "Off";
    case "stopped": return "Not checked: stopped";
    default: return "Result unknown";
  }
}

/** With `named`, it says which checks went wrong, for a view that doesn't
 * list them. */
export function checksSummary(results: OphioCheckResult[], named = false): string {
  const count = (kind: OphioCheckResult["outcome"]["kind"]) => results.filter(r => r.outcome.kind === kind).length;
  const ran = count("passed") + count("failed") + count("timed_out");
  const parts = [
    [count("passed"), "passed"], [count("failed"), "failed"], [count("timed_out"), "reached the time limit"],
    [count("could_not_run"), "could not run"], [count("skipped_paths"), "not needed for these changes"],
    [count("off"), "off"], [count("stopped"), "stopped"],
  ].filter(([n]) => Number(n) > 0).map(([n, label]) => `${n} ${label}`);
  const lead = ran > 0 ? `Ophio ran ${ran} ${ran === 1 ? "check" : "checks"}` : "Ophio did not finish running any checks";
  if (!parts.length) return "Ophio has not reported any check results yet.";
  const wrong = named ? results.filter(r => ["failed", "timed_out", "could_not_run"].includes(r.outcome.kind)).map(r => `“${r.name}” ${WENT_WRONG[r.outcome.kind]}.`) : [];
  return [`${lead}: ${parts.join(", ")}.`, ...wrong.slice(0, 3), wrong.length > 3 ? `${wrong.length - 3} more went wrong.` : null].filter(Boolean).join(" ");
}

/** These are the computer's results, never commands reported by the agent. */
export function OphioCheckResults({ jobs, summary, progressShown }: { jobs: CheckJob[]; summary?: boolean; progressShown?: Task["checking"] }) {
  if (!jobs.length) return null;
  return <div className="work-stack">
    {!summary && <h3>Ophio’s results</h3>}
    {jobs.map(job => {
      const running = ["pending", "running", "cancelling"].includes(job.state);
      // Only omit an exact repeat of the receipt header. A stop request or
      // a more recent result must still be shown with this job.
      const duplicate = progressShown?.job_id === job.id && job.state !== "cancelling"
        && progressShown.done === job.results.length && progressShown.total === job.checks.length;
      const changed = [...new Set(job.results.flatMap(r => r.inputs_changed))];
      return <div key={job.id} className="work-stack">
        {running && !duplicate && <p role="status"><StatusMark kind={job.state === "cancelling" ? "stopping" : "checking"}
          label={job.state === "cancelling" ? "Stopping checks…" : "Checking…"} /> {job.results.length} of {job.checks.length}</p>}
        <p>{checksSummary(job.results, summary)}</p>
        {!summary && job.results.length > 0 && <div className="receipt-checks">
          {job.results.map(result => {
            const warning = ["failed", "timed_out", "could_not_run", "stopped"].includes(result.outcome.kind);
            const kind = result.outcome.kind;
            const simple = kind === "passed" || kind === "failed";
            const label = checkOutcomeLabel(result);
            return <details key={result.check_id} className={`receipt-checks__result${warning ? " receipt-checks__result--warning" : ""}`}>
              <summary className="row row--action">
                {simple && <StatusMark kind={kind === "passed" ? "done" : "failed"} label={label} />}
                <span className="row__main"><span className="row__text">
                  <span className="row__title">{result.name}</span>
                  {!simple && <span className="row__subtitle">{label}</span>}
                </span></span>
                <ChevronRight className="row__chevron" aria-hidden />
              </summary>
              <div className="receipt-checks__output work-check-output">
                <p>{Math.max(0, Math.round(result.duration_secs))} seconds</p>
                {result.outcome.kind === "could_not_run" && <p>{result.outcome.reason}</p>}
                <pre tabIndex={0}>{result.output || "No output was recorded."}</pre>
              </div>
            </details>;
          })}
        </div>}
        {job.state === "uncertain" && <Notice tone="unknown" report={false} title="Check results are uncertain">Ophio could not confirm that these checks finished or stopped. Do not rely on them as proof that the work passed.</Notice>}
        {job.sandbox?.kind === "unsandboxed" && <Notice tone="warn" report={false}>These checks ran without a sandbox. They had the same file access as a normal program on this computer.</Notice>}
        {job.sandbox?.kind === "contained_without_network_limit" && <Notice tone="warn" report={false}>Ophio could not limit these checks’ internet access.</Notice>}
        {changed.length > 0 && <Notice tone="warn" report={false}>
          This task changed files a check depends on. They differ from the files you approved. You can review and keep the change in the Library.
          <details className="work-details"><summary>Details</summary><ul>{changed.map(path => <li key={path} className="mono">{path}</li>)}</ul></details>
        </Notice>}
        {(job.message || (job.sandbox && "reason" in job.sandbox)) && <details className="work-details">
          <summary>Details</summary>
          {job.message && <p>{job.message}</p>}
          {job.sandbox && "reason" in job.sandbox && <p>{job.sandbox.reason}</p>}
        </details>}
      </div>;
    })}
  </div>;
}
