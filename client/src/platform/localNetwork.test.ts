// SPDX-License-Identifier: Apache-2.0
import { beforeEach, expect, it, vi } from "vitest";
import type { LocalNetworkPromptResult, Platform } from "../host/link";
import { localNetworkChoice } from "./localNetwork";

beforeEach(() => localStorage.clear());

const platform = (requestLocalNetwork: NonNullable<Platform["requestLocalNetwork"]>) =>
  ({ requestLocalNetwork } as Platform);

it("keeps an unavailable prompt open to retry and does not save it as a refusal", async () => {
  const request = vi.fn<() => Promise<LocalNetworkPromptResult>>()
    .mockResolvedValueOnce("not_shown")
    .mockRejectedValueOnce(new Error("Activity was replaced"))
    .mockResolvedValueOnce("granted");
  const choice = localNetworkChoice(platform(request));
  choice.offer();
  const first = choice.request();
  expect(choice.request()).toBe(first);
  expect(choice.get()).toBe("requesting");
  expect(await first).toBe("not_shown");
  expect(choice.get()).toBe("offer");
  expect(await choice.request()).toBe("not_shown");
  expect(choice.get()).toBe("offer");
  expect(localNetworkChoice(platform(request)).get()).toBe("ready");
  expect(await choice.request()).toBe("granted");
  expect(choice.get()).toBe("allowed");
  expect(request).toHaveBeenCalledTimes(3);
});

it("remembers actual refusal until the person explicitly retries and grants access", async () => {
  const request = vi.fn<() => Promise<LocalNetworkPromptResult>>()
    .mockResolvedValueOnce("denied")
    .mockResolvedValueOnce("granted");
  const choice = localNetworkChoice(platform(request));
  expect(await choice.request()).toBe("denied");
  expect(localNetworkChoice(platform(request)).get()).toBe("skipped");
  expect(await choice.request()).toBe("granted");
  expect(localNetworkChoice(platform(request)).get()).toBe("ready");
});
