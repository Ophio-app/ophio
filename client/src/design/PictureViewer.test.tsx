// SPDX-License-Identifier: Apache-2.0

import { cleanup, createEvent, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { PicturePreview, PictureViewer, type PicturePages } from "./PictureViewer";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function renderPicture(pages?: PicturePages) {
  render(<PictureViewer src="blob:still" alt="Detail" pages={pages} />);
  const surface = screen.getByRole("group", { name: "Picture zoom" });
  const picture = screen.getByAltText<HTMLImageElement>("Detail");
  vi.spyOn(surface, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 30, 400, 300));
  Object.defineProperties(picture, { naturalWidth: { value: 1600 }, naturalHeight: { value: 1200 } });
  fireEvent.load(picture);
  return { surface, picture };
}

const painted = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));

it("gives a non-gesture zoom and reset, plus keyboard steps and pan", async () => {
  const { surface, picture } = renderPicture();
  fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
  fireEvent.keyDown(surface, { key: "ArrowRight" });
  await painted();
  expect(picture.style.transform).toContain("translate3d(-48px, 0px, 0) scale(2.5)");
  fireEvent.keyDown(surface, { key: "-" });
  await painted();
  expect(Number(picture.style.transform.match(/scale\(([^)]+)\)/)?.[1])).toBeCloseTo(2.5 / 1.5);
  fireEvent.click(screen.getByRole("button", { name: "Fit to the screen" }));
  await painted();
  expect(picture.style.transform).toContain("translate3d(0px, 0px, 0) scale(1)");
  fireEvent.keyDown(surface, { key: "+" });
  expect(screen.getByRole("button", { name: "Fit to the screen" })).toBeTruthy();
  fireEvent.keyDown(surface, { key: "0" });
  expect(screen.getByRole("button", { name: "Zoom in" })).toBeTruthy();
});

it("pinches, clamps a drag, and treats a new double-tap as reset rather than a pinch ending", async () => {
  const onSelect = vi.fn();
  const { surface, picture } = renderPicture({ index: 1, count: 3, onSelect });
  const touch = (id: number, x: number) => ({ pointerId: id, pointerType: "touch", clientX: x, clientY: 180, button: 0 });
  fireEvent.pointerDown(surface, touch(1, 170));
  fireEvent.pointerDown(surface, touch(2, 270));
  fireEvent.pointerMove(surface, touch(1, 120));
  fireEvent.pointerMove(surface, touch(2, 320));
  fireEvent.pointerUp(surface, touch(2, 320));
  fireEvent.pointerMove(surface, touch(1, 600));
  fireEvent.pointerUp(surface, touch(1, 600));
  await painted();
  expect(picture.style.transform).toContain("translate3d(200px, 0px, 0) scale(2)");
  const tap = () => {
    fireEvent.pointerDown(surface, touch(3, 240));
    fireEvent.pointerUp(surface, touch(3, 240));
  };
  tap();
  expect(screen.getByRole("button", { name: "Fit to the screen" })).toBeTruthy();
  tap();
  expect(screen.getByRole("button", { name: "Zoom in" })).toBeTruthy();
  tap(); tap();
  await painted();
  expect(picture.style.transform).toContain("translate3d(-30px, 0px, 0) scale(2.5)");
  expect(onSelect).not.toHaveBeenCalled();
});

const finger = (clientX: number, clientY = 150, pointerId = 1) => ({ pointerId, pointerType: "touch", clientX, clientY, button: 0 });

