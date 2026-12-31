// SPDX-License-Identifier: Apache-2.0
import { useRef, type PointerEvent } from "react";

/** The owner keeps the selection by identity. Indices describe the order on
 * screen now, not a second list of pictures or a request to fetch them. */
export interface PicturePages {
  index: number;
  count: number;
  onSelect: (index: number) => void;
}

type Drag = { id: number; x: number; y: number; at: number; width: number; horizontal: boolean };

/** One finger, starting at fit. Once a second finger or vertical scroll wins,
 * lifting it cannot turn the remainder of the gesture into a page change. */
export function usePictureSwipe(pages?: PicturePages) {
  const drag = useRef<Drag | null>(null);
  const suppressClick = useRef(false);

  function cancel(el: HTMLElement) {
    if (drag.current?.horizontal) el.style.removeProperty("--picture-drag");
    drag.current = null;
  }

  function start(e: PointerEvent<HTMLElement>, canPage = true) {
    const el = e.currentTarget;
    suppressClick.current = !!drag.current || (e.nativeEvent.isTrusted && !e.isPrimary);
    if (!pages || pages.count < 2 || !canPage || suppressClick.current || e.button !== 0) {
      cancel(el);
      return;
    }
    drag.current = { id: e.pointerId, x: e.clientX, y: e.clientY, at: e.timeStamp, width: el.clientWidth, horizontal: false };
    if (e.nativeEvent.isTrusted) el.setPointerCapture(e.pointerId);
  }

  function move(e: PointerEvent<HTMLElement>) {
    const d = drag.current;
    if (!d || !pages || d.id !== e.pointerId) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.horizontal) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) <= 10) return;
      suppressClick.current = true;
      if (Math.abs(dx) < Math.abs(dy) * 1.3) return cancel(e.currentTarget);
      d.horizontal = true;
    }
    // Pull back at the ends. Only the photo moves, never the dialog or its
    // controls. No React updates or layout reads during the drag.
    const edge = dx > 0 ? pages.index === 0 : pages.index === pages.count - 1;
    const limit = edge ? 26 : Math.max(64, d.width * 0.65);
    e.currentTarget.style.setProperty("--picture-drag", `${limit * Math.tanh(dx / limit)}px`);
  }

  function finish(e: PointerEvent<HTMLElement>, cancelled: boolean) {
    const d = drag.current;
    if (!d || d.id !== e.pointerId) return;
    cancel(e.currentTarget);
    if (!pages || cancelled) return;
    const dx = e.clientX - d.x;
    const distance = Math.abs(dx);
    if (distance < Math.abs(e.clientY - d.y) * 1.3) return;
    const flick = distance >= 32 && distance > (e.timeStamp - d.at) * 0.45;
    if (!flick && distance < Math.max(48, Math.min(96, d.width * 0.2))) return;
    suppressClick.current = true;
    const next = pages.index + (dx < 0 ? 1 : -1);
    if (next >= 0 && next < pages.count) pages.onSelect(next);
  }

  return { start, move, finish, cancel, suppressClick };
}
