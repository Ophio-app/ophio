// SPDX-License-Identifier: Apache-2.0
//
// A chat's schedule suggestions, read back from the turn that made them. A
// chat's agent suggests a new schedule, or a pause, resume, new time or stop
// for one of the project's; the computer checks it and writes the card's
// words. A new one opens in the schedule editor, filled in, and is set up
// only when the person saves it there; a change applies with one tap, only
// to the schedule as the agent saw it.

import type { HarnessInfo, NewWork, Project, Run, ScheduleDraft, ScheduleSuggestion, SuggestedIn } from "../protocol/types";
import { resolveAgent } from "../screens/talk/intent";
import { setupTemplate, type ShownTemplate, type ShownTemplates } from "./scheduleTemplates";

export const CHAT_SCHEDULES_FEATURE = "chat_schedules_v1";

export type NewSuggestion = Extract<ScheduleSuggestion, { action: "new" }>;
export type ChangeSuggestion = Exclude<ScheduleSuggestion, { action: "new" }>;

/** The schedule a turn suggested at this place in its list, if it is one. */
export function suggestionAt(run: Run | undefined, index: number): ScheduleSuggestion | undefined {
  const work: NewWork | undefined = run?.outcome?.report?.new_work?.[index];
  return work?.schedule ?? undefined;
}

/** What the card says when the phone can't show the chat's own template. */
export const OWN_TEMPLATE_NEEDS_LIBRARY = "This phone needs Library permission to use your own templates.";

/** The template a suggestion names, as this phone sees it: Ophio's and the
 * person's own share ids, so it must be the same kind. A phone that may not
 * read Library isn't shown the person's own, and finds none. */
export function suggestedTemplate(view: ShownTemplates | undefined, s: NewSuggestion): ShownTemplate | undefined {
  const id = s.template?.template_id;
  if (!id) return undefined;
  if (!s.template_source) return setupTemplate(view, id);
  return view?.templates.find((t) => t.template_id === id && t.source === s.template_source);
}

export const sameSuggestion = (a: SuggestedIn | undefined, b: SuggestedIn | undefined): boolean =>
  !!a && !!b && a.chat === b.chat && a.run === b.run && a.index === b.index;

/** A chat's non-template suggestion, prefilled with the card's instructions
 * and the project's usual agent. The computer reads provenance from `at`. */
export function scratchDraft(s: NewSuggestion, at: SuggestedIn, place: { project?: Project; home?: Project; harnesses: HarnessInfo[] }): ScheduleDraft {
  const agent = resolveAgent(s.target.kind === "computer" ? place.home : place.project, place.harnesses);
  return {
    name: s.name,
    target: s.target,
    cron: s.cron,
    work: {
      title: s.name, prompt: s.prompt ?? "", harness: agent?.harness ?? "claude_code", mode: s.mode,
      ...(agent?.model ? { model: agent.model } : {}), ...(agent?.effort ? { effort: agent.effort } : {}),
    },
    suggested: at,
  };
}

/** A template's draft, as the chat's agent named and timed it. */
export function suggestedTemplateDraft(draft: ScheduleDraft, s: NewSuggestion, at: SuggestedIn): ScheduleDraft {
  return { ...draft, name: s.name, cron: s.cron, suggested: at };
}

/** Whether this card's change stands on the schedule as it is now. Only a
 * change applied from this card counts: one someone else made since makes
 * the schedule different from what the agent saw, not this card's doing. */
export function changeDone(s: ChangeSuggestion, now: { paused: boolean; cron: string } | null, appliedHere: boolean): boolean {
  if (!appliedHere) return false;
  switch (s.action) {
    case "pause": return !!now?.paused;
    case "resume": return !!now && !now.paused;
    case "change_time": return !!now && now.cron.trim().replace(/\s+/g, " ") === s.cron;
    case "delete": return now === null;
  }
}

// The cards whose change this phone applied, kept on the phone only.
const appliedKey = (profile: string) => `chat.scheduleCards.applied.${profile}`;
const cardKey = (at: SuggestedIn) => `${at.run}:${at.index}`;
const KEEP = 200;

function readApplied(profile: string): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(appliedKey(profile)) ?? "[]") as unknown;
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch { return []; }
}

/** Whether this phone applied the change on card `at`. */
export function appliedHere(profile: string, at: SuggestedIn): boolean {
  return readApplied(profile).includes(cardKey(at));
}

/** Notes, or forgets, that this phone applied the change on card `at`. */
export function markApplied(profile: string, at: SuggestedIn, applied: boolean): void {
  const rest = readApplied(profile).filter((k) => k !== cardKey(at));
  const next = applied ? [...rest, cardKey(at)].slice(-KEEP) : rest;
  try { localStorage.setItem(appliedKey(profile), JSON.stringify(next)); } catch { /* The card says so until it is closed. */ }
}
