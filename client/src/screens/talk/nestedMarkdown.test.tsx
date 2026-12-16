// SPDX-License-Identifier: Apache-2.0
// A reply nested deeply enough to run the page out of stack once blanked
// every screen, and reopened on the same chat after Reload.
import type { ReactNode } from "react";
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { CrashRegistry, DiagnosticsBoundary } from "../../diagnostics/crashes";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { applyTimelinePage } from "../../state/projection";
import { Transcript } from "./Transcript";

let app: App;
const advance = async (ms = 500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const wrapper = ({ children }: { children: ReactNode }) => (
  <DiagnosticsBoundary registry={new CrashRegistry(null)}>
    <AppProvider app={app}>
      <RouteProvider value={{ tab: "talk", route: { screen: "talk" }, depth: 1, active: true }}>{children}</RouteProvider>
    </AppProvider>
  </DiagnosticsBoundary>
);
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.spyOn(crypto.subtle, "digest").mockImplementation(async () => new Uint8Array(32).buffer);
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await advance(900);
});
afterEach(async () => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); app.ui.persistNow();
  await advance(20); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

it.each([
  ["list markers", "- ".repeat(1100) + "a"],
  ["quote marks", ">".repeat(2500)],
])("shows an agent's reply of nested %s as written, in the chat", async (_, deep) => {
  const { session } = app;
  vi.spyOn(session, "loadTimeline").mockResolvedValue();
  const task = session.state.get().tasks[ids.tHeaders]!;
  const run = task.current_run!;
  session.state.set((s) => applyTimelinePage(s, task.task_id, [
    { seq: 1, at: 1000, run_id: run, item: { kind: "agent_message", text: "Looking at it **now**.", partial: false } },
    { seq: 2, at: 1001, run_id: run, item: { kind: "agent_message", text: deep, partial: false } },
  ], false));
  const { container } = render(<Transcript task={task} agent="Codex" />, { wrapper });
  await advance(0);
  expect(screen.queryByText("Something went wrong")).toBeNull();
  expect(container.querySelector("strong")?.textContent).toBe("now");
  expect([...container.querySelectorAll(".md > pre")].map((pre) => pre.textContent)).toContain(deep);
});
