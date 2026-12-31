// SPDX-License-Identifier: Apache-2.0
import { Check, Download, LoaderCircle } from "lucide-react";
import { useMemo, useState, type Ref } from "react";
import { describeError, useApp } from "../../app/context";
import { Button, IconButton } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { Store, useStore } from "../../state/store";
import { saveToPhone } from "../transfers/saveToPhone";
import { downloadOriginal, type usePicture } from "./pictures";
import "./mediaDownload.css";

const extensions: Record<string, string> = {
  "image/jpeg": "jpg", "image/png": "png", "image/webp": "webp", "image/gif": "gif",
  "image/avif": "avif", "image/heic": "heic", "video/quicktime": "mov", "video/mp4": "mp4", "video/webm": "webm",
};

// A label may be a description or a path, not a valid file name. Keep a
// single safe leaf, with room for the phone's duplicate-name suffix.
function mediaName(label: string, type: string) {
  const ext = extensions[type] ?? "bin";
  const leaf = (label.split(/[/\\]/).at(-1) ?? "").replace(/[\p{Cc}\p{Cf}<>:"|?*]/gu, "").trim();
  const suffix = leaf.match(/\.([a-z0-9]{1,8})$/i)?.[1];
  const keep = suffix?.toLowerCase() === ext || (ext === "jpg" && suffix?.toLowerCase() === "jpeg");
  const stem = (suffix ? leaf.slice(0, -suffix.length - 1) : leaf).replace(/^\.+|[. ]+$/g, "") || "Ophio";
  const short = new TextEncoder().encode(stem).length > 210 ? Array.from(stem).slice(0, 52).join("") : stem;
  return `${short}.${keep ? suffix : ext}`;
}

type Status = "saving" | { savedAs: string } | { error: string } | null;

/** The same download and its outcome appear on the card and inside its
 * modal viewer. A swipe to a different original gets its own state. */
export function useArtifactMedia(
  artifact: { artifact_id: string; media_type: string; sha256?: string },
  name: string,
  preview: ReturnType<typeof usePicture>,
  autoPlay = false,
) {
  const { platform, profile, session } = useApp();
  const { artifact_id: id, media_type: type, sha256 } = artifact;
  const state = useMemo(() => new Store<Status>(null), [profile.profileId, id, sha256]);
  const canSave = !!platform.saveToPhone && !preview.gone;
  const video = useMediaVideo(type.startsWith("video/") ? preview.picture?.url : undefined,
    { className: "talk-shown__media", autoPlay, canSave });
  const read = () => preview.picture?.blob ?? downloadOriginal({ platform, profileId: profile.profileId, session }, id, sha256);
  const download = canSave
    ? <MediaDownload name={name} type={type} read={read} state={state} prominent={video.failed} />
    : null;
  return { ...video, download };
}

export function MediaDownload({ name, type, read, state, prominent }: {
  name: string; type: string; read: () => Blob | Promise<Blob>; state?: Store<Status>; prominent?: boolean;
}) {
  const { platform, profile } = useApp();
  const [local] = useState(() => new Store<Status>(null));
  const store = state ?? local;
  const result = useStore(store, s => s);
  const busy = result === "saving";
  const failed = result && !busy && "error" in result;
  const file = mediaName(name, type);
  const kind = type.startsWith("video/") ? "video" : "picture";
  const save = async () => {
    if (store.get() === "saving") return;
    store.set("saving");
    let blob: Blob;
    try {
      blob = await read();
    } catch (e) {
      store.set({ error: `Couldn’t get the ${kind}. ${describeError(e, profile.name)}` });
      return;
    }
    try {
      const savedAs = await saveToPhone(blob, file, platform);
      store.set({ savedAs });
    } catch {
      store.set({ error: `Couldn’t save the ${kind}. Check your phone’s free space and try again.` });
    }
  };
  if (!platform.saveToPhone) return null;
  const label = `${busy ? "Saving" : "Download"} ${kind}: ${file}`;
  return <>
    {prominent
      ? <Button variant="primary" size="sm" icon={Download} aria-label={label} pending={busy} disabled={busy}
          onClick={() => void save()}>{busy ? "Saving…" : "Download"}</Button>
      : <IconButton variant="tonal" className="media-download" icon={busy ? LoaderCircle : result && !failed ? Check : Download}
          label={label} disabled={busy} aria-busy={busy || undefined} onClick={() => void save()} />}
    {result && <span className="media-download-status" role={failed ? "alert" : "status"}>
      {busy ? "Saving to this phone…" : failed ? result.error : `Saved to ${result.savedAs}`}
    </span>}
  </>;
}

/** A WebView's player Download menu only knows a temporary blob: URL.
 * Playback is optional and never controls access to the original bytes. */
export function useMediaVideo(src: string | undefined, { autoPlay, className, ref, canSave }: {
  canSave: boolean; autoPlay?: boolean; className: string; ref?: Ref<HTMLVideoElement>;
}) {
  const [failedSrc, setFailedSrc] = useState<string>();
  const failed = !!src && src === failedSrc;
  const player = !src ? null : failed
    ? <Notice tone="warn" report={false}>This phone can’t play this video here.{canSave && " Download the original to try another player."}</Notice>
    : <video ref={ref} className={className} src={src} controls controlsList="nodownload" playsInline autoPlay={autoPlay}
        onError={() => setFailedSrc(src)} />;
  return { player, failed };
}
