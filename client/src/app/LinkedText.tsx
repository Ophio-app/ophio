// SPDX-License-Identifier: Apache-2.0

import { Fragment } from "react";
import { isExternalUrl } from "../host/externalUrl";
import { useOpenExternalLink } from "./Markdown";

const ADDRESS = /https?:\/\/[^\s<>"“”`]+/gi;

/** An address at the end of a sentence or in brackets doesn't own what
 * closes them; a bracket opened inside the address is part of it. */
function trimmed(found: string): string {
  let url = found;
  for (;;) {
    const last = url.at(-1)!;
    const opens = { ")": "(", "]": "[", "}": "{" }[last];
    if (opens ? url.split(last).length > url.split(opens).length : /[.,;:!?…'’*_]/.test(last)) url = url.slice(0, -1);
    else return url;
  }
}

/** Plain text exactly as written, in which web addresses open on a tap. */
export function LinkedText({ text }: { text: string }) {
  const open = useOpenExternalLink();
  const parts: { text: string; url?: boolean }[] = [];
  let end = 0;
  for (const match of text.matchAll(ADDRESS)) {
    const url = trimmed(match[0]);
    if (!isExternalUrl(url)) continue;
    parts.push({ text: text.slice(end, match.index) }, { text: url, url: true });
    end = match.index + url.length;
  }
  parts.push({ text: text.slice(end) });
  return <>{parts.map((part, i) => part.url
    ? <a key={i} href={part.text} rel="noreferrer noopener" onAuxClick={(e) => e.preventDefault()}
      onClick={(e) => { e.preventDefault(); void open(part.text); }}>{part.text}</a>
    : <Fragment key={i}>{part.text}</Fragment>)}</>;
}
