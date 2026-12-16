// SPDX-License-Identifier: Apache-2.0
import { useRef, useState } from "react";
import { useCommand, useHost, useLink } from "../../app/context";
import { Button } from "../../design/Button";
import { PathText } from "../../design/PathText";
import type { OutsideProject } from "../../protocol/types";
import { CommandFeedback, useUnconfirmedCommand } from "../work/shared";
import { useOutsideSupported } from "./useOutside";

type Folder = Pick<OutsideProject, "host_path" | "name">;

export function outsideFolderName(path: string): string | null {
  return path.split(/[/\\]/).filter(Boolean).at(-1) ?? null;
}

export function AddOutsideFolder({ folder, showName = false, onAdded }: { folder: Folder; showName?: boolean; onAdded?: (projectId: string) => void }) {
  const send = useCommand();
  const supported = useOutsideSupported();
  const online = useLink().state === "online";
  const admin = useHost(s => !!s.grants?.admin);
  const added = useHost(s => Object.values(s.projects).some(p => !p.one_off && p.host_path === folder.host_path));
  const match = (body: Parameters<typeof send>[0]) => body.command === "add_project" && body.host_path === folder.host_path;
  const uncertain = useUnconfirmedCommand(match);
  const [pending, setPending] = useState(false);
  const adding = useRef(false);
  const [confirmed, setConfirmed] = useState(false);
  const add = async () => {
    if (!supported || !online || !admin || adding.current || added || confirmed || uncertain) return;
    adding.current = true;
    setPending(true);
    try {
      const receipt = await send({ command: "add_project", host_path: folder.host_path, name: folder.name }, { label: "Add project", success: "Project added" });
      if (receipt?.result?.kind === "project_added") {
        setConfirmed(true);
        onAdded?.(receipt.result.project_id);
      }
    } finally {
      setPending(false);
      adding.current = false;
    }
  };
  return <div className="outside-folder">
    {showName && <div><bdi>{folder.name}</bdi><p className="talk-muted"><PathText path={folder.host_path} /></p></div>}
    {added || confirmed ? <p className="talk-muted">Added to projects.</p> : <>
      <Button variant="secondary" pending={pending} disabled={!supported || !online || !admin || !!uncertain} onClick={() => void add()}>Add this folder as a project</Button>
      {!admin && <p className="talk-muted">This phone isn’t allowed to add projects.</p>}
      {!online && <p className="talk-muted">Connect to your computer to add this folder.</p>}
    </>}
    <CommandFeedback match={match} />
  </div>;
}
