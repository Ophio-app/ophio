// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it, vi } from "vitest";
import { createNativePlatform } from "./native";
import { localNetworkPairError } from "../platform/localNetwork";
import type { PairingOffer } from "../protocol/types";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class { onmessage = (_value: unknown) => {}; }, invoke: native.invoke,
}));

afterEach(() => vi.restoreAllMocks());

it("does not expose Android local network controls on iPhone", () => {
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue("iPhone");
  const platform = createNativePlatform();
  expect(platform.localNetworkNeeded).toBeUndefined();
  expect(platform.localNetworkPromptState).toBeUndefined();
  expect(platform.requestLocalNetwork).toBeUndefined();
  expect(platform.openLocalNetworkSettings).toBeUndefined();
});

it("passes addresses to the native permission check and preserves the reason for blocked pairing", async () => {
  vi.spyOn(navigator, "userAgent", "get").mockReturnValue("Android 17");
  native.invoke.mockImplementation(async (command: string) => {
    if (command === "pair") throw { code: "forbidden", message: "Access is off.", detail: { reason: "local_network_permission" } };
    if (command === "local_network_needed") return true;
    if (command === "local_network_prompt_state") return "promptable";
    if (command === "request_local_network") return "not_shown";
  });
  const platform = createNativePlatform();
  const addresses = ["192.168.0.2:7443", "100.64.0.2:7443"];
  expect(await platform.localNetworkNeeded?.(addresses)).toBe(true);
  expect(native.invoke).toHaveBeenCalledWith("local_network_needed", { addresses });
  expect(await platform.localNetworkPromptState?.()).toBe("promptable");
  expect(native.invoke).toHaveBeenCalledWith("local_network_prompt_state");
  expect(await platform.requestLocalNetwork?.()).toBe("not_shown");
  expect(native.invoke).toHaveBeenCalledWith("request_local_network");
  await platform.openLocalNetworkSettings?.();
  expect(native.invoke).toHaveBeenCalledWith("local_network_settings");
  const offer: PairingOffer = { host_id: "host", host_name: "Desk", addresses, cert_sha256: "fixture", pairing_secret: "fixture", expires_at: 0, protocol: { major: 1, minor: 0 } };
  const error = await platform.pair(offer, "Phone", false, () => {}).catch(reason => reason as unknown);
  expect(error).toBeInstanceOf(Error);
  expect(error).toMatchObject({ message: "Access is off.", code: "forbidden" });
  expect(localNetworkPairError(error)).toBe(true);
});
