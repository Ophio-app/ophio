// SPDX-License-Identifier: Apache-2.0
import { Copy, ExternalLink } from "lucide-react";
import { useState } from "react";
import { useApp, useHost, useUi } from "../../app/context";
import { draftKey } from "../../app/ui";
import { Button } from "../../design/Button";
import { Pill } from "../../design/Chip";
import { StateLine } from "../../design/StateLine";
import { toast } from "../../design/Toast";
import type { OutsidePreview } from "../../protocol/types";
import { Screen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { AddOutsideFolder, outsideFolderName } from "./AddOutsideFolder";
import { Composer } from "./Composer";
import { OutsideMessages } from "./OutsideHistory";
import { isOutsideAgent, outsideAgent, outsideDraftKey, outsideOpenLink, outsideTitle } from "./outside";
import { useStickToBottom } from "./stickToBottom";
import { useOutsidePreview } from "./useOutside";
import "./talk.css";
import "./outside.css";

export default function CarryOn({ route }: RouteProps<"carry_on">) {
  const allowed = isOutsideAgent(route.harness);
  const { supported, online, result } = useOutsidePreview(route.harness, route.nativeSession, { enabled: allowed });
  if (allowed && result && "preview" in result) return <CarryOnChat key={`${route.harness}:${route.nativeSession}`} preview={result.preview} />;
  const detail = !supported || !allowed ? "This conversation isn’t available on this computer."
    : result && "missing" in result ? "The original conversation is no longer on your computer."
    : result && "error" in result ? result.error
    : online ? "Loading earlier messages…" : "Connect to your computer to see this conversation.";
  return <Screen title="Carry on" className="talk"><p className="talk-muted" role="status">{detail}</p></Screen>;
}

function CarryOnChat({ preview }: { preview: OutsidePreview }) {
  const { platform, profile } = useApp();
  const { conversation: c, messages } = preview;
  const [added, setAdded] = useState<string | null>(null);
  // The repository project is not the destination: a fork must still work
  // in the exact folder, even when the main project's repository matches.
  const project = useHost(s => s.projects[c.project_id ?? ""] ?? s.projects[added ?? ""]
    ?? Object.values(s.projects).find(p => !p.one_off && p.host_path === c.cwd));
  const harness = useHost(s => s.harnesses.find(h => h.kind === c.harness) ?? null);
  const outside = { harness: c.harness, native_session: c.native_session };
  const attempt = useUi(s => project ? s.drafts[draftKey(project.project_id, outsideDraftKey(outside))]?.attempt : undefined);
  const pending = attempt?.phase === "sending" ? attempt : null;
  const { ref, sent } = useStickToBottom(c.native_session);
  const title = outsideTitle(c, messages);
  const openLink = outsideOpenLink(c.open_link);
  const agent = harness?.display_name ?? "the agent";
  // The shared native opener allows web links, not app-specific schemes.
  // Leave the link usable on the computer instead of offering a broken tap.
  const canOpen = !!openLink && (platform.kind === "simulated" || /^https?:/.test(openLink));
  const folder = { host_path: c.cwd, name: outsideFolderName(c.cwd) ?? "Project" };
  return <Screen className="talk outside-carry" title={pending ? "New conversation" : title} subtitle={project?.name} bodyRef={ref}
    footer={<div className="talk-foot">
      {project ? <>
        {(c.busy || c.status === "waiting_for_you") && !pending && <p className="outside-copy-note talk-muted">Reply here and {agent} carries on in a copy. The conversation on the computer stays as it is and won’t see your reply.</p>}
        <div hidden={!!pending}>
          <Composer project={project} task={null} run={null} harness={harness} agent={outsideAgent(project, c.harness)} conversation continueOutside={outside} onSent={sent} />
        </div>
      </> : <div className="outside-copy-note">
        {c.repository_project_id && <p className="talk-muted">This conversation works in a separate copy of the project’s folder.</p>}
        <AddOutsideFolder folder={folder} onAdded={setAdded} />
      </div>}
    </div>}>
    {!pending && (openLink || c.status === "waiting_for_you") && <div className="outside-open">
      {c.status === "waiting_for_you" && <Pill>Waits for you on the computer</Pill>}
      {openLink && (canOpen
        ? <Button variant="quiet" size="sm" icon={ExternalLink} onClick={() => void platform.openExternal(openLink).catch(() => toast("That conversation couldn’t open in T3 Code.", { tone: "stop" }))}>Open in T3 Code</Button>
        : <Button variant="quiet" size="sm" icon={Copy} onClick={() => void navigator.clipboard.writeText(openLink).then(
          () => toast("T3 Code link copied"), () => toast("Couldn’t copy the T3 Code link.", { tone: "stop" }),
        )}>Copy T3 Code link</Button>)}
    </div>}
    <OutsideMessages source={c.source} messages={messages} />
    {pending && <ol className="talk-log__list" aria-label="New conversation">
      <li className="talk-log__item talk-log__item--user"><div className="talk-user"><p className="talk-user__text">{pending.text}</p><StateLine phase="sending" computer={profile.name} /></div></li>
    </ol>}
  </Screen>;
}
