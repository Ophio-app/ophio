// SPDX-License-Identifier: Apache-2.0
// A picture an agent showed loads without the person minding its connection:
// it goes on after a drop, survives a reconnect, and never asks without end.
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import type { LinkState } from "../../host/link";
import { NotConnectedError } from "../../host/session";
import { TransferError, type DownloadOptions, type DownloadResult } from "../../host/transfer";
import { Store } from "../../state/store";
import { usePicture } from "./pictures";

const net = vi.hoisted(() => ({ download: vi.fn() }));
vi.mock("../../host/transfer", async (original) => ({
  ...(await original<typeof import("../../host/transfer")>()),
  download: net.download,
}));
vi.mock("../../platform/images", () => ({ loadImage: async () => ({ width: 4, height: 3, close() {} }) }));

const online = (since: number): LinkState => ({ state: "online", since });
const offline: LinkState = { state: "offline", since: 0, reason: "gone", retryAt: null };
const got: DownloadResult = { blob: new Blob(["ab"]), sha256: "s" } as DownloadResult;
const dropped = (partial: Blob | null = null) => new TransferError("The connection dropped.", "t1", true, partial);

let link: Store<LinkState>;
let app: App;
let n = 0;
let id: string;
beforeEach(() => {
  vi.useFakeTimers();
  net.download.mockReset();
  URL.createObjectURL = () => "blob:picture";
  URL.revokeObjectURL = () => {};
  id = `picture-${++n}`;
  link = new Store<LinkState>(online(1));
  const session = {
    link,
    get online() { return link.get().state === "online"; },
    async query() {
      if (link.get().state !== "online") throw new NotConnectedError();
      return { kind: "artifact", artifact: { artifact_id: id, size: 2, sha256: "s", media_type: "image/png" } };
    },
  };
  app = { platform: {}, profile: { profileId: "p", name: "studio" }, session } as unknown as App;
});
afterEach(() => { cleanup(); vi.useRealTimers(); });

function Shown() {
  const { picture, error, waiting } = usePicture(id);
  return <p>{picture ? "here" : error ? `failed: ${error}` : (waiting ?? "loading")}</p>;
}
const show = () => render(<AppProvider app={app}><Shown /></AppProvider>);
const wait = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
const set = async (state: LinkState) => { act(() => link.set(state)); await wait(); };

it("goes on from the bytes already here when a download drops", async () => {
  const partial = new Blob(["a"]);
  net.download.mockRejectedValueOnce(dropped(partial)).mockResolvedValueOnce(got);
  show(); await wait();
  expect(screen.getByText("loading")).toBeTruthy();
  await wait(500);
  expect(screen.getByText("here")).toBeTruthy();
  expect(net.download).toHaveBeenCalledTimes(2);
  expect((net.download.mock.calls[1]![1] as DownloadOptions).resume).toEqual({ transferId: "t1", received: partial });
});

it("keeps a loaded picture through a reconnect without fetching it again", async () => {
  net.download.mockResolvedValue(got);
  show(); await wait();
  expect(screen.getByText("here")).toBeTruthy();
  await set(offline);
  expect(screen.getByText("here")).toBeTruthy();
  await set(online(2));
  expect(screen.getByText("here")).toBeTruthy();
  expect(net.download).toHaveBeenCalledTimes(1);
});

it("loads by itself on the next connection, and says so only when that takes a while", async () => {
  net.download.mockResolvedValue(got);
  link.set(offline);
  show(); await wait();
  await wait(7_900);
  expect(screen.getByText("loading")).toBeTruthy();
  await wait(200);
  expect(screen.getByText("Loads when studio is connected again")).toBeTruthy();
  await set(online(2));
  expect(screen.getByText("here")).toBeTruthy();
});

it("tells the person once its own tries are used up, and tries once more per new connection", async () => {
  net.download.mockImplementation(async () => { throw dropped(); });
  show(); await wait(60_000);
  expect(screen.getByText("failed: The connection dropped.")).toBeTruthy();
  expect(net.download).toHaveBeenCalledTimes(3);
  await set(online(2)); await wait(60_000);
  expect(net.download).toHaveBeenCalledTimes(6);
  expect(screen.getByText("failed: The connection dropped.")).toBeTruthy();
});

it("shows the computer's own refusal at once", async () => {
  net.download.mockRejectedValue(new TransferError("The file changed or was damaged on the way.", "t1", false));
  show(); await wait();
  expect(screen.getByText("failed: The file changed or was damaged on the way.")).toBeTruthy();
  await wait(60_000);
  expect(net.download).toHaveBeenCalledTimes(1);
});
