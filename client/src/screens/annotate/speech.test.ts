// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import type { AnnotationDraft } from "../../state/annotations";
import type { Mark, SpeechSegment } from "../../protocol/types";
import { mergeSegment } from "./speech";

const emptyDraft = (sessionId = "recording-1"): AnnotationDraft => ({
  id: "draft",
  projectId: "project",
  taskId: null,
  createdAt: 0,
  updatedAt: 0,
  sources: [],
  marks: [],
  comments: [],
  steps: [],
  generalNote: null,
  speech: {
    session_id: sessionId,
    audio_artifact: null,
    segments: [],
    transcript_revision: 0,
  },
  nextSource: 1,
  bundleId: "bundle",
  sentRevision: 0,
});

const segment = (
  sessionId: string,
  id: string,
  text: string,
  startMs: number,
  revision = 1,
): SpeechSegment => ({
  segment_id: `${sessionId}:${id}`,
  text,
  start_ms: startMs,
  end_ms: startMs + 500,
  revision,
  is_final: true,
});

it("combines three transcript fragments into one general comment per recording", () => {
  const first = segment("recording-1", "1", "The button", 0);
  const second = segment("recording-1", "2", "is hard to see", 600);
  const third = segment("recording-1", "3", "on this screen", 1200);
  let draft = emptyDraft();
  draft = mergeSegment(draft, first);
  const commentId = draft.comments[0]!.comment_id;
  expect(commentId).toMatch(
    /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
  );
  draft = mergeSegment(draft, second);
  draft = mergeSegment(draft, third);

  expect(draft.comments).toHaveLength(1);
  expect(draft.comments[0]?.comment_id).toBe(commentId);
  expect(draft.comments[0]?.text).toBe("The button is hard to see on this screen");
  expect(draft.comments[0]?.origin).toEqual({
    kind: "spoken",
    segment_ids: [first.segment_id, second.segment_id, third.segment_id],
    edited: false,
  });
  expect(draft.commentState?.[draft.comments[0]!.comment_id]).toBe("general");

  const nextRecording = mergeSegment(
    {
      ...draft,
      speech: {
        ...draft.speech!,
        session_id: "recording-2",
      },
    },
    segment("recording-2", "1", "A separate recording", 0),
  );
  expect(nextRecording.comments).toHaveLength(2);
  expect(nextRecording.comments[1]?.text).toBe("A separate recording");
});

it("promotes an automatic General default when a later phrase matches a mark", () => {
  const first = segment("recording-1", "1", "The heading", 0);
  let draft = mergeSegment(emptyDraft(), first);
  const commentId = draft.comments[0]!.comment_id;
  expect(draft.commentState?.[commentId]).toBe("general");
  expect(draft.suggestions?.[commentId]).toEqual([]);

  const mark = {
    mark_id: "mark-a",
    label: "A",
    color: 0,
    source_key: "S1",
    shape: { kind: "pin", at: { x: 0.5, y: 0.5, t: null } },
    created_at: 900,
    deleted: false,
  } as Mark;
  draft = { ...draft, marks: [mark] };
  draft = mergeSegment(
    draft,
    segment("recording-1", "2", "needs more contrast", 800),
  );
  expect(draft.commentState?.[commentId]).toBe("suggested");
  expect(draft.suggestions?.[commentId]).toEqual([mark.mark_id]);

  const existing = mergeSegment(emptyDraft(), first);
  const explicitId = existing.comments[0]!.comment_id;
  const explicitlyGeneral = {
    ...existing,
    commentState: { [explicitId]: "general" as const },
    suggestions: {},
  };
  const keptGeneral = mergeSegment(
    { ...explicitlyGeneral, marks: [mark] },
    segment("recording-1", "2", "needs more contrast", 800),
  );
  expect(keptGeneral.commentState?.[explicitId]).toBe("general");
  expect(keptGeneral.suggestions?.[explicitId]).toBeUndefined();
});

it("keeps edited wording and offers the whole later transcript once per comment", () => {
  const first = segment("recording-1", "1", "The old title", 0);
  const second = segment("recording-1", "2", "needs more contrast", 800);
  let draft = mergeSegment(emptyDraft(), first);
  const comment = draft.comments[0]!;
  draft = {
    ...draft,
    comments: draft.comments.map((current) =>
      current.comment_id === comment.comment_id
        ? {
            ...current,
            text: "My reviewed wording",
            origin: { kind: "spoken", segment_ids: [first.segment_id], edited: true },
          }
        : current,
    ),
  };

  draft = mergeSegment(draft, second);
  expect(draft.comments).toHaveLength(1);
  expect(draft.comments[0]?.text).toBe("My reviewed wording");
  expect(draft.comments[0]?.origin).toEqual({
    kind: "spoken",
    segment_ids: [first.segment_id, second.segment_id],
    edited: true,
  });
  expect(Object.keys(draft.speechSuggestions ?? {})).toEqual([first.segment_id]);
  expect(draft.speechSuggestions?.[first.segment_id]).toMatchObject({
    segment_id: first.segment_id,
    text: "The old title needs more contrast",
  });

  draft = mergeSegment(
    draft,
    segment("recording-1", "2", "needs stronger contrast", 800, 2),
  );
  expect(draft.comments[0]?.text).toBe("My reviewed wording");
  expect(Object.keys(draft.speechSuggestions ?? {})).toEqual([first.segment_id]);
  expect(draft.speechSuggestions?.[first.segment_id]?.text).toBe(
    "The old title needs stronger contrast",
  );
});

it("does not recreate a deleted spoken comment from late transcript segments", () => {
  const first = segment("recording-1", "1", "Please remove this text", 0);
  const beforeDelete = mergeSegment(emptyDraft(), first);
  const deleted = {
    ...beforeDelete,
    comments: [],
    deletedSpeechSegments: [first.segment_id],
  };

  expect(mergeSegment(deleted, { ...first, revision: 2 })).toBe(deleted);
  expect(
    mergeSegment(
      deleted,
      segment("recording-1", "2", "and this new fragment", 600),
    ),
  ).toBe(deleted);

  const undone = {
    ...deleted,
    comments: beforeDelete.comments,
    deletedSpeechSegments: [],
  };
  const continued = mergeSegment(
    undone,
    segment("recording-1", "2", "and this new fragment", 600),
  );
  expect(continued.comments).toHaveLength(1);
  expect(continued.comments[0]?.text).toBe(
    "Please remove this text and this new fragment",
  );
});
