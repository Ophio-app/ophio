// SPDX-License-Identifier: Apache-2.0
//
// One project's Needs you on its own, where the note that counts the
// project's alerts leads: everything it alerted about that nobody has looked
// at yet. The note that counts new problem reports, in no project, leads here
// too, to the list of them.

import { useEffect } from "react";
import { useApp, useHost } from "../../app/context";
import { REPORTS_PROJECT } from "../../app/problemReports";
import { storeOf } from "../../app/onComputer";
import { Empty } from "../../design/ListRow";
import { Screen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { ProblemReportList } from "./ProblemReports";
import { NeedsYouList } from "./WorkRoot";
import "./work.css";

export default function NeedsYou({ route }: RouteProps<"needs_you">) {
  const { ui } = useApp();
  const project = useHost((s) => s.projects[route.projectId]);
  const known = !!project;
  // Back from here is the same project's Work.
  // Kept up to date, not tapped: in place, never a switch of computers.
  useEffect(() => { if (known) storeOf(ui).selectProject(route.projectId); }, [ui, route.projectId, known]);
  if (route.projectId === REPORTS_PROJECT.project_id)
    return <Screen title={REPORTS_PROJECT.name}><div className="work-part"><ProblemReportList /></div></Screen>;
  return (
    <Screen title="Needs you" subtitle={project?.name}>
      <div className="work-part">
        {project ? <NeedsYouList projectId={route.projectId} /> : <Empty title="This project isn’t on the computer now." />}
      </div>
    </Screen>
  );
}
