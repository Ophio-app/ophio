// SPDX-License-Identifier: Apache-2.0
//
// Whether a chat in Summary mode shows its steps or its conversation. The
// steps lead whenever there are any; the person can go back to the
// conversation, and nothing takes that from them while they read or write.

import { useCallback, useContext, useLayoutEffect, useRef, useState } from "react";
import { TalkPosition, type Position } from "./talkPosition";

/** Back from a task the conversation led to, it is where they left it,
 * unless something new needs them. */
const stillLeft = (position: Position | null, keys: readonly string[]): boolean =>
  !!position?.leftWith && keys.every((k) => position.leftWith!.has(k));

export function usePathShown({ chatId, keys, finished, urgent, running, busy }: {
  chatId: string | null;
  /** The steps there are. */
  keys: readonly string[];
  /** The last of them was settled in this visit. */
  finished: boolean;
  /** The first one, where it holds this chat's own turn up. */
  urgent: string | null;
  running: boolean;
  /** They scrolled up to read, or have started writing. */
  busy: boolean;
}) {
  const position = useContext(TalkPosition);
  const count = keys.length;
  const [place, move] = useState<{ chat: string | null; left: boolean }>(() => ({ chat: chatId, left: stillLeft(position, keys) }));
  const was = useRef({ chat: chatId, count, urgent, running });
  // Read as it is now, without a change to it moving anything by itself.
  const now = useRef({ busy, keys, position });
  now.current = { busy, keys, position };
  useLayoutEffect(() => {
    const before = was.current;
    was.current = { chat: chatId, count, urgent, running };
    const go = (left: boolean) => move((p) => (p.chat === chatId && p.left === left ? p : { chat: chatId, left }));
    if (before.chat !== chatId) go(!urgent && stillLeft(now.current.position, now.current.keys));
    // What a turn waits on is always put in front of them.
    else if (urgent && urgent !== before.urgent) go(false);
    // A turn that ends is the moment its questions and suggestions are due.
    // With none, its reply is what's new.
    else if (before.running && !running) go(count ? now.current.busy : true);
    // Something else came up as they read a chat that needed nothing.
    else if (!before.count && count) go(running || now.current.busy);
  }, [chatId, count, urgent, running]);
  const leave = useCallback(() => move({ chat: chatId, left: true }), [chatId]);
  const back = useCallback(() => move({ chat: chatId, left: false }), [chatId]);
  const left = place.chat === chatId && place.left;
  useLayoutEffect(() => {
    if (position) position.leftWith = left ? new Set(keys) : undefined;
  }, [position, left, keys]);
  return { shown: (count > 0 || finished) && !left, leave, back };
}
