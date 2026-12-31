// SPDX-License-Identifier: Apache-2.0
/** Session-local native capture. No filenames, URLs, provider credentials or
 * persistent handles cross this boundary. PCM is mono 16 kHz signed LE16. */
export const liveSources = ["mic", "phone", "screen", "front", "back"] as const;
export type LiveSource = typeof liveSources[number];
export type PictureSource = Exclude<LiveSource, "mic" | "phone">;
export interface LiveFrame {
  source: PictureSource;
  ageMs: number;
  width: number;
  height: number;
  jpeg: string;
}
export interface LiveSample {
  active: LiveSource[];
  speaking: boolean;
  hearing: boolean;
  unavailable?: Partial<Record<LiveSource | "voice", string>>;
  warning?: string;
  /** Only a poll returns a completed microphone utterance. */
  utterance?: string;
  /** Only an explicit snapshot returns playback or pictures. */
  frames?: LiveFrame[];
  playback?: string;
}
export type LiveAction =
  | { action: "open" | "close" | "poll" | "snapshot" | "silence" }
  | { action: "set"; source: LiveSource; enabled: boolean }
  | { action: "speak"; text: string };
export type LiveMedia = (request: LiveAction & { id: string }) => Promise<LiveSample>;
