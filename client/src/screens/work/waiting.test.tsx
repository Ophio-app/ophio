// SPDX-License-Identifier: Apache-2.0
// Several things of one kind that wait are one line: a project's pull requests
// that need the person, and new problem reports. Counts follow the lines.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, useUi, type App } from "../../app/context";
import { newReports, REPORTS_PROJECT } from "../../app/problemReports";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { waitingPulls } from "../../dev/sim/waiting";
import { HostSession } from "../../host/session";
import type { AttentionItem } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { projectCounts } from "../../shell/ProjectSheet";
import { attentionGroups, isPrNeed, prNeed, prsNeedYou } from "./attention";
import Attention from "./AttentionScreen";
import NeedsYou from "./NeedsYouScreen";
import Receipt from "./Receipt";
import { listedAttention } from "./shared";
import Work from "./Work";

let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear();
  window.history.replaceState(null, "", "/?waiting");
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => {} };
  session.start(); await advance(900);
  app.ui.selectProject(ids.pTide); app.ui.selectTab("work");
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); window.history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});
function Front() {
  const s = useUi((s) => s), route = s.stacks[s.tab].at(-1)!;
  return <RouteProvider value={{ tab: s.tab, route, depth: s.stacks[s.tab].length - 1, active: true }}>
    {route.screen === "attention" ? <Attention route={route} /> : route.screen === "receipt" ? <Receipt route={route} />
      : route.screen === "needs_you" ? <NeedsYou route={route} /> : <Work route={{ screen: "work" }} />}
  </RouteProvider>;
}
const show = () => render(<AppProvider app={app}><Front /></AppProvider>);
const state = () => app.session.state.get();
const tide = waitingPulls.filter((p) => p.project === ids.pTide), notes = waitingPulls.find((p) => p.project === ids.pNotes)!;
const taskOf = (title: string) => Object.values(state().tasks).find((t) => t.title === title)!;
const top = () => app.ui.get().stacks.work.at(-1);

it("groups one project's pull requests, and never another project's or an older computer's with them", () => {
  const items = Object.values(state().attention).filter(isPrNeed);
  expect(attentionGroups(items, state().tasks).map((g) => g.length).sort()).toEqual([1, tide.length]);
  // An older computer doesn't say which kind of notice it is: each stays a line.
  const older = items.map(({ topic: _, ...item }): AttentionItem => item);
  expect(attentionGroups(older, state().tasks)).toHaveLength(items.length);
  // Nor does one whose task this phone doesn't have.
  expect(attentionGroups(items)).toHaveLength(items.length);
  expect([prsNeedYou(1), prsNeedYou(3)]).toEqual(["1 pull request needs you", "3 pull requests need you"]);
});

it("counts a project's pull requests as the one line they show", () => {
  const groups = attentionGroups(listedAttention(state(), ids.pTide, true), state().tasks);
  expect(groups.some((g) => g.length === tide.length && isPrNeed(g[0]!))).toBe(true);
  const { unread } = projectCounts(state())[ids.pTide]!;
  expect(unread).toBe(groups.length);
});

it("lists them in Finished as one line that opens to each with its reason", async () => {
  const { container } = show(); await advance();
  fireEvent.click(screen.getByRole("radio", { name: /^Finished/ })); await advance();
  const line = screen.getByText("3 pull requests need you");
  const fold = line.closest("details")!;
  expect(fold.open).toBe(false);
  for (const p of tide) {
    expect(within(fold).getByText(p.title)).toBeTruthy();
    expect(within(fold).getByText(p.why)).toBeTruthy();
    // Once each: not in the list below as well.
    expect([...container.querySelectorAll(".work-part .row-title, .work-part b, .work-part span")].filter((e) => e.childElementCount === 0 && e.textContent === p.title)).toHaveLength(1);
  }
  expect(within(fold).queryByText(notes.title)).toBeNull();
});

