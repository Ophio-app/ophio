// SPDX-License-Identifier: Apache-2.0
// A screen that fails to draw shows the crash screen in its own place: the
// tabs and the screen it was opened from stay usable, and it can be left.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../app/context";
import { UiStore } from "../app/ui";
import { HostSession } from "../host/session";
import { createSimPlatform } from "../dev/sim/platform";
import { crashes } from "../diagnostics/crashes";
import { Shell } from "./Shell";

vi.mock("../screens/work/NextUp", () => ({ default: () => { throw new Error("Next up could not draw"); } }));

let app: App;
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.useFakeTimers();
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
});
afterEach(async () => {
  cleanup();
  await act(async () => { await Promise.resolve(); });
  app.session.stop();
  window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks();
});

const front = () => document.querySelector("section.tab:not(.is-hidden) > .route:not(.is-hidden)") as HTMLElement;

it("a screen that fails to draw shows the crash screen in its place, and can be left by Go back or another tab", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  const before = crashes.pending().length;
  await import("../screens/work/Work");
  await import("../screens/work/NextUp");
  render(<AppProvider app={app}><Shell /></AppProvider>);
  act(() => app.ui.reset("work", [{ screen: "next_up" }]));
  // Lazy screens: one tick to load, one to draw.
  await advance(1500); await advance(500);
  expect(within(front()).getByRole("alert").textContent).toContain("Something went wrong");
  expect(within(front()).getByRole("button", { name: "Reload" })).toBeTruthy();
  expect(within(front()).getByRole("button", { name: "Report" })).toBeTruthy();
  expect(crashes.pending().length).toBe(before + 1);
  expect(crashes.pending()[0]?.kind).toBe("render");
  // The tabs are still there.
  expect(screen.getByRole("navigation", { name: "Main" })).toBeTruthy();

  fireEvent.click(within(front()).getByRole("button", { name: "Go back" }));
  await advance(500); await advance(500);
  expect(app.ui.get().stacks.work.map((r) => r.screen)).toEqual(["work"]);
  expect(within(front()).queryByText("Something went wrong")).toBeNull();

  // Opened again, it fails again; another tab still opens.
  act(() => app.ui.push({ screen: "next_up" }));
  await advance(500); await advance(500);
  expect(within(front()).getByText("Something went wrong")).toBeTruthy();
  act(() => app.ui.selectTab("library"));
  await advance(1500); await advance(500);
  expect(app.ui.get().tab).toBe("library");
  expect(within(front()).queryByText("Something went wrong")).toBeNull();
});
