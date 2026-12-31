// SPDX-License-Identifier: Apache-2.0

import { ChevronLeft, ChevronRight, Maximize, ZoomIn } from "lucide-react";
import { usePictureSwipe, type PicturePages } from "./pictureSwipe";
export type { PicturePages } from "./pictureSwipe";
import { createContext, useCallback, useContext, useEffectEvent, useId, useMemo, useLayoutEffect, useRef, useState, type PointerEvent, type ReactNode } from "react";
import { IconButton } from "./Button";
import { Sheet } from "./Sheet";
import { CENTER, FIT, clampView, pictureGeometry, togglePictureZoom, zoomView, type PictureView, type Point } from "./pictureZoom";
import "./pictureViewer.css";

interface Picture {
  src: string;
  alt: string;
  title?: string;
  /** An action supplied by the viewer, never by the picture itself. */
  action?: ReactNode;
  /** A display-only point in the original image, normalized from its top left. */
  marker?: Point;
}

interface Entry extends Picture { button: HTMLButtonElement }
interface Group {
  register: (key: string, entry: Entry) => () => void;
  open: (key: string) => void;
}
const Collection = createContext<Group | null>(null);

/** For lists that already display each picture. Borrow the live previews only
 * while mounted, in list order. Browsing mustn't select an editing source,
 * fetch another copy, or include a picture outside this particular list. */
export function PictureGroup({ order, children }: { order: string[]; children: ReactNode }) {
  const [selected, select] = useState<string | null>(null);
  const entries = useRef(new Map<string, Entry>());
  const [, refresh] = useState(0);
  const changed = useEffectEvent(() => { if (selected !== null) refresh(n => n + 1); });
  const register = useCallback((key: string, entry: Entry) => {
    entries.current.set(key, entry);
    changed();
    return () => {
      entries.current.delete(key);
      changed();
    };
  }, []);
  const origin = useRef("");
  const group = useMemo(() => ({ register, open(key: string) {
    origin.current = key;
    select(key);
  } }), [register]);
  const picked = selected === null ? undefined : entries.current.get(selected);
  const keys = picked ? order.filter(key => entries.current.has(key)) : [];
  const index = selected === null ? -1 : keys.indexOf(selected);
  useLayoutEffect(() => {
    if (selected !== null && index === -1) select(null);
  }, [selected, index]);
  return <Collection.Provider value={group}>
    {children}
    {picked && index !== -1 && <PictureViewerSheet open src={picked.src} alt={picked.alt} title={picked.title}
      action={picked.action} pages={{ index, count: keys.length, onSelect: next => select(keys[next]!) }}
      onClose={() => {
        select(null);
        // Sheet restores the opener. If the person paged to another card,
        // return them to that picture and its own actions instead.
        requestAnimationFrame(() => {
          if (picked.button.isConnected && !picked.button.closest("[inert]") &&
              (document.activeElement === document.body || entries.current.get(origin.current)?.button === document.activeElement)) {
            picked.button.focus({ preventScroll: true });
            picked.button.scrollIntoView?.({ block: "nearest", inline: "nearest" });
          }
        });
      }} />}
  </Collection.Provider>;
}

function useGroupedPicture(key: string | undefined, { src, alt, title, action }: Picture) {
  const group = useContext(Collection);
  const button = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (group && key !== undefined && button.current) {
      return group.register(key, { src, alt, title, action, button: button.current });
    }
  }, [group, key, src, alt, title, action]);
  return { button, open: group && key !== undefined ? () => group.open(key) : undefined };
}

export function PicturePreview({ src, alt, title, action, buttonClassName, imageClassName, pages, onOpen, pictureKey }: Picture & {
  buttonClassName?: string;
  imageClassName?: string;
  pages?: PicturePages;
  /** A collection can keep the viewer mounted while its card changes. */
  onOpen?: () => void;
  pictureKey?: string;
}) {
  const [open, setOpen] = useState(false);
  const swipe = usePictureSwipe(pages);
  const grouped = useGroupedPicture(pictureKey, { src, alt, title, action });
  return <>
    <button type="button" ref={grouped.button} className={["picture-preview", buttonClassName].filter(Boolean).join(" ")}
      data-paged={pages && pages.count > 1 || undefined}
      onPointerDown={e => swipe.start(e)} onPointerMove={swipe.move} onPointerUp={e => swipe.finish(e, false)}
      onPointerCancel={e => swipe.finish(e, true)} onLostPointerCapture={e => swipe.finish(e, true)}
      aria-label={`View picture: ${title ?? alt}`} aria-haspopup="dialog" onClick={(event) => {
        if (swipe.suppressClick.current && event.detail) return;
        // iOS does not normally give a tapped button focus. Give Sheet an
        // opener so closing the preview returns keyboard and spoken focus.
        event.currentTarget.focus({ preventScroll: true });
        if (onOpen) onOpen();
        else if (grouped.open) grouped.open();
        else setOpen(true);
      }}>
      <img src={src} alt={alt} className={imageClassName} draggable={false} />
    </button>
    {open && <PictureViewerSheet open onClose={() => setOpen(false)} src={src} alt={alt} title={title} action={action} pages={pages} />}
  </>;
}

type ViewerProps = Pick<Picture, "alt" | "marker"> & {
  src: string | undefined;
  fallback?: ReactNode;
  pages?: PicturePages;
  onError?: () => void;
};

export function PictureViewerSheet({ open, onClose, title, action, ...viewer }: ViewerProps & Pick<Picture, "title" | "action"> & {
  open: boolean; onClose: () => void;
}) {
  const name = title ?? viewer.alt;
  return <Sheet open={open} onClose={onClose} title={<span title={name}>{name}</span>} leading={action} size="full" className="picture-viewer-sheet">
    <PictureViewer {...viewer} />
  </Sheet>;
}

