// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { SpeechEvent } from "../../host/link";
import type { HostState } from "../../state/projection";
import { emptyHostState } from "../../state/projection";
import type { Availability, ReadinessCheck } from "../../protocol/types";
import type { AnnotationDraft, AnnotationStore } from "../../state/annotations";
import { Speech } from "./SpeechView";
let online = true;
let speech: Availability | undefined;
let checks: ReadinessCheck[] = [];
const push = vi.fn();
let listener: ((event: SpeechEvent) => void) | undefined;
let connected = false;
let finishRequest: (() => Promise<boolean>) | undefined;
let routeActive = true;
const onRecording = vi.fn((active: boolean, finish?: () => Promise<boolean>) => {
  finishRequest = active ? finish : undefined;
});
const send = vi.fn(() => connected);
const close = vi.fn();
const platform = { speech: () => ({ send, close, listen: (l: (event: SpeechEvent) => void) => { listener = l; return () => { listener = undefined; }; } }) };
vi.mock("../../app/context", () => ({
  useApp: () => ({ platform, profile: { profileId: "phone", name: "studio" }, ui: { push } }),
  useHost: <T,>(select: (s: HostState) => T) =>
    select({
      ...emptyHostState,
      capabilities: speech ? ({ speech } as HostState["capabilities"]) : null,
      readiness: { checks } as HostState["readiness"],
    }),
  useLink: () => ({ state: online ? "online" : "offline" }),
}));
vi.mock("../../shell/Screen", () => ({ useRoute: () => ({ active: routeActive }) }));
const draft = { id: "d", createdAt: 0 } as AnnotationDraft;
const store = { update: vi.fn(), record: vi.fn(), arrive: vi.fn() } as unknown as AnnotationStore;
const view = () => render(<Speech draft={draft} store={store} recordingTarget={null} onRecording={onRecording} />);
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  online = true;
  routeActive = true;
  speech = { state: "available" };
  checks = [{ area: "speech", label: "Speech", status: "passed", detail: null, remedy: null }];
  push.mockClear();
  send.mockClear();
  close.mockClear();
  onRecording.mockClear();
  finishRequest = undefined;
  listener = undefined;
  connected = false;
});
afterEach(cleanup);