it("shows a project's only pull request as itself, reason and all", async () => {
  app.ui.selectProject(ids.pNotes);
  show(); await advance();
  fireEvent.click(screen.getByRole("radio", { name: /^Finished/ })); await advance();
  expect(screen.queryByText(/pull requests? needs? you/)).toBeNull();
  expect(screen.getByText(notes.title)).toBeTruthy();
  expect(screen.getByText(notes.why)).toBeTruthy();
});

it("says on the task what its pull request waits for, even once its notice is put away, and leads to the check's report", async () => {
  const held = tide[0]!, task = taskOf(held.title);
  app.ui.push({ screen: "receipt", taskId: task.task_id });
  show(); await advance();
  expect(screen.getByText(held.why)).toBeTruthy();
  expect(screen.queryByText("Nothing needed from you.")).toBeNull();
  // The computer no longer lists the notice at all.
  act(() => app.session.state.set((s) => ({ ...s, attention: Object.fromEntries(Object.entries(s.attention).filter(([, a]) => a.task_id !== task.task_id)) })));
  expect(screen.getByText(`Pull request #${held.number} waits for you.`)).toBeTruthy();
  expect(screen.queryByText("Nothing needed from you.")).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Read the reviewer’s report" })); await advance();
  expect(top()).toMatchObject({ screen: "receipt", taskId: task.github!.review!.task });
  expect(screen.getByText(/^I found two problems\./)).toBeTruthy();
});

it("drops the reason once the pull request goes on or merges", () => {
  const task = taskOf(tide[0]!.title);
  const at = (stage: "checking" | "merged") => prNeed({ ...state(), tasks: { ...state().tasks, [task.task_id]: { ...task, github: { ...task.github!, stage } } } }, task.task_id);
  expect(prNeed(state(), task.task_id)).toBe(tide[0]!.why);
  expect([at("checking"), at("merged")]).toEqual([null, null]);
});

it("lists new problem reports behind one line, and one marked fixed leaves it", async () => {
  show(); await advance();
  expect(screen.queryByText("New problem report 7K2M4Q")).toBeNull();
  fireEvent.click(screen.getByText("3 new problem reports")); await advance();
  expect(top()).toEqual({ screen: "needs_you", projectId: REPORTS_PROJECT.project_id });
  // In no project: the one being worked in stays.
  expect(app.ui.get().projectId).toBe(ids.pTide);
  expect(screen.getByRole("heading", { level: 1 }).textContent).toContain("Problem reports");
  fireEvent.click(screen.getByText("New problem report 7K2M4Q")); await advance();
  fireEvent.click(screen.getByRole("button", { name: "Fixed in this build" })); await advance(900);
  expect(Object.values(app.session.commands.get()).map((c) => c.body)).toContainEqual(expect.objectContaining({ command: "set_report_verdict", verdict: { verdict: "fixed" } }));
  expect(newReports(state()).map((r) => r.title)).toEqual(["New problem report P9D3XA", "New problem report 4TN8WE"]);
  act(() => app.ui.selectTab("work"));
  act(() => app.ui.set?.((s) => ({ ...s, stacks: { ...s.stacks, work: [{ screen: "work" }] } }))); await advance();
  expect(screen.getByText("2 new problem reports")).toBeTruthy();
});

it("shows a single report by name, and nothing once none is left", async () => {
  const [first, ...rest] = newReports(state());
  const putAway = (items: AttentionItem[]) => act(() => app.session.state.set((s) => ({ ...s, attention: { ...s.attention, ...Object.fromEntries(items.map((a) => [a.attention_id, { ...a, resolved_at: Date.now() }])) } })));
  putAway(rest);
  show(); await advance();
  expect(screen.getByText(first!.title)).toBeTruthy();
  expect(screen.queryByText(/new problem report/)).toBeNull();
  putAway([first!]); await advance();
  expect(screen.queryByText(first!.title)).toBeNull();
  act(() => app.ui.push({ screen: "needs_you", projectId: REPORTS_PROJECT.project_id })); await advance();
  expect(screen.getByText("No new problem reports.")).toBeTruthy();
});
