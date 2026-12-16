// SPDX-License-Identifier: Apache-2.0

import { Maximize, ZoomIn } from "lucide-react";
import { useCallback, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import { IconButton } from "./Button";
import { Sheet } from "./Sheet";
import { CENTER, FIT, clampView, pictureGeometry, togglePictureZoom, zoomView, type PictureView, type Point } from "./pictureZoom";
import "./pictureViewer.css";

interface Picture {
  src: string;
  alt: string;
  title?: string;
  /** A display-only point in the original image, normalized from its top left. */
  marker?: Point;
}

export function PicturePreview({ src, alt, title, buttonClassName, imageClassName }: Picture & {
  buttonClassName?: string;
  imageClassName?: string;
}) {
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" className={["picture-preview", buttonClassName].filter(Boolean).join(" ")}
      aria-label={`View picture: ${title ?? alt}`} aria-haspopup="dialog" onClick={(event) => {
        // iOS does not normally give a tapped button focus. Give Sheet an
        // opener so closing the preview returns keyboard and spoken focus.
        event.currentTarget.focus({ preventScroll: true });
        setOpen(true);
      }}>
      <img src={src} alt={alt} className={imageClassName} />
    </button>
    {open && <PictureViewerSheet open onClose={() => setOpen(false)} src={src} alt={alt} title={title} />}
  </>;
}

export function PictureViewerSheet({ open, onClose, src, alt, title, marker }: Picture & { open: boolean; onClose: () => void }) {
  return <Sheet open={open} onClose={onClose} title={title ?? alt} size="full" className="picture-viewer-sheet">
    <PictureViewer src={src} alt={alt} marker={marker} />
  </Sheet>;
}

type ViewerProps = Pick<Picture, "src" | "alt" | "marker"> & { onError?: () => void };
export function PictureViewer(props: ViewerProps) {
  return <ZoomSurface key={props.src} {...props} />;
}

const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);
const midpoint = (a: Point, b: Point): Point => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
const point = (e: { clientX: number; clientY: number }): Point => ({ x: e.clientX, y: e.clientY });
type Tap = { at: number; point: Point; type: string };
type Pinch = { view: PictureView; midpoint: Point; distance: number };
const TAP_MS = 320;
const TAP_MOVE = 10;

