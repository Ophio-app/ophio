// SPDX-License-Identifier: Apache-2.0
import { useLayoutEffect, useRef } from "react";
import { Redo2, Undo2 } from "lucide-react";
import { Annotation, Compartment, EditorState, Transaction } from "@codemirror/state";
import { EditorView, keymap, drawSelection, placeholder } from "@codemirror/view";
import {
  history,
  historyKeymap,
  defaultKeymap,
  undo,
  redo,
} from "@codemirror/commands";
import { markdown } from "@codemirror/lang-markdown";
import { Button } from "../../design/Button";
import { lineDiff } from "./diff";

const sharedUpdate = Annotation.define<boolean>();
const editorHistory = new Compartment();
type Replacement = { from: number; to: number; insert: string };

function trimChange(before: string, after: string, offset: number): Replacement {
  let from = 0, end = 0;
  while (from < before.length && from < after.length && before[from] === after[from]) from++;
  while (end < before.length - from && end < after.length - from &&
    before[before.length - 1 - end] === after[after.length - 1 - end]) end++;
  return { from: offset + from, to: offset + before.length - end, insert: after.slice(from, after.length - end) };
}

/** Preserve matching runs within a changed line, too. The caller bounds the
 * total work, so a big paste cannot make this search block the editor. */
function splitCharacters(before: string, after: string, offset: number, out: Replacement[]) {
  const width = after.length + 1;
  const matches = new Uint32Array((before.length + 1) * width);
  for (let i = before.length - 1; i >= 0; i--)
    for (let j = after.length - 1; j >= 0; j--)
      matches[i * width + j] = before[i] === after[j]
        ? 1 + matches[(i + 1) * width + j + 1]!
        : Math.max(matches[(i + 1) * width + j]!, matches[i * width + j + 1]!);
  let i = 0, j = 0, from = 0, insertFrom = 0;
  const flush = () => {
    if (from !== i || insertFrom !== j)
      out.push({ from: offset + from, to: offset + i, insert: after.slice(insertFrom, j) });
  };
  while (i < before.length || j < after.length) {
    if (i < before.length && j < after.length && before[i] === after[j]) {
      flush();
      from = ++i;
      insertFrom = ++j;
    } else if (i < before.length && (j === after.length || matches[(i + 1) * width + j]! >= matches[i * width + j + 1]!)) i++;
    else j++;
  }
  flush();
}

/** Give CodeMirror the individual edits. A single replacement across an
 * unchanged middle would move its selection and undo ranges to the edge. */
function syncText(view: EditorView, value: string) {
  const before = view.state.doc.toString(), after = view.state.toText(value).toString();
  if (before === after) return;
  const outer = trimChange(before, after, 0);
  const removed = before.slice(outer.from, outer.to), added = outer.insert;
  const changes: Replacement[] = [];
  let characterBudget = 100_000, resetHistory = false;
  if (!removed || !added) changes.push(outer);
  else {
    let oldAt = 0, newAt = 0, oldFrom = 0, newFrom = 0;
    const gap = () => {
      const edit = trimChange(removed.slice(oldFrom, oldAt), added.slice(newFrom, newAt), outer.from + oldFrom);
      if (edit.from === edit.to || !edit.insert) {
        if (edit.from !== edit.to || edit.insert) changes.push(edit);
        return;
      }
      const cost = (edit.to - edit.from + 1) * (edit.insert.length + 1);
      if (cost > characterBudget) {
        // A wide replacement can cover otherwise unchanged local history.
        // Drop that history instead of letting Undo insert stale text elsewhere.
        changes.push(edit);
        resetHistory = true;
      } else {
        characterBudget -= cost;
        splitCharacters(before.slice(edit.from, edit.to), edit.insert, edit.from, changes);
      }
    };
    for (const line of lineDiff(removed, added)) {
      if (line.kind === "same") {
        gap();
        const size = line.text.length;
        // The final line may have a newline in only one copy. Preserve the
        // matching text; leave any unmatched newline for the next change.
        const shared = size + Number(removed[oldAt + size] === "\n" && added[newAt + size] === "\n");
        oldFrom = oldAt + shared;
        newFrom = newAt + shared;
      }
      if (line.kind !== "add") oldAt = Math.min(oldAt + line.text.length + 1, removed.length);
      if (line.kind !== "remove") newAt = Math.min(newAt + line.text.length + 1, added.length);
    }
    gap();
  }
  view.dispatch({
    changes,
    effects: resetHistory ? editorHistory.reconfigure([]) : undefined,
    annotations: [sharedUpdate.of(true), Transaction.addToHistory.of(false)],
  });
  if (resetHistory) view.dispatch({ effects: editorHistory.reconfigure(history()) });
}

