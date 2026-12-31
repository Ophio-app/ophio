// SPDX-License-Identifier: Apache-2.0
//
// The one vocabulary for where a draft, message or command is. Each phase is
// a distinct fact; none is rounded up to a stronger one.

import { StatusMark, type StatusKind } from "./StatusMark";
import type { ReportContextInput } from "../diagnostics/bundle";
import { openReport } from "../reports/request";
import { Button } from "./Button";
import { Age } from "./Age";

export type DeliveryPhase =
  | "saved_on_phone"
  | "sending"
  | "host_accepted"
  | "agent_unconfirmed"
  | "waiting_in_next_up"
  | "queued_for_boundary"
  | "native_delivered"
  | "unknown"
  | "not_delivered"
  | "arrived_late"
  | "rejected"
  | "failed"
  | "saved_on_computer";

const SPEC: Record<DeliveryPhase, { kind: StatusKind; explain?: boolean; tone: string; label: (who: string) => string }> = {
  saved_on_phone: { kind: "local", tone: "neutral", label: () => "Saved on this device" },
  sending: { kind: "sending", tone: "neutral", label: () => "Sending" },
  host_accepted: { kind: "sent", tone: "neutral", label: (who) => `Sent to ${who}` },
  agent_unconfirmed: { kind: "waiting", explain: true, tone: "neutral", label: (who) => `Handed to ${who} · not yet confirmed by the agent` },
  waiting_in_next_up: { kind: "queued", tone: "neutral", label: () => "Waiting in Next up" },
  queued_for_boundary: { kind: "waiting", tone: "neutral", label: () => "Waiting for the next turn" },
  native_delivered: { kind: "delivered", tone: "ok", label: () => "Delivered to the agent" },
  unknown: { kind: "unknown", explain: true, tone: "warn", label: () => "Outcome unknown" },
  not_delivered: { kind: "failed", explain: true, tone: "neutral", label: () => "Not delivered" },
  arrived_late: { kind: "stopped", explain: true, tone: "neutral", label: () => "Arrived after the run ended; not applied" },
  rejected: { kind: "rejected", explain: true, tone: "stop", label: () => "Refused" },
  failed: { kind: "failed", explain: true, tone: "stop", label: () => "Failed" },
  saved_on_computer: { kind: "saved", tone: "ok", label: (who) => `Saved on ${who}` },
};

export function StateLine({
  phase,
  at,
  computer = "computer",
  detail,
  className,
  reportDetails,
}: {
  phase: DeliveryPhase;
  at?: number | null;
  computer?: string;
  detail?: string | null;
  className?: string;
  reportDetails?: Partial<ReportContextInput>;
}) {
  const s = SPEC[phase];
  const named = (phase === "host_accepted" || phase === "saved_on_computer") && computer !== "computer";
  return (
    <p className={["stateline", `stateline--${s.tone}`, className].filter(Boolean).join(" ")} role="status">
      <StatusMark kind={s.kind} label={s.label(computer)} showLabel={s.explain} />
      {named && <bdi aria-hidden>{computer}</bdi>}
      {["rejected", "failed", "not_delivered"].includes(phase) && <Button size="sm" variant="quiet" onClick={() => openReport({ type: "error" }, { error: { code: phase, message: detail ?? undefined }, ...reportDetails })}>Report</Button>}
      {detail && <span className="stateline__detail">· {detail}</span>}
      {at != null && phase !== "sending" && (
        <>
          <span aria-hidden>·</span>
          <Age at={at} suffix=" ago" />
        </>
      )}
    </p>
  );
}

/**
 * A safety choice on its way: the control beside it still shows what is in
 * force (docs/interaction-contract.md). `to` says what it is changing to.
 */
export function Changing({ to, className }: { to: string; className?: string }) {
  return (
    <p className={["stateline", "stateline--neutral", className].filter(Boolean).join(" ")} role="status">
      <span className="stateline__spinner" aria-hidden />
      <span>Changing…</span>
      <span className="stateline__detail">· {to}</span>
    </p>
  );
}