export function PictureViewer({ pages, ...props }: ViewerProps) {
  const group = useRef<HTMLDivElement>(null);
  const [quiet, setQuiet] = useState(false);
  const album = pages && pages.count > 1 ? {
    ...pages,
    onSelect(index: number) {
      // The old surface and focused end button can disappear or become disabled.
      group.current?.focus({ preventScroll: true });
      pages.onSelect(index);
    },
  } : undefined;
  return <div className="picture-viewer" ref={group} tabIndex={album ? -1 : undefined}
    data-quiet={album && quiet && !!props.src || undefined} onFocus={e => {
      if (e.target instanceof HTMLButtonElement) setQuiet(false);
    }}>
    <ZoomSurface key={props.src} {...props} pages={album} onTap={album ? () => setQuiet(v => !v) : undefined}
      onError={() => { setQuiet(false); props.onError?.(); }} />
    {album && <div className="picture-viewer__pages">
      <IconButton icon={ChevronLeft} label="Previous picture" disabled={album.index === 0} onClick={() => album.onSelect(album.index - 1)} />
      <span className="num" role="status" aria-atomic="true">{album.index + 1} of {album.count}</span>
      <IconButton icon={ChevronRight} label="Next picture" disabled={album.index === album.count - 1} onClick={() => album.onSelect(album.index + 1)} />
    </div>}
  </div>;
}

const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);
const midpoint = (a: Point, b: Point): Point => ({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 });
const point = (e: { clientX: number; clientY: number }): Point => ({ x: e.clientX, y: e.clientY });
type Tap = { at: number; point: Point; type: string };
type Pinch = { view: PictureView; midpoint: Point; distance: number };
const TAP_MS = 320;
const TAP_MOVE = 10;

function ZoomSurface({ src, alt, marker, onError, pages, fallback, onTap }: ViewerProps & { onTap?: () => void }) {
  const swipe = usePictureSwipe(pages);
  const tapTimer = useRef<number | undefined>(undefined);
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
    window.clearTimeout(tapTimer.current);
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
    if (e.button !== 0 || active.size >= 2 || (e.target instanceof Element && e.target.closest("button, a"))) return;
    window.clearTimeout(tapTimer.current);
    swipe.start(e, !active.size && view.current.scale === 1);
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
    if (e.nativeEvent.isTrusted && !e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.setPointerCapture(e.pointerId);
  }

  function pointerMove(e: PointerEvent<HTMLDivElement>) {
    const active = pointers.current;
    const previous = active.get(e.pointerId);
    const g = geometry.current;
    if (!previous) return;
    swipe.move(e);
    if (!g) return;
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
    swipe.finish(e, cancelled || view.current.scale > 1);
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
      // Wait out the double tap before hiding the controls.
      if (onTap) tapTimer.current = window.setTimeout(onTap, TAP_MS);
    }
  }

  const keyboard = useEffectEvent((e: KeyboardEvent) => {
    if (e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey) return;
    if (pages && view.current.scale === 1 && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      if (e.shiftKey) return;
      e.preventDefault();
      const next = pages.index + (e.key === "ArrowRight" ? 1 : -1);
      if (next >= 0 && next < pages.count) pages.onSelect(next);
      return;
    }
    const g = geometry.current;
    if (!g) return;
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
  });

  // Sheets initially focus their heading. Handle zoom and paging both there
  // and in the viewer, but never in another dialog or its safety controls.
  useLayoutEffect(() => {
    const root = stage.current?.closest(".picture-viewer");
    if (!(root instanceof HTMLElement)) return;
    const dialog = root.closest("dialog");
    const target: HTMLElement = dialog ?? root;
    const key = (e: KeyboardEvent) => {
      if (e.target instanceof Element && e.target.closest("dialog") === dialog &&
          (root.contains(e.target) || e.target.closest(".sheet__title"))) keyboard(e);
    };
    target.addEventListener("keydown", key);
    return () => target.removeEventListener("keydown", key);
  }, []);

  return <>
    <div ref={stage} className="picture-viewer__surface" data-zoomed={zoomed}
      role="group" aria-label="Picture zoom" aria-describedby={instructions} tabIndex={ready && !broken ? 0 : undefined}
      onPointerDown={pointerDown} onPointerMove={pointerMove} onPointerUp={(e) => pointerEnd(e, false)}
      onPointerCancel={(e) => pointerEnd(e, true)} onLostPointerCapture={(e) => pointerEnd(e, true)}>
      <span id={instructions} className="visually-hidden">{pages && "Swipe left or right or use the arrow keys to change pictures. "}Pinch or double-tap to zoom. With a keyboard, use plus and minus to zoom, zero to fit, and the arrow keys to pan.</span>
      {!src && <div className="picture-viewer__fallback">{fallback}</div>}
      {src && !broken && <img ref={image} src={src} alt={alt} className="picture-viewer__image" data-ready={ready} draggable={false}
        onLoad={measure} onError={() => { setBroken(true); geometry.current = null; onError?.(); }} />}
      {src && marker && !broken && <span ref={ring} aria-hidden className="picture-ring" />}
      {broken && <p className="fine" role="status">Ophio can’t show this picture.</p>}
    </div>
    {ready && !broken && <IconButton className="picture-viewer__control" icon={zoomed ? Maximize : ZoomIn}
      label={zoomed ? "Fit to the screen" : "Zoom in"} variant="tonal"
      onClick={() => {
        window.clearTimeout(tapTimer.current);
        lastTap.current = null;
        if (geometry.current) apply(togglePictureZoom(view.current, geometry.current));
      }} />}
  </>;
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
