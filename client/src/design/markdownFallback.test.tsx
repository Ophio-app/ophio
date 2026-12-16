// SPDX-License-Identifier: Apache-2.0
// Markdown that fails to render some other way than by nesting deeply is
// still shown, as written, in its own place on the screen.
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { crashes, CrashRegistry, DiagnosticsBoundary } from "../diagnostics/crashes";
import { Markdown } from "./Markdown";

vi.mock("react-markdown", async (original) => {
  const real = await original<typeof import("react-markdown")>();
  const Fails = (props: Parameters<typeof real.default>[0]) => {
    if (String(props.children).includes("BREAKS")) throw new RangeError("Maximum call stack size exceeded");
    return real.default(props);
  };
  return { ...real, default: Fails };
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("shows text that fails to render as written, keeps the rest of the screen, and tries again when the text changes", async () => {
  const capture = vi.spyOn(crashes, "capture").mockImplementation(() => {});
  vi.spyOn(console, "error").mockImplementation(() => {});
  const screen = (reply: string) => (
    <DiagnosticsBoundary registry={new CrashRegistry(null)}>
      <button type="button">Stop</button>
      <Markdown text="An **earlier** reply" />
      <Markdown text={reply} className="reply" />
    </DiagnosticsBoundary>
  );
  const { container, queryByText, getByRole, rerender } = render(screen("A reply that BREAKS *here*"));
  expect(queryByText("Something went wrong")).toBeNull();
  expect(getByRole("button", { name: "Stop" })).toBeTruthy();
  expect(container.querySelector("strong")?.textContent).toBe("earlier");
  expect(container.querySelector(".md.reply > pre")?.textContent).toBe("A reply that BREAKS *here*");
  // The registry is fetched when first needed; see Markdown's Fallback.
  await vi.dynamicImportSettled();
  expect(capture).toHaveBeenCalledWith(expect.any(RangeError), "render");

  // A streamed reply grows; once the text renders again, so does its Markdown.
  rerender(screen("A reply that *recovered*"));
  expect(container.querySelector(".md.reply > pre")).toBeNull();
  expect(container.querySelector(".md.reply em")?.textContent).toBe("recovered");

  // A reply failing on every piece is reported a few times, not once a piece.
  for (let i = 0; i < 20; i++) rerender(screen(`Piece ${i} BREAKS`));
  expect(container.querySelector(".md.reply > pre")?.textContent).toBe("Piece 19 BREAKS");
  await vi.dynamicImportSettled();
  expect(capture.mock.calls.length).toBeLessThanOrEqual(3);
});
