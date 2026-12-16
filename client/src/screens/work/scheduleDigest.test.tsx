// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "../../app/App";
import { AppProvider, type App as AppContext } from "../../app/context";
import { UiStore } from "../../app/ui";
import { allGrants } from "../../dev/sim/host";
import { createSimPlatform } from "../../dev/sim/platform";
import { DEMO_DIGEST_ID } from "../../dev/sim/schedules";
import { HostSession } from "../../host/session";
import type { Platform } from "../../host/link";
import { forgetHandled } from "../../platform/handled";
import { parseOpenRoute } from "../../platform/notifications";
import { RouteProvider } from "../../shell/Screen";
import Settings from "../settings/Settings";
import Receipt from "./Receipt";
import ScheduleDigestScreen from "./ScheduleDigest";
import { Schedules } from "./Schedules";

let platform: Platform;
let directSession: HostSession | undefined;
vi.mock("../../host", () => ({ loadPlatform: async () => platform }));

async function advance(ms = 750) {
  await act(async () => {
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(ms);
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-21T06:59:55Z"));
  forgetHandled();
  localStorage.clear();
  history.replaceState(null, "", "/?schedule-digest=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  platform = createSimPlatform();
});
afterEach(() => {
  cleanup();
  directSession?.stop(); directSession = undefined;
  window.__sim?.host.dispose();
  history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

it("takes the simulator notification tap through the app to a grouped digest and opens that run's receipt", async () => {
  render(<App />);
  for (let i = 0; i < 4; i++) await advance();
  const open = screen.getByRole("button", { name: "Open digest" });
  expect(within(open.closest(".toast") as HTMLElement).getByText("Morning schedule digest: 4 ran overnight, 1 needs you.")).toBeTruthy();
  expect(digestNotes()).toMatchObject([{ alertType: "schedule_digest", want: "silent", body: "4 ran overnight, 1 needs you" }]);
  fireEvent.click(open);
  await advance(); await advance();
  const schedules = window.__sim!.host.schedules;
  expect(schedules.openedDigestRuns.size).toBe(0);
  expect(window.__sim!.device.cancelled.some(id => id.endsWith(DEMO_DIGEST_ID))).toBe(true);
  const fixture = schedules.digestQuery({ kind: "schedule_digest", attention_id: DEMO_DIGEST_ID });
  if (fixture.kind !== "schedule_digest") throw new Error("Expected a digest");
  const dependencyRun = fixture.digest?.runs.find(run => run.headline === "Two dependencies updated; tests passed.");
  expect(dependencyRun?.run_id).toBeTruthy();
  const digest = screen.getByRole("heading", { level: 1, name: "Morning schedule digest" }).closest(".screen")!;
  expect(within(digest as HTMLElement).getAllByRole("heading", { level: 2 }).map(h => h.textContent)).toEqual(["Needs you", "Found something", "Couldn’t finish", "Nothing new"]);
  fireEvent.click(screen.getByRole("button", { name: "Two dependencies updated; tests passed." }));
  await advance(); await advance();
  expect(screen.getByRole("heading", { name: "Saved on this computer" })).toBeTruthy();
  expect([...schedules.openedDigestRuns]).toEqual([dependencyRun!.run_id]);
});

async function context(): Promise<AppContext> {
  const profile = (await platform.profiles())[0]!;
  const session = directSession = new HostSession(profile.profileId, platform.control(profile.profileId));
  session.start(); await advance();
  return { platform, session, profile, profiles: [profile], ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: vi.fn() };
}

function seededRun(headline: string) {
  const run = window.__sim!.host.runs.find(run => run.outcome?.report?.scheduled?.headline === headline);
  if (!run) throw new Error(`Missing seeded run: ${headline}`);
  return run;
}

function openReceipt(app: AppContext, run: { task_id: string; run_id: string }) {
  const route = { screen: "receipt", taskId: run.task_id, runId: run.run_id } as const;
  return render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <Receipt route={route} />
  </RouteProvider></AppProvider>);
}

function adjustWindow(enabled: boolean, end: number) {
  window.__sim!.host.schedules.setDigestSettings({ enabled, start_minute: 22 * 60, end_minute: end }, allGrants);
}

function digestNotes() {
  return window.__sim!.device.notifications.filter(note => note.id.endsWith(DEMO_DIGEST_ID));
}

function deliveredDigest() {
  const result = window.__sim!.host.schedules.digestQuery({ kind: "schedule_digest", attention_id: DEMO_DIGEST_ID });
  return result.kind === "schedule_digest" ? result.digest : null;
}

it("marks an exact scheduled failure opened through a regular Receipt route, even without a structured report", async () => {
  // This fixture mounts the Receipt without the app-wide lock controller.
  delete (platform as { appLock?: unknown }).appLock;
  const { host } = window.__sim!;
  const failed = seededRun("The notes index was unavailable.");
  if (failed.outcome) delete failed.outcome.report;
  openReceipt(await context(), failed);
  await advance(); await advance();
  expect(screen.getByRole("button", { name: /Choose a run: showing .*Failed/ })).toBeTruthy();
  expect([...host.schedules.openedDigestRuns]).toEqual([failed.run_id]);
});

it("leaves a held run out after its Receipt opens before delivery", async () => {
  adjustWindow(true, 7 * 60 + 1);
  const dependency = seededRun("Two dependencies updated; tests passed.");
  delete (platform as { appLock?: unknown }).appLock;
  const receipt = openReceipt(await context(), dependency);
  await advance(); await advance();
  expect([...window.__sim!.host.schedules.openedDigestRuns]).toContain(dependency.run_id);
  expect(deliveredDigest()).toBeNull();
  receipt.unmount();
  window.__sim!.restart();
  await advance(65_000);
  const runs = deliveredDigest()?.runs;
  expect(runs).toHaveLength(3);
  expect(runs?.some(run => run.run_id === dependency.run_id)).toBe(false);
  expect(digestNotes().map(note => note.body)).toEqual(["3 ran overnight, 1 needs you"]);
});

it("releases held results once and keeps the unseen failure through restart when grouping is turned off", async () => {
  const { host } = window.__sim!;
  const standardAlerts = new Set(host.attention.map(item => item.attention_id));
  const newAlerts = () => window.__sim!.host.attention.filter(item => !standardAlerts.has(item.attention_id));
  adjustWindow(false, 7 * 60);
  // Findings and nothing new tell nobody without grouping; the failure alerts.
  expect(newAlerts().map(item => item.kind)).toEqual(["failure"]);
  expect(newAlerts().every(item => !item.quiet && !item.schedule_digest_deferred && !!item.run_id)).toBe(true);
  const released = newAlerts()[0]!;
  adjustWindow(false, 7 * 60);
  await advance(2_000);
  expect(newAlerts()).toEqual([released]);
  expect(deliveredDigest()).toBeNull();
  window.__sim!.restart();
  await advance(2_000);
  expect(newAlerts()).toEqual([released]);
  expect(window.__sim!.host.journal.some(({ event }) => event.type === "attention_upserted"
    && event.item.attention_id === released.attention_id)).toBe(false);
  expect(window.__sim!.host.schedules.digestQuery({ kind: "schedule_digest_settings" })).toMatchObject({ settings: { enabled: false } });
  expect(deliveredDigest()).toBeNull();
  expect(digestNotes()).toHaveLength(0);
});

it.each(["resolved", "handled"])("does not restore a released failure once it is %s", async status => {
  const { run_id } = seededRun("The notes index was unavailable.");
  adjustWindow(false, 7 * 60);
  window.__sim!.restart();
  const { host } = window.__sim!;
  const released = host.attention.find(item => item.run_id === run_id);
  expect(released).toBeDefined();
  if (!released) throw new Error("Missing released failure");
  if (status === "resolved") {
    await host.inside({ command: "acknowledge_attention", attention_id: released.attention_id });
  } else {
    released.alert_handled_at = Date.now();
    host.emit({ type: "attention_upserted", item: released });
  }
  window.__sim!.restart();
  expect(window.__sim!.host.attention.some(item => item.run_id === run_id)).toBe(false);
});

it("moves an open night to the later delivery time while still in the quiet window", async () => {
  adjustWindow(true, 7 * 60 + 1);
  await advance(64_999);
  expect(deliveredDigest()).toBeNull();
  expect(digestNotes()).toHaveLength(0);
  await advance(1);
  expect(deliveredDigest()?.runs).toHaveLength(4);
  expect(digestNotes()).toHaveLength(1);
  await advance(2_000);
  expect(digestNotes()).toHaveLength(1);
});

it("keeps the delivered digest without announcing it again on restart or reload", async () => {
  await advance(1_200);
  const first = deliveredDigest();
  expect(first?.runs).toHaveLength(4);
  expect(digestNotes()).toHaveLength(1);
  window.__sim!.restart();
  await advance(2_000);
  expect(deliveredDigest()).toEqual(first);
  expect(digestNotes()).toHaveLength(1);
  window.__sim!.host.dispose();
  platform = createSimPlatform();
  await advance(2_000);
  expect(deliveredDigest()).toEqual(first);
  expect(digestNotes()).toHaveLength(0);
});

it("delivers immediately if new hours place the clock outside the quiet window", () => {
  adjustWindow(true, 6 * 60 + 45);
  expect(deliveredDigest()?.runs).toHaveLength(4);
  expect(digestNotes()).toHaveLength(1);
});

it("closes the night without a digest if no notable runs remain unopened", async () => {
  const { schedules } = window.__sim!.host;
  for (const headline of ["Two dependencies updated; tests passed.", "The notes index was unavailable."]) {
    const { task_id, run_id } = seededRun(headline);
    schedules.markDigestRunOpened(task_id, run_id, allGrants);
  }
  await advance(1_200);
  expect(deliveredDigest()).toBeNull();
  expect(digestNotes()).toHaveLength(0);
  window.__sim!.restart();
  expect(digestNotes()).toHaveLength(0);
});

it("shows computer time, rejects equal times and saves wall-clock minutes back to the computer", async () => {
  window.__sim!.permissions({ tasks: true, approvals: false, admin: false });
  const app = await context();
  const route = { screen: "settings", section: "settings-schedule-digest" } as const;
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <Settings route={route} />
  </RouteProvider></AppProvider>);
  await advance(); await advance();
  expect(screen.getByText(/clock \(UTC\)/)).toBeTruthy();
  const start = screen.getByLabelText<HTMLInputElement>("Start of quiet window");
  const end = screen.getByLabelText<HTMLInputElement>("Digest delivery time");
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save digest settings" });
  expect([start.value, end.value]).toEqual(["22:00", "07:00"]);
  fireEvent.click(screen.getByRole("checkbox", { name: "Group results into a morning digest" }));
  fireEvent.change(end, { target: { value: "22:00" } });
  expect(screen.getByText("Start and delivery times must be different.")).toBeTruthy();
  expect(save.disabled).toBe(true);
  fireEvent.change(end, { target: { value: "06:45" } });
  expect(save.disabled).toBe(false);
  fireEvent.click(save);
  await advance();
  expect(window.__sim!.host.schedules.digestQuery({ kind: "schedule_digest_settings" })).toEqual({
    kind: "schedule_digest_settings", settings: { enabled: false, start_minute: 1320, end_minute: 405 },
  });
  expect(save.disabled).toBe(true);
});

it("lets a phone with only View permission read the computer’s digest settings but not change them", async () => {
  window.__sim!.permissions({ view: true, tasks: false, approvals: false, admin: false });
  const app = await context();
  const route = { screen: "settings", section: "settings-schedule-digest" } as const;
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <Settings route={route} />
  </RouteProvider></AppProvider>);
  await advance(); await advance();
  const delivery = screen.getByLabelText<HTMLInputElement>("Digest delivery time");
  expect(delivery.value).toBe("07:00");
  expect(delivery.disabled).toBe(true);
});

it("shows a missing digest as unavailable and rejects an incomplete tap route", async () => {
  const app = await context();
  const route = { screen: "schedule_digest", attentionId: "unknown" } as const;
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestScreen route={route} />
  </RouteProvider></AppProvider>);
  await advance();
  expect(screen.getByText("This digest is no longer available")).toBeTruthy();
  expect(parseOpenRoute({ kind: "schedule_digest", profileId: app.profile.profileId })).toBeNull();
  expect(parseOpenRoute({ kind: "schedule_digest", profileId: "", attentionId: DEMO_DIGEST_ID })).toBeNull();
});

