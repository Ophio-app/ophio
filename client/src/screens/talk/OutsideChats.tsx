// SPDX-License-Identifier: Apache-2.0
import { useRef, useState } from "react";
import { Button } from "../../design/Button";
import { Segmented } from "../../design/Chip";
import { Section } from "../../design/ListRow";
import { Screen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { AddOutsideFolder } from "./AddOutsideFolder";
import { OutsideRow, outsideRows } from "./OutsideRows";
import { useOutsideList, useOutsidePull } from "./useOutside";
import "./outside.css";

export default function OutsideChats({ route }: RouteProps<"outside_chats">) {
  const body = useRef<HTMLDivElement>(null);
  const [all, setAll] = useState(!route.projectId);
  const projectId = all ? null : route.projectId ?? null;
  const { supported, view, error, online, refresh } = useOutsideList(projectId);
  useOutsidePull(body, supported && online, refresh);
  const conversations = outsideRows(view?.conversations ?? [], projectId);
  const folders = all ? view?.other_projects ?? [] : [];
  return <Screen title="On your computer" className="talk-tasks" bodyRef={body}>
    {!supported ? <p className="talk-muted">Outside conversations aren’t available on this computer.</p> : <>
      {route.projectId && <Segmented<"project" | "all"> label="Show conversations" value={all ? "all" : "project"} onChange={mode => setAll(mode === "all")}
        options={[{ value: "project", label: "This project" }, { value: "all", label: "All projects" }]} />}
      <Section title="Conversations" action={<Button variant="quiet" size="sm" disabled={!online} onClick={refresh}>Refresh</Button>}>
        {conversations.length > 0 && <div className="group">{conversations.map(c => <OutsideRow key={`${c.harness}:${c.native_session}`} conversation={c} showProject={all} />)}</div>}
        {(error || view?.error) && <p className="talk-muted" role="status">{error || view?.error}</p>}
        {!conversations.length && !error && !view?.error && <p className="talk-muted" role="status">{view ? "No outside conversations here." : online ? "Loading conversations…" : "Connect to your computer to see its conversations."}</p>}
      </Section>
      {folders.length > 0 && <Section title="Other folders">
        {folders.map(folder => <AddOutsideFolder key={folder.host_path} folder={folder} showName />)}
      </Section>}
    </>}
  </Screen>;
}
