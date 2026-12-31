// SPDX-License-Identifier: Apache-2.0

import { ChevronRight } from "lucide-react";
import { StatusMark, type StatusKind } from "./StatusMark";
import type { ReactNode } from "react";
import { Age } from "./Age";

/** `unavailable`: out for now, as input while the computer is locked; nothing failed. */
export type EvidenceStatus = "passed" | "failed" | "pending" | "not_run" | "unknown" | "unavailable" | "info";

const MARK: Record<Exclude<EvidenceStatus, "info">, StatusKind> = {
  passed: "done", failed: "failed", pending: "working", not_run: "skipped",
  unknown: "unknown", unavailable: "inactive",
};

const WORD: Record<EvidenceStatus, string> = {
  passed: "Passed",
  failed: "Failed",
  pending: "In progress",
  not_run: "Not run",
  unknown: "Unknown",
  unavailable: "Unavailable",
  info: "",
};

/** Evidence row: the claimed result, where the claim came from, its age and how to open it. */
export function EvidenceRow({
  status,
  claim,
  detail,
  source,
  at,
  reason,
  onOpen,
  openLabel,
}: {
  status: EvidenceStatus;
  claim: ReactNode;
  detail?: ReactNode;
  source?: string | null;
  at?: number | null;
  /** The exact reason as the tool gave it: kept out of the row, shown on request. Not for rows that open. */
  reason?: string | null;
  onOpen?: () => void;
  openLabel?: string;
}) {
  const inner = (
    <>
      {status !== "info" && <StatusMark kind={MARK[status]} label={WORD[status]} className={`evidence__icon evidence__icon--${status}`} />}
      <span className="evidence__text">
        <span className="evidence__claim">{claim}</span>
        {(detail || source || at != null) && (
          <span className="evidence__meta">
            {detail && <span>{detail}</span>}
            {source && <span>{source}</span>}
            {at != null && <Age at={at} suffix=" ago" />}
          </span>
        )}
        {reason && !onOpen && (
          <details className="evidence__reason">
            <summary>Details</summary>
            <p>{reason}</p>
          </details>
        )}
      </span>
      {onOpen && <ChevronRight className="evidence__chevron" aria-hidden />}
    </>
  );
  return onOpen ? (
    <button type="button" className="evidence evidence--action" onClick={onOpen} aria-label={openLabel}>
      {inner}
    </button>
  ) : (
    <div className="evidence">{inner}</div>
  );
}
