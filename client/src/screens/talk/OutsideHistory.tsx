// SPDX-License-Identifier: Apache-2.0
import { useId, useState } from "react";
import { Button } from "../../design/Button";
import { ExternalMarkdown } from "../../app/Markdown";
import type { ContinuedFrom, OutsideMessage, OutsideSource } from "../../protocol/types";
import { earlierLabel, isOutsideAgent } from "./outside";
import { useOutsidePreview, useOutsideSupported } from "./useOutside";
import "./outside.css";

export function OutsideMessages({ source, messages, collapsible = false }: { source: OutsideSource; messages: OutsideMessage[]; collapsible?: boolean }) {
  const id = useId();
  const [expanded, setExpanded] = useState(false);
  const showToggle = collapsible && messages.length > 2;
  const start = showToggle && !expanded ? messages.length - 2 : 0;
  return <section className="outside-history" aria-labelledby={id}>
    <div className="outside-history__heading">
      <h2 id={id}>{earlierLabel(source)}</h2>
      {showToggle && <Button size="sm" variant="quiet" aria-expanded={expanded} aria-controls={`${id}-messages`} onClick={() => setExpanded(open => !open)}>
        {expanded ? "Show less" : "Show earlier"}
      </Button>}
    </div>
    {!!messages.length && <ol className="talk-log__list" id={`${id}-messages`}>
      {messages.slice(start).map((message, i) => message.role === "person"
        ? <li key={start + i} className="talk-log__item talk-log__item--user"><div className="talk-user"><p className="talk-user__text">{message.text}</p></div></li>
        : <li key={start + i} className="talk-log__item talk-log__item--agent"><div className="talk-agent"><ExternalMarkdown text={message.text} /></div></li>)}
    </ol>}
  </section>;
}

export function ContinuedHistory({ from }: { from: ContinuedFrom }) {
  const supported = useOutsideSupported();
  if (!supported || !isOutsideAgent(from.harness)) return null;
  return <EarlierMessages key={`${from.harness}:${from.native_session}:${from.at}`} from={from} />;
}

function EarlierMessages({ from }: { from: ContinuedFrom }) {
  const { result, online } = useOutsidePreview(from.harness, from.native_session, { before: from.at });
  if (result && "preview" in result) return <OutsideMessages source={from.source} messages={result.preview.messages} collapsible />;
  if (result && "missing" in result) return <p className="talk-muted">The original conversation is no longer on your computer.</p>;
  if (result && "error" in result) return <p className="talk-muted">Couldn’t load the earlier messages.</p>;
  if (!online) return <p className="talk-muted">Connect to your computer to see the earlier messages.</p>;
  return null;
}
