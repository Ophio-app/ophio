// SPDX-License-Identifier: Apache-2.0
//
// New problem reports: one line however many there are, and the list it opens.

import { shallowEqual, useApp, useHost } from "../../app/context";
import { newReports, REPORTS_PROJECT, reportsTitle } from "../../app/problemReports";
import { Age } from "../../design/Age";
import { ListRow } from "../../design/ListRow";
import type { AttentionItem } from "../../protocol/types";
import { SeenRow } from "./shared";

function ReportRow({ item }: { item: AttentionItem }) {
  const { ui } = useApp();
  return <SeenRow ids={[item.attention_id]}>
    <ListRow title={item.title} subtitle={<Age at={item.created_at} suffix=" ago" />} chevron
      onClick={() => ui.push({ screen: "attention", attentionId: item.attention_id })} />
  </SeenRow>;
}

/** `where` names the computer, as All does. */
export function ProblemReportsLine({ where = false }: { where?: boolean }) {
  const { ui, profile } = useApp();
  const reports = useHost(newReports, shallowEqual);
  if (!reports.length) return null;
  return <div className="group">
    {reports.length === 1 ? <ReportRow item={reports[0]!} />
      : <ListRow title={reportsTitle(reports.length)} chevron
          subtitle={<>Newest <Age at={reports[0]!.created_at} suffix=" ago" />{where && <> · <bdi>{profile.name}</bdi></>}</>}
          onClick={() => ui.push({ screen: "needs_you", projectId: REPORTS_PROJECT.project_id })} />}
  </div>;
}

export function ProblemReportList() {
  const reports = useHost(newReports, shallowEqual);
  if (!reports.length) return <p className="work-muted">No new problem reports.</p>;
  return <div className="group">{reports.map((r) => <ReportRow key={r.attention_id} item={r} />)}</div>;
}
