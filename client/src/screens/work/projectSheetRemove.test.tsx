// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { hideWarning } from "../../app/warnings";
import { Toasts } from "../../design/Toast";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import ProjectSheet from "./ProjectSheet";

// With its warning turned off, Remove and Delete in project settings send at
// once, with no confirm screen to show the computer's answer: a refusal has
// to be a toast, and a fast second tap must not send it twice.

let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const wrapper = ({ children }: { children: ReactNode }) => <AppProvider app={app}><RouteProvider value={{ tab: "work", route: { screen: "work" }, depth: 1, active: true }}>{children}<Toasts /></RouteProvider></AppProvider>;
const sent = (command: string) => vi.mocked(app.session.command).mock.calls.filter(([c]) => c.command === command);
beforeEach(async () => {
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
  vi.spyOn(app.session, "command");
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); app.ui.persistNow();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

it("says so when the computer refuses a project removed without the warning", async () => {
  hideWarning("project.remove");
  const project = app.session.state.get().projects[ids.pTide]!;
  const close = vi.fn();
  render(<ProjectSheet project={project} onClose={close} />, { wrapper });
  vi.mocked(app.session.command).mockRejectedValueOnce(new Error("The computer refused to remove it"));
  fireEvent.click(screen.getByRole("button", { name: /^Remove tide/i }));
  await advance();
  expect(screen.getByText(/The computer refused to remove it/)).toBeTruthy();
  expect(close).not.toHaveBeenCalled();
});

it("sends one removal for a fast double tap without the warning", async () => {
  hideWarning("project.remove");
  const project = app.session.state.get().projects[ids.pTide]!;
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  const row = screen.getByRole("button", { name: /^Remove tide/i });
  fireEvent.click(row); fireEvent.click(row);
  await advance();
  expect(sent("remove_project")).toHaveLength(1);
});

it("says so when the computer refuses a one-off deleted without the warning", async () => {
  hideWarning("project.delete");
  const project = app.session.state.get().projects[ids.pZine]!;
  expect(project.one_off).toBe(true);
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  vi.mocked(app.session.command).mockRejectedValueOnce(new Error("The computer refused to delete it"));
  fireEvent.click(screen.getByRole("button", { name: /^Delete it/i }));
  await advance();
  expect(screen.getByText(/The computer refused to delete it/)).toBeTruthy();
});
