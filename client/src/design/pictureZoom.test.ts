// SPDX-License-Identifier: Apache-2.0

import { describe, expect, it } from "vitest";
import { CENTER, FIT, clampView, pictureGeometry, togglePictureZoom, zoomView } from "./pictureZoom";

const wide = pictureGeometry({ width: 400, height: 400 }, { width: 800, height: 400 }, 2);
const at = (x: number, y: number) => ({ x, y });

describe("picture zoom geometry", () => {
  it("fits without cropping or enlarging a small original", () => {
    expect(wide.fitted).toEqual({ width: 400, height: 200 });
    expect(pictureGeometry(wide.viewport, { width: 30, height: 300 }, 2).fitted).toEqual({ width: 30, height: 300 });
  });

  it("limits zoom, but makes every source pixel visible on huge pictures", () => {
    const large = pictureGeometry({ width: 300, height: 450 }, { width: 6000, height: 3000 }, 2);
    expect(large.maxScale).toBe(10);
    const huge = zoomView(FIT, large, 100, CENTER);
    expect(huge.scale).toBe(10);
    expect(zoomView(huge, large, 0.01, at(50, 50))).toEqual(FIT);
  });

  it("clamps pan independently and centers an axis that still fits", () => {
    expect(clampView({ scale: 1.5, offset: at(-800, 900) }, wide)).toEqual({ scale: 1.5, offset: at(-100, 0) });
    expect(clampView({ scale: 3, offset: at(800, -900) }, wide)).toEqual({ scale: 3, offset: at(400, -100) });
    expect(clampView({ scale: 1, offset: at(150, 100) }, wide)).toEqual(FIT);
  });

  it("keeps the same picture point under a moving pinch midpoint", () => {
    const start = { scale: 2, offset: at(-40, 0) };
    const from = at(28, 12);
    const to = at(37, -55);
    const end = zoomView(start, wide, 2, from, to);
    expect(end.scale).toBe(4);
    expect((from.x - start.offset.x) / start.scale).toBe((to.x - end.offset.x) / end.scale);
    expect((from.y - start.offset.y) / start.scale).toBe((to.y - end.offset.y) / end.scale);
  });

  it("double-taps at the point of interest and toggles back to fit", () => {
    const anchor = at(60, 25);
    const zoomed = togglePictureZoom(FIT, wide, anchor);
    expect(zoomed).toEqual({ scale: 2.5, offset: at(-90, -37.5) });
    expect(togglePictureZoom(zoomed, wide, anchor)).toEqual(FIT);
  });
});
