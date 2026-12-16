// SPDX-License-Identifier: Apache-2.0
import { ChevronLeft, ChevronRight } from "lucide-react";
import { useState } from "react";
import { useHost } from "../../app/context";
import { IconButton } from "../../design/Button";
import type { ResultItem, Visual } from "./resultItems";
import { ShownCard } from "./Shown";

type Kind = "Picture" | "Video" | "Preview";
const kindOf = (shown: Visual): Kind => shown.what === "preview" ? "Preview"
  : shown.media_type.startsWith("video/") ? "Video" : "Picture";
const label = (shown: Visual) => shown.what === "preview" ? shown.label
  : shown.caption || shown.path.split("/").at(-1);

/** One mounted card of each kind, so even a hundred screenshots can't
 * bury the game or fetch a hundred files. Each picker is independent. */
export function ChatResults({ items, chatId, fromTask, inReport }: {
  items: ResultItem[]; chatId: string; fromTask: string; inReport?: boolean;
}) {
  const title = useHost(s => s.tasks[fromTask]?.title);
  const groups = new Map<Kind, ResultItem[]>();
  for (const item of items) {
    const kind = kindOf(item.shown);
    const group = groups.get(kind);
    if (group) group.push(item);
    else groups.set(kind, [item]);
  }
  const heading = title ? `From “${title}”` : "From Tasks";
  return <div className="chat-results" role="group" aria-label={heading}>
    {!inReport && <h3 className="chat-results__heading">{heading}</h3>}
    {[...groups].map(([kind, entries]) => <ResultPicker key={kind} kind={kind} items={entries} chatId={chatId} fromTask={fromTask} />)}
  </div>;
}

function ResultPicker({ kind, items, chatId, fromTask }: {
  kind: Kind; items: ResultItem[]; chatId: string; fromTask: string;
}) {
  const [selected, select] = useState(items[0]!.key);
  const index = Math.max(0, items.findIndex(r => r.key === selected));
  const current = items[index]!;
  return <div className="chat-results__kind">
    {items.length > 1 && <div className="chat-results__picker">
      <IconButton icon={ChevronLeft} label={`Previous ${kind.toLowerCase()}`} disabled={index === 0} onClick={() => select(items[index - 1]!.key)} />
      <select className="field__input" aria-label={`Choose ${kind.toLowerCase()}`} value={current.key} onChange={e => select(e.currentTarget.value)}>
        {items.map((r, i) => <option key={r.key} value={r.key}>{`${kind} ${i + 1} of ${items.length} · ${label(r.shown)}`}</option>)}
      </select>
      <IconButton icon={ChevronRight} label={`Next ${kind.toLowerCase()}`} disabled={index === items.length - 1} onClick={() => select(items[index + 1]!.key)} />
    </div>}
    <ShownCard key={current.key} shown={current.shown} at={current.at} taskId={chatId} fromTask={fromTask} />
  </div>;
}
