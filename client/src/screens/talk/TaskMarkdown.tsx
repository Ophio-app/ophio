// SPDX-License-Identifier: Apache-2.0

import { useCallback, type ComponentProps } from "react";
import { useOpenExternalLink } from "../../app/Markdown";
import { useApp, useHost } from "../../app/context";
import { Markdown } from "../../design/Markdown";
import { isExternalUrl } from "../../host/externalUrl";
import { projectFileLink } from "./fileLink";

/** Files in this task's project open in Library, never on the phone's filesystem. */
export function TaskMarkdown({ taskId, ...props }: Omit<ComponentProps<typeof Markdown>, "onLink" | "linkAllowed"> & { taskId: string | null }) {
  const { ui } = useApp();
  const root = useHost(s => taskId ? s.libraryRoots.find(r => r.kind === "project" && r.project_id === s.tasks[taskId]?.project_id) : undefined);
  const openExternal = useOpenExternalLink();
  const open = useCallback((href: string) => {
    const path = projectFileLink(href, root);
    if (path && root && taskId) ui.push({ screen: "file", rootId: root.root_id, path, taskId });
    else void openExternal(href);
  }, [root, ui, taskId, openExternal]);
  const allows = useCallback((href: string) => isExternalUrl(href) || projectFileLink(href, root) !== null, [root]);
  return <Markdown {...props} onLink={open} linkAllowed={allows} />;
}
