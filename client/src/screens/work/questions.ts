// SPDX-License-Identifier: Apache-2.0
//
// What an agent asks at the end of a turn, made answerable with a tap. An
// agent can name the answers itself (`question_options` in its report). For
// one that only wrote a sentence, the sentence is read for the answers it
// spells out: yes or no, one of two or three things, or something for the
// person to do. A guess here must never put words in anyone's mouth, so
// whatever isn't plainly spelled out is left to be written, and every answer
// goes to the agent beside the question it answers.

import type { RunReport } from "../../protocol/types";

/** An answer to send with a tap. */
export interface QuickAnswer {
  label: string;
  /** What the agent reads, where that says more than the label. */
  says?: string;
  /** The one the agent would choose. */
  pick?: boolean;
}

export interface AskedQuestion {
  /** The question as the agent wrote it, whole. */
  text: string;
  /** What it needs to know first, before the question. */
  context: string;
  /** The question itself, without what surrounds it. */
  ask: string;
  /** What follows it: usually what the agent would choose, and why. */
  advice: string;
  /** `do` is something for the person to do, `look` something to look at or
   * try; the rest are questions. */
  kind: "yesno" | "choice" | "do" | "look" | "open";
  answers: QuickAnswer[];
}

/** Options longer than this read as text, not as choices. */
const OPTION_MAX = 84;

