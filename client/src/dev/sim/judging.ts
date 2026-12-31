// SPDX-License-Identifier: Apache-2.0
// What judges say about a goal's work, round by round. All of it is made up.

import type { GoalRound, JudgeVerdict } from "../../protocol/types";

const ROUNDS: Record<1 | 2, JudgeVerdict[]> = {
  1: [
    {
      name: "Accuracy judge", score: "7.5", satisfied: false,
      feedback: "Two of the opening hours don’t match the visitor page. Fix those before anything else.\n\nThe rest of the facts hold up: I checked every date and name against the notes, and found nothing else to change.",
      scores: [{ name: "Facts", score: "7" }, { name: "Dates and names", score: "9" }, { name: "Sources given", score: "6.5" }],
    },
    {
      name: "Reading judge", score: "8.3", satisfied: true,
      feedback: "It reads well on the first try. The third paragraph could lose a sentence.",
      scores: [{ name: "Plain words", score: "8.5" }, { name: "Length", score: "8" }],
    },
    { name: "Layout judge", satisfied: true, feedback: "Nothing is cut off on a small screen." },
  ],
  2: [
    {
      name: "Accuracy judge", score: "9.1", satisfied: true,
      feedback: "Both opening hours are right now, and each fact says where it came from.",
      scores: [{ name: "Facts", score: "9.5" }, { name: "Dates and names", score: "9" }, { name: "Sources given", score: "8.8" }],
    },
    {
      name: "Reading judge", score: "8.8", satisfied: true,
      feedback: "Shorter and clearer than the last round.",
      scores: [{ name: "Plain words", score: "9" }, { name: "Length", score: "8.6" }],
    },
    { name: "Layout judge", satisfied: true, feedback: "Still fits a small screen, with large text too." },
  ],
};

/** A scripted goal's round, or only the judges that have reported so far. */
export const judging = (round: 1 | 2, at = Date.now(), reported = 3): GoalRound => ({ round, judges: ROUNDS[round].slice(0, reported), at });

/** The long goal's latest round: three judges who don't agree yet. */
export const screensRound = (at: number): GoalRound => ({
  round: 3, at,
  judges: [
    {
      name: "Design judge", score: "8.3 vs 8.9", satisfied: false,
      feedback: "The new welcome screen is calmer than the old one, but the old one still explains itself faster.\n\n- Put the one question at the top, where the old screen has it.\n- The illustration pushes **Continue** below the fold on a small phone.\n- The second screen’s heading repeats the first.\n\nFix the first two and I would pick the new version.",
      scores: [{ name: "First impression", score: "9" }, { name: "Clear next step", score: "7.5" }, { name: "Small phones", score: "7" }, { name: "Consistency", score: "9.5" }],
    },
    {
      name: "First-time user", score: "17 of 20", satisfied: true,
      feedback: "I was set up in 48 seconds without guessing. I hesitated once, at the permission request, because its reason sits under the button.",
      scores: [{ name: "Time to finish", score: "9 of 10" }, { name: "Never lost", score: "8 of 10" }],
    },
    { name: "Accessibility judge", score: "9.2", satisfied: true, feedback: "Every control has a name and the order makes sense when read aloud." },
  ],
});
