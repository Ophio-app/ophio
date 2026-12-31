// SPDX-License-Identifier: Apache-2.0
import { useEffect, useRef, useState } from "react";
import { loadImage } from "../../platform/images";
import { useApp, useLink } from "../../app/context";
import { download, TransferError, type DownloadOptions, type DownloadResult } from "../../host/transfer";
import { CommandError, NotConnectedError, OutcomeUnknownError, type HostSession } from "../../host/session";
import type { Platform } from "../../host/link";

type Context = { platform: Platform; session: HostSession; profileId: string };
/** An image or video the computer keeps; a video's size is 0 × 0 until played. */
export interface Picture {
  url: string;
  blob: Blob;
  sha256: string;
  width: number;
  height: number;
}
interface Cached {
  original: Promise<Pick<Picture, "blob" | "sha256">>;
  promise: Promise<Picture>;
  picture?: Picture;
  users: number;
  touched: number;
}
const cache = new Map<string, Cached>();
const MAX_BYTES = 24 * 1024 * 1024;
function trim() {
  let bytes = [...cache.values()].reduce(
    (n, c) => n + (c.picture?.blob.size ?? 0),
    0,
  );
  for (const [key, c] of [...cache.entries()].sort(
    (a, b) => a[1].touched - b[1].touched,
  )) {
    if (cache.size <= 8 && bytes <= MAX_BYTES) break;
    if (!c.users && c.picture) {
      URL.revokeObjectURL(c.picture.url);
      bytes -= c.picture.blob.size;
      cache.delete(key);
    }
  }
}
export async function imageSize(
  blob: Blob,
): Promise<{ width: number; height: number }> {
  const image = await loadImage(blob);
  try {
    return { width: image.width, height: image.height };
  } finally {
    image.close();
  }
}
class PreviewTooLarge extends Error {}
const cacheKey = (ctx: Context, id: string, sha?: string) => `${ctx.profileId}/${id}/${sha ?? ""}`;

/** Join the byte transfer, never the decoder. If a concurrent preview was
 * refused on size alone, an explicit save can still use the phone's limit. */
export async function downloadOriginal(ctx: Context, id: string, expectedSha?: string): Promise<Blob> {
  const entry = cache.get(cacheKey(ctx, id, expectedSha));
  if (entry) {
    try { return (await entry.original).blob; }
    catch (e) { if (!(e instanceof PreviewTooLarge)) throw e; }
  }
  return (await verifiedMedia(ctx, id, expectedSha, false)).blob;
}

/** Waits before going on with a download whose connection dropped. */
const GO_ON_AFTER = [500, 2_000];

/** The person asked to see a file, not to mind its connection: one that
 * drops goes on from the bytes already here before anyone is told. */
async function steadyDownload(ctx: Context, options: DownloadOptions): Promise<DownloadResult> {
  let resume: DownloadOptions["resume"];
  for (let tried = 0; ; tried++) {
    try {
      return await download(ctx, { ...options, resume });
    } catch (e) {
      const wait = GO_ON_AFTER[tried];
      if (wait === undefined || !(e instanceof TransferError && e.resumable) || !ctx.session.online) throw e;
      if (e.transferId && e.partial) resume = { transferId: e.transferId, received: e.partial };
      await new Promise((go) => setTimeout(go, wait));
    }
  }
}

