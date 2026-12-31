// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { loadImage } from "../../platform/images";
import type { ArtifactMeta, Query } from "../../protocol/types";
import { MediaSheet } from "./RecentMedia";
import { ShownCard } from "./Shown";

vi.mock("../../host/transfer", async (original) => ({
  ...(await original<typeof import("../../host/transfer")>()),
  download: async () => ({ blob: new Blob(), sha256: "a".repeat(64) }),
}));
vi.mock("../../platform/images", () => ({ loadImage: vi.fn(async () => ({ width: 480, height: 270, close() {} })) }));

const photo = (artifact_id: string, created_at: number, task_id = ids.tDash): ArtifactMeta => ({
  artifact_id, created_at, task_id, media_type: "image/png", sha256: "a".repeat(64), size: 10, label: `${artifact_id}.png`,
});

afterEach(() => { cleanup(); window.__sim?.host.dispose(); vi.restoreAllMocks(); });

it.each(["large", "undecodable", "changed"])("downloads independently of previews but still checks the original: %s", async id => {
  const platform = createSimPlatform();
  const save = vi.spyOn(platform, "saveToPhone");
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const app: App = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId),
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.state.set(s => ({ ...s, tasks: Object.fromEntries(window.__sim!.host.tasks.map(t => [t.task_id, t])) }));
  const image = id === "undecodable";
  const artifact = { ...photo(id, 1), media_type: image ? "image/png" : "video/mp4", size: image ? 10 : 26 * 1024 * 1024 };
  if (id === "changed") artifact.sha256 = "b".repeat(64);
  const query = vi.spyOn(session, "query").mockResolvedValue({ kind: "artifact", artifact } as never);
  let fail!: (e: Error) => void;
  if (image) vi.mocked(loadImage).mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  const path = image ? "picture.png" : "movie.mp4";
  render(<AppProvider app={app}><ShownCard taskId={ids.tDash} at={1} shown={{ what: "media", path, artifact_id: id,
    media_type: artifact.media_type, caption: "", invite: null }} /></AppProvider>);
  if (image) await act(async () => {});
  else expect(query).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: `Download ${image ? "picture" : "video"}: ${path}` }));
  await act(async () => { if (image) fail(new Error("Can’t decode")); });
  if (id === "changed") {
    expect(screen.getByText(/Couldn’t get the video/)).toBeTruthy();
    expect(save).not.toHaveBeenCalled();
  } else {
    expect(screen.getByText(`Saved to Downloads/${path}`)).toBeTruthy();
    expect(save).toHaveBeenCalledWith(expect.objectContaining({ type: artifact.media_type }), path);
  }
  expect(query).toHaveBeenCalledTimes(1);
  expect(document.querySelector("video")).toBeNull();
});

it("keeps the task viewer open across a slow, failed page and a new arrival, without loading unseen media", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:picture");
  const platform = createSimPlatform();
  const save = vi.spyOn(platform, "saveToPhone");
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  const app: App = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId),
    switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.state.set(s => ({ ...s, artifacts: {
    last: photo("last", 1), other: photo("other", 2, ids.tNotes),
    movie: { ...photo("movie", 3), media_type: "video/webm" }, first: photo("first", 4),
  } }));
  let fail!: (error: Error) => void;
  const slow = new Promise<never>((_, reject) => { fail = reject; });
  const loaded: string[] = [];
  vi.spyOn(session, "query").mockImplementation((async (q: Query) => {
    if (q.kind !== "artifact") throw new Error("Unexpected query");
    const firstLoad = !loaded.includes(q.artifact_id);
    loaded.push(q.artifact_id);
    if (q.artifact_id === "last" && firstLoad) return slow;
    return { kind: "artifact", artifact: session.state.get().artifacts[q.artifact_id] };
  }) as never);
  render(<AppProvider app={app}><MediaSheet open onClose={() => {}} taskId={ids.tDash} projectId={ids.pTide} /></AppProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Captured: first.png" }));
  const viewer = screen.getByRole("dialog", { name: "first.png" });
  const modal = within(viewer);
  expect(await modal.findByRole("img", { name: "first.png" })).toBeTruthy();
  fireEvent.click(modal.getByRole("button", { name: "Next picture" }));
  expect(screen.getByRole("dialog", { name: "last.png" })).toBe(viewer);
  expect(modal.getByRole("status", { name: "Loading" })).toBeTruthy();
  expect(modal.queryByRole("img")).toBeNull();
  await act(async () => { fail(new Error("Picture download interrupted")); });
  expect(modal.getByText("Picture download interrupted")).toBeTruthy();
  act(() => session.state.set(s => ({ ...s, artifacts: { ...s.artifacts, newer: photo("newer", 5) } })));
  expect(modal.getByText("3 of 3")).toBeTruthy();
  fireEvent.click(modal.getByRole("button", { name: "Try again" }));
  expect(await modal.findByRole("img", { name: "last.png" })).toBeTruthy();
  expect(loaded).toEqual(["first", "last", "last"]);
  fireEvent.click(modal.getByRole("button", { name: "Download picture: last.png" }));
  expect(await modal.findByText("Saved to Downloads/last.png")).toBeTruthy();
  expect(save).toHaveBeenCalledWith(expect.objectContaining({ type: "image/png" }), "last.png");
  expect(loaded).toEqual(["first", "last", "last"]);
  fireEvent.click(modal.getByRole("button", { name: /^close/i }));
  expect(screen.getByRole("button", { name: "View picture: last.png" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "All pictures and videos" }));
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Captured: first.png" }));
  // An artifact's label isn't always an accurate file name.
  fireEvent.click(screen.getByRole("button", { name: "Captured: movie.png" }));
  const movie = await screen.findByRole("button", { name: "Download video: movie.webm" });
  fireEvent.click(movie);
  expect(await screen.findByText("Saved to Downloads/movie.webm")).toBeTruthy();
  expect(save).toHaveBeenLastCalledWith(expect.objectContaining({ type: "video/webm" }), "movie.webm");
});
