// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { briefReply, excerpt } from "./briefReply";

const detail = "Here is how I read the logs. ".repeat(32);

it("keeps short Markdown intact but doesn't repeat a separately displayed question", () => {
  expect(briefReply("Fixed the **menu**. [View it](docs/menu.md)")).toBeNull();
  expect(briefReply("I fixed the menu. Which color?", ["Which color?"])).toMatchObject({ lead: "I fixed the menu.", asks: [] });
  expect(briefReply(`I fixed the menu.\n\n${detail}\n\nWhich color?`, ["Which color?"])).toMatchObject({ lead: "I fixed the menu.", asks: [] });
});

it("prefers an explicit outcome to the introduction and keeps material limitations", () => {
  const brief = briefReply(`${detail}\n\n## What changed\n\nThe parser now handles empty rows.\n\n## Still blocked\n\nThe export needs an account.\n\n## Your decision\n\nChoose a date.`);
  expect(brief).toMatchObject({ lead: "The parser now handles empty rows.", limit: "The export needs an account.", asks: ["Choose a date."] });
  expect(briefReply(`I fixed the crash. ${detail} I couldn't test on a phone.`)?.limit).toBe("I couldn't test on a phone.");
});

it("names the points a reply goes on to make, in the writer's own words", () => {
  const reply = `The calculator has two real bugs. I ran the tests: 2 of 4 fail.

**1. It reserves too few tables.** Leftover guests are dropped. This is in \`planning.py:6\`.

**2. It counts only the first cost.** Every cost after the first one is ignored.

**Cause:** Both functions were written for one row. Nobody came back to them.

**Smaller things:**

- The wording is odd.

${detail}

**Which should I fix?**

1. Both
2. Neither`;
  expect(briefReply(reply)).toMatchObject({
    lead: "The calculator has two real bugs. I ran the tests: 2 of 4 fail.",
    points: ["1. It reserves too few tables.", "2. It counts only the first cost.", "Cause: Both functions were written for one row."],
    morePoints: 0, asks: ["Which should I fix?"],
  });
});

it("names the points in a list right under the opening, and counts the ones it leaves out", () => {
  const list = (n: number, mark: (i: number) => string) => Array.from({ length: n }, (_, i) => `${mark(i)} Point ${i + 1} is here. More on it.`).join("\n");
  expect(briefReply(`I found these:\n\n${list(3, i => `${i + 1}.`)}\n\n${detail}`)?.points).toEqual(["1. Point 1 is here.", "2. Point 2 is here.", "3. Point 3 is here."]);
  // One more would take the same line as saying so.
  expect(briefReply(`I found these:\n\n${list(6, () => "-")}\n\n${detail}`)).toMatchObject({ morePoints: 0 });
  const many = briefReply(`I found these:\n\n${list(9, () => "-")}\n\n${detail}`)!;
  expect(many.points).toHaveLength(5);
  expect(many.morePoints).toBe(4);
  // Where the person decides on what it says, none is left out.
  expect(briefReply(`I found these:\n\n${list(9, () => "-")}\n\n${detail}`, [], true)).toMatchObject({ morePoints: 0, points: { length: 9 } });
  // With a heading of its own it is still what was found, unless it says what comes next.
  expect(briefReply(`Two tests fail.\n\n## What’s wrong\n\n${list(2, i => `${i + 1}.`)}\n\n${detail}`)?.points).toEqual(["1. Point 1 is here.", "2. Point 2 is here."]);
  expect(briefReply(`Two tests fail.\n\n**What’s wrong**\n\n${list(2, i => `${i + 1}.`)}\n\n${detail}`)?.points).toEqual(["1. Point 1 is here.", "2. Point 2 is here."]);
  // An item that only introduces a list of its own says that list's first line.
  expect(briefReply(`Two tests fail.\n\n1. **Small things:**\n   - The README is old.\n   - So is the page.\n2. Another one.\n\n${detail}`)?.points).toEqual(["1. Small things: The README is old.", "2. Another one."]);
  for (const title of ["Next steps", "Suggested fix", "Not tested"]) expect(briefReply(`Two tests fail.\n\n**${title}**\n\n${list(2, () => "-")}\n\n${detail}`)?.points).toEqual([]);
  // A list further down belongs to whatever came before it.
  expect(briefReply(`I looked.\n\n${detail}\n\n${list(3, () => "-")}`)?.points).toEqual([]);
});

it("says a limitation once, with what it is about", () => {
  const brief = briefReply(`It works.\n\n**Not tested.** Nobody tried it on a phone. ${detail}\n\n**Files.** Two changed.`)!;
  expect(brief.limit).toBe("Not tested. Nobody tried it on a phone.");
  expect(brief.points).toEqual(["Files. Two changed."]);
});

it("pulls out the writer's questions only once, even in the same paragraph as the result", () => {
  const brief = briefReply(`I fixed the links. Should I publish?\n\n${detail}\n\n- **Which folder?**\n- When?\n- Where?\n- When?`);
  expect(brief?.lead).toBe("I fixed the links.");
  expect(brief?.asks).toEqual(["Should I publish?", "Which folder?", "When?", "Where?"]);
});

it("does not mistake examples, quotations or URLs for requests", () => {
  const brief = briefReply(`I found it.\n\n> Proceed?\n\n\`\`\`text\nReally?\n\`\`\`\n\n\`echo yes?\`\n\n[FAQ?](https://example.org/?q=something)\n\nSee https://example.org/?\n\n${detail}`);
  expect(brief).toMatchObject({ asks: [], lead: "I found it." });
  expect(briefReply(`\`\`\`\n${detail}\n\`\`\``)?.lead).toBe("Code in the full reply");
});

it("preserves complete file links and reference definitions and indicates additional links", () => {
  const text = `I checked the links.\n\n${detail}\n\n[Guide][file] [Report](out/report.md) [A](a) [B](b) [C](c) [D](d)\n\n[file]: docs/guide.md`;
  const brief = briefReply(text)!;
  expect(brief.links).toContain("[Guide][file]\n\n[file]: docs/guide.md");
  expect(brief.links).toContain("[Report](out/report.md)");
  expect(brief.links).not.toContain("[C]");
  expect(brief.moreLinks).toBe(2);
});

it("bounds expensive or deeply nested input without cutting a Unicode character in half", () => {
  for (const text of ["> ".repeat(250) + detail, "a".repeat(100_000)]) {
    const brief = briefReply(text)!;
    expect(brief.lead.length).toBeLessThanOrEqual(281);
    expect(brief.links).toBe("");
  }
  expect(excerpt("a".repeat(279) + "🐍")).toBe("a".repeat(279) + "…");
});