async function verifiedMedia(ctx: Context, id: string, expectedSha: string | undefined, preview: boolean) {
  const { artifact } = await ctx.session.query({ kind: "artifact", artifact_id: id });
  if (preview && artifact.size > MAX_BYTES)
    throw new PreviewTooLarge("This file is too large to preview here.");
  const result = await steadyDownload(ctx, {
    source: { kind: "artifact", artifact_id: id },
    label: preview ? "Load receipt picture" : "Download original",
    shownInTask: true,
  });
  if (result.sha256 !== artifact.sha256 || (expectedSha && result.sha256 !== expectedSha))
    throw new Error("The file doesn’t match the original.");
  return { blob: new Blob([result.blob], { type: artifact.media_type }), sha256: result.sha256 };
}
export function acquirePicture(ctx: Context, id: string, expectedSha?: string) {
  const key = cacheKey(ctx, id, expectedSha);
  let entry = cache.get(key);
  if (!entry) {
    const original = verifiedMedia(ctx, id, expectedSha, true);
    const promise = original.then(async ({ blob, sha256 }) => {
      // A video opens in its own player, which reports its size.
      const size = blob.type.startsWith("video/")
        ? { width: 0, height: 0 }
        : await imageSize(blob);
      const picture = {
        ...size,
        blob,
        sha256,
        url: URL.createObjectURL(blob),
      };
      return picture;
    }).catch((e: unknown) => {
      cache.delete(key);
      throw e;
    });
    const fresh: Cached = { users: 0, touched: Date.now(), original, promise };
    entry = fresh;
    cache.set(key, fresh);
    void promise.then(
      (picture) => {
        fresh.picture = picture;
        trim();
      },
      () => undefined,
    );
  }
  const owned = entry;
  owned.users++;
  owned.touched = Date.now();
  return {
    promise: owned.promise,
    release: () => {
      owned.users = Math.max(0, owned.users - 1);
      trim();
    },
  };
}
/** The connection ended the attempt, not the file or the computer's answer. */
const lostConnection = (e: unknown) =>
  e instanceof NotConnectedError || e instanceof OutcomeUnknownError || (e instanceof TransferError && e.resumable);
/** How long a picture that waits for the connection only says it's loading. */
const SAY_WAITING_MS = 8_000;

export function usePicture(id: string | undefined, sha?: string): {
  picture?: Picture; error?: string; gone?: boolean; retry: () => void;
  /** Set once it has waited a while for the connection. It isn't an error:
   * the picture loads by itself, with nothing for the person to do. */
  waiting?: string;
} {
  const { platform, profile, session } = useApp();
  const link = useLink();
  /** Which connection this is, or null while there is none. */
  const connection = link.state === "online" ? link.since : null;
  const current = useRef(connection);
  current.current = connection;
  const [result, setResult] = useState<{
    id?: string;
    picture?: Picture;
    error?: string;
    /** Expired from the computer: trying again won't bring it back. */
    gone?: boolean;
    /** The connection it failed on, and whether that is why. */
    on?: number | null;
    lost?: boolean;
  }>({});
  const [retry, setRetry] = useState(0);
  // A picture already here outlives its connection: fetching every one again
  // on each reconnect is what once crowded them all out.
  useEffect(() => {
    if (!id) return;
    let alive = true;
    const on = current.current;
    setResult({ id });
    const handle = acquirePicture(
      { platform, session, profileId: profile.profileId },
      id,
      sha,
    );
    void handle.promise
      .then((picture) => {
        if (alive) setResult({ id, picture });
      })
      .catch((e: unknown) => {
        if (alive)
          setResult({
            id,
            on,
            lost: lostConnection(e),
            gone: e instanceof CommandError && e.error.code === "expired",
            error:
              e instanceof Error
                ? e.message
                : "The computer couldn’t provide this picture.",
          });
      });
    return () => {
      alive = false;
      handle.release();
    };
  }, [id, sha, platform, profile.profileId, session, retry]);
  const failed = result.id === id && !!result.error && !result.gone;
  // A new connection is worth another try. A failure on this one is not, or
  // a file that can't be read would be asked for without end.
  const again = failed && connection !== null && connection !== result.on;
  useEffect(() => {
    if (again) setRetry((n) => n + 1);
  }, [again]);
  // It loads by itself once connected, so the gap is no error to show.
  const waiting = failed && !!result.lost && (again || connection === null);
  const [long, setLong] = useState(false);
  useEffect(() => {
    if (!waiting) return;
    const timer = setTimeout(() => setLong(true), SAY_WAITING_MS);
    return () => {
      clearTimeout(timer);
      setLong(false);
    };
  }, [waiting]);
  const { picture, error, gone } = result.id === id ? result : {};
  return {
    picture,
    gone,
    error: waiting ? undefined : error,
    waiting: waiting && long ? `Loads when ${profile.name} is connected again` : undefined,
    retry: () => setRetry((n) => n + 1),
  };
}
