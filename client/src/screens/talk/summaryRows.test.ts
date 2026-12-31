// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import type { DeliveryState, Run, Shown, Task } from "../../protocol/types";
import { summaryRows } from "./summaryRows";
import type { Row } from "./timeline";

const task = { task_id: "t", current_run: "b", state: "completed" } as Task;
const chat = { ...task, conversation: true } as Task;
const latest = { run_id: "b", state: "completed", ended_at: 4 } as Run;
const start: Row = { kind: "run_started", runId: "b", key: "start", at: 1, number: 2 };
const reply = (text: string, runId = "b"): Row => ({ kind: "agent", runId, key: text, at: 3, text, partial: false });
const user = (delivery: DeliveryState): Row => ({ kind: "user", at: 1, key: delivery, messageSeq: 1, text: "Hi", bundle: null, delivery, revoked: false, withdrawn: false, carried: null });
const show = (at: number, shown: Shown): Row => ({ kind: "shown", key: `s${at}`, at, shown });
const movie: Shown = { what: "media", artifact_id: "v", path: "demo.mp4", media_type: "video/mp4", caption: "Demo", invite: null };
const picture: Shown = { ...movie, artifact_id: "p", path: "first.png", media_type: "image/png", caption: "Earlier" };

it("keeps each Chat exchange but just the latest Task result, without steps or commentary", () => {
  const old = reply("First answer", "a"), final = reply("Last answer"), prompt = user("native_delivered");
  const all: Row[] = [old, prompt, start, reply("Reading"), { kind: "steps", key: "tools", at: 2, steps: [], ended: true }, final];
  expect(summaryRows(all, chat, [latest], latest)).toEqual([old, prompt, final]);
  expect(summaryRows(all, chat, [latest], latest, true)).toEqual([final]);
  expect(summaryRows(all, task, [latest], latest)).toEqual([final]);
  expect(all).toHaveLength(6);
});

it("doesn't promote working narration while waiting for run metadata but keeps a request for input", () => {
  const active = { ...task, state: "working" as const };
  const working = { ...latest, state: "working" as const, ended_at: null };
  const all = [start, reply("Checking")];
  expect(summaryRows(all, active, [working], working)).toEqual([]);
  expect(summaryRows(all, active, [], undefined)).toEqual([]);
  expect(summaryRows(all, task, [], undefined)).toEqual([all[1]]);
  const waiting = { ...working, state: "awaiting_input" as const };
  const ask = reply("Which provider?");
  expect(summaryRows([...all, ask], active, [waiting], waiting)).toEqual([ask]);
});

it("retains every unsettled message, a failed receipt and a cut-off warning even after completion", () => {
  const needed: Row[] = [user("host_accepted"), user("failed"), user("unknown"), user("queued_for_boundary"), user("cancelled"),
    { kind: "receipt", outcome: "failed", summary: "Not sent", key: "error", at: 2 },
    { kind: "run_ended", state: "interrupted", runId: "a", key: "end", at: 2, mode: "ask", withdrawn: 0, cutOff: true }];
  expect(summaryRows([...needed, user("native_delivered")], task, [latest], latest)).toEqual(needed);
});

it("keeps the last caption, earlier visuals and independent preview questions, not earlier invitations", () => {
  const preview = (question: string): Shown => ({ what: "preview", label: "Site", url: "/", preview_id: "one", note: null, questions: [{ question, options: [] }] });
  const invite: Shown = { what: "invitation", action: "send_files", note: "Send the original." };
  const first = show(3, preview("Which header?")), second = show(4, preview("Which footer?"));
  const final = reply("Here it is."), current = show(5, invite);
  const all = [show(0, picture), show(1, invite), start, show(2, movie), first, second, current, show(6, { ...picture, caption: "New caption" }), final];
  const list = summaryRows(all, task, [latest], latest);
  expect(list.slice(0, -1)).toEqual([final, first, second, current]);
  expect(list.at(-1)).toMatchObject({ kind: "results", items: [{ shown: { caption: "New caption" } }, { shown: movie }] });
  expect(summaryRows([start, first, second, final], chat, [latest], latest)).toEqual([final, first, second]);
});

it("keeps both replies of a run that answered another message, and only finished ones", () => {
  const end = (key: string, resumed?: true): Row => ({ kind: "run_ended", key, at: 3, runId: "b", state: "completed", mode: "ask", withdrawn: 0, ...(resumed && { resumed }) });
  const first = reply("Started both"), next = user("native_delivered"), second = reply("Go ahead");
  const working = { ...latest, state: "working" as const, ended_at: null };
  const active = { ...chat, state: "working" as const };
  // The first reply stays while the second is still being written.
  expect(summaryRows([start, first, end("e1"), next, reply("Looking")], active, [working], working)).toEqual([first, next]);
  expect(summaryRows([start, first, end("e1", true), next, reply("Looking"), second, end("e2")], chat, [latest], latest)).toEqual([first, next, second]);
  // What the whole run came to is said at its last end only.
  const last = end("e2");
  const told = { ...latest, reported: [{}] } as unknown as Run;
  expect(summaryRows([start, first, end("e1", true), next, second, last], chat, [told], told)).toEqual([first, next, second, last]);
  // What it adds by itself when a helper ends is still the same reply.
  const added = reply("The helper is done");
  expect(summaryRows([start, first, end("e1"), added], chat, [latest], latest)).toEqual([added]);
});
