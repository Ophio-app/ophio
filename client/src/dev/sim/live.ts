// SPDX-License-Identifier: Apache-2.0
import type { LiveFrame, LiveMedia, LiveSample, LiveSource, PictureSource } from "../../host/liveMedia";

// Only the ?live simulator uses these solid swatches and silent samples. No
// browser capture, microphone, speech synthesis or external media is involved.
function swatch(source: PictureSource): LiveFrame {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 32;
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = { front: "#62815d", back: "#655585", screen: "#397981" }[source];
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  return { source, width: canvas.width, height: canvas.height, ageMs: 100, jpeg: canvas.toDataURL("image/jpeg").split(",")[1]! };
}

export class SimLive {
  #session?: string;
  #active = new Set<LiveSource>();
  #speaking = false;
  readonly spoken: string[] = [];
  get open() { return !!this.#session; }

  readonly media: LiveMedia = async request => {
    if (request.action === "open") {
      if (this.open) throw new Error("Live is already open.");
      this.#session = request.id;
    } else if (request.id !== this.#session) throw new Error("Live has ended.");
    switch (request.action) {
      case "set":
        if (request.enabled) this.#active.add(request.source);
        else this.#active.delete(request.source);
        break;
      case "speak":
        this.spoken.push(request.text);
        this.#speaking = true;
        break;
      case "silence": this.#speaking = false; break;
      case "close":
        this.#active.clear();
        this.#session = undefined;
        this.#speaking = false;
        break;
    }
    const sample: LiveSample = { active: [...this.#active], speaking: this.#speaking, hearing: false };
    if (request.action === "snapshot") {
      sample.frames = sample.active.flatMap(source => source === "mic" || source === "phone" ? [] : [swatch(source)]);
      if (this.#active.has("phone")) sample.playback = btoa("\0".repeat(32000));
    }
    return sample;
  };
}
