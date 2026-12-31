// SPDX-License-Identifier: Apache-2.0
//
// Telling a refusal from an answer that never came, for what GitHub does in
// the person's name: one refused can be sent again, one that may have
// happened is looked for first.

import { useCallback } from "react";
import { useApp } from "../../app/context";
import { commandResult } from "../../host/commandResult";
import { CommandError, OutcomeUnknownError } from "../../host/session";
import type { CommandResult, GithubAction } from "../../protocol/types";

/** As long as `useGithubAct` gives GitHub to answer. */
export const ACT_WAIT_MS = 60_000;

/** Sent, but the computer never said how it went: it may have happened. */
export const unconfirmed = (e: unknown): boolean =>
  e instanceof OutcomeUnknownError || (e instanceof CommandError && e.error.code === "outcome_unknown");

/** As `unconfirmed`, or GitHub never answered the computer: `github_error` in
 * crates/services/src/github.rs gives these two codes for an answer that was
 * lost, unreadable or a server error, after which GitHub may have done it. */
export const mayHaveHappened = (e: unknown): boolean =>
  unconfirmed(e) || (e instanceof CommandError && (e.error.code === "temporarily_unavailable" || e.error.code === "native_failure"));

/** `useGithubAct` for a caller that needs the error itself, not its words. */
export function useGithubSend() {
  const { session } = useApp();
  return useCallback(async (action: GithubAction, label: string): Promise<CommandResult | null> =>
    commandResult(session, await session.command({ command: "github", action }, { label }), { waitMs: ACT_WAIT_MS }), [session]);
}
