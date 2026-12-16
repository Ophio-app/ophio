// SPDX-License-Identifier: Apache-2.0
//
// How deeply a piece of Markdown nests, estimated in one pass. The parser and
// the renderer go one call deeper for each level, and a phone runs out of
// stack somewhere past a thousand levels, which takes only a couple of
// kilobytes of list markers or quote marks. Text that nests past the limit is
// shown as written instead.

/** Deeper than this, Markdown is shown as plain text. Nothing a person or an
 * agent writes comes near it; a stack overflow needs many hundreds. */
export const MAX_MARKDOWN_NESTING = 64;

const isBlank = (c: string | undefined) => c === undefined || c === " " || c === "\t" || c === "\n" || c === "\r";
const isSpace = (c: string | undefined) => isBlank(c) || /\s/.test(c!);
const isPunctuation = (c: string | undefined) => c !== undefined && /[\p{P}\p{S}]/u.test(c);
const isDigit = (c: string | undefined) => c !== undefined && c >= "0" && c <= "9";

/** An upper estimate of how deeply `text` nests: list items, block quotes,
 * footnote definitions, emphasis and link brackets. It reads each character once, as it runs on
 * every streamed piece of a reply. Fenced code is skipped, being shown as
 * written anyway. */
export function markdownNesting(text: string): number {
  const n = text.length;
  let deepest = 0;
  // Emphasis and brackets opened and not yet closed in this paragraph.
  let open = 0;
  // The code fence we are inside, such as "```", or "" outside one.
  let fence = "";
  let i = 0;
  while (i < n) {
    let indent = 0;
    while (text[i] === " " || text[i] === "\t") indent += text[i++] === "\t" ? 4 - (indent % 4) : 1;
    // Quote marks, list markers and footnote definitions, which may follow
    // one another on a line.
    let markers = 0;
    let item = false;
    for (;;) {
      const c = text[i];
      if (c === ">") i++;
      else if ((c === "-" || c === "*" || c === "+") && isBlank(text[i + 1])) { i++; item = true; }
      else if (isDigit(c)) {
        let j = i;
        while (j - i < 9 && isDigit(text[j])) j++;
        if ((text[j] !== "." && text[j] !== ")") || !isBlank(text[j + 1])) break;
        i = j + 1;
        item = true;
      } else if (c === "[" && text[i + 1] === "^") {
        // A footnote's definition holds blocks as a list item does, and one
        // can begin another: `[^a]: [^a]: …`.
        let j = i + 2;
        while (j < n && j - i < 1000 && text[j] !== "]" && !isBlank(text[j])) j++;
        if (j === i + 2 || text[j] !== "]" || text[j + 1] !== ":") break;
        i = j + 2;
        item = true;
      } else break;
      markers++;
      while (text[i] === " " || text[i] === "\t") i++;
    }
    // A nested list is indented under its parent, about two spaces a level.
    const depth = markers + (markers > 0 ? Math.floor(indent / 2) : 0);
    const mark = text[i];
    let run = 0;
    if (mark === "`" || mark === "~") while (text[i + run] === mark) run++;
    if (fence) {
      if (mark === fence[0] && run >= fence.length) fence = "";
      i = nextLine(text, i);
      continue;
    }
    deepest = Math.max(deepest, depth);
    if (run >= 3) {
      fence = mark!.repeat(run);
      open = 0;
      i = nextLine(text, i);
      continue;
    }
    let rest = i;
    while (text[rest] === " " || text[rest] === "\t" || text[rest] === "\r") rest++;
    // A blank line, a new list item or a heading starts a new paragraph.
    if (item || rest === n || text[rest] === "\n" || text[rest] === "#") open = 0;
    for (; i < n && text[i] !== "\n"; i++) {
      const c = text[i]!;
      if (c === "\\") { if (text[i + 1] !== "\n") i++; }
      else if (c === "[") deepest = Math.max(deepest, depth + ++open);
      else if (c === "]") open = Math.max(0, open - 1);
      else if (c === "*" || c === "_" || c === "~") {
        let end = i;
        while (text[end + 1] === c) end++;
        const before = text[i - 1], after = text[end + 1];
        const opens = !isSpace(after) && (!isPunctuation(after) || isSpace(before) || isPunctuation(before));
        const closes = !isSpace(before) && (!isPunctuation(before) || isSpace(after) || isPunctuation(after));
        if (opens && !closes) open += end - i + 1;
        else if (closes && !opens) open = Math.max(0, open - (end - i + 1));
        i = end;
        deepest = Math.max(deepest, depth + open);
      }
    }
    deepest = Math.max(deepest, depth + open);
    i++;
  }
  return deepest;
}

function nextLine(text: string, i: number): number {
  const at = text.indexOf("\n", i);
  return at < 0 ? text.length : at + 1;
}
