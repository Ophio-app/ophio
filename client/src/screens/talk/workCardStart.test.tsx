// SPDX-License-Identifier: Apache-2.0
//
// A suggestion card's Start: one tap flips it at once and starts exactly one
// task, however fast a second tap follows.
import { Profiler } from "react";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { rememberUsual } from "../../app/launchMemory";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import Talk from "./Talk";
import { resetPath } from "./pathState";
import { WorkCard } from "./WorkCard";

let app: App;
beforeEach(async () => {
  localStorage.clear(); resetPath(); vi.useFakeTimers();
  window.history.replaceState(null, "", "/?cards=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose();
  window.history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});
const tick = async (ms = 300) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

it("does not redraw a previous suggestion for each letter typed into Chat", async () => {
  const state = app.session.state.get();
  const rendered = vi.fn();
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}>
    <Profiler id="suggestion" onRender={rendered}>
      <WorkCard chat={state.tasks[ids.tOneCard]!} project={state.projects[ids.pTide]!} run={state.runs[ids.rOneCard]!} />
    </Profiler>
  </RouteProvider></AppProvider>);
  await tick(600);
  expect(screen.getByRole("button", { name: "Start" })).toBeTruthy();
  expect(rendered).toHaveBeenCalled();
  rendered.mockClear();
  let text = "";
  for (const letter of "Tell me more about this") {
    text += letter;
    act(() => app.ui.saveDraft(ids.pTide, ids.tOneCard, { text }));
  }
  expect(rendered).not.toHaveBeenCalled();
});

it("starts one task for two fast taps on Start, and says Starting at once", async () => {
  app.ui.selectProject(ids.pTide);
  app.ui.selectTask(ids.pTide, ids.tOneCard);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(600);
  seeConversation(); await tick(600);
  const command = vi.spyOn(app.session, "command");
  const start = screen.getByRole<HTMLButtonElement>("button", { name: "Start" });
  // Both taps reach the same rendered handler before React re-renders the card.
  act(() => { start.click(); start.click(); });
  expect(screen.getByText("Starting").closest("[data-status='starting']")).toBeTruthy();
  await tick(3000);
  const starts = command.mock.calls.map((c) => c[0]).filter((b) => b.command === "create_task");
  expect(starts).toHaveLength(1);
  expect(starts[0]).toMatchObject({ project_id: ids.pTide, origin: { chat: ids.tOneCard, run: ids.rOneCard, index: 0 } });
  expect(screen.queryByText("This was already started.")).toBeNull();
});

it("starts with the agent, model and effort the chat is using, not the project's usual one", async () => {
  // The person's usual agent for a change here is Claude Code; this chat uses Codex.
  rememberUsual(app.profile.profileId, ids.pTide, "change", { harness: "claude_code", model: "claude-opus-5-5", effort: "high", launchPolicy: "standard" });
  const chat = { harness: "codex", model: "gpt-6-astra", effort: "high" } as const;
  Object.assign(window.__sim!.host.tasks.find((t) => t.task_id === ids.tOneCard)!, chat);
  app.session.state.set((s) => ({ ...s, tasks: { ...s.tasks, [ids.tOneCard]: { ...s.tasks[ids.tOneCard]!, ...chat } } }));
  app.ui.selectProject(ids.pTide);
  app.ui.selectTask(ids.pTide, ids.tOneCard);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(600);
  const command = vi.spyOn(app.session, "command");
  act(() => { screen.getByRole<HTMLButtonElement>("button", { name: "Start" }).click(); });
  await tick(3000);
  const starts = command.mock.calls.map((c) => c[0]).filter((b) => b.command === "create_task");
  expect(starts).toEqual([expect.objectContaining({ harness: "codex", model: "gpt-6-astra", effort: "high" })]);
});
