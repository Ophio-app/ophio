// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import type { RunReport } from "../../protocol/types";
import { answersMessage, askedQuestions, sentences } from "./questions";

const report = (questions: string[], question_options?: RunReport["question_options"]): RunReport =>
  ({ status: "needs_you", questions, remaining: [], new_work: [], ...(question_options ? { question_options } : {}) });
const one = (text: string) => askedQuestions(report([text]))[0]!;
const labels = (text: string) => one(text).answers.map((a) => a.label + (a.pick ? "*" : ""));

describe("askedQuestions", () => {
  it("keeps what comes before and after a question apart from it", () => {
    expect(one("The page loads twice on slow phones. Should I cache it? I’d leave it until the launch.")).toMatchObject({
      context: "The page loads twice on slow phones.",
      ask: "Should I cache it?",
      advice: "I’d leave it until the launch.",
      kind: "yesno",
    });
    expect(sentences("Use e.g. Paris. Version 2.1 is out.")).toEqual(["Use e.g. Paris.", "Version 2.1 is out."]);
  });

  it("offers yes and no, with the agent's own pick only where it plainly gave one", () => {
    expect(labels("Shall I merge the blue theme?")).toEqual(["Yes", "No"]);
    expect(labels("Shall I merge the blue theme? Yes, I recommend it.")).toEqual(["Yes*", "No"]);
    expect(labels("Shall I delete the old drafts? I’d delete them, because nothing uses them.")).toEqual(["Yes*", "No"]);
    expect(labels("Shall I delete the old drafts? I’d delete them once the launch is over.")).toEqual(["Do what it suggests*", "Yes", "No"]);
    expect(labels("Should it stay open? No, I’d close it.")).toEqual(["Yes", "No*"]);
    expect(labels("Should I not delete them? I’d delete them, because they’re old.")).toEqual(["Do what it suggests*", "Yes", "No"]);
    expect(labels("Do you approve the new price? I recommend approval.")).toEqual(["Yes*", "No"]);
    expect(labels("Do you approve the new price? I recommend approving it once the tests pass.")).toEqual(["Do what it suggests*", "Yes", "No"]);
    expect(labels("Shall I start on it? I’d go ahead.")).toEqual(["Yes*", "No"]);
  });

  it("never marks yes for advice that could mean the opposite", () => {
    const unsure = ["Do what it suggests*", "Yes", "No"];
    expect(labels("Should I wait for the review? I’d go ahead.")).toEqual(unsure);
    expect(labels("Should we skip the tests? I’d do it.")).toEqual(unsure);
    expect(labels("Is there a reason to reject the change? I recommend approval.")).toEqual(unsure);
    expect(labels("Should I wait for the review? Yes, I’d wait.")).toEqual(["Yes*", "No"]);
  });

  it("offers the choices a question spells out, and none it would have to guess", () => {
    expect(labels("Which color should the button be: blue, green, or red?")).toEqual(["Blue", "Green", "Red"]);
    expect(labels("Should the title wrap onto two lines, or shorten?")).toEqual([]);
    expect(labels("Should it wrap onto two lines, or shorten?")).toEqual(["Wrap onto two lines", "Shorten"]);
    expect(labels("Keep or delete the draft?")).toEqual(["Keep", "Delete"]);
    expect(labels("Did you read the draft or the notes?")).toEqual([]);
    expect(labels("What should the page be called?")).toEqual([]);
    // Two questions in one are answered in words.
    expect(labels("Shall I merge it? And who should know?")).toEqual([]);
  });

  it("takes the answers the agent named over any it could read", () => {
    const [q] = askedQuestions(report(["Where should it go?"], [{ options: ["Top of the page", "In the menu", " "], pick: 1 }]));
    expect(q).toMatchObject({ kind: "choice", answers: [{ label: "Top of the page" }, { label: "In the menu", pick: true }] });
    // Or it marks its pick in the answer itself.
    const [marked] = askedQuestions(report(["Where should it go?"], [{ options: ["Top of the page (Recommended)", "In the menu (not recommended)"] }]));
    expect(marked!.answers).toEqual([{ label: "Top of the page", pick: true }, { label: "In the menu (not recommended)" }]);
  });

  it("tells something to do from something to look at, and from a question", () => {
    expect(one("Please add a payment card on the billing page.")).toMatchObject({ kind: "do", answers: [{ label: "I’ve done it" }] });
    expect(labels("Please close the five old drafts.")).toEqual(["I’ve done it", "Let the agent do it"]);
    expect(one("Can you try the new game and say what feels slow?")).toMatchObject({ kind: "look", answers: [] });
    expect(labels("Try the new menu on your phone.")).toEqual(["It works"]);
    expect(one("Tell me which photo you like.").answers).toEqual([]);
  });

  it("asks a repeated question once, and nothing when there is none", () => {
    expect(askedQuestions(report(["Shall I merge it?", "Shall I merge it?", "  "]))).toHaveLength(1);
    expect(askedQuestions(report([]))).toEqual([]);
    expect(askedQuestions(null)).toEqual([]);
  });
});

describe("answersMessage", () => {
  const questions = askedQuestions(report(["Shall I merge it? I’d wait until the launch.", "What should the page be called?"]));
  const [mine, yes] = questions[0]!.answers;

  it("puts each answer beside its question", () => {
    expect(answersMessage(questions, [{ answer: yes }, undefined])).toBe("“Shall I merge it?” Yes.");
    expect(answersMessage(questions, [{ answer: mine }, { own: "Summer menu" }]))
      .toBe("1. “Shall I merge it?” Go with what you recommend.\n2. “What should the page be called?” Summer menu");
    expect(answersMessage(questions, [{ answer: yes, own: "But tell Sam first." }, undefined])).toBe("“Shall I merge it?” Yes. But tell Sam first.");
  });

  it("quotes a long question short, and two that open alike in full", () => {
    const start = `Shall I replace ${"the long list of photos on the front page and ".repeat(6)}`;
    const alike = askedQuestions(report([`${start}keep the captions?`, `${start}drop the captions?`]));
    const both = answersMessage(alike, alike.map(() => ({ own: "Yes" })));
    expect(both).toContain("keep the captions?”");
    expect(both).toContain("drop the captions?”");
    expect(answersMessage([alike[0]!], [{ own: "Yes" }])).toMatch(/^“Shall I replace .{150,220}…” Yes$/u);
    // Asked in the same words about two things, each is told by what it is about.
    const same = askedQuestions(report(["The blue page is done. Shall I publish it?", "The red page is done. Shall I publish it?"]));
    expect(answersMessage(same, [undefined, { own: "Yes" }])).toBe("“The red page is done. Shall I publish it?” Yes");
  });

  it("says nothing for a question left alone", () => {
    expect(answersMessage(questions, [undefined, { own: "  " }])).toBe("");
  });
});
