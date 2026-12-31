// SPDX-License-Identifier: Apache-2.0
import { fromMarkdown } from "mdast-util-from-markdown";
import type { Nodes, Paragraph } from "mdast";
import { MAX_MARKDOWN_NESTING, markdownNesting } from "../../design/markdownNesting";

const SHORT = 280;
export const shortEnough = (text: string) => text.length <= SHORT && text.split("\n").length <= 5;

/** Excerpts are plain text, never clipped Markdown (in particular, never a clipped link). */
export function excerpt(text: string): string {
  if (shortEnough(text)) return text;
  const flat = text.replace(/\s+/gu, " ").trim();
  if (flat.length <= SHORT) return flat;
  const lead = flat.slice(0, SHORT);
  const end = Math.max(lead.lastIndexOf(". "), lead.lastIndexOf("! "), lead.lastIndexOf("? "));
  if (end >= 60) return lead.slice(0, end + 1);
  const space = lead.lastIndexOf(" ");
  return (space > SHORT / 2 ? lead.slice(0, space) : lead.replace(/[\uD800-\uDBFF]$/, "")) + "…";
}

const RESULT = /^(?:what (?:changed|i did|we did)|results?|outcome|summary|done|completed|bottom line)\b/i;
const ACTION = /^(?:questions?|needs? (?:you|your (?:input|approval|decision))|your (?:call|decision)|action (?:needed|required)|what i need from you)\b/i;
const LIMIT = /^(?:blocked|not (?:done|finished|tested|verified|deployed)|still (?:open|needed|blocked)|remaining|caveat|limitation|warning|i (?:couldn’t|couldn't|could not|haven’t|haven't|didn’t|didn't) (?:test|verify|finish|deploy))\b/i;
/** A list under one of these says what comes next, not what was found. */
const NEXT = /^(?:next|to.?do|plan|steps|how to)\b|^(?:suggest|recommend)/i;
/** The points a short reply names before it says how many more there are. */
const POINTS = 5;
const POINT = 110;
const SENTENCES = /(?<=[.!?。！？])\s+|\n/u;

const wordsOf = (n: Nodes): string => "value" in n && n.type !== "html" ? n.value : n.type === "break" ? " " : "children" in n ? n.children.map(wordsOf).join(n.type === "list" || n.type === "listItem" ? "\n" : "") : "";
const wordCount = (text: string) => text.split(/\s+/u).length;
const cutPoint = (text: string) => {
  if (text.length <= POINT) return text;
  const lead = text.slice(0, POINT);
  return `${lead.slice(0, Math.max(lead.lastIndexOf(" "), POINT / 2)).replace(/[\s,;:–-]+$|[\uD800-\uDBFF]$/u, "")}…`;
};

/** A line all in bold, a few words and no full stop, titles what comes under it. */
const boldTitle = (n: Nodes): n is Paragraph => n.type === "paragraph" && n.children.length === 1 && n.children[0]!.type === "strong"
  && wordCount(wordsOf(n).trim()) <= 6 && !/[.!?。！？]$/u.test(wordsOf(n).trim());

/** One point in the writer's own words: the bold words that open it, or its
 * first sentence. A bold label ("Cause:") says nothing without what follows. */
function pointOf(n: Nodes): string {
  const first = "children" in n ? n.children[0] : undefined;
  const all = wordsOf(n).replace(/\s+/gu, " ").trim();
  if (first?.type !== "strong") return n.type === "listItem" ? all.split(SENTENCES)[0]! : "";
  const bold = wordsOf(first).replace(/\s+/gu, " ").trim();
  const rest = all.slice(bold.length).trim();
  const sentence = /[.!?。！？]$/u.test(bold);
  if (!/:$/u.test(bold) && wordCount(bold.replace(/^\d+[.)]\s/, "")) > (sentence ? 2 : 3)) return bold;
  const follows = rest.replace(/^[\s:.–—-]+/u, "").split(SENTENCES)[0]!;
  return !follows ? "" : sentence ? `${bold} ${follows}` : `${bold.replace(/:$/u, "")}: ${follows}`;
}

/** The points a reply goes on to make after its opening: paragraphs that open
 * in bold, or the list right under it, which may have a heading of its own
 * ("What’s wrong"). A question is asked elsewhere. */
function pointsAfter(nodes: readonly Nodes[], at: number, said: readonly string[]): string[] {
  const next = nodes[at + 1];
  const title = next?.type === "heading" ? wordsOf(next).trim() : "";
  const list = title && !ACTION.test(title) && !LIMIT.test(title) && !NEXT.test(title) ? nodes[at + 2] : next;
  const bold = nodes.slice(at + 1).filter(n => n.type === "paragraph");
  const points = bold.map(pointOf).filter(Boolean);
  const from = points.length > 1 || list?.type !== "list" ? points : list.children.map((item, i) => {
    const said = (item.children[0] && pointOf(item.children[0])) || pointOf(item);
    return said && list.ordered ? `${(list.start ?? 1) + i}. ${said}` : said;
  });
  return [...new Set(from)].filter(p => p && !/[?？]$/u.test(p) && !ACTION.test(p) && !LIMIT.test(p) && !said.some(s => s.includes(p))).map(cutPoint);
}

/** A reading aid, not a second agent. Pull out the writer's actual words.
 * Structured requests already have their own UI. For ordinary prose don't
 * mistake quoted history, sample code or a URL query for a request.
 * `every` point is named where the person decides on what it says. */
export function briefReply(text: string, questions: readonly string[] = [], every = false) {
  if (shortEnough(text) && !questions.some(q => text.includes(q))) return null;
  const fallback = { lead: excerpt(text), points: [] as string[], morePoints: 0, limit: "", asks: [] as string[], links: "", moreLinks: 0 };
  if (text.length > 96_000 || markdownNesting(text) > MAX_MARKDOWN_NESTING) return fallback;
  try {
    const root = fromMarkdown(text);
    root.children = root.children.map((n, i) => boldTitle(n) && i + 1 < root.children.length ? { ...n, type: "heading", depth: 3 } : n);
    const raw = (n: Nodes) => text.slice(n.position!.start.offset, n.position!.end.offset);
    const definitions = new Map<string, string>();
    for (const n of root.children) if (n.type === "definition" && !definitions.has(n.identifier)) definitions.set(n.identifier, raw(n));
    const links = new Map<string, string>();
    const asks = new Set<string>();
    let heading = "", firstHeading = "", first = "", result = "", limit = "", code = false;
    // The top-level part being read, and those the opening was found in.
    let part = 0, firstAt = 0, resultAt = 0;
    function read(n: Nodes): string {
      switch (n.type) {
        case "text": case "inlineCode": return n.value;
        case "break": return "\n";
        case "code": code = true; return "";
        case "blockquote": case "html": return "";
        case "link": links.set(n.url, raw(n)); break;
        case "linkReference": {
          const def = definitions.get(n.identifier);
          if (def) links.set(def, `${raw(n)}\n\n${def}`);
          break;
        }
      }
      const value = "children" in n ? n.children.map(read).join("") : "";
      if (n.type !== "paragraph" && n.type !== "heading") return value;
      const p = value.trim();
      if (!p) return value;
      const prose = n.children.some(c => c.type === "text" && c.value.trim() || c.type === "strong" || c.type === "emphasis");
      const request = n.type === "paragraph" && (ACTION.test(heading) || ACTION.test(p) && p.includes(":"));
      const body: string[] = [];
      const lines = p.split(SENTENCES);
      for (const [i, line] of lines.entries()) {
        const sentence = line.trim();
        if (!sentence || questions.includes(sentence)) continue;
        if (!questions.length && prose && /[?？]$/u.test(sentence) && !/\w+:\/\/\S*\?$/.test(sentence)) {
          asks.add(sentence);
        } else {
          body.push(sentence);
          if (n.type === "paragraph" && LIMIT.test(sentence))
            // "Not tested." alone doesn't say what wasn't.
            limit ||= wordCount(sentence) < 4 && lines[i + 1] ? `${sentence} ${lines[i + 1]!.trim()}` : sentence;
        }
      }
      const remaining = body.join(" ");
      if (n.type === "heading") {
        heading = remaining;
        firstHeading ||= remaining;
      } else {
        if (request && !questions.length && remaining) asks.add(remaining);
        else if (remaining && prose) {
          if (!first) { first = remaining; firstAt = part; }
          if (!result && (RESULT.test(heading) || RESULT.test(p) && p.includes(":"))) { result = remaining; resultAt = part; }
          if (LIMIT.test(heading)) limit ||= remaining;
        }
        heading = "";
      }
      return value;
    }
    for (const child of root.children) { read(child); part++; }
    const lead = excerpt(result || first);
    const points = lead ? pointsAfter(root.children, result ? resultAt : firstAt, [lead, ...asks, ...questions]) : [];
    // Never "1 more" where the point itself would take the same line.
    const kept = !every && points.length > POINTS + 1 ? points.slice(0, POINTS) : points;
    const shown = [...links.values()].slice(0, 4);
    return {
      lead: lead || (asks.size || shown.length || questions.length ? "" : firstHeading || (code ? "Code in the full reply" : "")),
      points: kept, morePoints: points.length - kept.length,
      limit: lead.includes(limit) ? "" : excerpt(limit),
      asks: [...asks], links: shown.join("\n\n"), moreLinks: links.size - shown.length,
    };
  } catch {
    return fallback;
  }
}
