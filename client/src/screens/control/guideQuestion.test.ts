// SPDX-License-Identifier: Apache-2.0
import { afterEach, describe, expect, it } from "vitest";
import type { AnnotationBundle, TimelineBody, TimelineItem } from "../../protocol/types";
import { goalKey, suggestGoal } from "./computerReview";
import { guideAnswer, parseGuide } from "./guideQuestion";

const picture: AnnotationBundle = {
  bundle_id: "picture", revision: 1, marks: [], comments: [], steps: [], general_note: null, speech: null,
  sources: [{ key: "S1", artifact_id: "original", sha256: "a".repeat(64), media_type: "image/png", width: 1350, height: 900,
    origin: { kind: "host_capture", target_id: "display", geometry_revision: 7 }, captured_at: 1, derived_from: null, derivation: null }],
};
const prompt: TimelineBody = { kind: "user_message", text: "Where is Save?", bundle: picture, delivery: "host_accepted" };
const start: TimelineBody = { kind: "run_started", run_id: "first" };
const end: TimelineBody = { kind: "run_ended", run_id: "first", state: "completed" };
const reply: TimelineBody = { kind: "agent_message", partial: false, text: "Top right.\nPOINT(960,20)" };
const entry = (item: TimelineBody, run_id: string | null = "first"): TimelineItem => ({ seq: 0, at: 0, item, run_id });
const history = (...items: TimelineItem[]) => items.map((item, i) => ({ ...item, seq: i + 1 }));

describe("a visual suggestion is not a command", () => {
  it("accepts one whole final line, including image edges", () => {
    expect(parseGuide("Here.\r\nPOINT(0, 1000)\r\n")).toEqual({ text: "Here.", marker: { x: 0, y: 1 } });
  });
  it.each(["POINT(-1,0)", "POINT(1234,20)", "POINT(0,1001)", "POINT(.5,0)", "POINT(0.2,0)",
    "POINT(1,2) click()", "POINT(1,2)\nPOINT(3,4)", "POINT(1,2)\nMore text", "Near POINT(1,2)"])("leaves %s as plain text", suffix => {
    const text = `Look.\n${suffix}`;
    expect(parseGuide(text)).toEqual({ text, marker: undefined });
  });
  it("doesn't display an unexplained point", () => expect(parseGuide("POINT(1,2)").marker).toBeUndefined());
});

describe("answers stay with their question, picture and original run", () => {
  const sent = entry(prompt, null);
  const expected = { text: "Top right.", marker: { x: .96, y: .02 } };
  it("handles both immediate and later assignment to a run", () => {
    expect(guideAnswer(history(sent, entry(start), entry(reply), entry(end)), picture)).toEqual(expected);
    expect(guideAnswer(history(entry(prompt), entry(reply), entry(end)), picture)).toEqual(expected);
  });
  it("requires the same saved picture even when its bundle ID matches", () => {
    for (const change of [{ artifact_id: "other" }, { sha256: "b".repeat(64) }]) {
      const other = { ...picture, sources: [{ ...picture.sources[0]!, ...change }] };
      expect(guideAnswer(history(entry({ ...prompt, bundle: other }), entry(reply), entry(end)), picture)).toBeNull();
    }
  });
  it("does not use interrupted, stale, partial or steered answers", () => {
    for (const items of [
      [entry(reply)], [entry({ ...reply, partial: true }), entry(end)],
      [entry(reply), entry({ ...end, state: "interrupted" })],
      [entry(reply, "other"), entry(end)], [entry(reply), entry(end, "other")],
      [entry({ ...start, run_id: "other" }, "other"), entry(reply), entry(end)],
      [entry({ ...prompt, bundle: null }), entry(reply), entry(end)],
      [entry(end), entry(reply, "other"), entry({ ...end, run_id: "other" }, "other")],
    ]) expect(guideAnswer(history(sent, entry(start), ...items), picture)).toBeNull();
  });
  it("joins a checkpoint and final segment by message identity and UTF-8 position, never across a missing piece", () => {
    const part = { ...reply, text: "Voilà.\n", partial: true, message_key: "answer", text_offset: 0 };
    const tail = { ...reply, text: "POINT(10,5)", message_key: "answer", text_offset: 8 };
    const receive = (last: TimelineBody) => guideAnswer(history(entry(prompt), entry(part), entry(last), entry(end)), picture);
    expect(receive(tail)).toEqual({ text: "Voilà.", marker: { x: .01, y: .005 } });
    expect(receive({ ...tail, text: "" })?.text).toBe("Voilà.");
    expect(receive({ ...tail, text_offset: 9 })).toBeNull();
    expect(receive({ ...tail, message_key: "different" })).toBeNull();
  });
});

describe("reviewing computer use after a question", () => {
  const key = goalKey("phone", "project");
  afterEach(() => localStorage.removeItem(key));
  it.each([{ goal: "Existing work" }, { attempt: "waiting" }])("keeps an existing goal or outstanding start", saved => {
    const draft = JSON.stringify({ target: "other screen", ...saved });
    localStorage.setItem(key, draft);
    suggestGoal("phone", "project", "Where is Save?", "display");
    expect(localStorage.getItem(key)).toBe(draft);
  });
});
