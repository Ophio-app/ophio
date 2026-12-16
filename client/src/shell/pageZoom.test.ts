// SPDX-License-Identifier: Apache-2.0
import { expect, it, vi } from "vitest";

// A pinch that lands on a button, a toolbar or the chat used to zoom the
// whole app, and the zoom then stayed on every screen: the markup screen
// opened blown up with its tools off the edges, and a pinch on the picture
// could not undo it because the picture keeps its own pinches. Pictures zoom
// themselves (the markup canvas, live control), so the page never should.
// jsdom has no page scale; scripts in the review evidence drive the real
// gesture in Chromium. This guards the setting that stops it.
async function viewport() {
  const fs = await vi.importActual<{ readFileSync(path: string, encoding: "utf8"): string }>("node:fs");
  const html = fs.readFileSync("index.html", "utf8");
  const content = html.match(/<meta\s+name="viewport"\s+content="([^"]*)"/)?.[1] ?? "";
  return new Map(
    content.split(",").map((part) => {
      const [key, value = ""] = part.split("=").map((s) => s.trim());
      return [key, value] as const;
    }),
  );
}

it("never lets a stray pinch zoom the whole app", async () => {
  const meta = await viewport();
  expect(meta.get("user-scalable")).toBe("no");
  expect(meta.get("maximum-scale")).toBe("1");
  expect(meta.get("minimum-scale")).toBe("1");
});

it("keeps the layout settings the shell depends on", async () => {
  const meta = await viewport();
  expect(meta.get("width")).toBe("device-width");
  expect(meta.get("initial-scale")).toBe("1");
  expect(meta.get("viewport-fit")).toBe("cover");
  expect(meta.get("interactive-widget")).toBe("resizes-content");
});