it("names a missing speech model and links to its setup", () => {
  speech = { state: "permission_missing", remedy: "ophio voice install tiny.en" };
  view();
  expect(screen.getByText(/Speaking: needs setup/)).toBeTruthy();
  expect(screen.getByText(/ophio voice install tiny\.en/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Set up speech" }));
  expect(push).toHaveBeenCalledWith({ screen: "settings", section: "settings-voice" });
  expect((screen.getByRole("button", { name: "Speak" }) as HTMLButtonElement).disabled).toBe(true);
});

it("says speaking needs the computer while offline", () => {
  online = false;
  view();
  expect(screen.getByText(/Speaking needs studio to be connected/)).toBeTruthy();
});

it("shows the computer's own speech check detail until it passes", () => {
  checks = [{ area: "speech", label: "Speech", status: "failed", detail: "The recognizer did not start.", remedy: null }];
  view();
  expect(screen.getByText(/The recognizer did not start\. Keep typing\./)).toBeTruthy();
});

it("offers Speak with no notice when the computer is ready", () => {
  view();
  expect(screen.queryByText(/Keep typing/)).toBeNull();
  expect((screen.getByRole("button", { name: "Speak" }) as HTMLButtonElement).disabled).toBe(false);
});

it("starts recording only once the speech connection is online", () => {
  view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  expect(send).not.toHaveBeenCalled();
  connected = true;
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  expect(send).toHaveBeenCalledWith(expect.objectContaining({ type: "start" }));
  expect(screen.queryByText(/didn’t open speech|couldn’t start/)).toBeNull();
});

it("says so when the speech connection never opens", () => {
  vi.useFakeTimers();
  try {
    view();
    fireEvent.click(screen.getByRole("button", { name: "Speak" }));
    fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
    act(() => vi.advanceTimersByTime(10_000));
    expect(screen.getByText("studio didn’t open speech. Keep typing.")).toBeTruthy();
    expect(send).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it.each(["offline", "failed"] as const)("shows the speech refusal reason (%s) and preserves a way forward", state => {
  view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: state === "offline"
    ? { state, since: 0, code: "unsupported", reason: "Speech model was removed.", retryAt: null }
    : { state, reason: "revoked", detail: "Speech access was revoked." } }));
  expect(screen.getByText(state === "offline" ? /Speech model was removed/ : /Speech access was revoked/)).toBeTruthy();
  expect(screen.getByText(/Your text is kept. Keep typing, or try Speak again/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Speak" })).toBeTruthy();
});

it("times speech from when the phone's microphone started, not from the tap", () => {
  let now = 1000;
  const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
  try {
    view();
    fireEvent.click(screen.getByRole("button", { name: "Speak" }));
    fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
    connected = true;
    act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
    // Three seconds on the permission prompt before the first sound.
    now = 4000;
    act(() => listener?.({ type: "capturing" }));
    now = 6000;
    act(() => listener?.({ type: "text", frame: { type: "segment", segment: {
      segment_id: "s1", text: "Here", start_ms: 500, end_ms: 900, revision: 1, is_final: true,
    } } }));
    const arrive = vi.mocked(store.arrive);
    const [, initialize] = arrive.mock.calls.at(-2)!;
    const startedDraft = initialize({ ...draft, comments: [], marks: [] });
    const [, change] = arrive.mock.calls.at(-1)!;
    const kept = change(startedDraft);
    expect(kept.speech?.segments.map((s) => [s.start_ms, s.end_ms])).toEqual([[4500, 4900]]);
  } finally {
    clock.mockRestore();
  }
});

it("lets Send wait for the computer to confirm the final transcript", async () => {
  connected = true;
  view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  expect(finishRequest).toBeTypeOf("function");

  let pending!: Promise<boolean>;
  act(() => {
    pending = finishRequest!();
  });
  expect(send).toHaveBeenCalledWith({ type: "finish" });
  act(() => listener?.({
    type: "text",
    frame: { type: "finished", session_id: "session", audio_artifact: null },
  }));
  await expect(pending).resolves.toBe(true);
});

it("waits for a recording that the person already stopped", async () => {
  connected = true;
  const target = document.createElement("div");
  document.body.append(target);
  try {
    render(<Speech draft={draft} store={store} recordingTarget={target} onRecording={onRecording} />);
    fireEvent.click(screen.getByRole("button", { name: "Speak" }));
    fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
    act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
    fireEvent.click(screen.getByRole("button", { name: "Stop recording" }));

    let pending!: Promise<boolean>;
    act(() => {
      pending = finishRequest!();
    });
    expect(send).toHaveBeenCalledTimes(2);
    act(() => listener?.({
      type: "text",
      frame: { type: "finished", session_id: "session", audio_artifact: null },
    }));
    await expect(pending).resolves.toBe(true);
  } finally {
    target.remove();
  }
});

it("returns false if the speech channel reports an error", async () => {
  connected = true;
  view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  let pending!: Promise<boolean>;
  act(() => {
    pending = finishRequest!();
  });
  act(() => listener?.({
    type: "text",
    frame: { type: "error", message: "transcript unavailable" },
  }));
  await expect(pending).resolves.toBe(false);
});

it("returns false when the annotate screen exits during finalization", async () => {
  connected = true;
  const rendered = view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  let pending!: Promise<boolean>;
  act(() => {
    pending = finishRequest!();
  });

  routeActive = false;
  act(() => rendered.rerender(
    <Speech draft={draft} store={store} recordingTarget={null} onRecording={onRecording} />,
  ));
  await expect(pending).resolves.toBe(false);
});

it("returns false when finalization times out", async () => {
  vi.useFakeTimers();
  try {
    connected = true;
    view();
    fireEvent.click(screen.getByRole("button", { name: "Speak" }));
    fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
    act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
    let pending!: Promise<boolean>;
    act(() => {
      pending = finishRequest!();
    });
    act(() => vi.advanceTimersByTime(15_000));
    await expect(pending).resolves.toBe(false);
  } finally {
    vi.useRealTimers();
  }
});

it("returns false when the component is canceled while finalizing", async () => {
  connected = true;
  const rendered = view();
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  let pending!: Promise<boolean>;
  act(() => {
    pending = finishRequest!();
  });
  rendered.unmount();
  await expect(pending).resolves.toBe(false);
});
