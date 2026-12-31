// SPDX-License-Identifier: Apache-2.0
import { describe, targetOf } from "./taps/controls";

export type TapEvent =
  | { kind: "tap"; control: string; role: string }
  | { kind: "tap_nothing"; control: string; role: string; why: "disabled" | "no_change" }
  | { kind: "tap_repeated"; control: string; count: number; within_ms: number };

const WAIT = 1000, HOLD = 450, BURST_GAP = 800;
const changes: MutationObserverInit = {
  subtree: true, childList: true, characterData: true,
  attributeFilter: ["open", "hidden", "inert", "class", "style", "data-reach", "data-open", "data-state", "disabled", "checked",
    "aria-label", "aria-controls", "aria-expanded", "aria-disabled", "aria-checked", "aria-current", "aria-hidden", "aria-selected", "aria-pressed", "aria-busy", "aria-valuenow"],
};

// Only the fact that the page changed, never the old or new content. The
// clock ticking and the app's decorative tap animation aren't responses.
function changed(records: MutationRecord[]): boolean {
  return records.some(({ target, addedNodes, type, attributeName }) => {
    if (target instanceof HTMLTimeElement || target.parentElement instanceof HTMLTimeElement) return false;
    // The press animation sets and clears its inline coordinates together
    // with data-reach. Don't inspect style values to spot those changes.
    if (attributeName === "data-reach" || (attributeName === "style" && records.some(r => r.target === target && r.attributeName === "data-reach"))) return false;
    return !(type === "childList" && target === document.body && addedNodes.length === 1
      && addedNodes[0] instanceof Element && addedNodes[0].classList.contains("release"));
  });
}

type Tap = ReturnType<typeof describe> & { el: Element; route: string; first: number; at: number; count: number };
type Press = { tap: Tap; id: number; x: number; y: number };

/** One unresolved gesture, one short observation window. No scanning or
 * polling while idle. A response at any point ends the entire burst. */
export function watchTaps(route: () => string, emit: (event: TapEvent) => void) {
  let lastTap = -Infinity, pending: Tap | undefined, timer: number | undefined;
  let press: Press | undefined, released: WeakRef<Element> | undefined, releasedAt = -Infinity;
  const observer = new MutationObserver(records => { if (changed(records)) effect(); });
  function effect() {
    if (!pending) return;
    observer.disconnect();
    window.clearTimeout(timer);
    pending = undefined;
  }

  function begin(el: Element): Tap {
    const at = performance.now(), screen = route(), info = describe(el, screen);
    // A second activation can arrive before mutation delivery, including
    // changes which have already been reverted (e.g. a fast busy state).
    const old = pending && !changed(observer.takeRecords()) ? pending : undefined;
    const same = old && old.el === el && old.route === screen && old.control === info.control && at - old.at <= BURST_GAP;
    effect();
    const tap = { el, route: screen, ...info, at, first: same ? old.first : at, count: same ? old.count + 1 : 1 };
    if (info.check) {
      pending = tap;
      observer.observe(document.body, changes);
    }
    return tap;
  }

  function settle() {
    const tap = pending;
    if (!tap) return;
    const responded = changed(observer.takeRecords());
    effect();
    if (responded || document.hidden || route() !== tap.route || !tap.el.isConnected) return;
    const { count, control, role } = tap;
    if (count >= 3) emit({ kind: "tap_repeated", control, count, within_ms: Math.round(tap.at - tap.first) });
    else if (count === 1) emit({ kind: "tap_nothing", control, role, why: tap.disabled ? "disabled" : "no_change" });
    // Two quick taps can be a deliberate double tap.
  }

  function finish(tap: Tap) {
    lastTap = performance.now();
    emit({ kind: "tap", control: tap.control, role: tap.role });
    if (pending === tap) {
      window.clearTimeout(timer);
      timer = window.setTimeout(settle, WAIT);
    }
  }

  // Begin before the app's pointer handlers: some controls already make a
  // request then. Disabled buttons can receive pointer events but no click.
  function down(e: PointerEvent) {
    released = undefined;
    const el = targetOf(e);
    if (!el || e.button !== 0 || press || (e.pointerType && !e.isPrimary)) return cancel();
    press = { tap: begin(el), id: e.pointerId, x: e.clientX, y: e.clientY };
    if (pending) timer = window.setTimeout(effect, HOLD);
  }
  function cancel() {
    press = undefined;
    effect();
  }
  function up(e: PointerEvent) {
    if (!press || press.id !== e.pointerId) return;
    const { tap, x, y } = press;
    press = undefined;
    released = new WeakRef(tap.el);
    releasedAt = performance.now();
    if (releasedAt - tap.at >= HOLD || Math.hypot(e.clientX - x, e.clientY - y) > 10 || targetOf(e) !== tap.el) return effect();
    finish(tap);
  }
  function click(e: MouseEvent) {
    const el = targetOf(e);
    if (!el || e.button !== 0) return;
    if (released?.deref() === el && performance.now() - releasedAt < HOLD) {
      released = undefined;
      return;
    }
    // Also covers keyboard, assistive technology and click-only controls.
    finish(begin(el));
  }

  const listeners = new AbortController();
  const opts = { capture: true, passive: true, signal: listeners.signal };
  document.addEventListener("pointerdown", down, opts);
  document.addEventListener("pointerup", up, opts);
  document.addEventListener("pointercancel", cancel, opts);
  document.addEventListener("click", click, opts);
  document.addEventListener("focusin", e => {
    if (pending && e.target instanceof Element && e.target.matches("input, textarea, select, [contenteditable], [role=textbox]")) effect();
  }, opts);
  document.addEventListener("toggle", e => {
    if (pending && e.target instanceof Element && !e.target.classList.contains("release")) effect();
  }, opts);
  window.addEventListener("scroll", effect, opts);
  window.addEventListener("blur", e => { if (e.target === window) cancel(); }, opts);
  document.addEventListener("visibilitychange", cancel, opts);
  return {
    effect,
    recent: () => performance.now() - lastTap < WAIT,
    stop() {
      listeners.abort();
      cancel();
      lastTap = -Infinity;
    },
  };
}