it("pages only on intentional horizontal movement at fit and clears the drag on interruption", () => {
  const onSelect = vi.fn();
  const { surface } = renderPicture({ index: 1, count: 3, onSelect });
  Object.defineProperty(surface, "clientWidth", { value: 400 });
  expect(screen.getByText("2 of 3")).toBeTruthy();
  const offset = () => surface.style.getPropertyValue("--picture-drag");
  for (const end of [fireEvent.pointerCancel, fireEvent.lostPointerCapture]) {
    fireEvent.pointerDown(surface, finger(250));
    fireEvent.pointerMove(surface, finger(80));
    expect(parseFloat(offset())).toBeLessThan(-100);
    end(surface, finger(80));
    expect(offset()).toBe("");
    fireEvent.pointerUp(surface, finger(80));
  }
  for (const [x, y] of [[225, 155], [200, 50], [150, 250]] as const) {
    fireEvent.pointerDown(surface, finger(250));
    fireEvent.pointerMove(surface, finger(x, y));
    fireEvent.pointerUp(surface, finger(x, y));
  }
  fireEvent.pointerDown(surface, finger(250));
  fireEvent.pointerMove(surface, finger(140));
  fireEvent.pointerDown(surface, finger(270, 150, 2));
  expect(offset()).toBe("");
  fireEvent.pointerUp(surface, finger(270, 150, 2));
  fireEvent.pointerUp(surface, finger(40));
  expect(onSelect).not.toHaveBeenCalled();
  fireEvent.pointerDown(surface, finger(250));
  fireEvent.pointerMove(surface, finger(80));
  fireEvent.pointerUp(surface, finger(80));
  fireEvent.pointerDown(surface, finger(80));
  fireEvent.pointerUp(surface, finger(250));
  fireEvent.keyDown(surface, { key: "ArrowRight" });
  expect(onSelect.mock.calls).toEqual([[2], [0], [2]]);
  fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
  fireEvent.pointerDown(surface, finger(250));
  fireEvent.pointerMove(surface, finger(80));
  fireEvent.pointerUp(surface, finger(80));
  fireEvent.keyDown(surface, { key: "ArrowLeft" });
  expect(onSelect).toHaveBeenCalledTimes(3);
});

it("accepts a short flick, not a slow nudge, and doesn't open a preview after dragging", () => {
  const onSelect = vi.fn(), onOpen = vi.fn();
  render(<PicturePreview src="blob:a" alt="Sample" onOpen={onOpen} pages={{ index: 0, count: 2, onSelect }} />);
  const button = screen.getByRole("button", { name: "View picture: Sample" });
  for (const duration of [300, 45]) {
    const down = createEvent.pointerDown(button, finger(200));
    const up = createEvent.pointerUp(button, finger(160));
    Object.defineProperty(up, "timeStamp", { value: down.timeStamp + duration });
    fireEvent(button, down);
    fireEvent.pointerMove(button, finger(160));
    fireEvent(button, up);
    fireEvent.click(button, { detail: 1 });
  }
  expect(onSelect.mock.calls).toEqual([[1]]);
  expect(onOpen).not.toHaveBeenCalled();
  fireEvent.click(button, { detail: 0 });
  expect(onOpen).toHaveBeenCalledOnce();
});

it("allows navigation around unavailable pictures without wrapping, and leaves single pictures alone", () => {
  const onSelect = vi.fn();
  const view = (index: number, count = 2) => <PictureViewer src={undefined} alt="Sample" fallback={<p>Not available</p>}
    pages={{ index, count, onSelect }} />;
  const { rerender } = render(view(0));
  const surface = screen.getByRole("group", { name: "Picture zoom" });
  expect(screen.getByText("Not available")).toBeTruthy();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Previous picture" }).disabled).toBe(true);
  fireEvent.pointerDown(surface, finger(80));
  fireEvent.pointerMove(surface, finger(280));
  expect(parseFloat(surface.style.getPropertyValue("--picture-drag"))).toBeLessThanOrEqual(26);
  fireEvent.pointerUp(surface, finger(280));
  fireEvent.pointerDown(surface, finger(280));
  fireEvent.pointerUp(surface, finger(60));
  rerender(view(1));
  fireEvent.keyDown(surface, { key: "ArrowRight" });
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Next picture" }).disabled).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "Previous picture" }));
  expect(onSelect.mock.calls).toEqual([[1], [0]]);
  rerender(view(0, 1));
  expect(screen.queryByRole("button", { name: "Next picture" })).toBeNull();
});
