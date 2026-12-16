// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";
import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "./context";
import { useFindings } from "./findingsFile";
import { useGithubItems, useGithubPr, useGithubProject } from "./github";
import { UiStore } from "./ui";
import { createSimPlatform } from "../dev/sim/platform";
import { ids } from "../dev/sim/scenario";
import { HostSession } from "../host/session";

let app: App;
const advance = async (ms = 500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const wrapper = ({ children }: { children: ReactNode }) => <AppProvider app={app}>{children}</AppProvider>;

beforeEach(async () => {
  vi.useFakeTimers();
  localStorage.clear();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing profile");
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
  app.session.stop();
  window.__sim?.host.dispose();
  app.ui.persistNow();
  await advance(20);
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

const readers: [string, () => { loading: boolean }][] = [
  ["a project's GitHub settings", () => useGithubProject(ids.pTide)],
  ["a project's issues", () => useGithubItems(ids.pTide, "issues")],
  ["a pull request", () => useGithubPr(ids.pTide, 214)],
  ["a project's FINDINGS.md", () => useFindings(ids.pTide)],
];

it.each(readers)("stops showing %s as loading when the phone goes offline mid-read", async (_, read) => {
  const { result } = renderHook(read, { wrapper });
  expect(result.current.loading).toBe(true);
  act(() => app.session.link.set({ state: "idle" }));
  await advance(1000);
  expect(result.current.loading).toBe(false);
});
