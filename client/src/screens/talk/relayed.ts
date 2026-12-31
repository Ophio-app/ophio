// SPDX-License-Identifier: Apache-2.0
//
// What the computer itself sends an agent, in the person's place: another
// agent's answer to a question this one asked (services/src/asking.rs), and a
// reminder it set (services/src/watching.rs). The person wrote none of it, so
// the chat shows one quiet line that opens, not a message of theirs.

export interface Relayed {
  kind: "answer" | "reminder";
  /** "Planner answered" */
  title: string;
  /** The question's title, or what the reminder was for. */
  about: string;
  /** What the line opens to, as Markdown; null when it already says it all. */
  body: string | null;
}

const ANSWER = /^([^\n]+?) answered what you asked in “([^\n]*?)”:\n\n([\s\S]+)$/;
const NO_ANSWER = /^([^\n]+?) (finished|couldn't answer) what you asked in “([^\n]*?)”(?: without an answer|: it was stopped|: it failed)\. Carry on without it, or ask again\.$/;
const WAKE = /^You asked Ophio to wake you: ([\s\S]+?)(?:\nCheck on it now\. [^\n]*)?$/;

/** The parts of a message the computer sent for the agent, or null for one
 * in any other words. */
export function relayed(text: string): Relayed | null {
  const words = text.trim();
  const answer = ANSWER.exec(words);
  if (answer) return { kind: "answer", title: `${answer[1]} answered`, about: answer[2]!, body: answer[3]!.trim() };
  const none = NO_ANSWER.exec(words);
  if (none) {
    const how = none[2] === "finished" ? "finished without an answer" : words.includes("”: it was stopped.") ? "was stopped before answering" : "couldn’t answer";
    return { kind: "answer", title: `${none[1]} ${how}`, about: none[3]!, body: null };
  }
  const wake = WAKE.exec(words);
  if (wake) {
    const about = wake[1]!.trim();
    return { kind: "reminder", title: "Reminder", about, body: about.length > 60 || about.includes("\n") ? about : null };
  }
  return null;
}
