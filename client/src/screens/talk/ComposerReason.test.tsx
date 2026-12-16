// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ComposerReason } from "./ComposerReason";

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

/** jsdom lays out nothing: a clamped paragraph is one whose content is taller than its box. */
function layout(lines: (el: HTMLElement) => number) {
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) { return Math.min(2, lines(this)) * 16; });
  vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockImplementation(function (this: HTMLElement) { return lines(this) * 16; });
}

it("starts a new reason folded, so a short one never offers Show less", () => {
  layout((el) => (el.textContent?.length ?? 0) > 40 ? 5 : 1);
  const long = "The app-server did not confirm shell-tool support. Update Codex or choose an installation that reports it.";
  const { rerender } = render(<ComposerReason status text={long} />);
  fireEvent.click(screen.getByRole("button", { name: "Show more" }));
  expect(screen.getByRole("button", { name: "Show less" })).toBeTruthy();

  rerender(<ComposerReason status text="Sending to the computer" />);
  expect(screen.queryByRole("button", { name: /Show (more|less)/ })).toBeNull();
  expect(screen.getByRole("status").classList.contains("is-clamped")).toBe(true);

  // A long reason after it is folded again, with its own way to unfold.
  rerender(<ComposerReason status text={`${long} Again.`} />);
  expect(screen.getByRole("button", { name: "Show more" }).getAttribute("aria-expanded")).toBe("false");
});
