// SPDX-License-Identifier: Apache-2.0
import { ChevronDown } from "lucide-react";
import { useHost } from "../app/context";
import { RUN_STRUGGLE_FEATURE } from "../app/runStruggleFeature";
import type { RunOutcome } from "../protocol/types";
import "./run-struggle.css";

export type StruggleSummary = NonNullable<RunOutcome["struggle"]>;

/** The computer has already decided whether these failures were notable. */
export function RunStruggle({ struggle }: { struggle: StruggleSummary }) {
  const supported = useHost((s) => s.capabilities?.features.includes(RUN_STRUGGLE_FEATURE) ?? false);
  if (!supported) return null;
  const { failed_calls, failures } = struggle;
  const remaining = failed_calls - failures.reduce((count, failure) => count + failure.count, 0);
  return (
    <details className="run-struggle">
      <summary>
        {failed_calls} {failed_calls === 1 ? "step failed" : "steps failed"} along the way
        <ChevronDown aria-hidden strokeWidth={2} />
      </summary>
      <ul className="run-struggle__list" aria-label="Failed steps">
        {failures.map(({ label, count, excerpt }, i) => (
          <li key={`${i}:${label}`}>
            <p>{label} <span>· {count} {count === 1 ? "failure" : "failures"}</span></p>
            {excerpt && <p className="run-struggle__excerpt">{excerpt}</p>}
          </li>
        ))}
        {remaining > 0 && <li className="run-struggle__more">{remaining} other {remaining === 1 ? "failure" : "failures"}</li>}
      </ul>
    </details>
  );
}
