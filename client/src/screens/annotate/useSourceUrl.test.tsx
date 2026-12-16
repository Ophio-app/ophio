// SPDX-License-Identifier: Apache-2.0
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SourceDraft } from "../../state/annotations";
import { useSourceUrl } from "./useSourceUrl";
const verifiedSource = vi.hoisted(() => vi.fn(async (_: unknown) => new Blob(["png"], { type: "image/png" })));
vi.mock("./derivatives", () => ({ verifiedSource }));
const source: SourceDraft = { key: "S1", blobKey: "blob-1", artifactId: null, sha256: "aa", byteSize: 3, width: 4, height: 4,
  mediaType: "image/png", durationMs: null, origin: { kind: "phone_import", original_name: null }, capturedAt: 0,
  derivedFrom: null, derivation: null };
function Shown({ source }: { source: SourceDraft }) {
  const { url } = useSourceUrl(source);
  return <p>{url ?? "opening"}</p>;
}
let made = 0;
const revoke = vi.fn();
beforeEach(() => {
  made = 0;
  verifiedSource.mockClear();
  revoke.mockClear();
  vi.stubGlobal("URL", Object.assign(Object.create(URL), {
    createObjectURL: () => `blob:${++made}`,
    revokeObjectURL: revoke,
  }));
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });
it("keeps the picture's address when the source changes but its bytes don't", async () => {
  const view = render(<Shown source={source} />);
  await screen.findByText("blob:1");
  // Leaving the picture out of the send, or recording its upload, rewrites the source.
  view.rerender(<Shown source={{ ...source, included: false, artifactId: "a1" }} />);
  await Promise.resolve();
  expect(screen.getByText("blob:1")).toBeTruthy();
  expect(verifiedSource).toHaveBeenCalledTimes(1);
  expect(revoke).not.toHaveBeenCalled();
  // New bytes are read again, and the old address is let go.
  view.rerender(<Shown source={{ ...source, blobKey: "blob-2", sha256: "bb" }} />);
  await screen.findByText("blob:2");
  expect(verifiedSource).toHaveBeenCalledTimes(2);
  expect(revoke).toHaveBeenCalledExactlyOnceWith("blob:1");
  view.unmount();
  await waitFor(() => expect(revoke).toHaveBeenLastCalledWith("blob:2"));
});
