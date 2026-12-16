// SPDX-License-Identifier: Apache-2.0

import { Button, type ButtonSize, type ButtonVariant } from "../design/Button";
import type { UpdateNeeded } from "../protocol/types";
import { useApp } from "./context";
import { OPEN_UPDATES, updateRoute } from "./updates";

/** The button for an update-needed error. Renders nothing for any other. */
export function UpdateButton({ update, leave, size = "sm", variant = "quiet" }: { update: UpdateNeeded | null | undefined; leave?: () => void; size?: ButtonSize; variant?: ButtonVariant }) {
  const { ui } = useApp();
  const route = updateRoute(update);
  if (!route) return null;
  return <Button size={size} variant={variant} onClick={() => { leave?.(); ui.push(route); }}>{OPEN_UPDATES}</Button>;
}
