// SPDX-License-Identifier: Apache-2.0

export type Point = { x: number; y: number };
export type Size = { width: number; height: number };
export type PictureView = { scale: number; offset: Point };

export const CENTER: Point = { x: 0, y: 0 };
export const FIT: PictureView = { scale: 1, offset: CENTER };

export function pictureGeometry(viewport: Size, natural: Size, pixelRatio: number) {
  const fit = Math.min(viewport.width / natural.width, viewport.height / natural.height, 1);
  return {
    viewport,
    fitted: { width: natural.width * fit, height: natural.height * fit },
    // At least six times fit, and never too little to see every source pixel
    // on its own display pixel (especially for screenshots of large desktops).
    maxScale: Math.max(6, 1 / (fit * pixelRatio)),
  };
}

type Geometry = ReturnType<typeof pictureGeometry>;
const clamp = (n: number, min: number, max: number) => Math.min(max, Math.max(min, n));

// All coordinates are relative to the center of the viewport. A dimension
// smaller than the viewport stays centered; larger ones fill it at every pan.
export function clampView(view: PictureView, geometry: Geometry): PictureView {
  const scale = clamp(view.scale, 1, geometry.maxScale);
  if (scale === 1) return FIT;
  const { fitted, viewport } = geometry;
  const x = Math.max(0, (fitted.width * scale - viewport.width) / 2);
  const y = Math.max(0, (fitted.height * scale - viewport.height) / 2);
  return { scale, offset: { x: clamp(view.offset.x, -x, x), y: clamp(view.offset.y, -y, y) } };
}

// The image point under `from` lands at `to`, unless an edge prevents it.
// Equal anchors zoom in place; distinct anchors also pan (including at max).
export function zoomView(view: PictureView, geometry: Geometry, factor: number, from: Point, to = from): PictureView {
  const scale = clamp(view.scale * factor, 1, geometry.maxScale);
  const ratio = scale / view.scale;
  return clampView({ scale, offset: {
    x: to.x - (from.x - view.offset.x) * ratio,
    y: to.y - (from.y - view.offset.y) * ratio,
  } }, geometry);
}

export function togglePictureZoom(view: PictureView, geometry: Geometry, anchor = CENTER): PictureView {
  return view.scale > 1 ? FIT : zoomView(view, geometry, 2.5, anchor);
}