/** Created only inside the lazy file screen. Never rebuild the document during IME composition. */
export default function Editor({
  initialText,
  currentText,
  empty = "Write in Markdown. Nothing reaches the computer until you review and save.",
  onChange,
  onComposing,
}: {
  initialText: string;
  /** Read the shared draft after CodeMirror reports the keyboard's last edit. */
  currentText: () => string;
  /** Shown in an empty document, as a start. */
  empty?: string;
  onChange: (text: string, previous: string) => void;
  onComposing: (v: boolean) => void;
}) {
  const parent = useRef<HTMLDivElement>(null),
    view = useRef<EditorView | null>(null),
    change = useRef(onChange),
    composing = useRef(onComposing),
    inComposition = useRef(false),
    readText = useRef(currentText);
  change.current = onChange;
  composing.current = onComposing;
  readText.current = currentText;
  useLayoutEffect(() => {
    if (!parent.current) return;
    let endComposition: number | undefined;
    const editor = new EditorView({
      parent: parent.current,
      state: EditorState.create({
        doc: initialText,
        extensions: [
          markdown(),
          editorHistory.of(history()),
          drawSelection(),
          keymap.of([...defaultKeymap, ...historyKeymap]),
          EditorView.lineWrapping,
          placeholder(empty),
          EditorView.contentAttributes.of({
            "aria-label": "Markdown source",
            spellcheck: "true",
            autocapitalize: "sentences",
          }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged && !update.transactions.some((t) => t.annotation(sharedUpdate)))
              change.current(update.state.doc.toString(), update.startState.doc.toString());
          }),
          EditorView.domEventHandlers({
            compositionstart: () => {
              if (endComposition !== undefined) cancelAnimationFrame(endComposition);
              inComposition.current = true;
              composing.current(true);
            },
            compositionend: () => {
              // On Android, CodeMirror reads the last keyboard mutation on its
              // next animation frame. Our handler runs after it queues that read.
              if (endComposition !== undefined) cancelAnimationFrame(endComposition);
              endComposition = requestAnimationFrame(() => {
                endComposition = undefined;
                inComposition.current = false;
                if (view.current) syncText(view.current, readText.current());
                composing.current(false);
              });
            },
          }),
          EditorView.theme({
            "&": {
              backgroundColor: "var(--surface-raised)",
              color: "var(--ink)",
              fontSize: "var(--text-md)",
            },
            ".cm-content": {
              fontFamily: "var(--font-mono)",
              padding: "var(--s4)",
              lineHeight: "1.65",
              minHeight: "12rem",
              caretColor: "var(--accent)",
            },
            ".cm-scroller": { overflow: "auto" },
            ".cm-line": { padding: "0", overflowWrap: "anywhere" },
            "&.cm-focused": { outline: "none" },
            "&.cm-focused .cm-selectionBackground, .cm-selectionBackground": {
              backgroundColor: "var(--accent-soft)",
            },
            ".cm-cursor": { borderLeftColor: "var(--ink)" },
            ".cm-placeholder": { color: "var(--ink-2)", fontFamily: "var(--font-ui)" },
          }),
        ],
      }),
    });
    view.current = editor;
    return () => {
      if (endComposition !== undefined) cancelAnimationFrame(endComposition);
      if (inComposition.current) composing.current(false);
      inComposition.current = false;
      editor.destroy();
      view.current = null;
    };
  }, []);
  useLayoutEffect(() => {
    if (view.current && !inComposition.current) syncText(view.current, initialText);
  }, [initialText]);
  return (
    <div className="lib-editor">
      <div className="lib-toolbar">
        <Button
          variant="quiet"
          icon={Undo2}
          onClick={() => {
            if (view.current) {
              undo(view.current);
              view.current.focus();
            }
          }}
        >
          Undo
        </Button>
        <Button
          variant="quiet"
          icon={Redo2}
          onClick={() => {
            if (view.current) {
              redo(view.current);
              view.current.focus();
            }
          }}
        >
          Redo
        </Button>
      </div>
      <div ref={parent} />
    </div>
  );
}
