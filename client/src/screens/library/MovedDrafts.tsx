// SPDX-License-Identifier: Apache-2.0
import { useState } from "react";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { shallowEqual, useStore } from "../../state/store";
import { useLibrary } from "./shared";
import { useWarning } from "../../app/warnings";
import { fileKey, type FileDraft } from "./drafts";

/** Never replace a destination draft or retarget an unresolved save. */
export function MovedDrafts({ rootId, path }: { rootId: string; path: string }) {
  const store = useLibrary();
  const drafts = useStore(store, (s) => Object.values(s.drafts)
    .filter((d) => d.base.root_id === rootId && d.movedTo === path), shallowEqual);
  const [opened, setOpened] = useState<string | null>(null);
  const [discard, setDiscard] = useState<FileDraft | null>(null);
  const warn = useWarning("draft.discard");
  const draft = drafts.find((d) => d.base.path === opened);
  const composing = useStore(store.compositions, (s) => !!opened && !!s[fileKey(rootId, opened)]);
  const confirm = (d: FileDraft) => { setOpened(d.base.path); setDiscard(d); };
  return <>
    {drafts.map((d) => <Notice key={d.base.path} title="A draft from this file’s old location exists">
      <span className="lib-path mono">{d.base.path}</span>
      It remains separate from any draft at this location.
      <div className="lib-actions">
        <Button onClick={() => { setOpened(d.base.path); setDiscard(null); }}>Open old draft</Button>
        <Button variant="quiet" onClick={() => warn.ask(() => confirm(d), () => {
          // A pending save or another open editor always gets a confirmation.
          if (d.phase === "sending" || d.phase === "unknown" || store.editorCount(rootId, d.base.path) > 0)
            confirm(d);
          else store.discardDraft(rootId, d.base.path, d);
        })}>Discard old draft{warn.more}</Button>
      </div>
    </Notice>)}
    <Sheet className="library-sheet" open={!!draft} title={discard ? "Discard old draft?" : "Draft from the old location"}
      subtitle={opened} onClose={() => setOpened(null)} footer={discard && draft && <Button variant="stop-outline" block
        disabled={draft.phase === "sending" || draft !== discard || composing}
        onClick={() => {
          if (!store.discardDraft(rootId, draft.base.path, discard)) return;
          warn.agreed();
          setOpened(null);
        }}>Discard old device draft</Button>}>
      {draft && <div className="lib-stack">
        {(draft.phase === "sending" || draft.phase === "unknown") && <Notice tone="unknown">
          The earlier save hasn’t been confirmed. It may already have changed the computer’s file. Discarding removes only this device’s draft; the save still needs checking.
        </Notice>}
        {discard ? <>
          {draft !== discard && <Notice tone="warn">The draft changed. Close this confirmation and review the latest version before discarding it.</Notice>}
          {composing && <Notice tone="warn">Wait for typing to finish before discarding this draft.</Notice>}
          <p>This permanently removes only the draft on this device. It does not change the moved file or its destination draft.</p>{warn.check}
        </>
          : <pre className="lib-source">{draft.text}</pre>}
      </div>}
    </Sheet>
  </>;
}
