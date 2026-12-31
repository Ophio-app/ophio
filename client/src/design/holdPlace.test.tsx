// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useHoldPlace } from "./holdPlace";

let changed: (() => void)[] = [];
/** Where each card is in the scrolling content. */
let place: Record<string, number> = {};

beforeEach(() => {
  changed = [];
  place = { a: 200, b: 300 };
  vi.stubGlobal("ResizeObserver", class {
    constructor(run: () => void) { changed.push(run); }
    observe() {}
    disconnect() {}
  });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    const scroller = this.closest<HTMLElement>(".screen__body")!;
    return this === scroller ? new DOMRect(0, 0, 400, 600) : new DOMRect(0, place[this.id]! - scroller.scrollTop, 400, 90);
  });
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

function Card({ id, on = true }: { id: string; on?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  useHoldPlace(ref, on);
  return <div id={id} ref={ref} />;
}
const show = (...cards: React.ReactNode[]) =>
  render(<div className="screen__body"><div>{cards}</div></div>).container.querySelector<HTMLElement>(".screen__body")!;
const move = (by: number) => { for (const id in place) place[id]! += by; for (const run of changed) run(); };

it("keeps an open card where it is when something arrives above it", () => {
  const scroller = show(<Card key="a" id="a" />);
  move(80);
  expect(scroller.scrollTop).toBe(80);
  move(-80);
  expect(scroller.scrollTop).toBe(0);
});

it("makes up for one move once, however many cards are open", () => {
  const scroller = show(<Card key="a" id="a" />, <Card key="b" id="b" />);
  move(80);
  expect(scroller.scrollTop).toBe(80);
});

it("leaves alone what the person just moved, a closed card, and one below the screen", () => {
  const touched = show(<Card key="a" id="a" />);
  fireEvent.pointerDown(touched);
  move(80);
  expect(touched.scrollTop).toBe(0);
  cleanup(); changed = [];
  const closed = show(<Card key="a" id="a" on={false} />);
  move(80);
  expect(closed.scrollTop).toBe(0);
  cleanup(); changed = [];
  place = { a: 900 };
  const below = show(<Card key="a" id="a" />);
  move(80);
  expect(below.scrollTop).toBe(0);
});

it("never lets what the person's own tap set going push it off the top", () => {
  const scroller = show(<Card key="a" id="a" />);
  scroller.scrollTop = 150;
  fireEvent.pointerDown(scroller);
  move(-20);
  expect(scroller.scrollTop).toBe(150);
  move(-60);
  // It was 30 from the top and would now be 30 above it.
  expect(place.a! - scroller.scrollTop).toBe(0);
});
