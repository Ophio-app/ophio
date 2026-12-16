// SPDX-License-Identifier: Apache-2.0
//
// One way from any refusal that an update would fix to the screen where that
// update happens. The computer says which update it means in a structured
// field, never in its wording, so this works the same in every language and
// on every device.

import { CommandError } from "../host/session";
import type { UpdateNeeded } from "../protocol/types";
import type { Route } from "./ui";

/** The words on every button that leads to an update. */
export const OPEN_UPDATES = "Open updates";

/**
 * Where an update happens. An agent's tool is updated from Agent apps; Øphio
 * on the computer and this app from Versions. A kind this app doesn't know yet
 * (from a newer computer) leads nowhere rather than somewhere wrong.
 */
export function updateRoute(update: UpdateNeeded | null | undefined): Route | null {
  switch (update?.of) {
    case "agent":
      return { screen: "settings", section: "settings-agents" };
    case "computer":
    case "app":
      return { screen: "settings", section: "settings-versions" };
    default:
      return null;
  }
}

/** The update a failed request names, if it names one this app can open. */
export function updateOf(e: unknown): UpdateNeeded | null {
  const update = e instanceof CommandError ? e.error.update : undefined;
  return update && updateRoute(update) ? update : null;
}

/** A toast's action for a failed request that an update would let through. */
export function updateAction(e: unknown, ui: { push(route: Route): void }): { label: string; run: () => void } | undefined {
  const route = updateRoute(updateOf(e));
  return route ? { label: OPEN_UPDATES, run: () => ui.push(route) } : undefined;
}
