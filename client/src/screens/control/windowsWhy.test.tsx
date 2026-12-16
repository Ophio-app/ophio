// SPDX-License-Identifier: Apache-2.0
import { StrictMode, type ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { RouteProvider } from "../../shell/Screen";
import Windows from "./Windows";
import SafetyStrip from "./SafetyStrip";
import { UrgentSlot } from "../../design/urgent";
import type { Picture } from "./useMedia";
import { useControl } from "./useControl";

let app: App;
const picture = { current: { at: 0, revision: 1, connected: true, error: null } as Picture };
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const route = { screen: "windows" as const, targetId: ids.tgHdmi };
const wrapper = ({ children }: { children: ReactNode }) => (
  <StrictMode>
    <AppProvider app={app}><RouteProvider value={{ tab: "control", route, depth: 1, active: true }}>{children}</RouteProvider></AppProvider>
  </StrictMode>
);
vi.mock("./useMedia", async (importOriginal) => ({
  ...await importOriginal<typeof import("./useMedia")>(),
  useMedia: () => ({ picture: picture.current, latest: picture, canvas: { current: null }, retry: vi.fn(), reopen: vi.fn() }),
}));

beforeEach(async () => {
  vi.useFakeTimers();
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing simulated profile");
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
  picture.current = { at: Date.now(), revision: app.session.state.get().targets.find((t) => t.target_id === ids.tgHdmi)?.geometry.revision ?? 1, connected: true, error: null };
});
afterEach(async () => {
  cleanup();
  await act(async () => { await Promise.resolve(); });
  app.session.stop();
  window.__sim?.host.dispose();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("says why window and app actions are off until control is enabled", async () => {
  render(<Windows route={route} />, { wrapper });
  await advance(300);
  expect(screen.getAllByText("Focus, Close and Open work once you enable control below.").length).toBeGreaterThan(0);
  expect((screen.getByRole("button", { name: "Enable control" }) as HTMLButtonElement).disabled).toBe(false);
});

it("says what is holding Enable control back", async () => {
  const host = window.__sim?.host;
  if (!host) throw new Error("Missing host");
  const reason = "Computer control needs the on-computer Stop. Run a desktop notification service that supports actions.";
  host.host.capabilities.input = { state: "temporarily_unavailable", reason };
  act(() => host.emit({ type: "capabilities_changed", capabilities: host.host.capabilities }));
  render(<Windows route={route} />, { wrapper });
  await advance(300);
  expect((screen.getByRole("button", { name: "Enable control" }) as HTMLButtonElement).disabled).toBe(true);
  expect(screen.getByText(reason)).toBeTruthy();
});

async function enableWindowControl() {
  render(<UrgentSlot.Provider value={SafetyStrip}><Windows route={route} /></UrgentSlot.Provider>, { wrapper });
  await advance(300);
  fireEvent.click(screen.getByRole("button", { name: "Enable control" }));
  await advance(650);
}

it("calls the window preview a picture, not read-only, while this device has control", async () => {
  await enableWindowControl();
  expect(screen.getByText("You have control")).toBeTruthy();
  expect(screen.getByText("Picture only · touch off")).toBeTruthy();
  expect(screen.queryByText("Watch · read-only")).toBeNull();
});

it("keeps Cancel and Request close together, with Stop directly available and Leave behind Safety", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  await enableWindowControl();
  const closeWindow = () => fireEvent.click(screen.getAllByRole("button", { name: "Close window…" })[0]!);
  closeWindow();
  const dialog = within(screen.getByRole("dialog", { name: "Close this window?" }));
  const request = dialog.getByRole("button", { name: "Request close" });
  const cancel = dialog.getByRole("button", { name: "Cancel" });
  expect(request.closest("footer")).toBe(cancel.closest("footer"));
  expect(dialog.queryByRole("button", { name: "Leave control" })).toBeNull();
  expect(dialog.getByRole("button", { name: /^Stop · / })).toBeTruthy();
  fireEvent.click(cancel);
  expect(screen.queryByRole("dialog", { name: "Close this window?" })).toBeNull();
  expect(app.session.state.get().control[route.targetId]?.lease?.state).toBe("active");
  expect(window.__sim?.host.windows.actions).toHaveLength(0);

  closeWindow();
  const reopened = within(screen.getByRole("dialog", { name: "Close this window?" }));
  fireEvent.click(reopened.getByRole("button", { name: /^Safety ·/ }));
  fireEvent.click(reopened.getByRole("button", { name: "Leave control" }));
  await advance(300);
  expect(screen.queryByRole("dialog", { name: "Close this window?" })).toBeNull();
  expect(app.session.state.get().control[route.targetId]?.lease?.state).toBe("revoked");
  expect(window.__sim?.host.windows.actions).toHaveLength(0);
});

it("Leave control gives up the display even while another open view of it also has control", async () => {
  // On a wide screen, Desktop for the same display can be open in the other pane.
  let other: ReturnType<typeof useControl> | null = null;
  function OtherPane() {
    other = useControl(route.targetId, picture, true);
    return null;
  }
  render(<UrgentSlot.Provider value={SafetyStrip}><OtherPane /><Windows route={route} /></UrgentSlot.Provider>, { wrapper });
  await advance(300);
  act(() => other!.arm());
  fireEvent.click(screen.getByRole("button", { name: "Enable control" }));
  await advance(650);
  expect(app.session.state.get().control[route.targetId]?.lease?.state).toBe("active");
  fireEvent.click(screen.getByRole("button", { name: "Leave control" }));
  await advance(300);
  expect(app.session.state.get().control[route.targetId]?.lease?.state).toBe("revoked");
  expect(other!.enabled).toBe(false);
});
