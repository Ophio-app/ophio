// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { annotationStore } from "../../state/annotations";
import { ReproductionReview } from "./ReproductionReview";
const sourceUrl = "data:image/png;base64,";
vi.mock("./useSourceUrl", () => ({ useSourceUrl: () => ({ url: sourceUrl, error: null }) }));
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(cleanup);
it("renders each distinct reviewed range once above the ordered steps", () => {
  const draft = annotationStore("trim-review-test").create("project", null);
  draft.steps = [
    { index: 1, source_key: "S1", text: "Open menu", clip_range_ms: [300, 1100] },
    { index: 2, source_key: "S2", text: "Chart disappears", clip_range_ms: [300, 1100] },
  ];
  const { container } = render(<ReproductionReview draft={draft} />);
  expect(screen.getAllByText("Clip range: 0.30–1.10 s")).toHaveLength(1);
  expect(container.querySelector(".an-outgoing-steps")?.textContent).not.toContain("range:");
  expect(container.textContent).toContain("this device");
});

it("opens the outgoing still without changing its review details", () => {
  const draft = annotationStore("outgoing-picture-test").create("project", null);
  draft.sources = [{
    key: "S1", blobKey: "outgoing-s1", artifactId: null, sha256: null,
    mediaType: "image/png", width: 4, height: 3, durationMs: null,
    origin: { kind: "phone_import", original_name: null }, capturedAt: 0,
    derivedFrom: null, derivation: null, geometryChanged: true,
  }];
  draft.steps = [{ index: 1, source_key: "S1", text: "Open menu", clip_range_ms: null }];
  render(<ReproductionReview draft={draft} />);

  fireEvent.click(screen.getByRole("button", { name: "View picture: Outgoing image S1" }));
  const viewer = screen.getByRole("dialog");
  expect(within(viewer).getByRole("img", { name: "Outgoing image S1" }).getAttribute("src")).toBe(sourceUrl);
  fireEvent.click(within(viewer).getByRole("button", { name: /close/i }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText("Open menu")).toBeTruthy();
  expect(screen.getByText(/Layout changed during capture/)).toBeTruthy();
});
