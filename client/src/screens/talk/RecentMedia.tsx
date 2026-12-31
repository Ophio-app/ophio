// SPDX-License-Identifier: Apache-2.0
//
// The task's pictures and videos in one place, newest first: what the agent
// showed, what the person sent and what was captured along the way. One
// opens large, to draw or talk over, or to delete from the computer.

import { RecordVideo } from "../feedback/RecordVideo";
import { ArrowLeft, Film, Mic, Pencil, Trash2 } from "lucide-react";
import { useRef, useState, type ReactNode } from "react";
import { COLLABORATION_FEATURE } from "../../app/collaborationFeature";
import { describeError, shallowEqual, useApp, useHost } from "../../app/context";
import { Age } from "../../design/Age";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { PictureViewerSheet, type PicturePages } from "../../design/PictureViewer";
import { Sheet } from "../../design/Sheet";
import type { ArtifactMeta } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { useArtifactMedia } from "../work/MediaDownload";
import { usePicture } from "../work/pictures";
import { PictureLoading } from "./PictureLoading";
import { useTaskArtifacts } from "../work/useTaskArtifacts";
import { useAnswerOver } from "./Shown";
import "./shown.css";

const PAGE = 12;

function taskMedia(s: HostState, taskId: string): ArtifactMeta[] {
  return Object.values(s.artifacts)
    .filter((a) => (a.task_id === taskId || a.links?.some((l) => l.task_id === taskId)) && /^(image|video)\//.test(a.media_type))
    .sort((a, b) => b.created_at - a.created_at);
}

/** Whether the agent showed it to the person, wherever in the conversation. */
function fromAgent(a: ArtifactMeta) {
  return !!a.links?.some((l) => l.role === "shown");
}

export function useMediaPermitted(): boolean {
  return useHost((s) => s.grants === null || (s.grants.tasks && s.grants.transfers));
}

export function MediaSheet({ open, onClose, taskId, projectId }: { open: boolean; onClose: () => void; taskId: string; projectId: string }) {
  return (
    <Sheet open={open} onClose={onClose} title="Pictures and videos" subtitle="In this task, newest first" size="tall">
      {open && <MediaList key={taskId} taskId={taskId} projectId={projectId} />}
    </Sheet>
  );
}

function MediaList({ taskId, projectId }: { taskId: string; projectId: string }) {
  const [retry, setRetry] = useState(0);
  const loading = useTaskArtifacts(taskId, true, retry);
  const media = useHost((s) => taskMedia(s, taskId), shallowEqual);
  const [shownCount, setShownCount] = useState(PAGE);
  const [selected, setSelected] = useState<string | null>(null);
  // Unlike the Inbox, this grid unmounts while details are open. Restore the
  // original tile on return, even if the viewer moved beyond the visible page.
  const opener = useRef<string | null>(null);
  const picked = media.find((a) => a.artifact_id === selected);
  if (picked) return <MediaDetail artifact={picked} media={media} onSelect={setSelected} taskId={taskId} projectId={projectId} />;
  return (
    <div className="talk-media">
      {loading.error && <Notice tone="stop" action={<Button size="sm" onClick={() => setRetry((n) => n + 1)}>Try again</Button>}>{loading.error}</Notice>}
      {!media.length && (loading.loading
        ? <p className="fine" role="status">Reading this task’s pictures…</p>
        : !loading.error && <p className="fine">No pictures or videos in this task yet. When the agent shows you one, it’s kept here too.</p>)}
      <ul className="talk-media__grid">
        {media.slice(0, shownCount).map((a) => (
          <li key={a.artifact_id}>
            <button type="button" className="talk-media__tile"
              ref={(tile) => {
                if (tile && a.artifact_id === opener.current) {
                  opener.current = null;
                  tile.focus();
                }
              }}
              onClick={() => { opener.current = a.artifact_id; setSelected(a.artifact_id); }}
              aria-label={`${provenance(a)}: ${a.label ?? kind(a)}`} aria-haspopup={kind(a) === "Picture" ? "dialog" : undefined}>
              <Thumbnail artifact={a} />
              <span className="talk-media__tag">{fromAgent(a) ? "Agent" : provenance(a)}</span>
            </button>
          </li>
        ))}
      </ul>
      {media.length > shownCount && <Button block onClick={() => setShownCount((n) => n + PAGE)}>Show more</Button>}
    </div>
  );
}

function kind(a: ArtifactMeta) {
  return a.media_type.startsWith("video/") ? "Video" : "Picture";
}

function provenance(a: ArtifactMeta) {
  if (fromAgent(a)) return "From the agent";
  if (a.links?.some((l) => l.role === "source")) return "You sent";
  return "Captured";
}

export function Thumbnail({ artifact: a }: { artifact: ArtifactMeta }) {
  const video = a.media_type.startsWith("video/");
  const picture = usePicture(video ? undefined : a.artifact_id, a.sha256);
  if (video) return <span className="talk-media__thumb talk-media__thumb--video"><Film aria-hidden strokeWidth={2.1} /></span>;
  return picture.picture
    ? <img className="talk-media__thumb" src={picture.picture.url} alt="" />
    : <span className="talk-media__thumb" />;
}

interface MediaTarget {
  artifact: ArtifactMeta;
  taskId: string;
  projectId: string;
}

export function MediaDetail({ artifact: a, taskId, projectId, media, onSelect }: MediaTarget & {
  media: ArtifactMeta[]; onSelect: (id: string | null) => void;
}) {
  const video = kind(a) === "Video";
  const picture = usePicture(a.artifact_id, a.sha256);
  const name = a.label || kind(a);
  const original = useArtifactMedia(a, name, picture);
  const [zoomOpen, setZoomOpen] = useState(!video);
  const back = useRef<HTMLButtonElement>(null);
  const focusBack = useRef(!video);
  // Derive the position from the picked artifact, even as new items arrive.
  const photos = media.filter((item) => kind(item) === "Picture");
  const pages: PicturePages = {
    index: photos.findIndex((item) => item.artifact_id === a.artifact_id),
    count: photos.length,
    onSelect(index) {
      const next = photos[index];
      if (!next) return;
      focusBack.current = true;
      onSelect(next.artifact_id);
    },
  };
  function closeZoom() {
    setZoomOpen(false);
    // The gallery tile or the previous picture's opener is gone after a
    // page change. Leave keyboard and spoken focus on the details' Back button.
    if (focusBack.current) {
      focusBack.current = false;
      requestAnimationFrame(() => {
        if (back.current?.closest("dialog[open]")) back.current.focus({ preventScroll: true });
      });
    }
  }
  const onBack = () => onSelect(null);
  const src = picture.picture?.url;
  const fallback = picture.error
    ? <Notice tone="unknown" action={!picture.gone && <Button size="sm" onClick={picture.retry}>Try again</Button>}>{picture.error}</Notice>
    : <PictureLoading className="talk-shown__poster" waiting={picture.waiting} />;
  return (
    <div className="talk-media talk-shown">
      <Button ref={back} size="sm" variant="quiet" icon={ArrowLeft} onClick={onBack} className="talk-media__back">All pictures and videos</Button>
      {/* Reset confirmations and action errors per artifact, not the open viewer. */}
      <MediaBody key={a.artifact_id} artifact={a} taskId={taskId} projectId={projectId} onBack={onBack}
        src={src} fallback={!zoomOpen && fallback} onZoom={() => setZoomOpen(true)} original={original} />
      {!video && <PictureViewerSheet open={zoomOpen} onClose={closeZoom} src={src} alt={name} title={name} pages={pages}
        fallback={fallback} action={<>{original.download}{src && <RecordVideo key={a.artifact_id} variant="icon" projectId={projectId} taskId={taskId} />}</>} />}
    </div>
  );
}

function MediaBody({ artifact: a, taskId, projectId, onBack, src, fallback, onZoom, original }: MediaTarget & {
  onBack: () => void; src: string | undefined; fallback: ReactNode; onZoom: () => void; original: ReturnType<typeof useArtifactMedia>;
}) {
  const { session, profile } = useApp();
  const deletes = useHost((s) => !!s.capabilities?.features.includes(COLLABORATION_FEATURE));
  const video = kind(a) === "Video";
  const name = a.label || kind(a);
  const sent = !!a.links?.some((l) => l.role === "source");
  const answer = useAnswerOver(taskId, projectId);
  const [confirming, setConfirming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const remove = async () => {
    setDeleting(true);
    setError(null);
    try {
      await session.command({ command: "delete_artifact", artifact_id: a.artifact_id }, { label: "Delete picture" });
      onBack();
    } catch (e) {
      setError(describeError(e, profile.name));
      setConfirming(false);
    } finally {
      setDeleting(false);
    }
  };
  return (
    <>
      {!src ? fallback : video
        ? original.player
        : <button type="button" aria-label={`View picture: ${name}`} aria-haspopup="dialog" disabled={deleting || answer.busy}
            className="talk-shown__picture" onClick={(event) => {
              event.currentTarget.focus({ preventScroll: true });
              onZoom();
            }}>
            <img className="talk-shown__media" src={src} alt={name} />
          </button>}
      <p className="talk-shown__caption">
        <span className="talk-shown__meta">
          {`${provenance(a)}${a.label ? ` · ${a.label}` : ""} · `}<Age at={a.created_at} suffix=" ago" />
        </span>
      </p>
      {confirming ? (
        <Notice tone="warn" title={`Delete this ${video ? "video" : "picture"} from ${profile.name}?`}
          action={<div className="talk-shown__actions">
            <Button size="sm" variant="stop" icon={Trash2} pending={deleting} disabled={deleting} onClick={() => void remove()}>Delete</Button>
            <Button size="sm" disabled={deleting} onClick={() => setConfirming(false)}>Keep</Button>
          </div>}>
          It can’t be brought back.
        </Notice>
      ) : (
        <div className="talk-shown__actions">
          {/* Only what the agent showed goes back to it as what it showed. */}
          {!original.failed && fromAgent(a) && <Button size="sm" icon={video ? Mic : Pencil} variant="primary" pending={answer.busy} disabled={answer.busy}
            onClick={() => void answer.open(a)}>{video ? "Talk over it" : "Draw on it"}</Button>}
          {!original.failed && src && <RecordVideo projectId={projectId} taskId={taskId} />}
          {original.download}
          {/* What the person sent stays with their message. */}
          {deletes && !sent && <Button size="sm" variant="stop-outline" icon={Trash2} onClick={() => setConfirming(true)}>Delete</Button>}
        </div>
      )}
      {(answer.error ?? error) && <Notice tone="stop">{answer.error ?? error}</Notice>}
    </>
  );
}