it("enables the computer’s digest setting on ordinary previews without seeding an alert or a digest", async () => {
  history.replaceState(null, "", "/");
  window.__sim?.host.dispose();
  platform = createSimPlatform();
  await context();
  await advance(1500);
  const { device, host } = window.__sim!;
  expect(host.schedules.digestQuery({ kind: "schedule_digest_settings" })).toEqual({
    kind: "schedule_digest_settings", settings: { enabled: true, start_minute: 1320, end_minute: 420 },
  });
  expect(host.schedules.digestQuery({ kind: "schedule_digest", attention_id: DEMO_DIGEST_ID })).toEqual({ kind: "schedule_digest", digest: null });
  expect(device.notifications).toHaveLength(0);
});

it("does not add digest settings on a computer that does not advertise support", async () => {
  history.replaceState(null, "", "/");
  window.__sim?.host.dispose();
  platform = createSimPlatform();
  const app = await context();
  const route = { screen: "settings" } as const;
  const capabilities = app.session.state.get().capabilities!;
  app.session.state.set(s => ({ ...s, capabilities: { ...capabilities, features: capabilities.features.filter(f => f !== "schedule_digest_v1") } }));
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <Settings route={route} />
  </RouteProvider></AppProvider>);
  expect(screen.getByRole("button", { name: /^Notifications/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Morning schedule digest/ })).toBeNull();
  expect(window.__sim!.device.notifications).toHaveLength(0);
});


