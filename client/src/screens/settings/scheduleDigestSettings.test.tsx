// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { allGrants } from "../../dev/sim/host";
import { createSimPlatform } from "../../dev/sim/platform";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { ScheduleDigestSettingsPage } from "./ScheduleDigestSettings";

let app: App;
const advance = (ms = 750) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const route = { screen: "settings", section: "settings-schedule-digest" } as const;

beforeEach(async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-21T12:00:00Z"));
  localStorage.clear();
  history.replaceState(null, "", "/?schedule-digest=1");
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing simulated profile");
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = {
    platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId),
    switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined,
  };
  session.start();
  await advance(900);
});
afterEach(async () => {
  cleanup();
  await act(async () => { await Promise.resolve(); });
  app.session.stop();
  window.__sim?.host.dispose();
  history.replaceState(null, "", "/");
  vi.useRealTimers();
});

it("a reconnect keeps a time being changed and shows a time another phone changed", async () => {
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestSettingsPage />
  </RouteProvider></AppProvider>);
  await advance(); await advance();
  const start = screen.getByLabelText<HTMLInputElement>("Start of quiet window");
  const end = screen.getByLabelText<HTMLInputElement>("Digest delivery time");
  expect([start.value, end.value]).toEqual(["22:00", "07:00"]);
  fireEvent.change(end, { target: { value: "06:30" } });
  // Another phone moves the start of the window while this one is editing.
  window.__sim!.host.schedules.setDigestSettings({ enabled: true, start_minute: 23 * 60, end_minute: 7 * 60 }, allGrants);

  const since = Date.now();
  act(() => app.session.link.set({ state: "offline", since, reason: "lost", retryAt: null }));
  expect(screen.getByText("Connect to this computer to change its schedule digest.")).toBeTruthy();
  expect(end.isConnected && end.disabled).toBe(true);
  expect(end.value).toBe("06:30");

  act(() => app.session.link.set({ state: "online", since, route: "direct" }));
  await advance(); await advance();
  expect(end.isConnected).toBe(true);
  expect([start.value, end.value]).toEqual(["23:00", "06:30"]);
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save digest settings" });
  expect(save.disabled).toBe(false);
  fireEvent.click(save);
  await advance();
  expect(window.__sim!.host.schedules.digestQuery({ kind: "schedule_digest_settings" })).toEqual({
    kind: "schedule_digest_settings", settings: { enabled: true, start_minute: 23 * 60, end_minute: 6 * 60 + 30 },
  });
});

it("a failed read after a reconnect keeps the times being changed beside the error", async () => {
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestSettingsPage />
  </RouteProvider></AppProvider>);
  await advance(); await advance();
  const end = screen.getByLabelText<HTMLInputElement>("Digest delivery time");
  fireEvent.change(end, { target: { value: "06:30" } });

  const real = app.session.query.bind(app.session);
  const query = vi.spyOn(app.session, "query").mockImplementation(((q: { kind: string }) =>
    q.kind === "schedule_digest_settings" ? Promise.reject(new Error("The computer did not answer.")) : real(q as never)) as typeof app.session.query);
  const since = Date.now();
  act(() => app.session.link.set({ state: "offline", since, reason: "lost", retryAt: null }));
  act(() => app.session.link.set({ state: "online", since, route: "direct" }));
  await advance(); await advance();
  expect(query).toHaveBeenCalledWith({ kind: "schedule_digest_settings" });
  expect(screen.getByRole("button", { name: "Try again" })).toBeTruthy();
  expect(end.isConnected).toBe(true);
  expect(end.value).toBe("06:30");

  query.mockRestore();
  fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await advance(); await advance();
  expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  expect(end.isConnected && end.value).toBe("06:30");
});
