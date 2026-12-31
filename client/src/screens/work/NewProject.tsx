// SPDX-License-Identifier: Apache-2.0
import { useEffect, useRef, useState } from "react";
import { FolderOpen } from "lucide-react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { PRODUCT_NAME } from "../../brand";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { Notice } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import { commandResult } from "../../host/commandResult";
import { CommandError } from "../../host/session";
import type { Project } from "../../protocol/types";
import { useStore } from "../../state/store";
import { validName } from "../library/model";
import { ConnectionNote, useUnconfirmedCommand } from "./shared";

/** The computer, not the phone, chooses the Projects directory. A name
 * always means a new folder; opening an existing one is a separate action. */
export function NewProject({ initialName, onClose, onExisting, onCreated }: {
  initialName: string;
  onClose: () => void;
  onExisting: () => void;
  onCreated: (project: Project) => void;
}) {
  const { profile, session } = useApp();
  const online = useLink().state === "online";
  const supported = useHost(s => s.capabilities?.features.includes("create_project") === true);
  const admin = useHost(s => s.grants?.admin === true);
  const [value, setValue] = useState(initialName);
  const [problem, setProblem] = useState<string | null>(null);
  const [conflict, setConflict] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  const sending = useRef(false);
  const name = value.trim();
  const invalid = name && (name.startsWith(".") ? "Start the name with something other than a dot."
    : new TextEncoder().encode(name).length > 200 ? "Use a shorter project name."
    : validName(name) || conflict);
  const unconfirmed = useUnconfirmedCommand(c => c.command === "create_project" && c.name === name);
  // Back may have closed the previous form between admission and creation.
  // Check that request instead of sending a second one with the same name.
  const prior = useStore(session.commands, all => Object.values(all).reverse().find(c =>
    c.body.command === "create_project" && c.body.name === name && (c.phase === "accepted" || c.phase === "duplicate"),
  ));
  const stage = useHost(s => prior && s.commandStages[prior.id]?.stage);
  const [settled, setSettled] = useState<string | null>(null);
  const waiting = prior && !prior.receipt?.result && stage !== "observed" && stage !== "failed" && settled !== prior.id;
  useEffect(() => {
    if (!online || pending || !waiting || !prior) return;
    void session.query({ kind: "command_status", command_id: prior.id }).then(status => {
      if (status.stage === "observed" || status.stage === "failed") setSettled(prior.id);
    }, () => { /* The journal can still confirm it after reconnect. */ });
  }, [online, pending, prior, session, waiting]);
  const uncertain = unconfirmed || waiting;
  const [projectId, setProjectId] = useState<string | null>(null);
  const created = useHost(s => projectId ? s.projects[projectId] : undefined);
  // Wait for the project as well as the computer's confirmation. Never
  // switch projects after the person has backed out of this sheet.
  useEffect(() => { if (created) onCreated(created); }, [created, onCreated]);
  const canCreate = supported && admin && online && !!name && !invalid && !pending && !uncertain && !projectId;
  async function create() {
    if (!canCreate || sending.current) return;
    sending.current = true;
    setPending(true);
    setProblem(null);
    try {
      const receipt = await session.command({ command: "create_project", name }, { label: `Create ${name}` });
      const result = await commandResult(session, receipt);
      if (result?.kind === "project_added") setProjectId(result.project_id);
      else setProblem("Check Projects before trying again. The computer didn’t confirm which folder it created.");
    } catch (e) {
      if (e instanceof CommandError && e.error.code === "conflict") setConflict(e.error.message);
      else setProblem(describeError(e, profile.name));
    } finally {
      sending.current = false;
      setPending(false);
    }
  }
  return <Sheet open className="project-create" title="New project" onClose={onClose}
    subtitle={supported && admin ? `New folder in Projects on ${profile.name}` : `On ${profile.name}`}>
    <ConnectionNote />
    {!admin ? <Notice>Adding projects needs this device’s Manage permission.</Notice> : <>
      {supported ? <form className="work-stack" onSubmit={e => { e.preventDefault(); void create(); }}>
        <div className="project-create__entry">
          <TextField label="Project name" hideLabel placeholder="Project name" value={value} disabled={pending || !!projectId} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false} enterKeyHint="done"
            onChange={v => { setValue(v); setProblem(null); setConflict(null); }} error={invalid || null} />
          <Button type="submit" variant="primary" disabled={!canCreate} pending={pending || !!projectId}>Create project</Button>
        </div>
        {problem && <Notice tone="stop">{problem}</Notice>}
        {!problem && uncertain && !pending && <Notice>Check Projects before trying again. The computer hasn’t confirmed this name yet.</Notice>}
        {projectId && !created && <p className="fine" role="status">Project created. Waiting for the list to update.</p>}
      </form> : <Notice>Update {PRODUCT_NAME} on {profile.name} to create a new folder. You can still add an existing one.</Notice>}
      <Button size="sm" variant="quiet" icon={FolderOpen} disabled={pending || !!projectId} onClick={onExisting}>Use existing folder</Button>
    </>}
  </Sheet>;
}
