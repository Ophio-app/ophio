// SPDX-License-Identifier: Apache-2.0
import type { AgentChoice } from "../../app/ui";
import type { ContinueOutside, HarnessKind, OutsideConversation, OutsideMessage, OutsideSource, Project } from "../../protocol/types";
import { firstLine, resolveAgent } from "./intent";

export const OUTSIDE_WEEK = 7 * 24 * 60 * 60 * 1000;

export const isOutsideAgent = (kind: HarnessKind) => kind === "claude_code" || kind === "codex";
export const outsideDraftKey = ({ harness, native_session }: ContinueOutside) => `outside:${harness}:${native_session}`;

const sourceNames: Record<OutsideSource, string> = {
  t3_code: "T3 Code", terminal: "Terminal", editor: "Editor", other_app: "Another app", unknown: "Your computer",
};
export const outsideSourceName = (source: OutsideSource) => sourceNames[source];
export const earlierLabel = (source: OutsideSource) => source === "unknown" ? "Earlier, on your computer" : `Earlier, in ${outsideSourceName(source)}`;

export function outsideTitle(conversation: OutsideConversation, messages: OutsideMessage[] = []): string {
  const first = messages.find(m => m.role === "person" && m.text.trim()) ?? messages.find(m => m.text.trim());
  return conversation.title?.trim() || (first ? firstLine(first.text) : "Untitled conversation");
}

/** A saved model or effort belongs to its own agent, never to a different one. */
export function outsideAgent(project: Project, harness: HarnessKind): AgentChoice {
  if (project.default_harness === harness) return resolveAgent(project, [])!;
  return resolveAgent(project, [], { harness, model: null, effort: null })!;
}

/** Links only open on a tap and only through a web or known T3 handler. */
export function outsideOpenLink(link: string | undefined): string | null {
  if (!link) return null;
  try {
    const url = new URL(link);
    if (url.username || url.password) return null;
    return ["t3code:", "t3:", "https:", "http:"].includes(url.protocol) ? url.href : null;
  } catch { return null; }
}
