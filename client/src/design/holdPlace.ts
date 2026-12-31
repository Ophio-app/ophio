// SPDX-License-Identifier: Apache-2.0
//
// Keeps what the person has open where it is on the screen when something
// arrives or leaves above it, by scrolling the difference before it is drawn.
// What they do themselves moves things as it always did: a change just after a
// touch or a key is taken as theirs, and only kept from pushing it off the top.

import { useEffect, type RefObject } from "react";

const THEIRS_MS = 600;

/** How far to scroll so a move just after a touch doesn't take what was in
 * view off the top, where `clear` pixels are covered. */
function keepsInView(by: number, top: number, clear: number): number {
  const was = top - by;
  return was >= 0 && top < Math.min(was, clear) ? top - Math.min(was, clear) : 0;
}

/** What holds its place in each screen, the last opened last. Only that one
 * makes up for a move, so two of them never do it twice. */
const holders = new WeakMap<HTMLElement, HTMLElement[]>();

/** Holds `ref` in place inside its screen while `on`. */
export function useHoldPlace(ref: RefObject<HTMLElement | null>, on: boolean): void {
  useEffect(() => {
    const el = ref.current, scroller = el?.closest<HTMLElement>(".screen__body");
    if (!on || !el || !scroller || typeof ResizeObserver === "undefined") return;
    const held = holders.get(scroller) ?? [];
    holders.set(scroller, held);
    held.push(el);
    let touched = -Infinity, width = 0, was: number | null = null;
    const touch = () => { touched = performance.now(); };
    const settle = () => {
      const box = scroller.getBoundingClientRect(), own = el.getBoundingClientRect();
      // Not on screen: whatever moves meanwhile is found where it is later.
      if (!own.height || !box.height) { was = null; return; }
      const top = own.top - box.top, at = top + scroller.scrollTop;
      if (was !== null && width === box.width) {
        const by = at - was;
        if (performance.now() - touched <= THEIRS_MS) scroller.scrollTop += keepsInView(by, top, parseFloat(getComputedStyle(el).scrollMarginTop) || 0);
        // One still below what is on screen has no place to keep.
        else if (held.at(-1) === el && Math.abs(by) >= 1 && top - by < box.height) scroller.scrollTop += by;
      }
      was = at;
      width = box.width;
    };
    // The browser's own anchoring would make up for the same move again.
    scroller.style.overflowAnchor = "none";
    const observer = new ResizeObserver(settle);
    for (let box = el.parentElement; box && box !== scroller; box = box.parentElement) observer.observe(box);
    const events = ["pointerdown", "pointerup", "keydown"] as const;
    for (const e of events) scroller.addEventListener(e, touch, { capture: true, passive: true });
    settle();
    return () => {
      observer.disconnect();
      held.splice(held.lastIndexOf(el), 1);
      if (!held.length) scroller.style.overflowAnchor = "";
      for (const e of events) scroller.removeEventListener(e, touch, { capture: true });
    };
  }, [ref, on]);
}
