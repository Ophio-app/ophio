// SPDX-License-Identifier: Apache-2.0
import { cleanup, render } from "@testing-library/react";
import { EditorView } from "@codemirror/view";
import { undo } from "@codemirror/commands";
import { afterEach, expect, it } from "vitest";
import Editor from "./Editor";
import { forSave } from "./model";

afterEach(cleanup);

// The companion reads and saves a note's bytes as they are, mixed line
// endings and lone carriage returns included. The editor itself splits on
// every break and hands back "\n"; what is saved from it changes only what
// was edited.
it("saves an edit with the note's own line endings", () => {
  const text = "# Plan\r\nfirst\nsecond\r\nprogress 50%\rprogress 100%\r\n";
  let changed = "";
  const { container } = render(
    <Editor initialText={text} currentText={() => changed || text} onChange={(t) => (changed = t)} onComposing={() => {}} />,
  );
  const view = EditorView.findFromDOM(container.querySelector<HTMLElement>(".cm-editor")!)!;
  view.dispatch({ changes: { from: view.state.doc.length, insert: "done" } });
  expect(changed).not.toBe(`${text}done`);
  expect(forSave(changed, "mixed", text)).toBe(`${text}done`);
});

it("clears uncertain undo history for a wide replacement without replacing the editor", () => {
  const prefix = "a".repeat(400), suffix = "z".repeat(400);
  const initial = `${prefix}middle${suffix}`;
  let changed = "";
  const editor = (text: string) => (
    <Editor initialText={text} currentText={() => text} onChange={(t) => (changed = t)} onComposing={() => {}} />
  );
  const { container, rerender } = render(editor(initial));
  const node = container.querySelector<HTMLElement>(".cm-editor")!;
  const view = EditorView.findFromDOM(node)!;
  view.dispatch({ changes: { from: prefix.length, to: prefix.length + "middle".length, insert: "my middle" } });
  const shared = `${prefix.toUpperCase()}my middle${suffix.toUpperCase()}`;
  rerender(editor(shared));
  expect(EditorView.findFromDOM(node)).toBe(view);
  expect(changed).toBe(`${prefix}my middle${suffix}`);
  expect(undo(view)).toBe(false);
  expect(view.state.doc.toString()).toBe(shared);
  view.dispatch({ changes: { from: shared.length, insert: "!" } });
  expect(undo(view)).toBe(true);
  expect(view.state.doc.toString()).toBe(shared);
});
