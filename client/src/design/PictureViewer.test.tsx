// SPDX-License-Identifier: Apache-2.0

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { PictureViewer } from "./PictureViewer";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

function renderPicture() {
  render(<PictureViewer src="blob:still" alt="Detail" />);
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
  const { surface, picture } = renderPicture();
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
});
