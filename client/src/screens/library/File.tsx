// SPDX-License-Identifier: Apache-2.0
import { RecordVideo } from "../feedback/RecordVideo";
import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState } from "react";
import { Download, Pencil, Star } from "lucide-react";
import { describeError, useApp, useHost, useLink, useUi } from "../../app/context";
import { useStore } from "../../state/store";
import { Screen, useRoute } from "../../shell/Screen";
import { useTightLayout } from "../../shell/keyboard";
import { Button, IconButton } from "../../design/Button";
import { Segmented } from "../../design/Chip";
import { Notice } from "../../design/Notice";
import { Empty } from "../../design/ListRow";
import { Markdown } from "../../design/Markdown";
import { Sheet } from "../../design/Sheet";
import { StateLine } from "../../design/StateLine";
import { Age } from "../../design/Age";
import { toast } from "../../design/Toast";
import {
  basename,
  bytes,
  category,
  dirname,
  isMarkdown,
  lf,
  READ_LIMIT,
  RUNS_COMMANDS,
} from "./model";
import { draftStart, fileKey, type FileDraft } from "./drafts";
import {
  Breadcrumbs,
  ConnectionNote,
  Diff,
  LoadError,
  StorageNote,
  useFile,
  useFolder,
  useLibrary,
  useScreenBody,
  useRoots,
  useAgentFiles,
  cachedAgentFiles,
} from "./shared";
import { DisableControl } from "./Disabled";
import { listedDisabled, useDisabled } from "../../app/disabled";
import { mergeMarkersLeft, paneMarkersLeft } from "./diff";
import { saveDraft, checkSave, compareWithComputer } from "./save";
import { transferManager } from "../transfers/manager";
import type { RouteProps } from "../types";
import { NotAllowed } from "../../shell/NotAllowed";
import { FileProvenance, readerContext } from "./Provenance";
import { MovedDrafts } from "./MovedDrafts";
import { UncheckedSaves } from "./UncheckedSaves";
import "./library.css";
import { useWarning } from "../../app/warnings";
import { InlineCode } from "../../design/InlineCode";
import { updateAction } from "../../app/updates";
const Editor = lazy(() => import("./Editor"));

