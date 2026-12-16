// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { SpeechEvent } from "../../host/link";
import type { HostState } from "../../state/projection";
import { emptyHostState } from "../../state/projection";
import { AnnotationStore, markLabel, nextMarkIndex } from "../../state/annotations";
import type { SpeechSegment } from "../../protocol/types";
import { Speech } from "./SpeechView";

let listener: ((event: SpeechEvent) => void) | undefined;
const platform = {
  speech: () => ({
    send: () => true,
    close() {},
    listen: (l: (event: SpeechEvent) => void) => {
      listener = l;
      return () => {
        listener = undefined;
      };
    },
  }),
};
vi.mock("../../app/context", () => ({
  useApp: () => ({ platform, profile: { profileId: "phone", name: "studio" }, ui: { push() {} } }),
  useHost: <T,>(select: (s: HostState) => T) =>
    select({
      ...emptyHostState,
      capabilities: { speech: { state: "available" } } as HostState["capabilities"],
      readiness: {
        checks: [{ area: "speech", label: "Speech", status: "passed", detail: null, remedy: null }],
      } as HostState["readiness"],
    }),
  useLink: () => ({ state: "online" }),
}));
vi.mock("../../shell/Screen", () => ({ useRoute: () => ({ active: true }) }));

beforeEach(() => {
  localStorage.clear();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(cleanup);

const said = (segment_id: string, text: string, start_ms: number): SpeechSegment => ({
  segment_id, text, start_ms, end_ms: start_ms + 1500, revision: 1, is_final: true,
});

it("undoing a mark keeps one complete comment for the recording", () => {
  const store = new AnnotationStore("speech-undo");
  const draft = store.create("project", null);
  render(<Speech draft={draft} store={store} recordingTarget={null} onRecording={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: "Speak" }));
  fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
  act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));

  act(() => listener?.({ type: "text", frame: { type: "segment", segment: said("1", "The heading is too small", 0) } }));
  // While talking, the person draws a mark (Annotate's add), then two more phrases arrive.
  store.update(draft.id, (d) => ({
    ...d,
    marks: [...d.marks, {
      mark_id: "mark-a", label: markLabel(nextMarkIndex(d)), color: 0, source_key: "S1",
      shape: { kind: "pin", at: { x: 0.5, y: 0.5, t: null } }, created_at: Date.now(), deleted: false,
    }],
  }));
  act(() => listener?.({ type: "text", frame: { type: "segment", segment: said("2", "and it should be blue", 2000) } }));
  act(() => listener?.({ type: "text", frame: { type: "segment", segment: said("3", "on the main screen", 4000) } }));

  // The mark was misplaced: Undo removes it…
  store.undo(draft.id);
  expect(store.get()[draft.id]?.marks).toEqual([]);
  // …but must not split the recording into fragments or lose any words.
  const comments = store.get()[draft.id]?.comments ?? [];
  expect(comments).toHaveLength(1);
  expect(comments[0]?.text).toBe("The heading is too small and it should be blue on the main screen");
  expect(comments[0]?.origin.kind === "spoken" && comments[0].origin.segment_ids).toHaveLength(3);
  expect(store.get()[draft.id]?.commentState?.[comments[0]!.comment_id]).toBe("general");
  // Redo brings the mark back without splitting the recording's comment.
  store.redo(draft.id);
  expect(store.get()[draft.id]?.marks.map((m) => m.mark_id)).toEqual(["mark-a"]);
  expect(store.get()[draft.id]?.comments).toHaveLength(1);
});


it("undo and redo a drawing during a second recording without losing the recording or its later words", () => {
  const store = new AnnotationStore("speech-undo-twice");
  const draft = store.create("project", null);
  render(<Speech draft={draft} store={store} recordingTarget={null} onRecording={() => {}} />);
  const begin = () => {
    fireEvent.click(screen.getByRole("button", { name: "Speak" }));
    fireEvent.click(screen.getByRole("button", { name: "Start recording" }));
    act(() => listener?.({ type: "state", state: { state: "online", since: 0 } }));
  };
  const speak = (id: string, words: string, time: number) =>
    act(() => listener?.({ type: "text", frame: { type: "segment", segment: said(id, words, time) } }));
  const session = () => store.get()[draft.id]!.speech!.session_id;
  const finish = () => act(() => listener?.({ type: "text", frame: { type: "finished", session_id: session(), audio_artifact: null } }));
  const words = () => store.get()[draft.id]!.comments.map(c => c.text);
  const marks = () => store.get()[draft.id]!.marks.map(m => m.mark_id);

  begin();
  const putsStartInHistory = store.canUndo(draft.id);
  speak("1", "First recording", 0);
  finish();
  store.update(draft.id, (d) => ({ ...d, marks: [{
    mark_id: "mark-a", label: "A", color: 0, source_key: "S1",
    shape: { kind: "pin", at: { x: 0.5, y: 0.5, t: null } }, created_at: Date.now(), deleted: false,
  }] }));
  begin();
  const secondSession = session();
  speak("1", "Second recording", 0);
  store.undo(draft.id);
  speak("2", "and more words", 2000);
  expect({ marks: marks(), words: words(), session: session(), putsStartInHistory }).toEqual({
    marks: [], words: ["First recording", "Second recording and more words"],
    session: secondSession, putsStartInHistory: false,
  });
  expect(store.canUndo(draft.id)).toBe(false);

  finish();
  store.redo(draft.id);
  expect(marks()).toEqual(["mark-a"]);
  expect(words()).toEqual(["First recording", "Second recording and more words"]);
  store.undo(draft.id);
  expect(marks()).toEqual([]);
  expect(words()).toEqual(["First recording", "Second recording and more words"]);
});
