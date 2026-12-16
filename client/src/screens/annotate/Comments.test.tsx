// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Comment, Mark } from "../../protocol/types";
import { AnnotationStore, useAnnotation, type AnnotationDraft, type SourceDraft } from "../../state/annotations";
import { Comments } from "./Comments";

const typed: Comment = {
  comment_id: "typed",
  text: "Make the title larger",
  origin: { kind: "typed" },
  mark_ids: [],
  link_origins: [],
};
const spoken: Comment = {
  ...typed,
  comment_id: "spoken",
  text: "And move the button down",
  origin: { kind: "spoken", segment_ids: ["segment-1", "segment-2"], edited: false },
};
const source: SourceDraft = {
  key: "S1", blobKey: "image", artifactId: "artifact", sha256: "abc", mediaType: "image/png",
  width: 640, height: 360, durationMs: null, origin: { kind: "phone_import", original_name: null },
  capturedAt: 123, derivedFrom: null, derivation: null,
};
const mark: Mark = {
  mark_id: "mark-a", label: "A", source_key: source.key, color: 0,
  shape: { kind: "pin", at: { x: 0.5, y: 0.5, t: null } }, created_at: 123, deleted: false,
};

beforeEach(() => localStorage.clear());
afterEach(cleanup);

function renderDraft(changes: Partial<AnnotationDraft>) {
  const store = new AnnotationStore("comment-cards");
  const { id } = store.create("project", null);
  const onHighlight = vi.fn();
  store.record(id, (d) => ({ ...d, ...changes }));
  function Cards() {
    const draft = useAnnotation(store, id);
    return draft && <Comments draft={draft} store={store} onHighlight={onHighlight} />;
  }
  render(<Cards />);
  return {
    draft: () => store.get()[id]!,
    undo: () => act(() => store.undo(id)),
    redo: () => act(() => store.redo(id)),
    canUndo: () => store.canUndo(id),
    onHighlight,
  };
}

it("opens Edit in the same card and saves the edit as one undoable change", () => {
  const { draft, undo, canUndo } = renderDraft({
    comments: [spoken],
    commentState: { [spoken.comment_id]: "suggested" },
  });
  const card = within(screen.getByRole("article"));
  expect(card.queryByText(/choose targets/i)).toBeNull();
  const edit = () => card.getByRole("button", { name: "Edit comment 1: And move the button down" });
  expect(edit().textContent).toBe("Edit");
  fireEvent.click(edit());
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(card.queryByRole("group", { name: "Link to marks (optional)" })).toBeNull();
  expect(card.queryByRole("button", { name: /Select targets|Make general/ })).toBeNull();
  expect(document.activeElement).toBe(card.getByRole("textbox", { name: "Comment text" }));

  fireEvent.change(card.getByRole("textbox"), { target: { value: "Place it below the heading" } });
  fireEvent.click(card.getByRole("button", { name: /Cancel editing comment/ }));
  expect(card.getByText(spoken.text)).toBeTruthy();
  expect(canUndo()).toBe(false);

  fireEvent.click(edit());
  fireEvent.change(card.getByRole("textbox"), { target: { value: " " } });
  expect((card.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.change(card.getByRole("textbox"), { target: { value: "Make it smaller" } });
  fireEvent.change(card.getByRole("textbox"), { target: { value: "Move it below the heading" } });
  fireEvent.click(card.getByRole("button", { name: "Save" }));
  expect(card.getByText("Move it below the heading")).toBeTruthy();
  expect(draft().comments[0]?.origin).toEqual({ ...spoken.origin, edited: true });
  expect(document.activeElement).toBe(card.getByRole("button", { name: "Edit comment 1: Move it below the heading" }));
  undo();
  expect(card.getByText(spoken.text)).toBeTruthy();
  expect(draft().comments).toEqual([spoken]);
  expect(canUndo()).toBe(false);
});

it("deletes only the chosen card and restores the spoken segments with draft Undo", () => {
  const { draft, redo } = renderDraft({ comments: [typed, spoken], deletedSpeechSegments: ["older"] });
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  const del = screen.getByRole("button", { name: "Delete comment 2: And move the button down" });
  expect(del.textContent).toBe("Delete");
  fireEvent.click(del);
  expect(screen.getByRole("heading", { name: "Comments · 1" })).toBeTruthy();
  expect(screen.getByText(typed.text)).toBeTruthy();
  expect(screen.queryByText(spoken.text)).toBeNull();
  expect(draft().deletedSpeechSegments).toEqual(["older", "segment-1", "segment-2"]);

  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  expect(screen.getByRole("button", { name: "Delete comment 2: And move the button down" })).toBeTruthy();
  expect(draft().comments).toEqual([typed, spoken]);
  expect(draft().deletedSpeechSegments).toEqual(["older"]);

  redo();
  expect(screen.queryByText(spoken.text)).toBeNull();
  expect(draft().deletedSpeechSegments).toEqual(["older", "segment-1", "segment-2"]);
});

it("lets a person link and unlink a mark without asking to make the comment general", () => {
  const { draft, onHighlight } = renderDraft({
    sources: [source, { ...source, key: "S2", included: false }],
    comments: [typed],
    marks: [
      mark,
      { ...mark, mark_id: "mark-b", label: "B", deleted: true },
      { ...mark, mark_id: "mark-c", label: "C", source_key: "S2" },
    ],
  });
  const edit = () => fireEvent.click(screen.getByRole("button", { name: "Edit comment 1: Make the title larger" }));
  const targets = () => within(screen.getByRole("group", { name: "Link to marks (optional)" }));
  const target = () => targets().getByRole("button", { name: "Target A" });
  const save = () => fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(screen.queryByRole("group", { name: "Link to marks (optional)" })).toBeNull();
  edit();
  expect(targets().getAllByRole("button")).toEqual([target()]);
  expect(target().getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(target());
  save();
  expect(draft().comments[0]).toMatchObject({ mark_ids: ["mark-a"], link_origins: ["manual"] });
  fireEvent.click(screen.getByRole("button", { name: "Highlight A for comment 1: Make the title larger" }));
  expect(onHighlight).toHaveBeenCalledWith(["mark-a"]);

  edit();
  expect(target().getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(target());
  save();
  expect(draft().comments[0]).toMatchObject({ mark_ids: [], link_origins: [] });
  expect(draft().commentState?.[typed.comment_id]).toBe("general");
  expect(screen.queryByRole("button", { name: /^Highlight/ })).toBeNull();
});
