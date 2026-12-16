// SPDX-License-Identifier: Apache-2.0
import { useId, useRef, useState } from "react";
import { Button } from "../../design/Button";
import { Chip } from "../../design/Chip";
import { TextArea } from "../../design/Field";
import { Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import {
  commentLinks,
  MAX_SOURCES,
  outgoingSources,
  type AnnotationDraft,
  type AnnotationStore,
} from "../../state/annotations";
import type { Comment, Mark } from "../../protocol/types";
import { momentWords } from "./watch";
import "./comments.css";

export function Comments({
  draft: d,
  store,
  onHighlight,
}: {
  draft: AnnotationDraft;
  store: AnnotationStore;
  onHighlight(ids: string[]): void;
}) {
  const [editing, setEditing] = useState<string | null>(null);
  const heading = useId();
  const includedImages = new Set(outgoingSources(d).map((s) => s.key));
  const marks = d.marks.filter((m) => !m.deleted && includedImages.has(m.source_key));
  return (
    <Section
      id={heading}
      title={`Comments · ${d.comments.length}`}
      action={store.canUndo(d.id) && (
        <Button variant="quiet" size="sm" onClick={() => store.undo(d.id)}>
          Undo
        </Button>
      )}
    >
      {!d.comments.length && (
        <p className="muted">No comments yet. You can send just the picture.</p>
      )}
      <div className="an-stack">
        {d.comments.map((c, index) => (
          <CommentCard
            key={c.comment_id}
            draft={d}
            store={store}
            comment={c}
            index={index}
            marks={marks}
            editing={editing === c.comment_id}
            onEdit={(open) => setEditing(open ? c.comment_id : null)}
            onHighlight={onHighlight}
          />
        ))}
      </div>
    </Section>
  );
}

function CommentCard({
  draft: d,
  store,
  comment: c,
  index,
  marks,
  editing,
  onEdit,
  onHighlight,
}: {
  draft: AnnotationDraft;
  store: AnnotationStore;
  comment: Comment;
  index: number;
  marks: Mark[];
  editing: boolean;
  onEdit(open: boolean): void;
  onHighlight(ids: string[]): void;
}) {
  // Only override the draft once the person types or picks a mark. Until
  // then, a transcript that arrives while they're editing is still current.
  const [text, setText] = useState<string | null>(null);
  const [targets, setTargets] = useState<string[] | null>(null);
  const editButton = useRef<HTMLButtonElement>(null);
  const which = commentName(c, index);
  const shownLinks = commentLinks(d, c);
  const linked = marks.filter((m) => shownLinks.mark_ids.includes(m.mark_id));
  const selected = targets ?? linked.map((m) => m.mark_id);
  const spoken = c.origin.kind === "spoken" ? c.origin : null;
  const late = (spoken?.segment_ids ?? [])
    .map((id) => d.speechSuggestions?.[id])
    .filter((s) => !!s);

  const finishEdit = () => {
    editButton.current?.focus({ preventScroll: true });
    onEdit(false);
  };
  const save = () => {
    const wording = text?.trim();
    if (!(wording ?? c.text.trim())) return;
    const ids = targets?.filter((id) => marks.some((m) => m.mark_id === id));
    if ((wording !== undefined && wording !== c.text) || ids !== undefined) {
      store.update(d.id, (v) => {
        const suggestions = { ...v.suggestions };
        if (ids !== undefined) delete suggestions[c.comment_id];
        return {
          ...v,
          comments: v.comments.map((current) => {
            if (current.comment_id !== c.comment_id) return current;
            const changed = wording !== undefined && wording !== current.text;
            return {
              ...current,
              text: wording ?? current.text,
              origin: changed && current.origin.kind === "spoken"
                ? { ...current.origin, edited: true }
                : current.origin,
              ...(ids !== undefined && {
                mark_ids: ids,
                link_origins: ids.map((id) => shownLinks.link_origins[shownLinks.mark_ids.indexOf(id)] ?? "manual"),
              }),
            };
          }),
          ...(ids !== undefined && {
            suggestions,
            commentState: {
              ...v.commentState,
              [c.comment_id]: ids.length ? "manual" : "general",
            },
          }),
        };
      });
    }
    finishEdit();
  };
  const remove = () => {
    store.update(d.id, (v) => {
      const removed = v.comments.find((current) => current.comment_id === c.comment_id)?.origin;
      return {
        ...v,
        comments: v.comments.filter((current) => current.comment_id !== c.comment_id),
        ...(removed?.kind === "spoken" && {
          deletedSpeechSegments: [...(v.deletedSpeechSegments ?? []), ...removed.segment_ids],
        }),
      };
    });
    if (editing) onEdit(false);
  };

  return (
    <article className="an-comment">
      <form className="an-comment__content" onSubmit={(e) => { e.preventDefault(); save(); }}>
        {editing ? (
          <>
            <TextArea label="Comment text" value={text ?? c.text} onChange={setText} autoFocus />
            {marks.length > 0 && (
              <fieldset className="an-targets">
                <legend>Link to marks (optional)</legend>
                <div className="an-wrap">
                  {marks.map((m) => (
                    <Chip
                      key={m.mark_id}
                      selected={selected.includes(m.mark_id)}
                      aria-label={`Target ${m.label}`}
                      onPointerDown={(e) => e.preventDefault()}
                      onClick={() => setTargets(selected.includes(m.mark_id)
                        ? selected.filter((id) => id !== m.mark_id)
                        : [...selected, m.mark_id])}
                    >
                      {m.label} <span className="an-chip-source">{m.source_key}</span>
                    </Chip>
                  ))}
                </div>
              </fieldset>
            )}
          </>
        ) : (
          <>
            <p className="an-comment__text">{c.text}</p>
            {spoken && (
              <p className="fine">
                {spoken.edited
                  ? "Your edited wording"
                  : d.speech?.segments.some(
                    (s) => spoken.segment_ids.includes(s.segment_id) && !s.is_final,
                  )
                    ? "Provisional transcript"
                    : "Spoken comment"}
              </p>
            )}
            {c.moment && (
              <p className="fine">{`At ${momentWords(c.moment)} in the video · still ${c.moment.still}`}</p>
            )}
            {!c.moment && d.momentless?.[c.comment_id] && (
              <p className="fine">
                {d.momentless[c.comment_id]!.why === "full"
                  ? `Goes without a still from the video: the message already has ${MAX_SOURCES} images`
                  : "Goes without a still from the video: its frame couldn’t be taken"}
              </p>
            )}
            {late.map((s) => (
              <Notice key={s.segment_id} title="Later transcript suggestion">
                {s.text}
                <Button
                  variant="quiet"
                  onClick={() => {
                    store.update(d.id, (v) => {
                      const speechSuggestions = { ...v.speechSuggestions };
                      delete speechSuggestions[s.segment_id];
                      return {
                        ...v,
                        comments: v.comments.map((current) => current.comment_id === c.comment_id
                          ? { ...current, text: s.text }
                          : current),
                        speechSuggestions,
                      };
                    });
                  }}
                >
                  Use this wording
                </Button>
              </Notice>
            ))}
          </>
        )}
        <div className="an-comment__actions">
          {editing && (
            <Button variant="primary" size="sm" type="submit" disabled={!(text ?? c.text).trim()}>
              Save
            </Button>
          )}
          <Button
            ref={editButton}
            variant="quiet"
            size="sm"
            aria-label={`${editing ? "Cancel editing" : "Edit"} ${which}`}
            onClick={() => {
              if (editing) {
                finishEdit();
              } else {
                setText(null);
                setTargets(null);
                onEdit(true);
              }
            }}
          >
            {editing ? "Cancel" : "Edit"}
          </Button>
          <Button
            className="an-comment__delete"
            variant="quiet"
            size="sm"
            aria-label={`Delete ${which}`}
            onClick={remove}
          >
            Delete
          </Button>
          {!editing && linked.length > 0 && (
            <Button
              variant="quiet"
              size="sm"
              onClick={() => onHighlight(linked.map((m) => m.mark_id))}
              aria-label={`Highlight ${linked.map((m) => m.label).join(", ")} for ${which}`}
            >
              {linked.length === 1 ? "Mark" : "Marks"} {linked.map((m) => m.label).join(", ")}
            </Button>
          )}
        </div>
      </form>
    </article>
  );
}

// Every card shows the same short controls. Name the comment for someone
// using a screen reader's list of buttons without the surrounding text.
function commentName(c: Comment, index: number): string {
  const text = c.text.trim().replace(/\s+/g, " ");
  const cut = text.lastIndexOf(" ", 40);
  return `comment ${index + 1}${text ? `: ${text.length > 40 ? `${text.slice(0, cut > 0 ? cut : 40)}…` : text}` : ""}`;
}
