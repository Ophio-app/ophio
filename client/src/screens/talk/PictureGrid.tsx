// SPDX-License-Identifier: Apache-2.0
//
// Several pictures an agent showed, all in view at once with what it said
// about each. A tap opens one large, and from there the rest.

import { Pencil } from "lucide-react";
import { useEffect, useRef, useState, type CSSProperties } from "react";
import { useHost } from "../../app/context";
import { Button, IconButton } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { PicturePreview, PictureViewerSheet } from "../../design/PictureViewer";
import { toast } from "../../design/Toast";
import type { Shown } from "../../protocol/types";
import { RecordVideo } from "../feedback/RecordVideo";
import { useArtifactMedia } from "../work/MediaDownload";
import { usePicture } from "../work/pictures";
import { PictureLoading } from "./PictureLoading";
import { useAnswerOver } from "./Shown";

export type Media = Extract<Shown, { what: "media" }>;
export interface MediaItem { key: string; at: number; shown: Media }

/** What opens without asking: each is the whole file off the computer. */
const OPEN = 6;
const fileName = (shown: Media) => shown.path.split("/").at(-1) || shown.path;

export function PictureGrid({ items, taskId }: { items: MediaItem[]; taskId: string }) {
  const projectId = useHost((s) => s.tasks[taskId]?.project_id ?? null);
  const [all, setAll] = useState(false);
  const [viewing, view] = useState<string | null>(null);
  // The first picture's shape sets every tile's, so a set of phone screens
  // isn't shown as slivers and nothing below moves as the rest arrive.
  const [shape, setShape] = useState<number>();
  const grid = useRef<HTMLUListElement>(null);
  if (!projectId) return null;
  // Never "Show all" for one more.
  const shown = all || items.length <= OPEN + 1 ? items : items.slice(0, OPEN);
  const index = items.findIndex((r) => r.key === viewing);
  const close = () => {
    const tile = shown.findIndex((r) => r.key === viewing);
    view(null);
    // The viewer hands focus back to the picture it opened from; the one it
    // ended on is where the person is now.
    requestAnimationFrame(() => {
      const li = grid.current?.children[tile];
      const focus = document.activeElement;
      if (!li || li.closest("[inert]") || (focus !== document.body && !grid.current!.contains(focus))) return;
      li.querySelector<HTMLButtonElement>(".picture-preview")?.focus({ preventScroll: true });
      li.scrollIntoView?.({ block: "nearest" });
    });
  };
  return <>
    <ul ref={grid} className="picture-grid" style={shape === undefined ? undefined : { "--tile": shape } as CSSProperties}>
      {shown.map((r, i) => <Tile key={r.key} item={r} taskId={taskId} projectId={projectId} onOpen={() => view(r.key)}
        onShape={i === 0 ? setShape : undefined} />)}
    </ul>
    {shown.length < items.length && <Button size="sm" className="picture-grid__more" onClick={() => setAll(true)}>{`Show all ${items.length} pictures`}</Button>}
    {index >= 0 && <Album items={items} index={index} taskId={taskId} projectId={projectId} onSelect={(i) => view(items[i]!.key)} onClose={close} />}
  </>;
}

function Tile({ item: { shown, at }, taskId, projectId, onOpen, onShape }: {
  item: MediaItem; taskId: string; projectId: string; onOpen: () => void; onShape?: (ratio: number) => void;
}) {
  const { picture, error, gone, waiting, retry } = usePicture(shown.artifact_id);
  const answer = useAnswerOver(taskId, projectId);
  const name = fileName(shown);
  const ratio = picture && picture.width > 0 && picture.height > 0 ? Math.min(16 / 9, Math.max(3 / 4, picture.width / picture.height)) : undefined;
  useEffect(() => { if (ratio !== undefined) onShape?.(ratio); }, [ratio, onShape]);
  return <li className="picture-grid__item">
    {picture ? <PicturePreview src={picture.url} alt={shown.caption || name} title={name} onOpen={onOpen} buttonClassName="picture-grid__tile" />
      : error ? <Notice tone="unknown" action={!gone && <Button size="sm" onClick={retry}>Try again</Button>}>{error}</Notice>
      : <PictureLoading className="picture-grid__tile" waiting={waiting} />}
    <span className="picture-grid__caption">{shown.caption || name}</span>
    {/* The agent asked for a drawing on this one. */}
    {shown.invite === "draw" && !gone && <Button size="sm" icon={Pencil} variant="secondary" aria-label={`Draw on it: ${name}`} pending={answer.busy} disabled={answer.busy}
      onClick={() => void answer.open({ artifact_id: shown.artifact_id, media_type: shown.media_type, created_at: at })}>Draw on it</Button>}
    {answer.error && <Notice tone="stop">{answer.error}</Notice>}
  </li>;
}

/** One picture large, the others a swipe away, with what can be done to it. */
function Album({ items, index, taskId, projectId, onSelect, onClose }: {
  items: MediaItem[]; index: number; taskId: string; projectId: string; onSelect: (index: number) => void; onClose: () => void;
}) {
  const { shown, at } = items[index]!;
  const loaded = usePicture(shown.artifact_id);
  const name = fileName(shown);
  const { download } = useArtifactMedia(shown, name, loaded);
  const answer = useAnswerOver(taskId, projectId);
  useEffect(() => { if (answer.error) toast(answer.error, { tone: "stop" }); }, [answer.error]);
  const draw = async () => {
    await answer.open({ artifact_id: shown.artifact_id, media_type: shown.media_type, created_at: at });
    onClose();
  };
  const fallback = loaded.error
    ? <Notice tone="unknown" action={!loaded.gone && <Button size="sm" onClick={loaded.retry}>Try again</Button>}>{loaded.error}</Notice>
    : <PictureLoading className="talk-shown__poster" waiting={loaded.waiting} />;
  return <PictureViewerSheet open onClose={onClose} src={loaded.picture?.url} alt={shown.caption || name} title={name} fallback={fallback}
    pages={{ index, count: items.length, onSelect }}
    action={<>
      {loaded.picture && <IconButton icon={Pencil} variant="tonal" label="Draw on it" disabled={answer.busy} onClick={() => void draw()} />}
      {download}
      {loaded.picture && <RecordVideo variant="icon" projectId={projectId} taskId={taskId} />}
    </>} />;
}
