// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { FeedbackRecording } from "./feedback";
import { createNativePlatform } from "./native";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class { onmessage = (_value: unknown) => {}; }, invoke: native.invoke,
}));
const recording: FeedbackRecording = {
  id: "take", startedAtMs: 123456, durationMs: 2150, width: 480, height: 960, videoBytes: 410002,
  videoSha256: "1".repeat(64), voiceBytes: 0,
  frames: [{ atMs: 0, width: 480, height: 960, bytes: 4500 }],
};

beforeEach(() => {
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Android 17");
  native.invoke.mockReset();
});
afterEach(() => vi.restoreAllMocks());

it("keeps video recording Android-only but allows Live and local PCM transcription on both phones", async () => {
  native.invoke.mockImplementation(async command => command === "link_page" ? 7 : { active: [], speaking: false, hearing: false });
  for (const ua of ["Android", "iPhone", "Linux"]) {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(ua);
    const platform = createNativePlatform();
    expect(!!platform.feedback).toBe(ua === "Android");
    expect(!!platform.recordedSpeech).toBe(ua !== "Linux");
    expect(!!platform.liveMedia).toBe(ua !== "Linux");
    if (platform.liveMedia) {
      const request = { action: "open" as const, id: "session" };
      await platform.liveMedia(request);
      expect(native.invoke).toHaveBeenLastCalledWith("live_media", { page: 7, request });
    }
  }
});

it("separates prompt cancellation from failure and never sends an entire recording through IPC", async () => {
  const device = createNativePlatform().feedback!;
  native.invoke.mockResolvedValueOnce(null).mockRejectedValueOnce({ message: "Try again." })
    .mockResolvedValueOnce(recording);
  await expect(device.record()).rejects.toMatchObject({ name: "AbortError" });
  await expect(device.record()).rejects.toThrow("Try again.");
  expect(await device.record()).toEqual(recording);
  await device.stop();
  await device.play(recording.id);
  expect(native.invoke).toHaveBeenCalledWith("feedback_stop");
  expect(native.invoke).toHaveBeenCalledWith("feedback_play", { id: recording.id });
  for (const part of ["voice", "video", 0] as const) {
    native.invoke.mockResolvedValueOnce(Uint8Array.of(12, 255, 9).buffer);
    expect(await device.read("take", part, 1024, 256 * 1024)).toEqual(Uint8Array.of(12, 255, 9));
    expect(native.invoke).toHaveBeenLastCalledWith("feedback_read", { id: "take", part, offset: 1024, length: 256 * 1024 });
  }
  native.invoke.mockClear();
  for (const length of [0, 1.2, 256 * 1024 + 1]) await expect(device.read("take", 0, 0, length)).rejects.toThrow();
  await expect(device.read("take", "video", -1, 1)).rejects.toThrow();
  expect(native.invoke).not.toHaveBeenCalled();
  native.invoke.mockResolvedValueOnce(new ArrayBuffer(5));
  await expect(device.read("take", "video", 0, 4)).rejects.toThrow();
  await device.discard("take");
  expect(native.invoke).toHaveBeenLastCalledWith("feedback_discard", { id: "take" });
});

it("enables preview recording only with a callback, leaving answers and pictures intact", async () => {
  const preview = createNativePlatform().preview!;
  const feedback = vi.fn();
  const ask = { questions: [], answers: [], answered: vi.fn() };
  const open = async (enabled: boolean, again = false) => {
    const handle = await preview("profile", "page", "http://localhost:1234", vi.fn(), "task", ask,
      enabled ? feedback : undefined, again);
    return handle.show();
  };
  native.invoke.mockImplementation(async (command: string) => {
    if (command === "preview_open") return "tunnel";
    if (command === "preview_picture_read") return Uint8Array.of(123).buffer;
    if (command === "preview_show") return {
      pictures: [{ id: "snap", size: 1 }], annotate: "snap", answers: [], submitted: true, recording,
    };
  });
  await open(false, true);
  expect(native.invoke).toHaveBeenCalledWith("preview_show", expect.objectContaining({ feedback: false, recordAgain: false }));
  expect(feedback).not.toHaveBeenCalled();
  const result = await open(true, true);
  expect(native.invoke).toHaveBeenCalledWith("preview_show", expect.objectContaining({ feedback: true, recordAgain: true }));
  expect(result).toMatchObject([{ id: "snap", taskId: "task", annotate: true }]);
  expect(ask.answered).toHaveBeenCalledWith([], true);
  expect(feedback).toHaveBeenCalledExactlyOnceWith(recording);
  feedback.mockClear();
  native.invoke.mockResolvedValueOnce("tunnel").mockResolvedValueOnce({ pictures: [] });
  await open(true);
  expect(feedback).not.toHaveBeenCalled();
  native.invoke.mockResolvedValueOnce("tunnel").mockResolvedValueOnce({ pictures: [], recordingError: "Not enough storage." });
  await open(true);
  expect(feedback).toHaveBeenCalledExactlyOnceWith(new Error("Not enough storage."));
});

it("marks only recorded speech starts and waits for native chunk acceptance", async () => {
  const platform = createNativePlatform();
  const start = { type: "start", session_id: "sample", keep_audio: false, language: null } as const;
  const frames: unknown[] = [];
  let accept: ((sent: boolean) => void) | undefined;
  native.invoke.mockImplementation(async (command: string, args: Record<string, unknown>) => {
    if (command === "link_page") return 1;
    if (command === "link_open") {
      expect(args.kind).toBe("speech");
      (args.events as { onmessage: (event: unknown) => void }).onmessage({ type: "authenticated" });
      return 7;
    }
    if (command === "link_send") frames.push(JSON.parse(String(args.text)));
    if (command === "link_send_binary") return new Promise<boolean>(resolve => { accept = resolve; });
    return true;
  });
  const link = platform.recordedSpeech!("profile");
  const live = platform.speech("other");
  await vi.waitFor(() => expect(native.invoke.mock.calls.filter(([name]) => name === "link_connect")).toHaveLength(2));
  expect(link.send(start)).toBe(true);
  const chunk = Uint8Array.of(1, 2);
  const taken = link.chunk(chunk);
  await vi.waitFor(() => expect(accept).toBeDefined());
  expect(native.invoke).toHaveBeenCalledWith("link_send_binary", chunk, { headers: { "x-link-id": "7" } });
  accept!(true);
  expect(await taken).toBe(true);
  expect(link.send({ type: "finish" })).toBe(true);
  expect(live.send(start)).toBe(true);
  await vi.waitFor(() => expect(frames).toEqual([{ ...start, recorded: true }, { type: "finish" }, start]));
  expect(native.invoke).not.toHaveBeenCalledWith("mic_request");
  link.close();
  live.close();
});
