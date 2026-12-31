// SPDX-License-Identifier: Apache-2.0
import type { Signal } from "./delivery";

/** The composer is the only field observed, and only its length, not value.
 * Programmatic clears (including successful sends) are not input events. */
export class Draft {
  #field?: HTMLTextAreaElement;
  #length = 0;
  constructor(private emit: (signal: Signal) => void) {}
  changed(target: EventTarget | null): void {
    if (!(target instanceof HTMLTextAreaElement) || !target.closest(".composer__field")) return;
    if (target === this.#field && this.#length && !target.textLength) {
      this.emit({ kind: "draft_dropped", length: this.#length });
    }
    this.#length = target.textLength;
    this.#field = this.#length ? target : undefined;
  }
  leave(): void {
    const length = this.#field?.textLength;
    if (length) this.emit({ kind: "draft_dropped", length });
    this.reset();
  }
  reset(): void { this.#field = undefined; this.#length = 0; }
}

/** Browser timers also stop when the app goes to sleep. Only report stalls
 * between consecutive ticks in the foreground, never across that boundary. */
export class Responsiveness {
  #last = 0;
  #scan = 0;
  #idle?: number;
  #waiting = new Map<Element, { start: number; what: "busy" | "loading" | "progress" }>();
  constructor(private emit: (signal: Signal) => void) {}
  reset(): void {
    if (this.#idle !== undefined) window.cancelIdleCallback(this.#idle);
    this.#idle = undefined;
    this.#last = 0; this.#scan = 0; this.#waiting.clear();
  }
  tick(now: number): void {
    if (this.#last && now - this.#last >= 500) this.emit({ kind: "frozen", ms: now - this.#last });
    this.#last = now;
    if (now - this.#scan < 400 || this.#idle !== undefined) return;
    this.#scan = now;
    if (typeof window.requestIdleCallback === "function") {
      this.#idle = window.requestIdleCallback(() => {
        this.#idle = undefined;
        try { if (!document.hidden) this.#sample(Math.round(performance.now())); } catch { /* Optional sample. */ }
      }, { timeout: 500 });
    } else this.#sample(now);
  }
  #sample(now: number): void {
    const seen = new Set(document.querySelectorAll('.screen__loading, .stateline__spinner, [aria-busy="true"], progress:not([value])'));
    for (const el of seen) {
      if (el.closest('[hidden], [inert], [aria-hidden="true"]:not(.stateline__spinner)') ||
          el.checkVisibility?.({ visibilityProperty: true }) === false) { seen.delete(el); continue; }
      if (!this.#waiting.has(el)) this.#waiting.set(el, { start: now,
        what: el.matches("progress") ? "progress" : el.matches(".stateline__spinner,.screen__loading") ? "loading" : "busy" });
    }
    for (const [el, wait] of this.#waiting) if (!seen.has(el)) {
      this.#finish(wait, now);
      this.#waiting.delete(el);
    }
  }
  leave(now: number): void {
    for (const wait of this.#waiting.values()) this.#finish(wait, now);
    this.reset();
  }
  #finish(wait: { start: number; what: "busy" | "loading" | "progress" }, now: number): void {
    const ms = now - wait.start;
    if (ms > 1000) this.emit({ kind: "wait", what: wait.what, ms });
  }
}