function ZoomSurface({ src, alt, marker, onError }: ViewerProps) {
  const ring = useRef<HTMLSpanElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const image = useRef<HTMLImageElement>(null);
  const geometry = useRef<ReturnType<typeof pictureGeometry> | null>(null);
  const view = useRef(FIT);
  const [ready, setReady] = useState(false);
  const [broken, setBroken] = useState(false);
  const [zoomed, setZoomed] = useState(false);
  const instructions = useId();
  const frame = useRef<number | null>(null);
  const pointers = useRef(new Map<number, Point>());
  const pinch = useRef<Pinch | null>(null);
  const gestureCenter = useRef(CENTER);
  const down = useRef<Tap | null>(null);
  const lastTap = useRef<Tap | null>(null);

  const apply = useCallback((next: PictureView) => {
    const wasZoomed = view.current.scale > 1;
    view.current = next;
    if (wasZoomed !== (next.scale > 1)) setZoomed(next.scale > 1);
    // Ignore intermediate pointer events faster than the display can paint.
    // Move the image and its optional ring without layout or React per frame.
    if (frame.current == null) frame.current = requestAnimationFrame(() => {
      frame.current = null;
      const { offset, scale } = view.current;
      if (image.current) image.current.style.transform = `translate(-50%, -50%) translate3d(${offset.x}px, ${offset.y}px, 0) scale(${scale})`;
      const fitted = geometry.current?.fitted;
      if (ring.current && fitted && marker) {
        const x = offset.x + (marker.x - 0.5) * fitted.width * scale;
        const y = offset.y + (marker.y - 0.5) * fitted.height * scale;
        ring.current.style.transform = `translate(-50%, -50%) translate3d(${x}px, ${y}px, 0)`;
        ring.current.style.visibility = "visible";
      }
    });
  }, [marker]);

  useLayoutEffect(() => () => {
    if (frame.current != null) cancelAnimationFrame(frame.current);
    frame.current = null;
  }, [apply]);

  const measure = useCallback(() => {
    const box = stage.current;
    const img = image.current;
    if (!box || !img || !img.naturalWidth || !img.naturalHeight) return;
    const rect = box.getBoundingClientRect();
    if (!rect.width || !rect.height) return;
    // Clear the tap sequence if the viewport moves during a resize. Keep the
    // current zoom, subject to the new bounds (for example after rotation).
    lastTap.current = null;
    geometry.current = pictureGeometry(rect, { width: img.naturalWidth, height: img.naturalHeight }, window.devicePixelRatio || 1);
    gestureCenter.current = boxCenter(rect);
    const { fitted } = geometry.current;
    img.style.width = `${fitted.width}px`;
    img.style.height = `${fitted.height}px`;
    apply(clampView(view.current, geometry.current));
    pinch.current = startPinch(pointers.current, view.current);
    setReady(true);
  }, [apply]);

  useLayoutEffect(() => {
    const box = stage.current;
    if (!box) return;
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(box);
    // React's wheel listener is passive, so it cannot keep Ctrl + scroll from
    // zooming the app chrome instead of the image.
    const wheel = (e: WheelEvent) => {
      const g = geometry.current;
      if (!e.ctrlKey || !g) return;
      e.preventDefault();
      const units = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? g.viewport.height : 1;
      const factor = Math.exp(Math.max(-2, Math.min(2, -e.deltaY * units / 250)));
      apply(zoomView(view.current, g, factor, relative(point(e), boxCenter(box.getBoundingClientRect()))));
    };
    box.addEventListener("wheel", wheel, { passive: false });
    return () => { observer?.disconnect(); box.removeEventListener("wheel", wheel); };
  }, [apply, measure]);

  function pointerDown(e: PointerEvent<HTMLDivElement>) {
    const active = pointers.current;
    if (!geometry.current || e.button !== 0 || active.size >= 2) return;
    if (!active.size) {
      gestureCenter.current = boxCenter(e.currentTarget.getBoundingClientRect());
      down.current = { at: e.timeStamp, point: point(e), type: e.pointerType };
    } else {
      down.current = null;
      lastTap.current = null;
    }
    active.set(e.pointerId, point(e));
    pinch.current = startPinch(active, view.current);
    // An ignored third pointer already has native implicit capture on touch
    // devices but is not part of the pinch.
    if (e.nativeEvent.isTrusted) e.currentTarget.setPointerCapture(e.pointerId);
  }

  function pointerMove(e: PointerEvent<HTMLDivElement>) {
    const active = pointers.current;
    const previous = active.get(e.pointerId);
    const g = geometry.current;
    if (!g || !previous) return;
    const next = point(e);
    active.set(e.pointerId, next);
    const center = gestureCenter.current;
    const start = pinch.current;
    if (start) {
      const points = active.values();
      const a = points.next().value;
      const b = points.next().value;
      if (!a || !b) return;
      apply(zoomView(start.view, g, Math.max(1, distance(a, b)) / start.distance,
        relative(start.midpoint, center), relative(midpoint(a, b), center)));
    } else {
      if (down.current && distance(down.current.point, next) > TAP_MOVE) {
        down.current = null;
        lastTap.current = null;
      }
      if (view.current.scale > 1) apply(zoomView(view.current, g, 1, previous, next));
    }
  }

  function pointerEnd(e: PointerEvent<HTMLDivElement>, cancelled: boolean) {
    if (!pointers.current.delete(e.pointerId)) return;
    pinch.current = null;
    const tap = down.current;
    down.current = null;
    const g = geometry.current;
    const at = point(e);
    if (cancelled || !tap || !g || e.timeStamp - tap.at > TAP_MS || distance(tap.point, at) > TAP_MOVE) {
      lastTap.current = null;
      return;
    }
    const previous = lastTap.current;
    if (previous && e.pointerType === previous.type && e.timeStamp - previous.at <= TAP_MS && distance(at, previous.point) <= 28) {
      lastTap.current = null;
      apply(togglePictureZoom(view.current, g, relative(at, gestureCenter.current)));
    } else {
      lastTap.current = { at: e.timeStamp, point: at, type: e.pointerType };
    }
  }

  function keyboard(e: KeyboardEvent<HTMLDivElement>) {
    const g = geometry.current;
    if (!g || e.altKey || e.ctrlKey || e.metaKey) return;
    let next: PictureView;
    const current = view.current;
    switch (e.key) {
      case "+": case "=": next = zoomView(current, g, 1.5, CENTER); break;
      case "-": next = zoomView(current, g, 1 / 1.5, CENTER); break;
      case "0": next = FIT; break;
      case "ArrowLeft": next = zoomView(current, g, 1, CENTER, { x: 48, y: 0 }); break;
      case "ArrowRight": next = zoomView(current, g, 1, CENTER, { x: -48, y: 0 }); break;
      case "ArrowUp": next = zoomView(current, g, 1, CENTER, { x: 0, y: 48 }); break;
      case "ArrowDown": next = zoomView(current, g, 1, CENTER, { x: 0, y: -48 }); break;
      default: return;
    }
    e.preventDefault();
    apply(next);
  }

  return <div className="picture-viewer" onKeyDown={keyboard}>
    <div ref={stage} className="picture-viewer__surface" data-zoomed={zoomed}
      role="group" aria-label="Picture zoom" aria-describedby={instructions} tabIndex={ready && !broken ? 0 : undefined}
      onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={(e) => pointerEnd(e, false)}
      onPointerCancel={(e) => pointerEnd(e, true)} onLostPointerCapture={(e) => pointerEnd(e, true)}>
      <span id={instructions} className="visually-hidden">Pinch or double-tap to zoom. With a keyboard, use plus and minus to zoom, zero to fit, and the arrow keys to pan.</span>
      {!broken && <img ref={image} src={src} alt={alt} className="picture-viewer__image" data-ready={ready} draggable={false}
        onLoad={measure} onError={() => { setBroken(true); geometry.current = null; onError?.(); }} />}
      {marker && !broken && <span ref={ring} aria-hidden className="picture-ring" />}
      {broken && <p className="fine" role="status">Ophio can’t show this picture.</p>}
    </div>
    {ready && !broken && <IconButton className="picture-viewer__control" icon={zoomed ? Maximize : ZoomIn}
      label={zoomed ? "Fit to the screen" : "Zoom in"} variant="tonal"
      onClick={() => {
        lastTap.current = null;
        if (geometry.current) apply(togglePictureZoom(view.current, geometry.current));
      }} />}
  </div>;
}

function startPinch(active: Map<number, Point>, view: PictureView): Pinch | null {
  if (active.size !== 2) return null;
  const [a, b] = active.values();
  if (!a || !b) return null;
  return { view, midpoint: midpoint(a, b), distance: Math.max(1, distance(a, b)) };
}

function boxCenter(rect: DOMRect): Point {
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
}

function relative(at: Point, center: Point): Point {
  return { x: at.x - center.x, y: at.y - center.y };
}
