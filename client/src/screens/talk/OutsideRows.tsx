// SPDX-License-Identifier: Apache-2.0
import { useApp, useHost } from "../../app/context";
import { Age } from "../../design/Age";
import { StatusMark } from "../../design/StatusMark";
import { ListRow } from "../../design/ListRow";
import { useNow } from "../../design/time";
import type { OutsideConversation } from "../../protocol/types";
import { isOutsideAgent, outsideSourceName, outsideTitle } from "./outside";
import { useOutsidePreview } from "./useOutside";
import "../work/standing.css";

export function outsideRows(conversations: OutsideConversation[], projectId: string | null, since = -Infinity) {
  return conversations.filter(c => isOutsideAgent(c.harness) && c.last_activity >= since
    && (!projectId || c.project_id === projectId || c.repository_project_id === projectId))
    .sort((a, b) => b.last_activity - a.last_activity);
}

export function OutsideRow({ conversation: c, showProject = false }: { conversation: OutsideConversation; showProject?: boolean }) {
  const { ui } = useApp();
  const project = useHost(s => s.projects[c.project_id ?? c.repository_project_id ?? ""]?.name);
  const agent = useHost(s => s.harnesses.find(h => h.kind === c.harness)?.display_name) ?? (c.harness === "codex" ? "Codex" : "Claude Code");
  const { result } = useOutsidePreview(c.harness, c.native_session, { enabled: !c.title?.trim() });
  const title = outsideTitle(c, result && "preview" in result ? result.preview.messages : undefined);
  const elapsed = useNow() - c.last_activity;
  const day = 24 * 60 * 60 * 1000;
  return <ListRow
    title={title}
    subtitle={<>
      {c.status === "waiting_for_you" && <span className="standing standing--asks"><StatusMark kind="attention" label="Needs you" /> Waits for you on the computer</span>}
      {showProject && project && <><bdi>{project}</bdi> · </>}{outsideSourceName(c.source)} · {agent} · {elapsed >= day && elapsed < 2 * day ? "yesterday" : <Age at={c.last_activity} suffix=" ago" />}
    </>}
    trailing={c.busy && <StatusMark kind="desktop" label="Open on the computer" />}
    onClick={() => ui.push({ screen: "carry_on", harness: c.harness, nativeSession: c.native_session })}
  />;
}
