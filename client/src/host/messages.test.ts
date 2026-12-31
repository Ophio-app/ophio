// SPDX-License-Identifier: Apache-2.0
import { expect, it, vi } from "vitest";
import * as fx from "../dev/sim/scenario";
import type { Query, QueryData, TimelineItem } from "../protocol/types";
import type { ControlLink } from "./link";
import { TIMELINE_MESSAGES_FEATURE } from "./requestPolicy";
import { HostSession } from "./session";

const step = (seq: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "note", text: "Reading" } });
const said = (seq: number): TimelineItem => ({ seq, at: seq, run_id: null, item: { kind: "agent_message", text: "Done", partial: false } });

function session(features: string[], answer: (q: Query) => unknown) {
  const link = { connect() {}, disconnect() {}, check() {}, setOpening() {}, send: () => true, listen: () => () => {} } as unknown as ControlLink;
  const s = new HostSession("messages", link);
  s.state.set(state => ({ ...state, capabilities: { ...fx.capabilities(), features } }));
  const query = vi.spyOn(s, "query").mockImplementation(async q => answer(q) as QueryData);
  return { s, query };
}

it("asks for messages alone", async () => {
  const { s, query } = session([TIMELINE_MESSAGES_FEATURE], () => ({ kind: "timeline_messages", items: [said(5)], next: 3 }));
  expect(await s.loadMessages("task", 9)).toEqual({ items: [said(5)], next: 3 });
  expect(query).toHaveBeenCalledWith({ kind: "timeline_messages", task_id: "task", before_seq: 9, limit: 40 });
});

it("sorts them out itself on a computer that sends every step", async () => {
  let more = true;
  const { s, query } = session([], () => ({ kind: "task_timeline", items: [step(4), said(5), step(6)], has_more: more }));
  expect(await s.loadMessages("task", 9)).toEqual({ items: [said(5)], next: 4 });
  expect(query.mock.calls[0]![0]).toMatchObject({ kind: "task_timeline", before_seq: 9, limit: 500 });
  more = false;
  expect(await s.loadMessages("task", 4)).toEqual({ items: [said(5)], next: undefined });
});
