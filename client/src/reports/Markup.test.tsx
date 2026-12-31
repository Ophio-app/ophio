// SPDX-License-Identifier: Apache-2.0
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { MarkShape, ReportScreenshot } from "../protocol/types";
import { Markup } from "./Markup";

vi.mock("../screens/annotate/CanvasView", () => ({
  Canvas: ({ onAdd }: { onAdd(s: MarkShape): void }) => <button onClick={() => onAdd({} as MarkShape)}>Draw</button>,
}));
const picture: ReportScreenshot = { data: "AA==", media_type: "image/png", width: 1, height: 1, marked: false };
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(cleanup);

it("asks before closing throws away marks, and closes at once when there are none", () => {
  const onClose = vi.fn(), onSave = vi.fn();
  render(<Markup picture={picture} onSave={onSave} onClose={onClose} />);
  const close = () => fireEvent.click(within(screen.getByRole("dialog", { name: "Mark this screen" })).getByRole("button", { name: /^close/i }));
  fireEvent.click(screen.getByRole("button", { name: "Draw" }));
  close();
  expect(onClose).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Keep marking" }));
  expect(screen.queryByRole("dialog", { name: "Discard these marks?" })).toBeNull();
  expect(screen.getByRole("button", { name: "Select mark A" })).toBeTruthy();
  close();
  fireEvent.click(screen.getByRole("button", { name: "Discard" }));
  expect(onClose).toHaveBeenCalledOnce();
  cleanup();
  render(<Markup picture={picture} onSave={onSave} onClose={onClose} />);
  close();
  expect(onClose).toHaveBeenCalledTimes(2);
  expect(onSave).not.toHaveBeenCalled();
});
