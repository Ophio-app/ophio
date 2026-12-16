// SPDX-License-Identifier: Apache-2.0
import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";

const pending: (() => void)[] = [];
vi.mock("../../app/github", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../app/github")>(),
  useGithubAct: () => () => new Promise<null>((resolve) => { pending.push(() => resolve(null)); }),
}));
vi.mock("../../design/Toast", () => ({ toast: vi.fn() }));

const { useGithubRun } = await import("./common");

it("an action finishing first leaves the buttons busy while another is still running", async () => {
  const { result } = renderHook(() => useGithubRun());
  const action = { action: "refresh" } as never;
  let first!: Promise<boolean>, second!: Promise<boolean>;
  act(() => { first = result.current.run(action, "Merging"); });
  act(() => { second = result.current.run(action, "Protecting"); });
  expect(result.current.busy).toBe("Protecting");

  await act(async () => { pending[0]!(); await first; });
  expect(result.current.busy).toBe("Protecting");

  await act(async () => { pending[1]!(); await second; });
  expect(result.current.busy).toBeNull();
});

it("the newest action still running is the one named busy", async () => {
  pending.length = 0;
  const { result } = renderHook(() => useGithubRun());
  const action = { action: "refresh" } as never;
  let first!: Promise<boolean>, second!: Promise<boolean>;
  act(() => { first = result.current.run(action, "Merging"); });
  act(() => { second = result.current.run(action, "Protecting"); });
  await act(async () => { pending[1]!(); await second; });
  expect(result.current.busy).toBe("Merging");
  await act(async () => { pending[0]!(); await first; });
  expect(result.current.busy).toBeNull();
});
