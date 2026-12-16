// SPDX-License-Identifier: Apache-2.0
import { PUBLIC_REPOSITORY_URL } from "../brand";
import { commandResult } from "../host/commandResult";
import type { Platform } from "../host/link";
import { STAR_PROMPT_FEATURE } from "../host/requestPolicy";
import { CommandError, type HostSession } from "../host/session";
import type { StarPromptAnswer } from "../protocol/types";

export function canAnswerStarPrompt(session: HostSession): boolean {
  const state = session.state.get();
  return session.online && !!state.grants?.tasks && !!state.capabilities?.features.includes(STAR_PROMPT_FEATURE);
}

export async function saveStarPromptAnswer(session: HostSession, answer: StarPromptAnswer): Promise<void> {
  const receipt = await session.command({ command: "answer_star_prompt", answer }, { label: "Save star invitation answer" });
  await commandResult(session, receipt);
}

/** Call only from a person's button. A receipt means admitted, not starred. */
export async function starOphio(session: HostSession, platform: Platform): Promise<string> {
  const state = session.state.get();
  let reason: string;
  if (!session.online) {
    reason = "the computer isn’t connected";
  } else if (!state.capabilities?.features.includes(STAR_PROMPT_FEATURE)) {
    reason = "this computer can’t star from the app";
  } else if (!state.grants?.accounts) {
    reason = "this device doesn’t have permission to use the GitHub connection";
  } else {
    try {
      const receipt = await session.command({ command: "github", action: { action: "star_ophio" } }, { label: "Star Ophio on GitHub" });
      await commandResult(session, receipt);
      return "Thanks for starring Ophio!";
    } catch (error) {
      const code = error instanceof CommandError ? error.error.code : null;
      reason = code === "account_not_ready" ? "Ophio doesn’t have a usable GitHub connection"
        : code === "permission_denied" ? "GitHub or this computer didn’t allow Ophio to star it"
        : code === "unsupported" ? "this computer can’t star from the app"
        : "Ophio couldn’t confirm the star";
    }
  }
  await platform.openExternal(PUBLIC_REPOSITORY_URL);
  return `Opened GitHub because ${reason}. You can tap Star there.`;
}
