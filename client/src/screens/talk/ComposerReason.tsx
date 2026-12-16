// SPDX-License-Identifier: Apache-2.0
import { useId, useLayoutEffect, useRef, useState, type ComponentProps, type Ref } from "react";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";

/** Limit the visible lines, not the live region's text or the diagnostic. */
export function ComposerReason({ text, className, status, anchor }: {
  text: string;
  className?: string;
  status?: boolean;
  anchor?: Ref<HTMLDivElement>;
}) {
  const id = useId();
  const paragraph = useRef<HTMLParagraphElement>(null);
  // Unfolding belongs to the reason it was asked for: a new reason starts
  // folded, so a short one never offers "Show less".
  const [expandedFor, setExpandedFor] = useState<string | null>(null);
  const expanded = expandedFor === text;
  const [clipped, setClipped] = useState(false);
  useLayoutEffect(() => {
    const el = paragraph.current;
    if (!el || expanded) return;
    let disposed = false;
    const check = () => {
      if (!disposed) setClipped(el.scrollHeight > el.clientHeight);
    };
    const resize = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(check);
    resize?.observe(el);
    void document.fonts?.ready.then(check);
    check();
    return () => { disposed = true; resize?.disconnect(); };
  }, [expanded, text]);

  return <div ref={anchor} className={className}>
    <p ref={paragraph} id={id} role={status ? "status" : undefined}
      className={`composer__reason${expanded ? "" : " is-clamped"}`}>{text}</p>
    {(clipped || expanded) && <Button size="sm" variant="quiet" className="composer__reason-toggle"
      aria-controls={id} aria-expanded={expanded} onClick={() => setExpandedFor(expanded ? null : text)}>
      {expanded ? "Show less" : "Show more"}
    </Button>}
  </div>;
}

/** Use the full string for reporting too, even when it is clamped in the UI. */
export function ComposerNotice(props: Omit<ComponentProps<typeof Notice>, "children" | "renderMessage"> & { children: string }) {
  return <Notice {...props} renderMessage={text => <ComposerReason text={text} />} />;
}
