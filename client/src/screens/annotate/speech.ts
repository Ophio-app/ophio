// SPDX-License-Identifier: Apache-2.0
import type { Comment, Mark, SpeechSegment } from "../../protocol/types";
import { uuidv7 } from "../../protocol/ids";
import type { AnnotationDraft } from "../../state/annotations";
/** A timing hint, never an automatic association. Include marks up to 1800ms before each spoken segment. */
const LINK_TOLERANCE_MS = 1800;
export function suggestedLinks(
  segment: SpeechSegment,
  marks: Mark[],
  drawingClock: number,
  tolerance = LINK_TOLERANCE_MS,
): string[] {
  return marks
    .filter(
      (m) =>
        !m.deleted &&
        m.created_at - drawingClock >= segment.start_ms - tolerance &&
        m.created_at - drawingClock <= segment.end_ms,
    )
    .map((m) => m.mark_id);
}
export function mergeSegment(
  d: AnnotationDraft,
  incoming: SpeechSegment,
  newCommentId?: string,
): AnnotationDraft {
  if (!d.speech || d.deletedSpeechSegments?.includes(incoming.segment_id))
    return d;

  const recordingPrefix = `${d.speech.session_id}:`;
  // SpeechView namespaces segment IDs with the recording session. A delayed
  // event from an earlier recording must not be folded into the current one.
  if (
    incoming.segment_id.includes(":") &&
    !incoming.segment_id.startsWith(recordingPrefix)
  )
    return d;
  const belongsToRecording = (segmentId: string) =>
    incoming.segment_id.includes(":")
      ? segmentId.startsWith(recordingPrefix)
      : !segmentId.includes(":");
  const recordingComment = d.comments.find(
    (c) =>
      c.origin.kind === "spoken" &&
      c.origin.segment_ids.some(belongsToRecording),
  );
  const deletedSegmentIds = new Set(d.deletedSpeechSegments ?? []);
  if (
    !recordingComment &&
    [...deletedSegmentIds].some(belongsToRecording)
  )
    return d;

  const previous = d.speech.segments.find(
    (s) => s.segment_id === incoming.segment_id,
  );
  if (previous && previous.revision >= incoming.revision) return d;
  const segments = previous
    ? d.speech.segments.map((s) =>
        s.segment_id === incoming.segment_id ? incoming : s,
      )
    : [...d.speech.segments, incoming];
  const speech = {
    ...d.speech,
    segments,
    transcript_revision: d.speech.transcript_revision + 1,
  };
  const recordingSegments = segments.filter(
    (s) =>
      belongsToRecording(s.segment_id) &&
      !deletedSegmentIds.has(s.segment_id),
  );
  const orderedSegments = [...recordingSegments].sort(
    (a, b) => a.start_ms - b.start_ms,
  );
  const text = orderedSegments
    .map((s) => s.text.trim())
    .filter(Boolean)
    .join(" ");
  const segmentIds = recordingSegments.map((s) => s.segment_id);
  const id = recordingComment?.comment_id ?? newCommentId ?? uuidv7();
  const firstSegmentId =
    recordingComment?.origin.kind === "spoken"
      ? recordingComment.origin.segment_ids.find((segmentId) =>
          segmentIds.includes(segmentId),
        ) ?? segmentIds[0]!
      : segmentIds[0]!;
  const suggestion: SpeechSegment = {
    segment_id: firstSegmentId,
    text,
    start_ms: Math.min(...orderedSegments.map((s) => s.start_ms)),
    end_ms: Math.max(...orderedSegments.map((s) => s.end_ms)),
    revision: speech.transcript_revision,
    is_final: orderedSegments.every((s) => s.is_final),
  };
  const edited =
    recordingComment?.origin.kind === "spoken" &&
    recordingComment.origin.edited;

  if (edited && recordingComment?.origin.kind === "spoken") {
    const speechSuggestions = { ...d.speechSuggestions };
    for (const segmentId of new Set([
      ...recordingComment.origin.segment_ids,
      ...segmentIds,
    ]))
      delete speechSuggestions[segmentId];
    speechSuggestions[firstSegmentId] = suggestion;
    return {
      ...d,
      speech,
      comments: d.comments.map((c) =>
        c.comment_id === id
          ? { ...c, origin: { ...c.origin, segment_ids: segmentIds } }
          : c,
      ),
      speechSuggestions,
    };
  }

  const next: Comment = recordingComment
    ? {
        ...recordingComment,
        text,
        origin: { kind: "spoken", segment_ids: segmentIds, edited: false },
      }
    : {
        comment_id: id,
        text,
        mark_ids: [],
        link_origins: [],
        origin: { kind: "spoken", segment_ids: segmentIds, edited: false },
      };
  const existingState = d.commentState?.[id];
  const automaticGeneral =
    existingState === "general" &&
    Object.prototype.hasOwnProperty.call(d.suggestions ?? {}, id);
  const manual = existingState === "manual" ||
    (existingState === "general" && !automaticGeneral);
  const linkedSuggestions = [
    ...new Set(
      recordingSegments.flatMap((segment) =>
        suggestedLinks(segment, d.marks, d.createdAt),
      ),
    ),
  ];
  return {
    ...d,
    speech,
    comments: recordingComment
      ? d.comments.map((c) => (c.comment_id === id ? next : c))
      : [...d.comments, next],
    commentState: {
      ...d.commentState,
      [id]:
        automaticGeneral && linkedSuggestions.length
          ? "suggested"
          : existingState ?? (linkedSuggestions.length ? "suggested" : "general"),
    },
    suggestions: manual
      ? d.suggestions
      : {
          ...d.suggestions,
          [id]: linkedSuggestions,
        },
  };
}
