// SPDX-License-Identifier: Apache-2.0
import { MAX_REPORT_CODE, MAX_SCRUB_INPUT } from "./constants";

const endsWord = (c: string) => /[\p{White_Space}"`“‘]/u.test(c);

/** The same character scanner as protocol::reports::scrub. It reads only the
 * first MAX_SCRUB_INPUT characters, as that does, so a message of any length
 * costs the same short time; a longer one always ends in `…`. */
export function scrub(text: string): string | undefined {
  // Two code units hold at most one character, so this slice holds all the
  // characters that are read and the one after them, whole.
  const chars = Array.from(text.slice(0, 2 * MAX_SCRUB_INPUT + 2));
  const cut = chars.length > MAX_SCRUB_INPUT;
  const next = chars[MAX_SCRUB_INPUT];
  chars.length = Math.min(chars.length, MAX_SCRUB_INPUT);
  const rest = cut ? text.slice(chars.join("").length) : "";
  // The kinds of closing quote that come after the cut.
  const past = Array.from('"\'`”’').filter((q) => rest.includes(q));
  // Where the next closing quote of each kind is, from the last search on.
  // Searches only move forward, so the text is read once for each kind.
  const closes = new Map<string, number>();
  let out = "";
  for (let i = 0; i < chars.length; i++) {
    const c = chars[i]!;
    if ('"\'`“‘'.includes(c)) {
      const close = c === "“" ? "”" : c === "‘" ? "’" : c;
      let end = closes.get(close);
      if (end === undefined || (end >= 0 && end <= i)) closes.set(close, end = chars.indexOf(close, i + 1));
      if (end >= 0) { out += '"…"'; i = end; }
      // It closes past the cut.
      else if (past.includes(close)) { out += '"…"'; break; }
      // A lone apostrophe, as in "can't", isn't a quote.
      else out += c;
    } else if (/\p{White_Space}/u.test(c)) out += " ";
    else {
      let word = c;
      while (i + 1 < chars.length && !endsWord(chars[i + 1]!)) word += chars[++i];
      // Half a word may not show what the whole one is.
      if (i + 1 === chars.length && next !== undefined && !endsWord(next)) break;
      let trimmed = word.length;
      while (trimmed > 0 && ".,;:)]".includes(word[trimmed - 1]!)) trimmed--;
      const coreWithOpen = word.slice(0, trimmed);
      const tail = word.slice(trimmed);
      const open = coreWithOpen.match(/^[([]*/)?.[0] ?? "";
      const core = coreWithOpen.slice(open.length);
      const body = core.includes("://") ? "<url>"
        : core.includes("@") && core.includes(".") && !core.startsWith("@") ? "<email>"
        : /^(\/|~\/|\.\/|\.\.\/)/.test(core) || core.includes("\\") || (core.match(/\//g)?.length ?? 0) >= 2 ? "<path>"
        : core.replace(/[0-9]{5,}/g, "<n>");
      out += open + body + tail;
    }
  }
  out = out.split(/\p{White_Space}+/u).filter(Boolean).join(" ");
  const points = Array.from(out);
  if (cut) return points.slice(0, MAX_REPORT_CODE).join("") + "…";
  return (points.length > MAX_REPORT_CODE ? points.slice(0, MAX_REPORT_CODE).join("") + "…" : out) || undefined;
}
