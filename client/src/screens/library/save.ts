// SPDX-License-Identifier: Apache-2.0
import { commandResult } from "../../host/commandResult";
import { CommandError, MAX_FRAME_BYTES, type HostSession } from "../../host/session";
import type { FileContent } from "../../protocol/types";
import { announce } from "../../design/Announcer";
import { forSave, lf, READ_LIMIT } from "./model";
import { draftStart, type FileDraft, type LibraryStore } from "./drafts";
import { mergeMarkersLeft } from "./diff";

/** A merged draft must stay reopenable in the editor and fit a save command,
 * including JSON escaping. Reserve room for the command envelope. */
export function mergeFitsLimits(base: FileContent, text: string): boolean {
  const encode = (value: string) => new TextEncoder().encode(value).length;
  const saved = forSave(text, base.newline, base.text);
  return base.size <= READ_LIMIT &&
    encode(saved) + (base.has_bom ? 3 : 0) <= READ_LIMIT &&
    encode(JSON.stringify(saveCommand(base, saved))) <= MAX_FRAME_BYTES - 1024;
}
function saveCommand(base: FileContent, text: string) {
  return {
    command: "library_save" as const,
    root_id: base.root_id,
    path: base.path,
    base_revision: base.revision,
    text,
    newline: base.newline,
    bom: base.has_bom,
  };
}

export type SaveResult =
  | { kind: "saved"; file: FileContent }
  | { kind: "conflict" }
  | { kind: "unknown" }
  | { kind: "superseded" | "rebased" };

/** Another open editor can still be composing text it hasn't reported yet.
 * Rebase it without destroying its view when the initiating editor closes. */
function finishSaved(store: LibraryStore, draft: FileDraft, file: FileContent, keepOpen?: () => boolean) {
  if (!draft.movedTo && keepOpen?.()) {
    store.saveDraft({
      base: file, text: lf(file.text), phase: "draft",
      startedAt: draft.startedAt, updatedAt: Date.now(),
    });
  } else store.removeDraft(draft.base.root_id, draft.base.path);
}

export async function saveDraft(
  session: HostSession,
  store: LibraryStore,
  draft: FileDraft,
  keepOpen?: () => boolean,
): Promise<SaveResult> {
  if (!session.online)
    throw new Error(
      "Connect to the computer before saving. Your draft stays on this device.",
    );
  const base = draft.base;
  const current = () => store.draft(base.root_id, base.path);
  const reviewed = current();
  // A review only approves the exact draft it showed. An overlapping save,
  // close or edit in another pane must not write these now-stale bytes.
  if (!reviewed || reviewed.phase !== "draft" || reviewed.movedTo ||
      reviewed.startedAt !== draft.startedAt || reviewed.base.revision !== base.revision ||
      reviewed.saveAttemptAt !== draft.saveAttemptAt || reviewed.text !== draft.text ||
      mergeMarkersLeft(reviewed.text, reviewed.base.text, reviewed.mergeMarkers === true))
    return { kind: "superseded" };
  const saveAttemptAt = draftStart();
  const text = forSave(reviewed.text, base.newline, base.text);
  const pending = () => {
    const latest = current();
    return latest?.phase === "sending" && latest.saveAttemptAt === saveAttemptAt ? latest : undefined;
  };
  const finish = (patch: Partial<FileDraft>) => {
    const latest = pending();
    if (!latest) return false;
    store.saveDraft({ ...latest, ...patch });
    return true;
  };
  store.saveDraft({ ...reviewed, saveAttemptAt, submittedText: undefined, recoveryId: undefined, phase: "sending" });
  try {
    const receipt = await session.command(
      {
        command: "library_save",
        root_id: base.root_id,
        path: base.path,
        base_revision: base.revision,
        text,
        newline: base.newline,
        bom: base.has_bom,
      },
      { label: `Save ${base.path}` },
    );
    const result = await commandResult(session, receipt);
    if (result?.kind !== "saved") {
      return finish({ phase: "unknown", recoveryId: receipt.command_id })
        ? { kind: "unknown" } : { kind: "superseded" };
    }
    const outcome = result.outcome;
    if (outcome.outcome === "saved") {
      const file = {
        ...base,
        text,
        revision: outcome.revision,
        size: new TextEncoder().encode(text).length + (base.has_bom ? 3 : 0),
        modified_at: null,
      };
      const activeSave = pending();
      if (!activeSave) return { kind: "superseded" };
      if (!activeSave.movedTo) store.cacheFile(file);
      const latest = pending();
      if (!latest) return { kind: "superseded" };
      if (forSave(latest.text, base.newline, base.text) !== text) {
        store.saveDraft({
          ...unconflicted(latest), base: file, submittedText: undefined,
          recoveryId: undefined, saveAttemptAt: undefined,
        });
        announce("The earlier save is confirmed. Your newer edits are kept on this device.");
        return { kind: "rebased" };
      }
      finishSaved(store, latest, file, keepOpen);
      announce("Saved on computer");
      return { kind: "saved", file };
    }
    if (outcome.outcome === "uncertain") {
      if (!finish({ phase: "unknown", recoveryId: outcome.recovery_id }))
        return { kind: "superseded" };
      announce("The computer hasn’t confirmed this save");
      return { kind: "unknown" };
    }
    // A conflict leaves out a note too large to send with its result.
    const current =
      outcome.outcome === "conflict"
        ? (outcome.current ?? (await currentFile(session, base)))
        : null;
    // The computer's current file is the latest read, as it is for checkSave.
    const activeSave = pending();
    if (!activeSave) return { kind: "superseded" };
    if (!activeSave.movedTo && current && current !== "too_large") store.cacheFile(current);
    if (!finish({
      phase: "conflict",
      submittedText: undefined,
      current: current === "too_large" ? null : current,
      currentTooLarge: current === "too_large" || undefined,
      currentAt: Date.now(),
    })) return { kind: "superseded" };
    announce("The file changed on the computer. Your draft is kept.");
    return { kind: "conflict" };
  } catch (e) {
    if (!pending()) return { kind: "superseded" };
    if (e instanceof CommandError && e.error.code !== "outcome_unknown") {
      finish({ phase: "draft", submittedText: undefined });
      throw e;
    }
    const command = Object.values(session.commands.get())
      .filter(
        (c) =>
          c.body.command === "library_save" &&
          c.body.root_id === base.root_id &&
          c.body.path === base.path,
      )
      .at(-1);
    finish({
      phase: "unknown",
      recoveryId: e instanceof CommandError ? e.command?.id : command?.id,
    });
    announce("The computer hasn’t confirmed this save");
    return { kind: "unknown" };
  }
}
/** The file as it is on the computer now, `null` when it is gone, or
 * `"too_large"` when it is too large to send to this device. */