it("opens an already-announced digest from Scheduled without relying on a notification tap", async () => {
  const app = await context();
  const route = { screen: "schedules" } as const;
  app.ui.push(route, "work");
  const digestRoute = { screen: "schedule_digest", attentionId: DEMO_DIGEST_ID } as const;
  const renderRoute = (r: typeof route | typeof digestRoute) =>
    <AppProvider app={app}><RouteProvider value={{ tab: "work", route: r, active: true, depth: 1 }}>
      {r.screen === "schedules" ? <Schedules route={r} /> : <ScheduleDigestScreen route={r} />}
    </RouteProvider></AppProvider>;
  const view = render(renderRoute(route));
  await advance();
  fireEvent.click(screen.getByRole("button", { name: /Morning schedule digest/ }));
  expect(app.ui.get().stacks.work.slice(-2)).toEqual([route, digestRoute]);
  view.rerender(renderRoute(digestRoute));
  await advance();
  expect(screen.getByRole("heading", { name: "Needs you" })).toBeTruthy();
  expect(window.__sim!.host.schedules.openedDigestRuns.size).toBe(0);
});


it("clears a visible digest announcement on the computer without a native watcher and can reopen it", async () => {
  delete (platform as { alerts?: unknown }).alerts;
  delete (platform as { appLock?: unknown }).appLock;
  await advance(1_200);
  const app = await context();
  const route = { screen: "schedule_digest", attentionId: DEMO_DIGEST_ID } as const;
  const renderDigest = () => <AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestScreen route={route} />
  </RouteProvider></AppProvider>;
  const view = render(renderDigest());
  expect(window.__sim!.host.attention.find(a => a.attention_id === DEMO_DIGEST_ID)?.alert_handled_at).toBeUndefined();
  await advance(); await advance();
  expect(app.session.state.get().attention[DEMO_DIGEST_ID]).toMatchObject({ resolved_at: null, alert_handled_at: expect.any(Number) });
  expect(window.__sim!.host.attention.find(a => a.attention_id === DEMO_DIGEST_ID)).toMatchObject({ resolved_at: null, alert_handled_at: expect.any(Number) });
  view.unmount();
  render(renderDigest());
  await advance();
  expect(screen.getByRole("heading", { name: "Needs you" })).toBeTruthy();
  expect(window.__sim!.host.schedules.openedDigestRuns.size).toBe(0);
});


