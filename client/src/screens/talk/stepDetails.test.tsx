// SPDX-License-Identifier: Apache-2.0
//
// The long text of a conversation's steps, which the computer leaves out
// until someone opens them.
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, useHost, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { HostSession } from "../../host/session";
import type { TimelineItem } from "../../protocol/types";
import { Transcript } from "./Transcript";

let app: App;
let taskId: string;
const LONG = "a line of output\n".repeat(60);
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  taskId = window.__sim!.host.tasks.find(t => t.state === "completed" && !t.conversation)!.task_id;
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); });

let next = 0;
function append(item: TimelineItem["item"]) {
  const host = window.__sim!.host, seq = host.seq + 1;
  host.emit({ type: "timeline_appended", task_id: taskId, item: { seq, at: seq, run_id: null, item } });
  return seq;
}
function step(command: string, output: string) {
  const key = `long-${next++}`;
  append({ kind: "note", text: `Before ${command}` });
  append({ kind: "activity", key, tool: "Bash", summary: `Ran ${command}`, status: "running", detail: JSON.stringify({ command }) });
  return append({ kind: "activity", key, tool: "Bash", summary: `Ran ${command}`, status: "succeeded", detail: output });
}
function Page() {
  const task = useHost(s => s.tasks[taskId]);
  return task ? <Transcript task={task} agent="Claude Code" /> : null;
}
const wait = (ms = 1_000) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
async function open() {
  app.session.start();
  render(<AppProvider app={app}><Page /></AppProvider>);
  await wait(3_000);
}
const heads = () => screen.getAllByRole("button", { expanded: false }).filter(b => b.classList.contains("talk-steps__head"));

it("shows opened steps at once and fills their output in the same place", async () => {
  step("npm test", LONG);
  const query = vi.spyOn(app.session, "query");
  await open();
  const asked = () => query.mock.calls.filter(([q]) => q.kind === "timeline_details");
  expect(document.body.textContent).toContain("Ran npm test");
  expect(asked()).toHaveLength(0);
  const head = heads().at(-1)!;
  fireEvent.pointerDown(head);
  expect(asked()).toHaveLength(1);
  fireEvent.click(head);
  // The short text and the place of the long one, before any answer.
  expect(document.querySelector(".talk-steps__summary")?.textContent).toBe("Ran npm test");
  expect(document.querySelector(".talk-steps__detail code")?.textContent).toBe("npm test");
  expect(screen.getByText("Loading the output").classList.contains("talk-steps__coming--output")).toBe(true);
  await wait();
  expect(screen.queryByText("Loading the output")).toBeNull();
  expect(screen.getByLabelText("Result").textContent).toBe(LONG);
  // Closed and opened again, it is still there.
  fireEvent.click(head);
  fireEvent.pointerDown(head);
  fireEvent.click(head);
  expect(screen.getByLabelText("Result").textContent).toBe(LONG);
  expect(asked()).toHaveLength(1);
});

it("keeps output that arrives after the steps were closed", async () => {
  step("make", LONG);
  await open();
  const head = heads().at(-1)!;
  fireEvent.click(head);
  fireEvent.click(head);
  expect(screen.queryByText("Loading the output")).toBeNull();
  await wait();
  window.__sim!.offline();
  await wait(50);
  fireEvent.click(head);
  expect(screen.getByLabelText("Result").textContent).toBe(LONG);
});

it("says output isn't here while offline, and reads it once connected", async () => {
  step("make", LONG);
  await open();
  window.__sim!.offline();
  await wait(50);
  fireEvent.click(heads().at(-1)!);
  expect(screen.getByText("Output not on this device")).toBeTruthy();
  window.__sim!.online();
  await wait(5_000);
  expect(screen.getByLabelText("Result").textContent).toBe(LONG);
});

it("offers to try again after a failure, and says when the computer has it no more", async () => {
  step("make", LONG);
  await open();
  const load = vi.spyOn(app.session, "loadStepDetails").mockRejectedValueOnce(new Error("No")).mockResolvedValueOnce();
  fireEvent.click(heads().at(-1)!);
  await wait(10);
  expect(document.body.textContent).toContain("Couldn’t load the output.");
  expect(load).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await wait(10);
  expect(screen.getByText("The computer no longer has this output")).toBeTruthy();
  expect(load).toHaveBeenCalledTimes(2);
});

it("reads the output of a step that finishes while the steps are open", async () => {
  append({ kind: "note", text: "Before" });
  append({ kind: "activity", key: "live", tool: "Bash", summary: "Ran make", status: "running", detail: "\"make\"" });
  await open();
  fireEvent.click(heads().at(-1)!);
  append({ kind: "activity", key: "live", tool: "Bash", summary: "Ran make", status: "succeeded", detail: LONG });
  await wait();
  expect(screen.getByLabelText("Result").textContent).toBe(LONG);
});

it("shows a conversation this phone holds before its newest page arrives, and asks for none it has followed", async () => {
  step("make", LONG);
  await open();
  cleanup();
  const query = vi.spyOn(app.session, "query");
  render(<AppProvider app={app}><Page /></AppProvider>);
  expect(document.body.textContent).toContain("Ran make");
  await wait();
  expect(query.mock.calls.filter(([q]) => q.kind === "timeline_brief")).toHaveLength(0);
  cleanup();
  // As it was kept, not yet known to be whole.
  app.session.state.set(s => ({ ...s, timelines: { ...s.timelines, [taskId]: { ...s.timelines[taskId]!, loaded: false } } }));
  render(<AppProvider app={app}><Page /></AppProvider>);
  expect(document.body.textContent).toContain("Ran make");
  expect(document.querySelector(".talk-loading")).toBeNull();
  await wait();
  expect(query.mock.calls.filter(([q]) => q.kind === "timeline_brief")).toHaveLength(1);
});
