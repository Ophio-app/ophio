// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { FileDelivery } from "./FileDelivery";

let app: App;
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
/** The drive's folder card, which has its own Use this folder button. */
const driveCard = () => within(screen.getByLabelText("Folder on the drive").closest(".settings-card") as HTMLElement);
const wrapper = ({ children }: { children: ReactNode }) => <AppProvider app={app}>{children}</AppProvider>;

beforeEach(async () => {
  vi.useFakeTimers();
  localStorage.clear();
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
  vi.useRealTimers();
});

it("a reconnect keeps the drive folder being typed", async () => {
  window.__sim!.host.checklists.delivery = { delivery: { kind: "drive", remote: "gdrive", folder: "Ophio" }, revision: 1 };
  render(<FileDelivery />, { wrapper });
  await advance(1000);
  const field = screen.getByLabelText("Folder on the drive") as HTMLInputElement;
  expect(field.value).toBe("Ophio");
  fireEvent.change(field, { target: { value: "Ophio/Taxes" } });
  const since = Date.now();
  act(() => app.session.link.set({ state: "offline", since, reason: "lost", retryAt: null }));
  act(() => app.session.link.set({ state: "online", since, route: "direct" }));
  await advance(1000);
  expect(field.value).toBe("Ophio/Taxes");
  expect(driveCard().getByRole("button", { name: "Use this folder" })).toBeTruthy();
});

it("the drive folder follows a change saved from here", async () => {
  window.__sim!.host.checklists.delivery = { delivery: { kind: "drive", remote: "gdrive", folder: "Ophio" }, revision: 1 };
  render(<FileDelivery />, { wrapper });
  await advance(1000);
  const field = screen.getByLabelText("Folder on the drive") as HTMLInputElement;
  fireEvent.change(field, { target: { value: "/Ophio/Taxes/" } });
  fireEvent.click(driveCard().getByRole("button", { name: "Use this folder" }));
  await advance(1000);
  expect(window.__sim!.host.checklists.delivery.delivery).toEqual({ kind: "drive", remote: "gdrive", folder: "Ophio/Taxes" });
  expect(field.value).toBe("Ophio/Taxes");
  expect(driveCard().queryByRole("button", { name: "Use this folder" })).toBeNull();
});
