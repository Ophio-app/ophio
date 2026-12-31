// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import type { Run, TimelineItem } from "../../protocol/types";
import type { TimelineState } from "../../state/projection";
import { beforeThose, filled, follow, messageRows, missing, older, rowKeys } from "./earlierMessages";
import { rows } from "./timeline";

type Body = TimelineItem["item"];
const said = (text: string): Body => ({ kind: "agent_message", text, partial: false });
const asked = (text: string): Body => ({ kind: "user_message", text, bundle: null, delivery: "native_delivered" });
const step = (): Body => ({ kind: "activity", tool: "Bash", summary: "Ran the tests", status: "succeeded", detail: null });
const picture = (id: string): Body => ({ kind: "shown", shown: { what: "media", artifact_id: id, media_type: "image/png", path: `${id}.png`, caption: null, invite: null } });
const item = (seq: number, body: Body, run_id: string | null = "a"): TimelineItem => ({ seq, at: seq * 1000, run_id, item: body });
const run = (run_id: string, state: Run["state"]) => ({ run_id, state, children: [] }) as unknown as Run;
const texts = (list: ReturnType<typeof rows>) => list.map(r => r.kind === "agent" || r.kind === "user" ? r.text : r.kind);
const timeline = (items: TimelineItem[], hasMore = false, loaded = true): TimelineState => ({ items, hasMore, loaded });
const seqs = (held: { items: TimelineItem[] }) => held.items.map(i => i.seq);

const work = [
  item(1, asked("Rebuild it")), item(2, said("Found three problems")), item(3, step()), item(4, picture("one")), item(5, step()),
  item(6, said("Fixed the first")), item(7, step()), item(8, said("  ")), item(9, said("All fixed")),
];

it("keeps everything a goal's agent said and showed, and none of the steps", () => {
  const runs = [run("a", "working")];
  expect(texts(messageRows(rows(work, runs, true), runs, true))).toEqual(["Rebuild it", "Found three problems", "shown", "Fixed the first", "All fixed"]);
});

it("keeps one reply a turn in an ordinary chat, and none for a turn still at work", () => {
  const next = [item(20, asked("And the copy?"), "b"), item(21, said("Reading it"), "b")];
  const runs = [run("a", "completed"), run("b", "working")];
  const all = rows([...work, ...next], runs, true);
  expect(texts(messageRows(all, runs, false))).toEqual(["Rebuild it", "shown", "All fixed", "And the copy?"]);
});

it("ends just before what the chat still shows", () => {
  const runs = [run("a", "working")];
  const list = messageRows(rows(work, runs, true), runs, true);
  const last = new Set(rowKeys(list.at(-1)!));
  expect(texts(beforeThose(list, last))).toEqual(["Rebuild it", "Found three problems", "shown", "Fixed the first"]);
  // What the chat shows from further back stays in its place here too.
  expect(texts(beforeThose(list, new Set([...last, ...rowKeys(list[0]!)])))).toEqual(["Rebuild it", "Found three problems", "shown", "Fixed the first"]);
  expect(beforeThose(list, new Set(list.flatMap(rowKeys)))).toEqual([]);
});

it("adds what the chat gains, and reads back to the start", () => {
  const newest = timeline(work.slice(5), true);
  let held = follow(null, newest);
  expect(seqs(held)).toEqual([6, 8, 9]);
  expect(held.from).toBe(6);
  held = follow(held, timeline([...work.slice(5), item(30, said("One more"))], true));
  expect(seqs(held)).toEqual([6, 8, 9, 30]);
  held = older(held, { items: [work[3]!], next: 4 });
  expect(held.from).toBe(4);
  // A page with nothing in it can still have more before it.
  held = older(held, { items: [], next: 3 });
  expect(held.from).toBe(3);
  held = older(held, { items: work.slice(0, 2) });
  expect(held.from).toBeUndefined();
  expect(seqs(held)).toEqual([1, 2, 4, 6, 8, 9, 30]);
  // The chat's own page starting later doesn't bring the end of it back.
  expect(follow(held, timeline([...work.slice(5), item(30, said("One more")), item(31, step())], true)).from).toBeUndefined();
});

it("shows nothing as if it followed on after a gap, until the gap is read", () => {
  const before = follow(null, timeline(work.slice(0, 6)));
  // Reconnecting: what is held stays, with only the latest added to it.
  const arriving = timeline([...work.slice(0, 6), item(50, said("Much later"))], false, false);
  const waiting = follow(before, arriving);
  expect(seqs(waiting)).toEqual(seqs(before));
  expect(missing(waiting, arriving)).toBeUndefined();
  const page = timeline([item(48, step()), item(50, said("Much later"))], true);
  const gapped = follow(waiting, page);
  expect(seqs(gapped)).toEqual([1, 2, 4, 6]);
  expect(missing(gapped, page)).toBe(48);
  const read = follow(filled(gapped, { items: [work[5]!, work[8]!, item(40, said("Between"))], next: 6 }, 48), page);
  expect(missing(read, page)).toBeUndefined();
  expect(seqs(read)).toEqual([1, 2, 4, 6, 9, 40, 50]);
  expect(read.from).toBeUndefined();
});

it("builds on nothing until the chat's own page is read", () => {
  const partial = timeline([work[8]!], true, false);
  const held = follow(null, partial);
  expect(seqs(held)).toEqual([9]);
  expect(seqs(follow(held, timeline(work.slice(5), true)))).toEqual([6, 8, 9]);
});

it("keeps every reply of a turn that took another message while its helpers worked", () => {
  const end: Body = { kind: "run_ended", run_id: "a", state: "completed" };
  const all = [item(1, asked("Rebuild it")), item(2, said("Started a helper")), item(3, end), item(4, asked("How long?")), item(5, said("Checking"))];
  const read = (items: TimelineItem[], state: Run["state"]) => texts(messageRows(rows(items, [run("a", state)], true), [run("a", state)], false));
  expect(read(all, "working")).toEqual(["Rebuild it", "Started a helper", "How long?"]);
  expect(read([...all, item(6, said("Ten minutes")), item(7, end)], "completed")).toEqual(["Rebuild it", "Started a helper", "How long?", "Ten minutes"]);
});