async function currentFile(
  session: HostSession,
  base: FileContent,
): Promise<FileContent | null | "too_large"> {
  try {
    const { file } = await session.query({
      kind: "library_read",
      root_id: base.root_id,
      path: base.path,
    });
    return file;
  } catch (e) {
    if (e instanceof CommandError && e.error.code === "not_found") return null;
    if (e instanceof CommandError && e.error.code === "limit_exceeded")
      return "too_large";
    throw e;
  }
}
/** The draft as it is after an asynchronous read, so text typed during the
 * read is kept. `undefined` when it was discarded or replaced, re-based, or a
 * save was started meanwhile: the read no longer describes it. */
function stillCurrent(store: LibraryStore, draft: FileDraft): FileDraft | undefined {
  const latest = store.draft(draft.base.root_id, draft.base.path);
  return latest &&
    latest.startedAt === draft.startedAt &&
    latest.base.revision === draft.base.revision &&
    latest.saveAttemptAt === draft.saveAttemptAt &&
    latest.recoveryId === draft.recoveryId &&
    latest.movedTo === draft.movedTo &&
    latest.phase !== "sending"
    ? latest
    : undefined;
}
/** A draft whose base the computer still has: nothing to compare it with. */
function unconflicted(draft: FileDraft): FileDraft {
  return {
    ...draft,
    phase: "draft",
    submittedText: undefined,
    current: undefined,
    currentTooLarge: undefined,
    currentAt: undefined,
  };
}
/** Bring the computer's newer version to a draft started from an older one,
 * so the two are compared before saving rather than when a save is refused. */
export async function compareWithComputer(
  session: HostSession,
  store: LibraryStore,
  draft: FileDraft,
): Promise<"conflict" | "unchanged" | "superseded"> {
  const file = await currentFile(session, draft.base);
  const latest = stillCurrent(store, draft);
  if (!latest) return "superseded";
  if (file && file !== "too_large") store.cacheFile(file);
  if (file && file !== "too_large" && file.revision === latest.base.revision) {
    if (latest.phase === "conflict") store.saveDraft(unconflicted(latest));
    return "unchanged";
  }
  store.saveDraft({
    ...latest,
    phase: "conflict",
    current: file === "too_large" ? null : file,
    currentTooLarge: file === "too_large" || undefined,
    currentAt: Date.now(),
  });
  return "conflict";
}
export async function checkSave(
  session: HostSession,
  store: LibraryStore,
  draft: FileDraft,
  keepOpen?: () => boolean,
): Promise<SaveResult | { kind: "unchanged" }> {
  const file = await currentFile(session, draft.base);
  const latest = stillCurrent(store, draft);
  if (!latest) return { kind: "superseded" };
  if (file && file !== "too_large") {
    store.cacheFile(file);
    if (
      file.text === forSave(latest.text, latest.base.newline, latest.base.text) &&
      file.has_bom === latest.base.has_bom
    ) {
      finishSaved(store, latest, file, keepOpen);
      announce("The computer confirms the saved text.");
      return { kind: "saved", file };
    }
    if (
      file.text === forSave(draft.submittedText ?? draft.text, draft.base.newline, draft.base.text) &&
      file.has_bom === draft.base.has_bom
    ) {
      store.saveDraft({
        ...unconflicted(latest), base: file, recoveryId: undefined, saveAttemptAt: undefined,
      });
      announce("The earlier save is confirmed. Your newer edits are kept on this device.");
      return { kind: "rebased" };
    }
    if (file.revision === latest.base.revision) {
      store.saveDraft({ ...unconflicted(latest), recoveryId: undefined });
      return { kind: "unchanged" };
    }
  }
  // Changed, gone, or too large to send here: none of those is this draft.
  store.saveDraft({
    ...latest,
    phase: "conflict",
    current: file === "too_large" ? null : file,
    currentTooLarge: file === "too_large" || undefined,
    currentAt: Date.now(),
  });
  return { kind: "conflict" };
}
