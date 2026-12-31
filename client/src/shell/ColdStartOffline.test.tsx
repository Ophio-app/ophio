// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../app/context";
import { UiStore } from "../app/ui";
import { createSimPlatform } from "../dev/sim/platform";
import { HostSession } from "../host/session";
import { ColdStartOffline } from "./ColdStartOffline";
import { RouteProvider } from "./Screen";

afterEach(() => cleanup());

it.each([false, true])("offers updates, not another connection attempt, for incompatible versions (retried: %s)", async (retried) => {
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const ui = new UiStore(profile.profileId);
  const app: App = { platform, profile, profiles: [profile], session, ui,
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  const route = { screen: "work" } as const;
  if (retried) session.link.set({ state: "connecting", attempt: 3 });
  const reconnect = vi.spyOn(session, "reconnect");
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", depth: 0, active: true, route }}>
    <ColdStartOffline route={route}><p>Uncached tasks</p></ColdStartOffline>
  </RouteProvider></AppProvider>);
  act(() => session.link.set({ state: "failed", reason: "incompatible_version", detail: "Update the computer to continue." }));
  expect(screen.getByRole("heading", { name: "An update is needed" })).toBeTruthy();
  expect(screen.getByText(/use different versions that cannot connect/)).toBeTruthy();
  expect(screen.queryByText(/Connecting…|Still trying, attempt/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Retry connection" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Check updates" }));
  expect(ui.get().stacks[ui.get().tab].at(-1)).toEqual({ screen: "settings", section: "settings-versions" });
  expect(reconnect).not.toHaveBeenCalled();
  ui.retire(); session.stop();
});

it("shows the connection fallback on To-Do before this phone has heard its computer", async () => {
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const ui = new UiStore(profile.profileId);
  const app: App = { platform, profile, profiles: [profile], session, ui,
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  const route = { screen: "todo" } as const;
  expect(session.state.get().host).toBeNull();
  session.link.set({ state: "offline", since: Date.now(), reason: "No answer.", retryAt: null });
  vi.useFakeTimers();
  try {
    render(<AppProvider app={app}><RouteProvider value={{ tab: "todo", depth: 0, active: true, route }}>
      <ColdStartOffline route={route}><p>Uncached To-Do content</p></ColdStartOffline>
    </RouteProvider></AppProvider>);
    act(() => { vi.advanceTimersByTime(4000); });
    expect(screen.getByRole("heading", { name: `Can’t reach ${profile.name}` })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry connection" })).toBeTruthy();
    expect(screen.queryByText("Uncached To-Do content")).toBeNull();
  } finally { cleanup(); ui.retire(); session.stop(); vi.useRealTimers(); }
});

it("points a permission-blocked connection to Android Settings, without claiming to retry by itself", async () => {
  localStorage.clear();
  const platform = createSimPlatform();
  const open = vi.fn(async () => {});
  platform.openLocalNetworkSettings = open;
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const ui = new UiStore(profile.profileId);
  const app: App = { platform, profile, profiles: [profile], session, ui,
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  const route = { screen: "work" } as const;
  session.link.set({ state: "failed", reason: "local_network_permission", detail: "Local network access was not granted." });
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", depth: 0, active: true, route }}>
    <ColdStartOffline route={route}><p>Uncached tasks</p></ColdStartOffline>
  </RouteProvider></AppProvider>);
  expect(screen.getByText(/In Android Settings, open Permissions/)).toBeTruthy();
  expect(screen.queryByText(/keeps trying by itself/)).toBeNull();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Open Android Settings" })); });
  expect(open).toHaveBeenCalledOnce();
  ui.retire(); session.stop();
});

it("says it is connecting while the first try is under way, and only then that it can't", async () => {
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  vi.useFakeTimers();
  try {
    const session = new HostSession(profile.profileId, platform.control(profile.profileId));
    const ui = new UiStore(profile.profileId);
    const app: App = { platform, profile, profiles: [profile], session, ui,
      switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
    const route = { screen: "work" } as const;
    session.link.set({ state: "connecting", attempt: 1 });
    render(<AppProvider app={app}><RouteProvider value={{ tab: "work", depth: 0, active: true, route }}>
      <ColdStartOffline route={route}><p>Uncached tasks</p></ColdStartOffline>
    </RouteProvider></AppProvider>);
    const cannot = () => screen.queryByRole("heading", { name: `Can’t reach ${profile.name}` });
    expect(screen.getByRole("status").textContent).toBe(`Connecting to ${profile.name}…`);
    expect(cannot()).toBeNull();
    act(() => { vi.advanceTimersByTime(20); });
    act(() => session.link.set({ state: "offline", since: Date.now(), reason: "No answer.", retryAt: Date.now() + 3000 }));
    expect(cannot()).toBeNull();
    act(() => session.link.set({ state: "connecting", attempt: 2 }));
    expect(cannot()).toBeNull();
    act(() => { vi.advanceTimersByTime(3979); });
    expect(cannot()).toBeNull();
    act(() => { vi.advanceTimersByTime(1); });
    expect(cannot()).toBeTruthy();
    // Trying again keeps saying so, rather than going back and forth.
    act(() => session.link.set({ state: "offline", since: Date.now(), reason: "No answer.", retryAt: null }));
    act(() => session.link.set({ state: "connecting", attempt: 1 }));
    expect(cannot()).toBeTruthy();
    ui.retire(); session.stop();
  } finally { vi.useRealTimers(); }
});
