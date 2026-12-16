// SPDX-License-Identifier: Apache-2.0
import { Play } from "lucide-react";
import { useApp, useCommand, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import type { Command } from "../../protocol/types";
import { useCanWork } from "./shared";
import { expectQueue } from "./useQueue";

/** Says when the project's Next up is paused: a scheduled time is skipped
 * then, and never resumes it. Resume Next up is the same command as Next
 * up's own button, sent with the person's tasks permission; the notice goes
 * at once and comes back, with a stop toast, if the computer refuses. */
export function NextUpPausedNotice({ projectId }: { projectId: string | undefined }) {
  const { session } = useApp();
  const queue = useHost((s) => (projectId ? s.queues[projectId] : undefined));
  const name = useHost((s) => (projectId ? s.projects[projectId]?.name : undefined));
  const can = useCanWork();
  const send = useCommand();
  if (!queue?.paused || !name) return null;
  const resume = () => {
    const body: Command = { command: "queue_resume", project_id: queue.project_id };
    const expected = expectQueue(session.state, queue.project_id, body, queue.revision);
    expected.sending(queue.revision);
    void send(body, { label: "Resume Next up", expectedRevision: queue.revision }).then((r) => expected.settled(!!r));
  };
  return <Notice tone="warn" report={false} action={
    <Button size="sm" variant="secondary" icon={Play} disabled={!can} onClick={resume}>Resume Next up</Button>
  }>
    Next up in <bdi>{name}</bdi> is paused, so this schedule’s times are skipped until you resume it there.
  </Notice>;
}
