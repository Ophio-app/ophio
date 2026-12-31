// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { showFull } from "../../dev/sim/showFull";
import { RouteProvider } from "../../shell/Screen";
import { stopStore } from "../control/stops";
import Talk from "./Talk";
import { appLock, unavailableLock } from "../../platform/lock";
import type { ChatGoal, GoalRound, JudgeVerdict } from "../../protocol/types";

let app: App;
const tick = (ms = 1500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  appLock(platform).accept(unavailableLock);
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  app.ui.selectProject(ids.pTide);
  await tick(100);
  const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>);
  await tick(100);
  fireEvent.click(screen.getByRole("button", { name: "New goal" }));
  fireEvent.change(screen.getByRole("textbox", { name: "What should the agent get done?" }), { target: { value: "Check the visitor guide." } });
  fireEvent.click(screen.getByRole("button", { name: "Start goal" }));
  await tick(6000);
});
afterEach(() => { cleanup(); stopStore(app.session).dispose(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const chat = () => window.__sim!.host.tasks.find((t) => t.conversation)!;
const update = (goal: Partial<ChatGoal>) => act(() => app.session.state.set(s => {
  const task = s.tasks[chat().task_id]!;
  return { ...s, tasks: { ...s.tasks, [task.task_id]: { ...task, goal: { ...task.goal!, ...goal } } } };
}));
const report = (...judges: JudgeVerdict[]): GoalRound => ({ round: 3, judges, at: Date.now() });
const card = (name = "Judges · Round 3") => screen.queryByRole("region", { name });
const rows = () => within(card()!).getAllByRole("listitem").filter(li => li.matches(".judge"));

const strict: JudgeVerdict = {
  name: "Facts", score: "8.3 vs 8.9", satisfied: false,
  feedback: "Fix the **opening hours** first.\n\n- Sunday is wrong\n- See [the page](https://example.com/hours)\n\n<img src=x onerror=alert(1)>",
  scores: [{ name: "Dates", score: "7" }, { name: "Sources", score: "9 of 10" }],
};
const brief: JudgeVerdict = { name: "Layout", satisfied: true, feedback: "Fits a small screen." };

it("shows nothing until judges are reported", () => {
  update({ judged: undefined });
  expect(screen.queryByRole("region", { name: /^Judges/ })).toBeNull();
  expect(document.querySelector(".judges")).toBeNull();
  update({ judged: report() });
  expect(document.querySelector(".judges")).toBeNull();
});

it("shows the latest round after the last message: each judge's words, score and verdict", () => {
  update({ judged: report(strict, brief) });
  const conversation = screen.getByRole("list", { name: "Conversation" });
  expect(conversation.compareDocumentPosition(card()!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  const [facts, layout] = rows() as [HTMLElement, HTMLElement];
  expect(within(facts).getByText("8.3 vs 8.9")).toBeTruthy();
  expect(within(facts).getByText("Not yet")).toBeTruthy();
  // The short form is the words alone, with no Markdown or links in it.
  expect(within(facts).getByText("Fix the opening hours first. Sunday is wrong See the page")).toBeTruthy();
  expect(within(facts).queryByRole("link")).toBeNull();
  expect(facts.textContent).not.toContain("Dates");
  // A judge whose few words all show has nothing to open, and no score is made up.
  expect(within(layout).getByText("Satisfied")).toBeTruthy();
  expect(within(layout).getByText("Fits a small screen.")).toBeTruthy();
  expect(within(layout).queryByRole("button")).toBeNull();
  expect(layout.textContent).not.toMatch(/Score/);
  update({ judged: { ...report(brief), round: undefined } });
  expect(card("Judges")).toBeTruthy();
});

it("opens a judge in place to all it said and its scores, as safe text", () => {
  update({ judged: report(strict, brief) });
  const facts = rows()[0]!;
  const button = within(facts).getByRole("button", { name: "Facts Not yet Score 8.3 vs 8.9" });
  expect(button.getAttribute("aria-expanded")).toBe("false");
  fireEvent.click(button);
  expect(button.getAttribute("aria-expanded")).toBe("true");
  expect(within(facts).getByText("opening hours").tagName).toBe("STRONG");
  expect(within(facts).getByText("Sunday is wrong").tagName).toBe("LI");
  expect(facts.querySelector("img")).toBeNull();
  const scores = facts.querySelector("dl")!;
  expect([...scores.querySelectorAll("div")].map(d => [...d.children].map(c => c.textContent))).toEqual([["Dates", "7"], ["Sources", "9 of 10"]]);
  fireEvent.click(button);
  expect(facts.querySelector("dl")).toBeNull();
});

it("offers the rest of feedback that is cut short", () => {
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(200);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(54);
  const feedback = "Every caption was read twice. ".repeat(60) + "The last one is best.";
  update({ judged: report({ ...brief, feedback }) });
  const button = within(card()!).getByRole("button", { name: "Layout Satisfied" });
  fireEvent.click(button);
  expect(document.querySelector(".judge__feedback")!.textContent).toBe(feedback);
  fireEvent.click(button);
  expect(button.getAttribute("aria-expanded")).toBe("false");
});

it("keeps the open judge open as others join its round, and lets a new round replace it", () => {
  update({ judged: report(strict) });
  fireEvent.click(within(card()!).getByRole("button"));
  update({ judged: report(strict, brief) });
  expect(rows()).toHaveLength(2);
  expect(within(rows()[0]!).getByRole("button").getAttribute("aria-expanded")).toBe("true");
  expect(within(rows()[0]!).getByText("9 of 10")).toBeTruthy();
  update({ judged: { ...report({ ...brief, feedback: "Still fits." }), round: 4 } });
  expect(card()).toBeNull();
  expect(within(card("Judges · Round 4")!).getByText("Still fits.")).toBeTruthy();
  expect(screen.queryByText("Fits a small screen.")).toBeNull();
  expect(screen.queryByText("Facts")).toBeNull();
});

it("keeps every judge apart when two have the same name", () => {
  const errors = vi.spyOn(console, "error");
  update({ judged: report(brief, { ...brief, feedback: "Too much space." }) });
  expect(rows()).toHaveLength(2);
  expect(errors).not.toHaveBeenCalled();
});

it("opens at the top of the card when there is no message to start from", () => {
  update({ judged: report(strict, brief) });
  // The reply is where Summary starts, and the card after it leaves that be.
  expect(card()!.hasAttribute("data-summary-start")).toBe(false);
  act(() => app.session.state.set(s => ({
    ...s, timelines: { ...s.timelines, [chat().task_id]: { ...s.timelines[chat().task_id]!, items: [] } },
    runs: Object.fromEntries(Object.entries(s.runs).map(([id, r]) => [id, r.task_id === chat().task_id ? { ...r, outcome: null } : r])),
  })));
  expect(card()!.hasAttribute("data-summary-start")).toBe(true);
});

it.each(["working", "checking", "unable", "done", "stopped"] as const)("stays while the goal is %s, only in Summary", (state) => {
  update({ state, judged: report(strict, brief) });
  expect(card()).toBeTruthy();
  showFull();
  expect(card()).toBeNull();
});

it("leaves the chat once the person moves on from an ended goal, and stays in its details", async () => {
  update({ judged: report(strict, brief) });
  await tick(2000);
  fireEvent.change(screen.getAllByRole("textbox").at(-1)!, { target: { value: "Thanks. What else is in the guide?" } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  expect(chat().goal!.state).toBe("done");
  expect(screen.queryByRole("region", { name: /^Judges/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "More about this conversation" }));
  fireEvent.click(screen.getByRole("button", { name: /^Goal details/ }));
  expect(within(screen.getByRole("dialog", { name: "Goal done" })).getByRole("region", { name: /^Judges/ })).toBeTruthy();
});

it("stays out of the chat when what the person wrote since is further back than what has loaded", async () => {
  await tick(2000);
  fireEvent.change(screen.getAllByRole("textbox").at(-1)!, { target: { value: "Thanks. What else is in the guide?" } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(6000);
  const id = chat().task_id;
  const hold = (keep: (at: number) => boolean) => act(() => app.session.state.set(s => {
    const timeline = s.timelines[id]!;
    return { ...s, timelines: { ...s.timelines, [id]: { ...timeline, hasMore: true, items: timeline.items.filter(i => i.item.kind !== "user_message" && keep(i.at)) } } };
  }));
  const ended = Date.now() - 5000;
  update({ state: "done", ended_at: ended, judged: { ...report(strict), at: ended - 1000 } });
  hold(at => at > ended);
  expect(app.session.state.get().timelines[id]!.items.length).toBeGreaterThan(0);
  expect(card()).toBeNull();
});

it("stays in the chat when a long last turn is all that has loaded", () => {
  const id = chat().task_id;
  act(() => app.session.state.set(s => ({ ...s, timelines: { ...s.timelines, [id]: { ...s.timelines[id]!, hasMore: true, items: s.timelines[id]!.items.filter(i => i.item.kind !== "user_message") } } })));
  update({ state: "done", ended_at: Date.now(), judged: report(strict) });
  expect(card()).toBeTruthy();
});

it("keeps the round in the chat when the person wrote before the goal ended", async () => {
  // Judged, then their words while it was still going, then done without another round.
  update({ state: "working", ended_at: undefined, judged: report(strict) });
  await tick(1000);
  fireEvent.change(screen.getAllByRole("textbox").at(-1)!, { target: { value: "Check Sunday first, please." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  update({ state: "working", ended_at: undefined, judged: report(strict) });
  expect(card()).toBeTruthy();
  update({ state: "done", ended_at: Date.now(), judged: { ...report(strict), at: Date.now() - 60_000 } });
  expect(card()).toBeTruthy();
});

it("lays the whole round open in the goal's details, between its result and the goal", () => {
  update({ note: "The guide is ready.", judged: report(strict, brief) });
  fireEvent.click(screen.getByRole("button", { name: "Goal done" }));
  const sheet = within(screen.getByRole("dialog", { name: "Goal done" }));
  const round = sheet.getByRole("region", { name: "Judges · Round 3" });
  expect(within(round).queryByRole("button")).toBeNull();
  expect(within(round).getByText("Sunday is wrong")).toBeTruthy();
  expect(within(round).getByText("Sources")).toBeTruthy();
  const follows = (a: HTMLElement, b: HTMLElement) => !!(a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING);
  expect(follows(sheet.getByText("The guide is ready."), round)).toBe(true);
  expect(follows(round, sheet.getByRole("heading", { name: "Original goal" }))).toBe(true);
  update({ judged: undefined });
  expect(sheet.queryByRole("region")).toBeNull();
});