it("does not substitute a task’s current receipt when the digest has no exact run reference", async () => {
  await advance(1_200);
  const app = await context();
  const schedules = window.__sim!.host.schedules;
  const query = schedules.digestQuery.bind(schedules);
  vi.spyOn(schedules, "digestQuery").mockImplementation(request => {
    const result = query(request);
    if (result.kind === "schedule_digest" && result.digest) {
      result.digest.runs[0] = { ...result.digest.runs[0]!, headline: "No receipt fixture", run_id: null };
    }
    return result;
  });
  const route = { screen: "schedule_digest", attentionId: DEMO_DIGEST_ID } as const;
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestScreen route={route} />
  </RouteProvider></AppProvider>);
  await advance();
  expect(screen.getByText("No receipt fixture")).toBeTruthy();
  expect(screen.getByText("No receipt for this run")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /No receipt fixture/ })).toBeNull();
});

it("keeps the first results when loading the rest of a daytime digest", async () => {
  await advance(1_200);
  const app = await context();
  const schedules = window.__sim!.host.schedules;
  const query = schedules.digestQuery.bind(schedules);
  const digestQuery = vi.spyOn(schedules, "digestQuery").mockImplementation(request => {
    const result = query(request);
    if (result.kind !== "schedule_digest" || !result.digest) return result;
    const all = query({ kind: "schedule_digest", attention_id: DEMO_DIGEST_ID });
    if (all.kind !== "schedule_digest" || !all.digest) throw new Error("Missing digest fixture");
    return { ...result, total_runs: all.digest.runs.length, next_offset: request.kind === "schedule_digest" && request.offset ? undefined : 1,
      digest: { ...all.digest, daytime: true, runs: request.kind === "schedule_digest" && request.offset ? all.digest.runs.slice(1) : all.digest.runs.slice(0, 1) } };
  });
  const route = { screen: "schedule_digest", attentionId: DEMO_DIGEST_ID } as const;
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, active: true, depth: 1 }}>
    <ScheduleDigestScreen route={route} />
  </RouteProvider></AppProvider>);
  await advance();
  expect(screen.getByRole("heading", { name: "Schedule digest" })).toBeTruthy();
  expect(screen.getByText(/Results from 4 scheduled runs/)).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Needs you" })).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Found something" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show more results" }));
  await advance();
  expect(digestQuery).toHaveBeenCalledWith(expect.objectContaining({ kind: "schedule_digest", offset: 1 }));
  expect(screen.getByRole("heading", { name: "Needs you" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: "Found something" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Show more results" })).toBeNull();
});
