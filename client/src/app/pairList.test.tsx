// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { App } from "./App";
import { prefs } from "./prefs";
import { allGrants } from "../dev/sim/host";
import { secondProfile, thirdProfile } from "../dev/sim/lifecycle";
import type { HostProfile } from "../host/link";
import { FakeLink, platform, profile } from "../platform/lifecycle.fixtures";

const spare = secondProfile(profile), laptop = thirdProfile(profile);
const computers = [profile, spare, laptop];
const pairingLink = (p: HostProfile) => `ophio://pair?d=${p.profileId}`;
let fake: ReturnType<typeof platform>;
let saved: HostProfile[];
vi.mock("../host", () => ({ loadPlatform: async () => fake.value }));

beforeEach(() => {
  localStorage.clear();
  prefs.set(p => ({ ...p, lastProfileId: null, allComputers: false }));
  Element.prototype.scrollTo ??= () => {};
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  saved = [];
  fake = platform();
  fake.value.profiles = async () => [...saved];
  fake.value.parsePairingLink = url => {
    const p = computers.find(p => pairingLink(p) === url);
    if (!p) return { problem: "not-pairing" };
    return { offer: { host_id: p.hostId, host_name: p.name, cert_sha256: p.certSha256, addresses: p.addresses,
      pairing_secret: "fixture", expires_at: Date.now() + 60_000, protocol: { major: 1, minor: 0 } } };
  };
  fake.value.pair = async offer => {
    const p = computers.find(p => p.hostId === offer.host_id)!;
    saved.push(p);
    return { profile: p, response: { device_id: p.deviceId, host_id: p.hostId, host_name: p.name, grants: allGrants } };
  };
  fake.value.control = id => {
    const p = saved.find(p => p.profileId === id)!;
    const link = new FakeLink();
    link.snap.host = { ...link.snap.host, host_id: p.hostId, name: p.name };
    return link;
  };
});
afterEach(cleanup);

async function confirm(p: HostProfile) {
  await screen.findByRole("heading", { name: `Pair with ${p.name}?` });
  const pair = await waitFor(() => {
    const button = screen.getByRole<HTMLButtonElement>("button", { name: "Pair" });
    expect(button.disabled).toBe(false);
    return button;
  });
  await act(async () => { fireEvent.click(pair); });
  expect(screen.getByRole("heading", { name: `Paired with ${p.name}` })).toBeTruthy();
}

async function openComputers(current: HostProfile) {
  const button = await waitFor(() => {
    const live = screen.getAllByRole("button", { name: `${current.name}: Live. Choose a computer` }).find(button => !button.closest("[inert]"));
    if (!live) throw new Error("The computer button is not on the active screen yet.");
    return live;
  });
  fireEvent.click(button);
  return within(await screen.findByRole("dialog", { name: "Computers" }));
}

it("lists every computer paired from a link without leaving the permissions screen between links", async () => {
  render(<App />);
  await screen.findByRole("button", { name: "Pair a computer" });
  for (const p of computers) {
    act(() => fake.lifecycle.controls.openLink(pairingLink(p)));
    await confirm(p);
  }
  expect(saved).toEqual(computers);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  const menu = await openComputers(laptop);
  for (const p of computers) expect(menu.getByRole("button", { name: new RegExp(`^${p.name}Connected`) })).toBeTruthy();
  expect(menu.getByRole("button", { name: /^All computers/ })).toBeTruthy();
});

it.each([
  { method: "scan", interrupted: false }, { method: "paste", interrupted: false },
  { method: "scan", interrupted: true }, { method: "paste", interrupted: true },
])("keeps a pairing added by $method (new link before Continue: $interrupted)", async ({ method, interrupted }) => {
  saved.push(profile);
  fake.value.scanPairingCode = async () => pairingLink(spare);
  render(<App />);
  const before = await openComputers(profile);
  fireEvent.click(before.getByRole("button", { name: /^Pair another computer/ }));
  if (method === "scan") fireEvent.click(await screen.findByRole("button", { name: "Scan the code" }));
  else {
    fireEvent.click(await screen.findByRole("button", { name: "Paste the link instead" }));
    fireEvent.change(screen.getByLabelText("Pairing link"), { target: { value: pairingLink(spare) } });
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  }
  await confirm(spare);
  if (interrupted) {
    act(() => fake.lifecycle.controls.openLink(pairingLink(laptop)));
    await confirm(laptop);
  }
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  const after = await openComputers(interrupted ? laptop : spare);
  expect(after.getByRole("button", { name: /^studioConnected/ })).toBeTruthy();
  expect(after.getByRole("button", { name: /^spareConnected/ })).toBeTruthy();
  if (interrupted) expect(after.getByRole("button", { name: /^laptopConnected/ })).toBeTruthy();
  expect(after.getByRole("button", { name: /^All computers/ })).toBeTruthy();
});
