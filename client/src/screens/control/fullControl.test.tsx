// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { prefs } from "../../app/prefs";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import * as captures from "../../dev/sim/annotate";
import { clockTime } from "../../design/time";
import { sha256Hex } from "../../host/transfer";
import { CommandError, HostSession, OutcomeUnknownError } from "../../host/session";
import { goalKey } from "./computerReview";
import { Shell } from "../../shell/Shell";
import { clampPan, followPointer, twoFingerIntent, TWO_FINGER_SLOP } from "./gestures";
import { screenGravity, tiltVelocity, TILT_SPEED } from "./tilt";
import type { Picture } from "./useMedia";

// A display full screen: on its side, or while this phone controls it, the
// picture fills the screen and the controls lie over it, hide in one tap, and
// keep every running task's Stop at most two taps away (D-054).
let app: App;
let landscape = false;
// A current picture, so the computer can be taken over.
const picture = { current: { at: 0, revision: 1, connected: true, error: null } as Picture };
vi.mock("./useMedia", async (importOriginal) => ({
  ...await importOriginal<typeof import("./useMedia")>(),
  useMedia: () => ({ picture: picture.current, latest: picture, canvas: { current: null }, retry: vi.fn(), reopen: vi.fn() }),
}));
const immersive = vi.fn();
const flush = () => act(async () => { await vi.advanceTimersByTimeAsync(900); });
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers(); landscape = false; immersive.mockClear();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  HTMLElement.prototype.setPointerCapture ??= () => {};
  HTMLElement.prototype.releasePointerCapture ??= () => {};
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query.includes("landscape") ? landscape : false, media: query,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
  }));
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = { ...createSimPlatform(), immersive };
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
  app.ui.selectProject(ids.pTide);
});
afterEach(() => {
  cleanup(); prefs.set((p) => ({ ...p, tiltPan: false }));
  app.session.stop(); window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

async function open(targetId = ids.tgHdmi) {
  render(<AppProvider app={app}><Shell /></AppProvider>);
  await flush();
  act(() => app.ui.selectTab("control"));
  picture.current = { ...picture.current, at: Date.now(), revision: app.session.state.get().targets.find((t) => t.target_id === targetId)?.geometry.revision ?? 1 };
  act(() => app.ui.push({ screen: "desktop", targetId }));
  await vi.waitFor(async () => {
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(document.querySelector(".desktop-screen")).not.toBeNull();
  }, { timeout: 10_000 });
  await flush();
}
const full = () => document.querySelector(".app")!.classList.contains("app--full");
const shown = () => within([...document.querySelectorAll<HTMLElement>(".route")].find((r) => !r.classList.contains("is-hidden") && r.closest(".tab:not(.is-hidden)"))!);

// Synthetic pixels and decoding; use the real transfer, task and timeline paths.
async function reviewPicture() {
  const bytes = new Uint8Array([1, 2, 3, 4]);
  const hash = await sha256Hex(new Blob([bytes]));
  vi.spyOn(captures, "captureTarget").mockImplementation(async (host, target_id) => ({
    kind: "artifact_captured", artifact: host.addArtifact(bytes, "image/png", hash, "Display", null,
      { target_id, geometry: host.targets.find(t => t.target_id === target_id)!.geometry, captured_at: Date.now() }),
  }));
  vi.stubGlobal("createImageBitmap", async () => ({ width: 1920, height: 1080, close() {} }));
  await open();
  const commands = vi.spyOn(app.session, "command");
  fireEvent.click(shown().getByRole("button", { name: "Show me" }));
  expect(commands).not.toHaveBeenCalled();
  fireEvent.change(screen.getByLabelText("Question"), { target: { value: "Where is the clock?" } });
  fireEvent.click(screen.getByRole("button", { name: "Take a picture to review" }));
  // SubtleCrypto resolves off the fake timer clock.
  await vi.waitFor(async () => {
    await flush();
    expect(document.querySelector(".guide-preview img")).not.toBeNull();
  });
  expect(commands.mock.calls.map(([body]) => body.command)).toEqual(["capture_target", "create_download"]);
  const btn = screen.getByRole("button", { name: "Send picture and ask" }) as HTMLButtonElement;
  expect(btn.disabled).toBe(true);
  fireEvent.load(screen.getByRole("img", { name: /screenshot/ }));
  expect(btn.disabled).toBe(false);
  return { commands, btn, hash };
}

it("dictates inside the guide, but cancels when another dialog covers it", async () => {
  await open();
  const commands = vi.spyOn(app.session, "command");
  fireEvent.click(shown().getByRole("button", { name: "Show me" }));
  const question = screen.getByLabelText("Question") as HTMLTextAreaElement;
  const record = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Dictate question" }));
    fireEvent.click(screen.getByRole("button", { name: "Record" }));
    await flush();
    expect(question.value).toContain("Give these");
    expect((screen.getByRole("button", { name: "Take a picture to review" }) as HTMLButtonElement).disabled).toBe(true);
  };
  await record();
  const cover = document.createElement("dialog");
  document.body.append(cover);
  try {
    cover.showModal();
    await flush();
    expect(question.value).toBe("");
    expect(screen.queryByRole("button", { name: "Done" })).toBeNull();
  } finally { cover.remove(); }
  await record();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await flush(); await flush();
  expect(question.value).toBe("Give the heading and cards more breathing room.");
  fireEvent.change(question, { target: { value: "Where is the clock?" } });
  expect(question.value).toBe("Where is the clock?");
  expect(commands).not.toHaveBeenCalled();
});

it("shows a point on the reviewed picture and never starts computer use from an answer", async () => {
  const { commands, btn, hash } = await reviewPicture();
  fireEvent.click(btn);
  await flush(); await flush(); await flush();
  const starts = commands.mock.calls.filter(([c]) => c.command === "create_task");
  expect(starts).toHaveLength(1);
  expect(starts[0]![0]).toMatchObject({ kind: "coding", mode: "ask", target_id: null, browser: false,
    access: { read: [ids.pTide], write: [], internet: false, local_network: false },
    bundle: { sources: [{ sha256: hash, width: 1920, height: 1080, origin: { kind: "host_capture", target_id: ids.tgHdmi } }] } });
  expect(screen.getByText("The clock is on the top bar, at the far right.")).toBeTruthy();
  expect(document.querySelector<HTMLElement>(".guide-preview .picture-ring")?.style.left).toBe("96%");
  expect(document.querySelector(".live-picture .picture-ring")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Review computer use" }));
  await flush();
  expect(JSON.parse(localStorage.getItem(goalKey(app.profile.profileId, ids.pTide))!)).toMatchObject({ goal: "Where is the clock?", target: ids.tgHdmi });
  expect(commands.mock.calls.filter(([c]) => c.command === "create_task")).toHaveLength(1);
});

it("checks an unanswered question without sending the screenshot twice", async () => {
  landscape = true;
  const { commands, btn } = await reviewPicture();
  commands.mockRejectedValueOnce(new OutcomeUnknownError("unanswered"));
  fireEvent.click(btn); await flush();
  const query = vi.spyOn(app.session, "query");
  fireEvent.click(screen.getByRole("button", { name: "Check status" })); await flush();
  const starts = commands.mock.calls.filter(([c]) => c.command === "create_task");
  expect(starts).toHaveLength(1);
  expect(query).toHaveBeenCalledWith({ kind: "command_status", command_id: starts[0]![1]?.commandId });
  expect(screen.queryByRole("button", { name: "Send picture and ask" })).toBeNull();
});

it("recovers a real task after a lost reply and a refused status lookup, without a second send", async () => {
  const { commands, btn } = await reviewPicture();
  commands.mockImplementationOnce((body, options) => {
    void HostSession.prototype.command.call(app.session, body, options);
    return new Promise(() => {});
  });
  fireEvent.click(btn);
  await act(async () => { await vi.advanceTimersByTimeAsync(11_000); });
  const query = vi.spyOn(app.session, "query");
  query.mockRejectedValueOnce(new CommandError({ code: "unsupported", message: "Can't look up right now" }, null));
  fireEvent.click(screen.getByRole("button", { name: "Check status" })); await flush();
  expect(screen.queryByRole("button", { name: "Send picture and ask" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Check status" })); await flush(); await flush();
  expect(screen.getByText("The clock is on the top bar, at the far right.")).toBeTruthy();
  expect(commands.mock.calls.filter(([c]) => c.command === "create_task")).toHaveLength(1);
});

it("keeps a mismatched receipt uncertain, but unlocks editing after a confirmed refusal", async () => {
  const { commands, btn } = await reviewPicture();
  commands.mockRejectedValueOnce(new OutcomeUnknownError("lost"));
  fireEvent.click(btn); await flush();
  const id = commands.mock.calls.find(([c]) => c.command === "create_task")![1]!.commandId!;
  const query = vi.spyOn(app.session, "query");
  for (const command_id of ["other", id]) {
    query.mockResolvedValueOnce({ kind: "command_status", receipt: { command_id, status: "rejected", seq: null,
      result: null, error: { code: "unsupported", message: "Question refused" } } });
    fireEvent.click(screen.getByRole("button", { name: "Check status" })); await flush();
    expect(!!screen.queryByRole("button", { name: "Send picture and ask" })).toBe(command_id === id);
  }
  expect(commands.mock.calls.filter(([c]) => c.command === "create_task")).toHaveLength(1);
});

it.each(["grants", "private step elsewhere", "lock", "display size"])("drops a reviewed picture on a change to %s", async change => {
  const { commands } = await reviewPicture();
  act(() => app.session.state.set(s => {
    if (change === "grants") return { ...s, grants: { ...s.grants!, transfers: false } };
    if (change === "display size") return { ...s, targets: s.targets.map(t => t.target_id !== ids.tgHdmi ? t :
      { ...t, geometry: { ...t.geometry, revision: t.geometry.revision + 1 } }) };
    const control = { ...s.control };
    if (change === "lock") control[ids.tgHdmi] = { ...control[ids.tgHdmi]!, desktop_lock: "locked" };
    else control[ids.tgDp1] = { ...control[ids.tgDp1]!, private_step: { requested_at: 1, input_stopped: "requested",
      managed_screenshots_stopped: "requested", uncovered_routes: [], prior_observations_delivered: 6, ready: false } };
    return { ...s, control };
  }));
  expect(document.querySelector(".guide-preview")).toBeNull();
  expect(commands.mock.calls.some(([c]) => c.command === "create_task")).toBe(false);
});

it.each(["older computer", "no folder limits"])('never falls back to a less restricted question: %s', async change => {
  const { commands } = await reviewPicture();
  act(() => app.session.state.set(s => ({ ...s, capabilities: { ...s.capabilities!, ...(change === "older computer"
    ? { features: s.capabilities!.features.filter(f => f !== "screen_guide_v1") }
    : { conversation_access: { state: "unsupported" as const, reason: "No folder limits" } }) } })));
  expect(document.querySelector(".guide-preview")).toBeNull();
  expect(shown().queryByRole("button", { name: "Show me" })).toBeNull();
  expect(commands.mock.calls.some(([c]) => c.command === "create_task")).toBe(false);
});

it.each(["unsupported host", "key", "Google"])('checks Antigravity folder support and sign-in before capture: %s', async variant => {
  await open();
  const account = window.__sim!.host.accounts.view.accounts.find(a => a.account_id === "antigravity")!;
  account.sign_in_method = variant === "key" ? "gemini_api_key" : "google";
  act(() => app.session.state.set(s => ({ ...s, projects: { ...s.projects, [ids.pTide]: { ...s.projects[ids.pTide]!,
    default_harness: "antigravity", default_model: null, default_effort: null } },
    capabilities: variant === "unsupported host" ? { ...s.capabilities!,
      features: s.capabilities!.features.filter(f => f !== "screen_guide_antigravity_v1") } : s.capabilities })));
  const commands = vi.spyOn(app.session, "command");
  fireEvent.click(shown().getByRole("button", { name: "Show me" }));
  await flush();
  const capture = screen.getByRole("button", { name: "Take a picture to review" }) as HTMLButtonElement;
  if (variant === "unsupported host") expect(screen.getByText(/only answer screen questions on Linux/)).toBeTruthy();
  if (variant === "key") expect(screen.getByText(/needs a Google sign-in/)).toBeTruthy();
  expect(capture.disabled).toBe(variant !== "Google");
  if (variant === "Google") {
    account.sign_in_method = "gemini_api_key";
    act(() => app.session.state.set(s => ({ ...s, accountsRevision: s.accountsRevision + 1 })));
    expect(capture.disabled).toBe(true); // Do not accept the cached Google sign-in during refresh.
    await flush();
    expect(screen.getByText(/needs a Google sign-in/)).toBeTruthy();
    expect(capture.disabled).toBe(true);
  }
  expect(commands).not.toHaveBeenCalled();
});

it("gives a still picture's day once it isn't today's", async () => {
  // Taking it and reading the clock below fall in the same minute.
  vi.setSystemTime(new Date().setSeconds(0, 0));
  await reviewPicture();
  const taken = Date.now();
  expect(screen.getByText(`Still picture · ${clockTime(taken)}`)).toBeTruthy();
  vi.setSystemTime(taken + 24 * 60 * 60 * 1000);
  fireEvent.change(screen.getByLabelText("Question"), { target: { value: "Where is the calendar?" } });
  expect(clockTime(taken)).not.toBe(clockTime(taken, taken));
  expect(screen.getByText(`Still picture · ${clockTime(taken)}`)).toBeTruthy();
});

it.each(["missing", "no Ask support"])("doesn't silently switch or send when the selected agent has %s", async change => {
  const { commands, btn } = await reviewPicture();
  act(() => app.session.state.set(s => ({ ...s, harnesses: change === "missing" ? [] : s.harnesses.map(h => ({ ...h, modes: [] })) })));
  expect(btn.disabled).toBe(true);
  fireEvent.click(btn);
  expect(commands.mock.calls.some(([c]) => c.command === "create_task")).toBe(false);
});

it("upright and only watching, a display keeps the shell", async () => {
  await open();
  expect(full()).toBe(false);
  expect(document.querySelector("nav.nav")).not.toBeNull();
  expect(document.querySelector(".full-overlay")).toBeNull();
  expect(immersive).not.toHaveBeenCalledWith(true);
});

it("on its side a display fills the screen and hides the system bars until it is left", async () => {
  landscape = true;
  await open();
  expect(full()).toBe(true);
  expect(document.querySelector("nav.nav")).toBeNull();
  expect(immersive).toHaveBeenLastCalledWith(true);
  const bars = shown();
  expect(bars.getByRole("heading", { name: "Screen 2 (HDMI-A-1)" })).toBeTruthy();
  expect(bars.getByRole("status").textContent).toMatch(/Watching/);
  expect(bars.getByRole("button", { name: "Take over" })).toBeTruthy();
  // Not controlling, so no pointer tools yet.
  expect(bars.queryByRole("button", { name: /^Right.click/ })).toBeNull();
  expect(bars.queryByRole("button", { name: "Touchpad" })).toBeNull();
  fireEvent.click(bars.getByRole("button", { name: "Back" }));
  await flush();
  expect(full()).toBe(false);
  expect(immersive).toHaveBeenLastCalledWith(false);
});

it("taking control fills the screen upright too, with the pointer and Leave control over the picture", async () => {
  await open();
  fireEvent.click(shown().getAllByRole("button", { name: "Take over" })[0]!);
  await flush();
  expect(full()).toBe(true);
  const bars = shown();
  expect(bars.getByRole("status").textContent).toMatch(/You have control/);
  expect(bars.getByRole("button", { name: /Leave control/ })).toBeTruthy();
  expect(bars.getByRole("button", { name: "Keyboard" })).toBeTruthy();
  // Touch first: Right click is for the next click, and a finger drags.
  const right = bars.getByRole("button", { name: "Right-click with the next tap" });
  expect(right.getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(right);
  expect(right.getAttribute("aria-pressed")).toBe("true");
  expect(bars.queryByRole("button", { name: "Drag" })).toBeNull();
  // One name for the mode, lit while it is on.
  const touchpad = bars.getByRole("button", { name: "Touchpad" });
  expect(touchpad.getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(touchpad);
  expect(bars.getByRole("button", { name: "Touchpad" }).getAttribute("aria-pressed")).toBe("true");
  // Touchpad right-clicks at once: a plain button, with nothing left waiting.
  expect(bars.getByRole("button", { name: "Right click" }).hasAttribute("aria-pressed")).toBe(false);
  const drag = bars.getByRole("button", { name: "Drag" });
  fireEvent.click(drag);
  expect(drag.getAttribute("aria-pressed")).toBe("true");
  expect(localStorage.getItem("control.pointer-mode")).toBe("touchpad");
});

it("frees up the zoomed portrait picture while keeping Leave and the Stop list reachable", async () => {
  await open();
  fireEvent.click(shown().getAllByRole("button", { name: "Take over" })[0]!);
  await flush();
  const view = shown();
  fireEvent.click(view.getByRole("button", { name: "Zoom in" }));
  expect(view.queryByRole("group", { name: "Picture controls" })).toBeNull();
  expect(view.queryByRole("button", { name: "Keyboard" })).toBeNull();
  expect(view.getByRole("button", { name: "Leave control" })).toBeTruthy();
  const handle = within(view.getByRole("group", { name: "Controls hidden" }));
  expect(handle.getByRole("button", { name: /running tasks?\. Show Stop$/ })).toBeTruthy();
  fireEvent.click(handle.getByRole("button", { name: "Show controls" }));
  expect(view.getByRole("button", { name: "Keyboard" })).toBeTruthy();
  fireEvent.click(view.getByRole("button", { name: "Fit picture" }));
  expect(view.queryByRole("button", { name: "Show controls" })).toBeNull();
  fireEvent.click(view.getByRole("button", { name: "Zoom in" }));
  expect(view.getByRole("button", { name: "Show controls" })).toBeTruthy();
});

it("hides in one tap, leaving Show controls and the running tasks' Stops two taps away", async () => {
  landscape = true;
  await open();
  const view = shown();
  fireEvent.click(view.getByRole("button", { name: "Hide controls" }));
  expect(view.queryByRole("button", { name: "Zoom in" })).toBeNull();
  expect(view.queryByRole("heading", { name: "Screen 2 (HDMI-A-1)" })).toBeNull();
  const handle = within(view.getByRole("group", { name: "Controls hidden" }));
  fireEvent.click(handle.getByRole("button", { name: /running tasks?\. Show Stop$/ }));
  await flush();
  const rail = within(document.querySelector<HTMLElement>(".safety-rail--expanded")!);
  expect(rail.getAllByRole("button", { name: /^Stop · / }).length).toBeGreaterThan(0);
  fireEvent.click(handle.getByRole("button", { name: "Show controls" }));
  expect(view.getByRole("button", { name: "Zoom in" })).toBeTruthy();
});

it("keeps the Stop of the task driving the display on the overlay itself", async () => {
  landscape = true;
  await open(ids.tgDp1);
  const dash = app.session.state.get().tasks[ids.tDash]!;
  const stop = new RegExp(`^Stop · ${dash.title}`);
  expect(shown().getByRole("button", { name: stop })).toBeTruthy();
  fireEvent.click(shown().getByRole("button", { name: "Zoom in" }));
  expect(shown().getByRole("button", { name: "Hide controls" })).toBeTruthy();
  fireEvent.click(shown().getByRole("button", { name: "Hide controls" }));
  expect(shown().getByRole("button", { name: stop })).toBeTruthy();
});

it("offers Jev in place, and says when the computer can't let Jev control its desktop", async () => {
  landscape = true;
  await open();
  fireEvent.click(shown().getByRole("button", { name: "Let Jev control Screen 2 (HDMI-A-1)" }));
  await flush();
  // The display is already chosen; there's nothing to pick.
  let sheet = screen.getByRole("dialog", { name: "Start voice control" });
  expect(within(sheet).queryByRole("combobox")).toBeNull();
  expect((within(sheet).getByRole("button", { name: "Accept and preview commands" }) as HTMLButtonElement).disabled).toBe(true);
  cleanup();
  const host = window.__sim!.host;
  host.voice.link(host); host.voice.desktopAvailable = true;
  await open();
  fireEvent.click(shown().getByRole("button", { name: "Let Jev control Screen 2 (HDMI-A-1)" }));
  await flush();
  sheet = screen.getByRole("dialog", { name: "Start voice control" });
  expect((within(sheet).getByRole("button", { name: "Accept and preview commands" }) as HTMLButtonElement).disabled).toBe(false);
});

it("Tilt to pan is remembered", async () => {
  landscape = true;
  await open();
  const tilt = shown().getByRole("button", { name: "Tilt to pan" });
  expect(tilt.getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(tilt);
  expect(prefs.get().tiltPan).toBe(true);
  expect(shown().getByRole("button", { name: "Tilt to pan" }).getAttribute("aria-pressed")).toBe("true");
});

describe("gestures", () => {
  const size = { width: 400, height: 200 };
  it("keeps a zoomed picture covering the screen", () => {
    expect(clampPan({ zoom: 1, pan: { x: 30, y: -5 } }, size)).toEqual({ zoom: 1, pan: { x: 0, y: 0 } });
    expect(clampPan({ zoom: 2, pan: { x: 30, y: -500 } }, size)).toEqual({ zoom: 2, pan: { x: 0, y: -200 } });
  });
  it("tells a pinch from a two-finger scroll once either passes the slop", () => {
    const at = { x: 100, y: 100 };
    expect(twoFingerIntent(100, 100 + TWO_FINGER_SLOP - 1, at, { x: 105, y: 100 })).toBeNull();
    expect(twoFingerIntent(100, 160, at, { x: 105, y: 100 })).toBe("zoom");
    expect(twoFingerIntent(100, 104, at, { x: 100, y: 140 })).toBe("scroll");
  });
  it("moves a zoomed view to keep the pointer in sight", () => {
    const view = { zoom: 2, pan: { x: 0, y: 0 } };
    // The pointer at the right of the desktop is off the right of the screen.
    const moved = followPointer(view, { x: 0.9, y: 0.25 }, size);
    expect(moved.pan.x).toBeLessThan(0);
    expect(400 * 0.9 * 2 + moved.pan.x).toBeLessThanOrEqual(400 * 0.85 + 0.001);
    expect(moved.pan.y).toBe(0);
    expect(followPointer({ zoom: 1, pan: { x: 0, y: 0 } }, { x: 0.99, y: 0.99 }, size).pan).toEqual({ x: 0, y: 0 });
  });
});

describe("tilt", () => {
  const level = { x: 0, y: 0 };
  const tipped = (deg: number) => Math.sin((deg * Math.PI) / 180);
  it("turns the phone's axes into the screen's as the screen rotates", () => {
    // Held on its left side (screen rotated 90°): gravity along the phone's
    // x axis is along the screen's y axis.
    const g = screenGravity({ x: 9.81, y: 0, z: 0 }, 90)!;
    expect(g.x).toBeCloseTo(0);
    expect(g.y).toBeCloseTo(1);
    expect(screenGravity({ x: 0, y: 0, z: 0 }, 0)).toBeNull();
  });
  it("ignores a hand's tremor and speeds up the further it tips", () => {
    expect(tiltVelocity(level, { x: tipped(3), y: tipped(-3) })).toEqual({ x: 0, y: 0 });
    const some = tiltVelocity(level, { x: tipped(12), y: 0 }).x;
    const more = tiltVelocity(level, { x: tipped(20), y: 0 }).x;
    expect(some).toBeGreaterThan(0);
    expect(more).toBeGreaterThan(some);
    expect(tiltVelocity(level, { x: tipped(40), y: 0 }).x).toBeCloseTo(TILT_SPEED);
    expect(tiltVelocity(level, { x: 0, y: tipped(40) }).y).toBeCloseTo(-TILT_SPEED);
  });
});

async function openWindows() {
  await open();
  act(() => app.ui.push({ screen: "windows", targetId: ids.tgHdmi }));
  await vi.waitFor(async () => {
    await act(async () => { await vi.dynamicImportSettled(); });
    expect(document.querySelector(".windows-screen")).not.toBeNull();
  });
  await flush();
  picture.current.at = Date.now();
}

const windowLease = () => app.session.state.get().control[ids.tgHdmi]?.lease;
const releaseCommands = () => Object.values(app.session.commands.get()).filter(c => c.body.command === "release_lease");

it("keeps the same lease on Back from Apps and windows, then releases it on leaving the display", async () => {
  await openWindows();
  fireEvent.click(shown().getByRole("button", { name: "Enable control" }));
  await flush();
  const lease = windowLease();
  expect(lease?.state).toBe("active");

  fireEvent.click(shown().getByRole("button", { name: "Back" }));
  await flush();
  expect(shown().getByRole("status").textContent).toMatch(/You have control/);
  expect(windowLease()).toMatchObject({ lease_id: lease?.lease_id, state: "active" });
  expect(releaseCommands()).toHaveLength(0);

  fireEvent.click(shown().getByRole("button", { name: "Back" }));
  await flush();
  expect(windowLease()?.state).toBe("revoked");
  expect(releaseCommands()).toHaveLength(1);
});

it("does not carry control back after the phone backgrounds Apps and windows", async () => {
  await openWindows();
  fireEvent.click(shown().getByRole("button", { name: "Enable control" }));
  await flush();
  expect(windowLease()?.state).toBe("active");

  act(() => window.dispatchEvent(new Event("pagehide")));
  fireEvent.click(shown().getByRole("button", { name: "Back" }));
  await flush();
  expect(windowLease()?.state).toBe("revoked");
  expect(releaseCommands()).toHaveLength(1);
});

it("still releases a late grant when Back leaves Apps and windows before the grant", async () => {
  await openWindows();
  fireEvent.click(shown().getByRole("button", { name: "Enable control" }));
  expect(windowLease()?.state).not.toBe("active");
  fireEvent.click(shown().getByRole("button", { name: "Back" }));
  await flush();
  expect(windowLease()?.state).toBe("revoked");
  expect(releaseCommands()).toHaveLength(1);
});

it("does not release a continued lease when its Windows receipt arrives after Back", async () => {
  await openWindows();
  const original = app.session.command.bind(app.session);
  let deliver = () => {};
  const delayed = new Promise<void>((resolve) => { deliver = resolve; });
  vi.spyOn(app.session, "command").mockImplementation(async (body, options) => {
    const receipt = await original(body, options);
    if (body.command === "request_human_lease") await delayed;
    return receipt;
  });
  fireEvent.click(shown().getByRole("button", { name: "Enable control" }));
  await flush();
  const lease = windowLease();
  expect(lease?.state).toBe("active");

  fireEvent.click(shown().getByRole("button", { name: "Back" }));
  await flush();
  deliver();
  await flush();
  expect(windowLease()).toMatchObject({ lease_id: lease?.lease_id, state: "active" });
  expect(releaseCommands()).toHaveLength(0);
});
