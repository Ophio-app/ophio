// SPDX-License-Identifier: Apache-2.0
import { Play } from "lucide-react";
import { useApp, useCommand, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import type { Command } from "../../protocol/types";
import { useCanWork } from "./shared";
import { expectQueue } from "./useQueue";

/** Resume Next up, wherever something waits on it: the same command as Next
 * up's own button, sent with the person's tasks permission. What says it is
 * paused goes at once and comes back, with a stop toast, if the computer
 * refuses. */
export function ResumeNextUp({ projectId }: { projectId: string }) {
  const { session } = useApp();
  const queue = useHost((s) => s.queues[projectId]);
  const can = useCanWork();
  const send = useCommand();
  if (!queue?.paused) return null;
  const resume = () => {
    const body: Command = { command: "queue_resume", project_id: queue.project_id };
    const expected = expectQueue(session.state, queue.project_id, body, queue.revision);
    expected.sending(queue.revision);
    void send(body, { label: "Resume Next up", expectedRevision: queue.revision }).then((r) => expected.settled(!!r));
  };
  return <Button size="sm" variant="secondary" icon={Play} disabled={!can} onClick={resume}>Resume Next up</Button>;
}

/** Beside a button that adds a task to Next up to start by itself: while that
 * is paused, adding one resumes it, for everything else held there too. */
export function ResumesNextUpNotice({ projectId, button }: { projectId: string; button: string }) {
  const paused = useHost((s) => !!s.queues[projectId]?.paused);
  if (!paused) return null;
  return <Notice tone="info" report={false}>
    Next up is paused. “{button}” resumes it, so other tasks waiting there can start too.
  </Notice>;
}

/** Says when the project's Next up is paused: a scheduled time is skipped
 * then, and never resumes it. */
export function NextUpPausedNotice({ projectId }: { projectId: string | undefined }) {
  const paused = useHost((s) => !!projectId && !!s.queues[projectId]?.paused);
  const name = useHost((s) => (projectId ? s.projects[projectId]?.name : undefined));
  if (!projectId || !paused || !name) return null;
  return <Notice tone="warn" report={false} action={<ResumeNextUp projectId={projectId} />}>
    Next up in <bdi>{name}</bdi> is paused, so this schedule’s times are skipped until you resume it there.
  </Notice>;
}