/** Sentences, without cutting at "e.g." or inside a version number. */
export function sentences(text: string): string[] {
  const out: string[] = [];
  for (const part of text.replace(/\s+/gu, " ").trim().split(/(?<=[.!?…][”"’')\]]?)\s+(?=[\p{Lu}\p{N}“"‘'(¿¡])/u)) {
    const last = out[out.length - 1];
    if (last && /(?:^|\s|\()(?:e\.g|i\.e|vs|etc|approx|no|dr|mr|ms|mrs|st)\.$/iu.test(last)) out[out.length - 1] = `${last} ${part}`;
    else if (part) out.push(part);
  }
  return out;
}

const RECOMMENDS = /^(?:I(?:[’']d| would| recommend| suggest)|My (?:pick|recommendation|choice|advice)|Recommended|(?:Yes|No),? I)\b|^\(recommended\)/iu;
/** Where a recommendation stops being about the question and gives a reason,
 * so "I'd delete them, because…" is a yes and "I'd delete them once…" isn't. */
const PLAINLY = String.raw`(?: now)?(?:\s*[,.:;]|\s*$|\s+(?:because|since)\b)`;
const SAYS_YES = /^(?:yes\b|\(recommended\)|I(?:[’']d| would) (?:say|pick|choose|go with) yes\b|I recommend yes\b|I would\s*[,:.])/iu;
/** Yes to doing something, so not to a question about holding off. */
const SAYS_GO = new RegExp([
  String.raw`^I(?:[’']d| would) (?:(?:do|pick) (?:it|this|that|so)|go ahead)${PLAINLY}`,
  String.raw`^I recommend (?:it|this|that|doing (?:it|this|that|so))${PLAINLY}`,
].join("|"), "iu");
const HOLDS_OFF = /\b(?:wait|hold|stop|skip|pause|cancel|leave|delay|postpone|reject|decline|not|never|without)\b|n[’']t\b/iu;
/** Yes only where approving is what it asked about. */
const SAYS_APPROVE = new RegExp(String.raw`^I recommend (?:approval|approving(?: (?:it|this|that|them|these))?)${PLAINLY}`, "iu");
const SAYS_NO = /^(?:no\b|I(?:[’']d| would) (?:say|pick|choose|go with) no\b|I recommend no\b|I wouldn[’']t\s*[,:.])/iu;

/** Something to be done, which is a question only with a question mark. */
export const ACTION = /^(?:accept|add|allow|apply|approve|archive|bring|build|bundle|buy|cancel|change|charge|clear|close|commit|complete|connect|continue|copy|create|delete|download|drop|enable|enter|finish|fix|free|get|give|grant|hold|install|integrate|keep|leave|let|log|make|mark|merge|move|open|paste|pay|plan|plug|post|proceed|publish|push|put|raise|rerun|re-run|reconnect|record|redeploy|reject|remove|rename|renew|replace|reply|reset|resolve|restart|restore|resume|retry|revert|run|save|scan|send|set|share|ship|sign|skip|start|stop|submit|swap|switch|tap|turn|undo|unlock|update|upgrade|upload|use|verify|wait|go ahead|pick up)\b/iu;
/** Asked with a helping verb, so it takes a yes or a no. */
const ASKED = /^(?:shall|should|may|can (?:I|we|it|this|that|the|these|those|they|a|an|my|our)|could (?:I|we|it|this|that|the)|do|does|did|is|are|was|were|will|would|has|have|had|am I|want me to|(?:ok|okay|good|ready|safe) to)\b/iu;
const LEAD = /^(?:(?:please|then|and|first|next|also|or|so)[, ]+|(?:when you can|when you have a moment|if (?:yes|so|you agree|you can)|on your list|in this chat[’']s access bar)[,:] )+/iu;
const YOU = /^(?:can|could|will|would) you (?!(?:like|prefer|want|rather)\b)(?:please )?/iu;
const OPEN = /^(?:what|which|who|whom|whose|where|when|why|how|anything|any|decide|choose|name|describe|tell me|say|let me know)\b/iu;
const LOOK = /^(?:review|check|look|try|test|play|read|listen|watch|see|compare)\b/iu;
/** Words are what's wanted, so no tap can give the answer. */
const TELLS = /(?<!\bor )\b(?:tell me|send me|say (?:how|what|which|whether|if|where|when)|paste|share|describe|reply|let me know|answer (?:the|these|those|its)|decide|choose|(?:accept|approve)(?: them)?,? or)\b/iu;
/** Things an agent can often do itself once it's told to. */
const THEIRS = /^(?:close|delete|merge|remove|archive|rerun|re-run)\b/iu;

const capital = (s: string) => s.replace(/^\p{Ll}/u, (c) => c.toUpperCase());
const RECOMMENDED = /\s*\(recommended\)/iu;
const clean = (s: string) => capital(s.trim().replace(/^(?:or|and|to)\s+/iu, "").replace(/,\s+which\s.*$/iu, "").replace(RECOMMENDED, "").replace(/[?.!,;:]+$/u, "").trim());

/** `a, b, or c` as its parts, minding brackets and quotes. */
function listed(text: string): string[] {
  const parts: string[] = [];
  let depth = 0, at = 0;
  for (let i = 0; i < text.length; i++) {
    const c = text[i]!;
    if ("([“".includes(c)) depth++;
    else if (")]”".includes(c)) depth = Math.max(0, depth - 1);
    else if (!depth && (c === "," || c === ";")) { parts.push(text.slice(at, i)); at = i + 1; }
  }
  parts.push(text.slice(at));
  return parts.map((p) => p.trim()).filter(Boolean);
}

const VERDICT = "(accept|approve|keep|delete|merge|publish|reject|remove|close|start|wait|leave)";
const EITHER = new RegExp(`^(?:(?:choose|decide|say) whether to )?${VERDICT} or ${VERDICT}\\b(?!.*\\b(?:should|shall|or)\\b)`, "iu");

/** The choices a question spells out, or none where any reading of it as
 * choices would be a guess. */
function spelledOut(ask: string): QuickAnswer[] {
  const body = ask.replace(/[?.][”"’']?$/u, "");
  const fits = (parts: string[]): QuickAnswer[] => {
    const out = parts.map((p) => ({ label: clean(p), ...(RECOMMENDED.test(p) ? { pick: true } : {}) }));
    const plain = out.every(({ label }) => label && label.length <= OPTION_MAX && !/^(?:should|shall|would|do|does|is|are|what|which|how|not)\b/iu.test(label));
    return out.length >= 2 && out.length <= 4 && plain && new Set(out.map((o) => o.label.toLowerCase())).size === out.length ? out : [];
  };
  // "Keep or delete the draft?"
  const either = EITHER.exec(body);
  if (either) return fits([either[1]!, either[2]!]);
  // "Which one: a, b, or c?" lists them after the colon.
  const colon = body.search(/:\s/u);
  if (colon > 0) {
    const parts = listed(body.slice(colon + 1));
    const last = parts[parts.length - 1] ?? "";
    if (parts.length >= 2 && /^or\s/iu.test(last)) return fits(parts);
    const pair = last.split(/\s+or\s+/iu);
    return pair.length === 2 ? fits([...parts.slice(0, -1), ...pair]) : [];
  }
  // Only a comma makes both halves stand alone, unlike "read the draft or the
  // notes".
  if ((body.match(/\bor\b/giu) ?? []).length !== 1 || OPEN.test(body)) return [];
  const [first, second] = body.split(/,\s+or\s+/iu);
  if (!first || !second) return [];
  // "Should it wrap onto two lines, or shorten?": what follows a one-word
  // subject. A longer subject could end anywhere, so it isn't guessed.
  const should = /^(?:should|shall|do you want|would you like) (?:it|I|we|they|this|that|me to|us to)\s+(.+)$/iu.exec(first);
  if (should) return fits([should[1]!, second.replace(/^(?:should|shall) (?:it|I|we|they)\s+/iu, "")]);
  return ACTION.test(first) ? fits([first, second]) : [];
}

const asks = (s: string) => /\?[”"’')]*$/u.test(s);
const YOURS: QuickAnswer = { label: "Do what it suggests", says: "Go with what you recommend.", pick: true };

function read(text: string, options: string[], pick: number | undefined): AskedQuestion {
  const all = sentences(text);
  const first = all.findIndex(asks), last = all.findLastIndex(asks);
  const from = Math.max(first, 0), to = Math.max(last, 0);
  const ask = all.slice(from, to + 1).join(" ") || text.trim();
  const rest = all.slice(to + 1);
  const as = (kind: AskedQuestion["kind"], answers: QuickAnswer[]): AskedQuestion =>
    ({ text, context: all.slice(0, from).join(" "), ask, advice: rest.join(" "), kind, answers });
  // Agents also mark their pick in the answer itself.
  const marked = pick ?? options.findIndex((o) => RECOMMENDED.test(o));
  if (options.length) return as("choice", options.map((o, i) => ({ label: o.replace(RECOMMENDED, "").trim() || o, ...(i === marked ? { pick: true } : {}) })));

  const advised = rest.find((s) => RECOMMENDS.test(s));
  const open = as("open", advised ? [YOURS] : []);
  // Two questions in one are answered in the person's own words.
  if (last > first) return open;
  // A lead-in ("If you agree, should I…") doesn't change what is asked.
  const core = ask.replace(/^(?:[^,?]{1,80}, )(?=(?:shall|should|may|can|do|is|are|would|what|which|how|please)\b)/iu, "").replace(LEAD, "");
  if (/^(?:confirm|check) (?:whether|if|that)\b/iu.test(core)) return as("yesno", yesNo(core, advised));
  const task = core.replace(YOU, "");
  const asked = asks(ask) && task === core;
  if (!asked && LOOK.test(task)) return as("look", TELLS.test(task) ? [] : [{ label: /^(?:try|test)\b/iu.test(task) ? "It works" : "Looks good" }]);
  const choices = task === core && (asked || EITHER.test(core)) ? spelledOut(core) : [];
  if (choices.length) return as("choice", advised && !choices.some((c) => c.pick) ? [YOURS, ...choices] : choices);
  if (asked) return !/\bor\b/iu.test(core) && (ASKED.test(core) || ACTION.test(core)) ? as("yesno", yesNo(core, advised)) : open;
  if (task === core && !ACTION.test(task)) return open;
  if (TELLS.test(task) || /,\s+or\s+(?:should|shall)\b/iu.test(task)) return as("do", []);
  return as("do", [{ label: "I’ve done it" }, ...(THEIRS.test(task) && !/\bor\b/iu.test(task) ? [{ label: "Let the agent do it", says: "Please do it for me." }] : [])]);
}

/** Yes and No, with the agent's own pick marked where it says which. A
 * recommendation that doesn't ("I'd leave it as it is") is offered as such,
 * since which of the two it means isn't for Ophio to say. */
function yesNo(ask: string, advised: string | undefined): QuickAnswer[] {
  // "Shall I close them? I'd close them, because…" says yes in its own verb.
  const verb = new RegExp(String.raw`^I(?:[’']d| would) (\p{L}+) (?:it|them|this|that|these|those)${PLAINLY}`, "iu").exec(advised ?? "")?.[1];
  const same = !!verb && new RegExp(String.raw`\b${verb}\b`, "iu").test(ask) && !/\b(?:not|never)\b|n[’']t\b/iu.test(ask);
  const goes = !!advised && !HOLDS_OFF.test(ask) && (SAYS_GO.test(advised) || (/\bapprov/iu.test(ask) && SAYS_APPROVE.test(advised)));
  const no = !!advised && SAYS_NO.test(advised), yes = !!advised && !no && (same || goes || SAYS_YES.test(advised));
  return [
    ...(advised && !yes && !no ? [YOURS] : []),
    { label: "Yes", ...(yes ? { pick: true } : {}) },
    { label: "No", ...(no ? { pick: true } : {}) },
  ];
}

const cache = new WeakMap<RunReport, AskedQuestion[]>();

/** The questions a turn ended with, each with the answers to offer. The same
 * question asked twice in one report is one question. */
export function askedQuestions(report: RunReport | null | undefined): AskedQuestion[] {
  if (!report?.questions.length) return [];
  let out = cache.get(report);
  if (!out) {
    out = [];
    for (const [i, text] of report.questions.entries()) {
      if (!text.trim() || out.some((q) => q.text === text)) continue;
      const given = report.question_options?.[i];
      out.push(read(text, given?.options.filter((o) => o.trim()) ?? [], given?.pick));
    }
    cache.set(report, out);
  }
  return out;
}

/** What it wants from the person, counted: a question to answer and a thing
 * to do are told apart, so the title alone says what it will take. */
export function askTitle(questions: readonly AskedQuestion[]): string {
  const n = questions.length;
  const acts = questions.filter((q) => q.kind === "do").length, looks = questions.filter((q) => q.kind === "look").length;
  if (!n) return "It needs you";
  if (n === 1) return acts ? "Something for you to do" : looks ? "Something for you to look at" : "A question for you";
  return acts === n ? `${n} things for you to do` : acts + looks ? `${n} things need you` : `${n} questions for you`;
}

/** What the person answered to one question: a tapped answer, their own
 * words, or both. */
export interface Answered { answer?: QuickAnswer; own?: string }

const said = (a: Answered | undefined): string => {
  const tapped = a?.answer ? (a.answer.says ?? a.answer.label) : "";
  const own = a?.own?.trim() ?? "";
  const whole = tapped && !/[.!?…]$/u.test(tapped) ? `${tapped}.` : tapped;
  return whole && own ? `${whole} ${own}` : whole || own;
};

export const isAnswered = (a: Answered | undefined): boolean => !!said(a);

const QUOTE_MAX = 220;
const cut = (ask: string) => ask.length > QUOTE_MAX ? `${ask.slice(0, QUOTE_MAX).replace(/\s+\S*$/u, "")}…` : ask;
/** The question in as few words as still tell it from the others: two that
 * open alike are quoted whole. */
const quoted = (q: AskedQuestion, all: AskedQuestion[]) => {
  const alone = (words: (of: AskedQuestion) => string) => all.every((o) => o === q || words(o) !== words(q));
  const said = alone((o) => cut(o.ask)) ? cut(q.ask) : alone((o) => o.ask) ? q.ask : q.text;
  return `“${said.replace(/[“”]/gu, "\"")}”`;
};

/** The message the agent reads: each answer beside the question it answers,
 * so a bare yes can never be taken for another question's. */
export function answersMessage(questions: AskedQuestion[], answers: (Answered | undefined)[]): string {
  const given = questions.flatMap((q, i) => isAnswered(answers[i]) ? [`${quoted(q, questions)} ${said(answers[i])}`] : []);
  if (given.length < 2) return given[0] ?? "";
  return given.map((line, i) => `${i + 1}. ${line}`).join("\n");
}
