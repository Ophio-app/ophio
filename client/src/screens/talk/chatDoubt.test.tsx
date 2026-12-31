// SPDX-License-Identifier: Apache-2.0
// A chat's finished turn is one quiet line, unless something it ran failed:
// that is said under the reply, with one tap to have the agent look into it.
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { Run, Task } from "../../protocol/types";
import { prefs } from "../../app/prefs";
import { RouteProvider } from "../../shell/Screen";
import Talk from "./Talk";

let app: App;
const tick = async (ms = 180) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
  window.__sim!.host.dispose();
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

/** The chat's last turn, ended without a word on what is left, after one check
 * that came to `status`. */
async function chat(status: "passed" | "failed") {
  const id = ids.tDash;
  act(() => app.session.state.set((s) => {
    const task: Task = { ...s.tasks[id]!, conversation: true, state: "completed", github: undefined };
    const run = s.runs[task.current_run!]!;
    const ended: Run = { ...run, state: "completed", children: [], outcome: { summary: "It’s ready.", changed_files: [], usage: null, still_active: [], unknowns: [], verification: null, report: null,
      checks: [{ name: "npm test", command: "npm test", status, summary: "" }] } } as unknown as Run;
    return { ...s, tasks: { ...s.tasks, [id]: task }, runs: { ...s.runs, [run.run_id]: ended } };
  }));
  app.ui.selectTask(ids.pTide, id);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(900);
}

for (const summary of [false, true])
  it(`says a check failed under a chat's reply, with ${summary ? "Summary" : "every step"} shown`, async () => {
    const before = prefs.get();
    prefs.set((p) => ({ ...p, chatSummary: summary }));
    try {
      await chat("failed");
      expect(screen.getByText("Finished, needs a look")).toBeTruthy();
      expect(screen.getByRole("button", { name: "Have it look into this" })).toBeTruthy();
    } finally { prefs.set(before); }
  });

it("keeps a turn whose checks passed to its one line", async () => {
  await chat("passed");
  expect(screen.queryByText("Finished, needs a look")).toBeNull();
  expect(screen.queryByRole("button", { name: "Have it look into this" })).toBeNull();
});
