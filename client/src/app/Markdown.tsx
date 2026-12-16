// SPDX-License-Identifier: Apache-2.0

import { useCallback, type ComponentProps } from "react";
import { Markdown } from "../design/Markdown";
import { toast } from "../design/Toast";
import { isExternalUrl } from "../host/externalUrl";
import { useApp } from "./context";

export function useOpenExternalLink() {
  const { platform } = useApp();
  return useCallback(async (href: string) => {
    if (!isExternalUrl(href)) return;
    try {
      await platform.openExternal(href);
    } catch {
      toast("That link didn’t open. Copy it instead.", { tone: "stop" });
    }
  }, [platform]);
}

/** App content with external links, but no project folder to resolve files against. */
export function ExternalMarkdown(props: Omit<ComponentProps<typeof Markdown>, "onLink" | "linkAllowed">) {
  const open = useOpenExternalLink();
  return <Markdown {...props} onLink={open} linkAllowed={isExternalUrl} />;
}
