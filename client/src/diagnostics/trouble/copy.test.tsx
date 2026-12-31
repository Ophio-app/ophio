// SPDX-License-Identifier: Apache-2.0
import { cleanup, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import { recordNotice } from "../instrumentation";
import { takeNoticeCopy } from "./copy";

vi.mock("../instrumentation", async importOriginal => ({
  ...(await importOriginal<typeof import("../instrumentation")>()), recordNotice: vi.fn(),
}));
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });

it("tags exact source wording for inline notices and toasts, not indistinguishable runtime values", () => {
  vi.useFakeTimers();
  const words: unknown[] = [];
  vi.mocked(recordNotice).mockImplementation(() => { words.push(takeNoticeCopy()); });
  const fromHost = (s: string) => s;
  render(<>
    <Notice title="Choose a folder first" code="missing_folder" tone="warn" report={false}>{fromHost("private folder")}</Notice>
    <Notice title={fromHost("Choose a folder first")} tone="warn" report={false} />
  </>);
  toast("Couldn't load work here yet.", { tone: "stop" });
  toast(fromHost("Couldn't load work here yet."), { tone: "stop" });
  expect(words).toEqual([
    { code: "missing_folder", text: "Choose a folder first" }, undefined,
    { code: undefined, text: "Couldn't load work here yet." }, undefined,
  ]);
});
