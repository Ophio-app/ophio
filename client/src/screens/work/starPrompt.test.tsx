// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { PUBLIC_REPOSITORY_URL } from "../../brand";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { STAR_PROMPT_FEATURE } from "../../host/requestPolicy";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import Settings from "../settings/Settings";
import Work from "./Work";

let app: App;
const openBrowser = vi.fn(async (_url: string) => {});
const advance = async (ms = 900) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const host = () => window.__sim!.host;
const due = () => host().query({ kind: "star_prompt" });
const star = () => screen.queryByRole("button", { name: "Star on GitHub" });
const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const commands = () => Object.values(app.session.commands.get()).map((c) => c.body);

beforeEach(async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-01-25T12:00:00Z"));
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  localStorage.clear();
  openBrowser.mockClear();
  const platform = { ...createSimPlatform(), openExternal: openBrowser };
  host().tasks = [];
  host().runs = [];
  host().approvals = [];
  host().attention = [];
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => {} };
  app.ui.selectProject(ids.pTide);
  session.start();
  await advance();
});

afterEach(() => {
  cleanup();
  app?.session.stop();
  host().dispose();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function overview(active = true) {
  const route = { screen: "work" as const };
  return <AppProvider app={app}><RouteProvider value={{ tab: "work", route, depth: 0, active }}><Work route={route} /></RouteProvider></AppProvider>;
}

async function invite() {
  host().starPromptEligible = true;
  render(overview());
  await advance(2000);
  expect(star()).toBeTruthy();
}

it("only asks after enough use, while the Tasks overview is active and quiet", async () => {
  const view = render(overview());
  await advance(2000);
  expect(star()).toBeNull();
  host().starPromptEligible = true;
  view.rerender(overview(false));
  await advance(2000);
  expect(star()).toBeNull();
  act(() => app.session.state.set((s) => ({ ...s, attention: { waiting: { attention_id: "waiting", task_id: null, run_id: null,
    approval_id: null, kind: "waiting_for_you", title: "Please check", body: null, priority: 70, created_at: Date.now(), resolved_at: null } } })));
  view.rerender(overview());
  await advance(2000);
  expect(star()).toBeNull();
  act(() => app.session.state.set((s) => ({ ...s, attention: {} })));
  await advance(700);
  expect(star()).toBeNull();
  await advance(1400);
  expect(screen.getByText(/GitHub uses stars as one signal/)).toBeTruthy();
  expect(star()).toBeTruthy();
});

it("snoozes on the computer for three weeks, without contacting GitHub", async () => {
  await invite();
  const clickedAt = Date.now();
  click("Not now");
  expect(screen.getByRole("button", { name: "Not now" }).getAttribute("aria-busy")).toBe("true");
  expect(star()?.getAttribute("aria-busy")).toBeNull();
  await advance();
  expect(star()).toBeNull();
  expect(commands()).toEqual([{ command: "answer_star_prompt", answer: "snooze" }]);
  vi.setSystemTime(clickedAt + 21 * 86_400_000 - 1000);
  expect(await due()).toEqual({ kind: "star_prompt", due: false });
  vi.setSystemTime(clickedAt + 21 * 86_400_000 + 1000);
  expect(await due()).toEqual({ kind: "star_prompt", due: true });
  expect(openBrowser).not.toHaveBeenCalled();
});

it("remembers No thanks on the computer and still offers the action in Settings", async () => {
  await invite();
  click("No thanks");
  await advance();
  expect(commands()).toEqual([{ command: "answer_star_prompt", answer: "decline" }]);
  expect(star()).toBeNull();
  vi.setSystemTime(Date.now() + 90 * 86_400_000);
  expect(await due()).toEqual({ kind: "star_prompt", due: false });
  cleanup();
  // A companion that predates the action still opens the public page.
  act(() => app.session.state.set((s) => ({ ...s, capabilities: s.capabilities && { ...s.capabilities, features: s.capabilities.features.filter((f) => f !== STAR_PROMPT_FEATURE) } })));
  const route = { screen: "settings" as const, section: "settings-versions" };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, depth: 1, active: true }}><Settings route={route} /></RouteProvider></AppProvider>);
  click("Star Ophio on GitHub");
  await advance();
  expect(openBrowser).toHaveBeenCalledExactlyOnceWith(PUBLIC_REPOSITORY_URL);
  expect(screen.getByText(/this computer can’t star from the app/)).toBeTruthy();
  expect(commands()).toEqual([{ command: "answer_star_prompt", answer: "decline" }]);
});

it("thanks the person only after the simulated star succeeds and remembers the invitation", async () => {
  await invite();
  click("Star on GitHub");
  expect(screen.queryByText("Thanks for starring Ophio!")).toBeNull();
  await advance();
  expect(screen.getByText("Thanks for starring Ophio!")).toBeTruthy();
  expect(commands()).toEqual([{ command: "github", action: { action: "star_ophio" } }, { command: "answer_star_prompt", answer: "handled" }]);
  expect(await due()).toEqual({ kind: "star_prompt", due: false });
  expect(openBrowser).not.toHaveBeenCalled();
});

it.each(["no account", "refused write", "unavailable"] as const)("opens the repository without claiming a star: %s", async (failure) => {
  if (failure === "no account") host().accounts.view.accounts = host().accounts.view.accounts.filter((a) => a.account_id !== "github");
  else {
    vi.spyOn(host().github, "act").mockRejectedValueOnce({ code: failure === "refused write" ? "permission_denied" : "temporarily_unavailable", message: "Mock GitHub refusal" });
  }
  await invite();
  click("Star on GitHub");
  await advance();
  expect(openBrowser).toHaveBeenCalledExactlyOnceWith(PUBLIC_REPOSITORY_URL);
  expect(screen.getByText(/Opened GitHub because .* You can tap Star there/)).toBeTruthy();
  expect(screen.queryByText("Thanks for starring Ophio!")).toBeNull();
  expect(commands().at(-1)).toEqual({ command: "answer_star_prompt", answer: "handled" });
  expect(await due()).toEqual({ kind: "star_prompt", due: false });
});

it("does not mark the invitation handled when the browser cannot open either", async () => {
  host().accounts.view.accounts = host().accounts.view.accounts.filter((a) => a.account_id !== "github");
  openBrowser.mockRejectedValueOnce(new Error("No browser"));
  await invite();
  click("Star on GitHub");
  await advance();
  expect(screen.getByRole("alert").textContent).toContain("Couldn’t open the GitHub page");
  expect(star()).toBeTruthy();
  expect(await due()).toEqual({ kind: "star_prompt", due: true });
});