export default function File({ route }: RouteProps<"file">) {
  const tight = useTightLayout();
  const bodyRef = useScreenBody();
  const app = useApp(),
    { ui, session, profile, platform } = app,
    link = useLink(),
    store = useLibrary(),
    roots = useRoots(),
    { active, tab, depth } = useRoute();
  const parentRoute = useUi(s => s.stacks[tab][depth - 1]);
  route = readerContext(route, parentRoute);
  const root = roots.find((r) => r.root_id === route.rootId),
    folder = useFolder(route.rootId, dirname(route.path));
  const entry = folder.cached?.value.entries.find((e) => e.path === route.path),
    markdownFile = isMarkdown(route.path),
    tooLarge = (entry?.size ?? 0) > READ_LIMIT;
  const q = useFile(route.rootId, route.path, markdownFile && !tooLarge),
    file = q.cached?.value;
  const draft = useStore(
      store,
      (s) => s.drafts[fileKey(route.rootId, route.path)],
    ),
    favourite = useStore(store, (s) =>
      s.favourites.some(
        (r) => r.rootId === route.rootId && r.path === route.path,
      ),
    );
  const grants = useHost((s) => s.grants);
  // An agent file can be disabled in Øphio, here as in its list.
  const possibleAgentFile = root?.kind === "agent_files" ||
    /^(SKILL|CLAUDE|AGENTS|CLAUDE\.local|AGENTS\.override|MEMORY)\.md$/i.test(basename(route.path)) ||
    /(?:^|\/)(?:\.claude|\.agents|\.codex)\//.test(route.path);
  const scanned = useAgentFiles(possibleAgentFile);
  const agentFile = (possibleAgentFile ? scanned.cached : cachedAgentFiles(profile.profileId))?.files.find(
    (f) => f.root_id === route.rootId && f.path === route.path,
  );
  const disabled = useDisabled();
  const off = !!agentFile?.host_path && disabled.supported && disabled.isDisabled(agentFile.disable?.state === "can" ? agentFile.disable.key ?? agentFile.host_path : agentFile.host_path, listedDisabled(agentFile.disable), agentFile.disable?.state === "can" && !!agentFile.disable.key);
  const storageError = useStore(store, (s) => s.storageError);
  const [view, setView] = useState<"rendered" | "source">("rendered"),
    [editing, setEditing] = useState(false),
    [review, setReview] = useState<FileDraft | null>(null),
    [closing, setClosing] = useState(false),
    [discard, setDiscard] = useState(false),
    [discardTarget, setDiscardTarget] = useState<FileDraft | null>(null),
    [busy, setBusy] = useState(false),
    [saved, setSaved] = useState(false),
    [message, setMessage] = useState<string | null>(null),
    [error, setError] = useState<string | null>(null);
  const warn = useWarning("draft.discard");
  const online = link.state === "online",
    unknown = draft?.phase === "unknown",
    sending = draft?.phase === "sending",
    conflict = draft?.phase === "conflict";
  // After a conflict the reader shows what the computer reported, not the
  // version the draft started from.
  const display = conflict ? (draft.current ?? undefined) : (file ?? draft?.base);
  const nativeSetting = file?.read_only || display?.read_only || draft?.base.read_only ||
    folder.cached?.value.read_only || folder.cached?.value.entries.find((e) => e.path === route.path)?.read_only;
  const writable = root?.writable && grants?.library_write !== false && !nativeSetting;
  const editable =
    markdownFile &&
    !!display &&
    !tooLarge &&
    display.size <= READ_LIMIT &&
    display.encoding === "utf8" &&
    display.newline !== "mixed" &&
    !draft?.movedTo &&
    writable;
  const changed =
    // A change event can precede our save receipt (including an uncertain one).
    // Compare it with the resulting revision only after the save is resolved.
    !sending && !unknown &&
    q.latest !== undefined &&
    q.latest !==
      (conflict
        ? (draft.current?.revision ?? null)
        : (draft?.base.revision ?? display?.revision));
  useEffect(() => {
    if (display && active && !draft?.movedTo) store.remember(route.rootId, route.path);
  }, [display?.revision, active, store, route.rootId, route.path, draft?.movedTo]);
  useEffect(() => {
    if (active && !draft?.movedTo && (draft?.reviewMerge || draft?.reviewRecovery)) {
      setEditing(true);
    }
  }, [active, draft?.movedTo, draft?.reviewMerge, draft?.reviewRecovery]);
  const currentDraft = () => store.draft(route.rootId, route.path);
  const hasEditor = editing && active && !!draft;
  const attached = useRef(false);
  const ownComposition = useRef(false);
  const draftKey = fileKey(route.rootId, route.path);
  const composing = useStore(store.compositions, (counts) => !!counts[draftKey]);
  const setComposing = (value: boolean) => {
    if (!attached.current || ownComposition.current === value) return;
    ownComposition.current = value;
    store.updateComposition(route.rootId, route.path, value ? 1 : -1);
  };
  useLayoutEffect(() => {
    if (!hasEditor) return;
    attached.current = true;
    const detach = store.attachEditor(route.rootId, route.path);
    return () => {
      attached.current = false;
      if (ownComposition.current) {
        ownComposition.current = false;
        store.updateComposition(route.rootId, route.path, -1);
      }
      detach();
    };
  }, [hasEditor, store, route.rootId, route.path]);
  const keepEditorAfterSave = () => ownComposition.current ||
    store.editorCount(route.rootId, route.path) > (attached.current ? 1 : 0);
  const hasDraft = !!draft;
  useEffect(() => {
    if (!hasDraft) {
      setEditing(false);
      setReview(null);
      setClosing(false);
      setDiscard(false);
    }
  }, [hasDraft]);
  const edit = () => {
    if (!display || !editable) return;
    if (!currentDraft())
      store.saveDraft({
        base: display,
        text: lf(display.text),
        updatedAt: Date.now(),
        startedAt: draftStart(),
        phase: "draft",
      });
    setEditing(true);
    setSaved(false);
    setError(null);
  };
  // A file made to be edited, a new one or a customized copy, opens in the
  // editor once it has loaded. Only the first time: closing it stays closed.
  const opened = useRef(!route.edit);
  useEffect(() => {
    if (opened.current || !active || !editable) return;
    opened.current = true;
    edit();
  });
  const leaveEditor = () => {
    if (ownComposition.current) return;
    const latest = currentDraft();
    if (latest?.phase === "draft" && lf(latest.text) === lf(latest.base.text)) {
      // Closing an untouched editor must not take the shared draft away from
      // a sibling editor that is still open (or composing its first change).
      if (store.editorCount(route.rootId, route.path) <= 1)
        store.discardDraft(route.rootId, route.path);
      setEditing(false);
    } else if (latest) {
      setDiscardTarget(latest);
      setClosing(true);
    } else setEditing(false);
  };
  const keep = () => {
    if (ownComposition.current) return;
    setClosing(false);
    setEditing(false);
    const latest = currentDraft();
    if (latest && (latest.reviewMerge || latest.reviewRecovery) &&
        store.editorCount(route.rootId, route.path) <= 1)
      store.saveDraft({ ...latest, reviewMerge: false, reviewRecovery: undefined });
  };
  const discardShared = (expected: FileDraft | null, confirmed = false) => {
    if (!expected || !store.discardDraft(route.rootId, route.path, expected)) return;
    if (confirmed) warn.agreed();
    setClosing(false);
    setDiscard(false);
    setEditing(false);
  };
  const resolveConflict = () => {
    if (ownComposition.current) return;
    setEditing(false);
    setReview(null);
    ui.push({ screen: "conflict", rootId: route.rootId, path: route.path });
  };
  const handleResult = (r: Awaited<ReturnType<typeof checkSave>>) => {
    if (r.kind === "rebased") {
      setSaved(false);
      setReview(null);
      setMessage("The earlier save is confirmed. Your newer edits are kept on this device. Review and save them when ready.");
    }
    if (r.kind === "saved") {
      setSaved(true);
      setReview(null);
      if (!ownComposition.current) setEditing(false);
      setMessage(null);
    }
    if (r.kind === "conflict") {
      setReview(null);
      resolveConflict();
    }
    if (r.kind === "unknown") setReview(null);
    if (r.kind === "superseded") {
      setReview(null);
      setMessage("The draft changed. Review the latest version before saving.");
    }
    if (r.kind === "unchanged")
      setMessage(
        "The computer still has the original version. Review and save your draft when ready.",
      );
  };
  const save = async (check = false) => {
    const latest = currentDraft();
    const selected = check ? draft : review;
    if (!selected || latest !== selected || (check ? latest.phase !== "unknown" : latest.phase !== "draft") ||
        (check ? ownComposition.current : !!store.compositions.get()[draftKey])) return;
    setBusy(true);
    setError(null);
    setMessage(null);
    try {
      handleResult(
        check
          ? await checkSave(session, store, selected, keepEditorAfterSave)
          : await saveDraft(session, store, selected, keepEditorAfterSave),
      );
    } catch (e) {
      setError(describeError(e, profile.name));
    } finally {
      setBusy(false);
    }
  };
  const compare = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    try {
      if ((await compareWithComputer(session, store, draft)) === "conflict") resolveConflict();
    } catch (e) {
      setError(describeError(e, profile.name));
    } finally {
      setBusy(false);
    }
  };
  const sendToPhone = () => {
    transferManager(app).startDownload(
      { kind: "library_file", root_id: route.rootId, path: route.path },
      basename(route.path),
    );
    ui.push({ screen: "transfers" });
  };
  const unknownNotice = unknown && (
    <Notice
      tone="unknown"
      title="The computer hasn’t confirmed this save"
      action={
        <Button
          disabled={!online || busy || ownComposition.current}
          pending={busy}
          onClick={() => void save(true)}
        >
          Check again
        </Button>
      }
    >
      Your draft is kept on this device.
      {draft.recoveryId && (
        <span className="lib-path mono">Recovery ID: {draft.recoveryId}</span>
      )}
    </Notice>
  );
  // Opening the editor starts a draft; nothing is kept until it changes.
  const untouched = draft?.phase === "draft" && lf(draft.text) === lf(draft.base.text);
  const status =
    draft && storageError ? (
      <p className="lib-meta">Draft held in memory · storage unavailable</p>
    ) : untouched ? (
      <p className="lib-meta">No changes yet</p>
    ) : draft ? (
      <StateLine
        phase={sending ? "sending" : unknown ? "unknown" : "saved_on_phone"}
        at={sending || unknown ? draft.saveAttemptAt : draft.updatedAt}
      />
    ) : saved ? (
      <StateLine phase="saved_on_computer" />
    ) : null;
  const changedNotice = changed && (
    <Notice
      tone="warn"
      title={
        q.latest === null
          ? "Deleted on the computer"
          : "Changed on the computer since you opened it"
      }
      action={
        draft ? (
          <Button disabled={!online || busy} pending={busy} onClick={() => void compare()}>
            Compare with the computer’s
          </Button>
        ) : q.latest !== null ? (
          <Button disabled={!online || q.loading} pending={q.loading} onClick={q.refresh}>
            Show the latest
          </Button>
        ) : undefined
      }
    >
      {draft ? "Your draft starts from an earlier version. Compare the two before you save; your draft stays on this device."
        : "Showing the version last read on this device."}
    </Notice>
  );
  const conflictNotice = (reading: boolean) => conflict && (
    <Notice
      tone="warn"
      title={
        draft.current
          ? "Conflict · changed on the computer"
          : "Conflict · deleted on the computer"
      }
      action={<Button onClick={resolveConflict}>Review conflicting changes</Button>}
    >
      {draft.current
        ? `${reading ? "Showing what is on the computer now. " : ""}Your draft is kept on this device and starts from an earlier version.`
        : "The file is no longer on the computer. Your draft is kept on this device."}
    </Notice>
  );
  const offlineReason = !online && (
    <p className="lib-meta">
      {link.state === "failed" ? link.detail : "Connect to the computer to save."} Editing stays on this device.
    </p>
  );
  const markersLeft =
    !!draft && mergeMarkersLeft(draft.text, draft.base.text, draft.mergeMarkers === true);
  const paneConflict = !!draft && paneMarkersLeft(draft.text, draft.base.text);
  const paneConflictNotice = paneConflict && (
    <Notice tone="warn" title="Both panes changed the same text">
      Both versions are kept between marked lines in the draft. In the editor, keep the text you want and remove the marker lines before saving.
    </Notice>
  );
  const reviewChanged = !!review && review !== draft && !busy;
  const discardChanged = !!discardTarget && discardTarget !== draft;
  const canReview =
    !!draft && (draft.phase === "draft" || conflict) &&
    online &&
    grants?.library_write === true &&
    !draft.movedTo &&
    writable &&
    !composing &&
    !markersLeft;
  const writeAccessNote = grants?.library_write === false ? (
    <NotAllowed what="save Library changes" permission="library-write"
      detail="Library write access is unavailable. Your draft stays on this device." />
  ) : nativeSetting ? (
    <Notice title="This file is read only">{RUNS_COMMANDS} Your draft stays on this device.</Notice>
  ) : root?.writable === false ? (
    <Notice title="This Library folder is read only">Your draft stays on this device. Ask the computer’s owner to allow writes to this folder.</Notice>
  ) : null;
  const editorFooter = (
    <div className="lib-stack">
      {status}
      {offlineReason}
      {writeAccessNote}
      {markersLeft && <p className="lib-meta">Remove the conflict markers to save.</p>}
      <Button
        block
        variant="primary"
        disabled={!canReview || busy || untouched}
        onClick={() => {
          if (draft && currentDraft() === draft) setReview(draft);
        }}
      >
        Review changes
      </Button>
    </div>
  );
  return (
    <Screen
      bodyRef={bodyRef}
      className="library-screen"
      title={basename(route.path)}
      // Many files share a name, SKILL.md or README.md; the folder says which this is.
      subtitle={root && `${root.label}${dirname(route.path) ? ` › ${dirname(route.path)}` : ""}`}
      actions={<>
        {display && !editing && <RecordVideo variant="icon" projectId={root?.project_id} taskId={route.taskId} />}
        <IconButton
          icon={Star}
          label={favourite ? "Remove favourite" : "Add favourite"}
          pressed={favourite}
          onClick={() => store.favourite(route.rootId, route.path)}
        />
      </>}
      footerFlows
      footer={
        editable && !editing ? (
          <div className="lib-footer">
            <Button block variant="primary" icon={Pencil} onClick={edit}>
              {draft ? "Continue editing draft" : "Edit"}
            </Button>
          </div>
        ) : undefined
      }
    >
      <div className="lib-stack">
        <details className="lib-options">
          <summary>File details</summary>
          <Breadcrumbs
            rootId={route.rootId}
            label={root?.label ?? "Root"}
            path={dirname(route.path)}
          />
          <div className="lib-identity">
            <p className="lib-path mono">{root?.host_path}{dirname(route.path) ? ` / ${dirname(route.path)}` : ""}</p>
            <p className="lib-meta">
              {bytes(display?.size ?? entry?.size ?? 0)}
              {display && (
                <>
                  {" "}
                  · Revision <InlineCode>{display.revision.slice(0, 10)}</InlineCode>
                </>
              )}
              {display?.modified_at != null && (
                <>
                  {" "}
                  · Modified <Age at={display.modified_at} suffix=" ago" />
                </>
              )}
            </p>
            {display && (
              <p className="lib-meta">
                {display.newline === "cr_lf"
                  ? "CRLF"
                  : display.newline === "mixed"
                    ? "Mixed line endings"
                    : "LF"}
                {display.has_bom ? " · UTF-8 with BOM" : " · UTF-8"}
              </p>
            )}
          </div>
          {display && markdownFile && (
            <Segmented
              label="Document view"
              value={view}
              options={[
                { value: "rendered", label: "Rendered" },
                { value: "source", label: "Source" },
              ]}
              onChange={setView}
            />
          )}
        </details>
        <ConnectionNote at={q.cached?.at ?? folder.cached?.at} />
        <FileProvenance route={route} revision={display?.revision} />
        {off && (
          <Notice title="Disabled in Øphio">
            Agents that Øphio runs don’t see this file. It isn’t changed, and agents used outside Øphio still have it.
          </Notice>
        )}
        <StorageNote />
        {!q.allowed && (
          <NotAllowed what="read the Library" permission="library-read" />
        )}
        {q.error && <LoadError error={q.error} retry={q.refresh} />}
        {status}
        {conflictNotice(true)}
        {paneConflictNotice}
        {changedNotice}
        {unknownNotice}
        <UncheckedSaves rootId={route.rootId} path={route.path} />
        <MovedDrafts rootId={route.rootId} path={route.path} />
        {draft && !editing && !unknown && !conflict && (
          <Notice title="This device has a draft">
            Based on revision <InlineCode>{draft.base.revision.slice(0, 10)}</InlineCode> ·
            Edited <Age at={draft.updatedAt} suffix=" ago" />.
            <div className="lib-actions">
              <Button onClick={edit} disabled={!editable}>
                Open draft
              </Button>
              <Button variant="quiet" onClick={() => {
                const confirm = () => {
                  setDiscardTarget(draft);
                  setDiscard(true);
                };
                warn.ask(confirm, () => {
                  // A save still being checked or a draft open in another pane
                  // always gets a confirmation, even if the warning was skipped.
                  if (draft.phase === "sending" || draft.phase === "unknown" ||
                      store.editorCount(route.rootId, route.path) > 0) confirm();
                  else discardShared(draft);
                });
              }}>
                Discard draft{warn.more}
              </Button>
            </div>
          </Notice>
        )}
        {message && <Notice>{message}</Notice>}
        {error && <Notice tone="stop">{error}</Notice>}
        {!markdownFile ? (
          <Empty title="File details">
            This file isn’t Markdown. Send it to your device to open it in
            another app.
          </Empty>
        ) : tooLarge || (display && display.size > READ_LIMIT) ? (
          <Notice title="Large file · read only">
            This file is larger than the editor’s {bytes(READ_LIMIT)}{" "}
            limit on this device. Send it to your device to read the full file.
          </Notice>
        ) : display?.encoding === "unsupported" ? (
          <Notice title="Unsupported text encoding">
            Send the original file to your device. Editing here could change its
            bytes.
          </Notice>
        ) : display ? (
          <>
            {view === "rendered" ? (
              <article className="lib-document">
                <Markdown
                  document
                  text={display.text}
                  onLink={(href) => {
                    if (/^https?:\/\//i.test(href))
                      void platform
                        .openExternal(href)
                        .catch((e) => toast(describeError(e, profile.name), { action: updateAction(e, ui) }));
                    else toast("Open linked files from their Library folder.");
                  }}
                />
              </article>
            ) : (
              <pre className="lib-source">{display.text}</pre>
            )}
            {display.newline === "mixed" && (
              <Notice title="Mixed line endings · read only">
                Edit this file on the computer to preserve its original
                formatting.
              </Notice>
            )}
            {!writable && (
              <Notice title="Read only">
                {nativeSetting
                  ? RUNS_COMMANDS
                  : root?.writable
                  ? "This device isn’t granted Library writes."
                  : "This folder is shared for reading only."}
              </Notice>
            )}
            {!route.taskId && category(route.path, root?.kind) !== "Documents" && (
              <p className="lib-meta">
                {category(route.path, root?.kind)} · Øphio can’t tell whether a
                running agent has read this version.
              </p>
            )}
          </>
        ) : (
          !conflict &&
          !q.error &&
          q.allowed && (
            <p role="status">
              {online
                ? "Reading file…"
                : "This file hasn’t been read on this device."}
            </p>
          )
        )}
        <Button
          icon={Download}
          disabled={!online || !grants?.transfers}
          onClick={sendToPhone}
        >
          Send to this device
        </Button>
        {agentFile?.host_path && (
          <DisableControl
            disable={agentFile.disable}
            target={{
              kind: agentFile.disable?.state === "can" ? agentFile.disable.kind : "file",
              host_path: agentFile.host_path,
              key: agentFile.disable?.state === "can" ? agentFile.disable.key : undefined,
              name: agentFile.title ?? basename(agentFile.shown),
              description: agentFile.description,
              scope: agentFile.scope,
              harness: agentFile.harness,
              project_id: agentFile.project_id,
              group: agentFile.group,
              library: { root_id: agentFile.root_id, path: agentFile.path },
            }}
          />
        )}
      </div>
      <Sheet
        className="library-sheet library-editor-sheet"
        size="full"
        open={hasEditor}
        title="Edit Markdown"
        subtitle={tight ? undefined : `${root?.label ?? "Root"} › ${route.path}`}
        closeLabel="Close editor"
        onClose={leaveEditor}
        footer={tight ? undefined : editorFooter}
      >
        <div className="lib-stack lib-editor-content">
          <StorageNote />
          {conflictNotice(false)}
          {paneConflictNotice}
          {changedNotice}
          {unknownNotice}
          {draft?.reviewRecovery && (
            <Notice title="Recovery draft · review before saving">
              The save checks the destination revision you compared. The recovery copy stays on the computer until you explicitly discard it.
            </Notice>
          )}
          {draft?.reviewMerge && (
            <Notice tone="warn" title="Merged draft · review every change">
              {markersLeft
                ? "Overlaps you chose to edit by hand are between markers. Keep the text you want and remove each marker line."
                : "The drafts were merged with your choices. Review the changes before saving."}
            </Notice>
          )}
          {message && <Notice>{message}</Notice>}
          {error && <Notice tone="stop">{error}</Notice>}
          {draft && (
            <Suspense fallback={<p>Opening editor…</p>}>
              <Editor
                initialText={lf(draft.text)}
                currentText={() => lf(currentDraft()?.text ?? draft.text)}
                onComposing={setComposing}
                onChange={(text, previous) => store.editDraft(draft, previous, text)}
              />
            </Suspense>
          )}
          {tight && <>
            <p className="lib-path lib-meta">{root?.label ?? "Root"} › {route.path}</p>
            {editorFooter}
          </>}
        </div>
      </Sheet>
      <Sheet
        className="library-sheet"
        open={!!review && active}
        size="tall"
        title="Review save"
        subtitle={`${root?.label} › ${route.path}`}
        onClose={() => {
          if (!busy) setReview(null);
        }}
        footer={
          <div className="lib-stack">
          {writeAccessNote}
          <Button
            block
            variant="primary"
            disabled={!canReview || conflict || reviewChanged}
            pending={busy}
            onClick={() => void save()}
          >
            {busy ? "Waiting for the computer…" : "Save on computer"}
          </Button>
          </div>
        }
      >
        <div className="lib-stack">
          {conflictNotice(false)}
          {changedNotice}
          {reviewChanged && (
            <Notice tone="warn" title="The draft changed after you opened this review"
              action={<Button onClick={() => setReview(null)}>Back to draft</Button>}>
              Review the latest changes before saving to the computer.
            </Notice>
          )}
          {review && (
            <p className="lib-meta">
              {review.reviewMerge
                ? "Compared with the computer’s version you merged with"
                : review.reviewRecovery
                  ? "Compared with the computer’s version you reviewed for recovery"
                  : "Compared with the version you opened"}{" "}
              · Revision <InlineCode>{review.base.revision.slice(0, 10)}</InlineCode>
            </p>
          )}
          {review && <Diff base={review.base.text} text={review.text} />}
          {category(route.path, root?.kind) !== "Documents" && (
            <Notice title="Agent instructions">
              Saving may affect how agents work in this folder. It does not
              confirm that a running agent reloaded this file.
            </Notice>
          )}
          {error && <Notice tone="stop">{error}</Notice>}
          {offlineReason}
        </div>
      </Sheet>
      <Sheet
        className="library-sheet"
        open={(closing || discard) && active}
        title={
          discard
            ? `Discard draft for ${basename(route.path)}?`
            : "Keep your device draft?"
        }
        onClose={() => {
          setClosing(false);
          setDiscard(false);
        }}
        footer={
          <div className="lib-stack">
            <Button
              block
              variant="primary"
              onClick={() => {
                setDiscard(false);
                keep();
              }}
            >
              Keep draft
            </Button>
            <Button
              block
              variant="stop-outline"
              disabled={sending || discardChanged || composing}
              onClick={() => discardShared(discardTarget, discard)}
            >
              Discard draft for {basename(route.path)}
            </Button>
          </div>
        }
      >
        {discardChanged && (
          <Notice tone="warn">The draft changed after you opened this confirmation. Close it and review the latest draft before discarding.</Notice>
        )}
        {composing && <Notice tone="warn">Wait for typing to finish before discarding this draft.</Notice>}
        <p>
          Discarding permanently removes this device’s shared draft from every open pane.
          {unknown ? " The earlier save may already have changed the computer’s file. Its status stays unconfirmed until checked."
            : " It does not undo any save on the computer."}
        </p>
        {discard && warn.check}
      </Sheet>
    </Screen>
  );
}
