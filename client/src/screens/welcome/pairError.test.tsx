// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { Platform } from "../../host/link";
import type { PairingOffer } from "../../protocol/types";
import { Welcome } from "./Welcome";
vi.mock("../../shell/keyboard", () => ({ useKeyboardOpen: () => false, useCrampedLayout: () => false }));
afterEach(cleanup);

const offer = (): PairingOffer => ({ host_id: "host", host_name: "Desk", cert_sha256: "00".repeat(32), addresses: ["127.0.0.1"],
  pairing_secret: "fixture", expires_at: Date.now() + 60_000, protocol: { major: 1, minor: 0 } });

/** What the person reads after the phone's native layer refuses with `message`
 * (native errors reach this screen as an Error with optional details). */
async function refusal(message: string, reason?: string): Promise<string> {
  localStorage.clear();
  Element.prototype.scrollTo ??= () => {};
  const platform = { profiles: async () => [], pair: async () => { throw Object.assign(new Error(message), reason && { detail: { reason } }); }, parsePairingLink: () => ({ offer: offer() }) } as unknown as Platform;
  render(<Welcome platform={platform} onPaired={async () => {}} onContinue={() => {}} onCancel={() => {}} />);
  fireEvent.change(screen.getByLabelText("Pairing link"), { target: { value: "fixture" } });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Continue" })); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Pair" })); });
  return screen.getByRole("alert").textContent ?? "";
}

// client/src-tauri/src/error.rs: Error::Storage, Error::Timeout and Error::Key
// are sentences that end with a full stop, and none matches a plainer wording.
it.each([
  "The phone could not save its pairing information.",
  "The computer did not answer in time.",
  "The phone could not use its protected device key.",
])("does not double the full stop of %j", async (message) => {
  const text = await refusal(message);
  expect(text).toBe(`Not paired${message} Nothing was changed on this phone.Report`);
  expect(text).not.toContain("..");
});

// client/src-tauri/src/error.rs: Error::NoTailscale, when the computer's
// Tailscale addresses would be reached from outside Tailscale.
it("says the phone is off Tailscale rather than that the computer can't be reached", async () => {
  const text = await refusal("This phone isn’t connected to Tailscale. Turn Tailscale on to reach the computer.");
  expect(text).toBe("Not pairedThis phone isn’t connected to Tailscale. Turn Tailscale on, then try again.Report");
});

it("does not hide the local network permission problem behind Tailscale advice", async () => {
  const message = "Local network access is off, and this phone isn’t connected to Tailscale. Allow Nearby devices in Android Settings or turn on Tailscale to reach the computer.";
  expect(await refusal(message, "local_network_alternate_unreachable")).toContain(message);
});
