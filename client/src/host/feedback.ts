// SPDX-License-Identifier: Apache-2.0
/** Opaque, temporary handle. No path or media bytes are passed with the result. */
export interface FeedbackRecording {
  id: string;
  startedAtMs: number;
  durationMs: number;
  width: number;
  height: number;
  videoBytes: number;
  videoSha256: string;
  voiceBytes: number;
  frames: { atMs: number; width: number; height: number; bytes: number }[];
}

export interface FeedbackDevice {
  /** Native confirmation first. Cancelling it rejects with AbortError. */
  record(): Promise<FeedbackRecording>;
  /** Stop an app recording or cancel its pending prompt. Never affects previews. */
  stop(): Promise<void>;
  play(id: string): Promise<void>;
  /** A number selects a zero-based frame. Read at most 256 KiB per call. */
  read(id: string, part: "video" | "voice" | number, offset: number, length: number): Promise<Uint8Array>;
  discard(id: string): Promise<void>;
}
