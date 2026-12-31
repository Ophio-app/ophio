// SPDX-License-Identifier: Apache-2.0
//
// View previous messages: what the chat has moved on from, read in a sheet
// over it, with the pictures and videos the agent sent along the way. The
// chat underneath stays as it was, and keeps showing only what matters now.

import { Fragment, useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { describeError, useApp, useLink } from "../../app/context";
import { Button } from "../../design/Button";
import { Notice } from "../../design/Notice";
import { PictureGroup } from "../../design/PictureViewer";
import { Sheet } from "../../design/Sheet";
import { clockTime } from "../../design/time";
import type { Project, Run, Task } from "../../protocol/types";
import { mergeTimeline, type TimelineState } from "../../state/projection";
import { sentPlan } from "./carryPlan";
import { beforeThose, filled, follow, messageRows, missing, older, type Held, type Page } from "./earlierMessages";
import { chatResults } from "./resultItems";
import { keepUnchanged, rows, type Row } from "./timeline";
import { NO_PLANS, RowView, TurnWork } from "./Transcript";
import "./previousMessages.css";

/** A pause this long starts a new part of the conversation, so it says when. */
const PAUSE_MS = 60 * 60_000;

export function PreviousMessages({ task, agent, project, runs, timeline, offered, onScreen }: {
  task: Task; agent: string; project: Project | undefined; runs: Run[]; timeline: TimelineState;
  /** Whether there is anything to go back to. What is open stays open. */
  offered: boolean;
  /** What the chat itself shows, by the item each came from. */
  onScreen: () => ReadonlySet<string>;
}) {
  const { session, profile } = useApp();
  const online = useLink().state === "online";
  // What the chat showed when this opened is still there on closing, so the
  // sheet ends just before it. What the chat puts away meanwhile stays here.
  const [open, setOpen] = useState<ReadonlySet<string> | null>(null);
  const [stored, store] = useState<Held | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const asked = useRef(0);
  const busy = useRef(false);
  const place = useRef(0);

  const held = useMemo(() => open ? follow(stored, timeline) : null, [open, stored, timeline]);
  useEffect(() => store(held), [held]);
  useEffect(() => setError(null), [online]);
  const forget = () => { asked.current++; busy.current = false; };
  useEffect(() => forget, []);

  const gap = held ? missing(held, timeline) : undefined;
  const more = !!held && (gap !== undefined || held.from !== undefined);

  async function read(from: Held, start: number | undefined): Promise<(held: Held) => Held> {
    if (start === undefined) {
      const page = await session.loadMessages(task.task_id, from.from!);
      return h => older(h, page);
    }
    // Back to where the phone left off, before any of it is shown.
    let page: Page = { items: [], next: start };
    while (page.next !== undefined && page.next > from.to) {
      const before = await session.loadMessages(task.task_id, page.next);
      page = { items: mergeTimeline(page.items, before.items), next: before.next };
    }
    return h => filled(h, page, start);
  }

  function load() {
    if (!held || !more || busy.current || !online || !timeline.loaded) return;
    const id = ++asked.current;
    const current = () => id === asked.current;
    busy.current = true;
    setLoading(true);
    setError(null);
    read(held, gap).then(add => {
      if (current()) store(h => h && add(h));
    }).catch((e: unknown) => {
      if (current()) setError(describeError(e, profile.name));
    }).finally(() => {
      if (!current()) return;
      busy.current = false;
      setLoading(false);
    });
  }

  function view() {
    place.current = 0;
    setError(null);
    setOpen(onScreen());
  }
  function close() {
    forget();
    setLoading(false);
    setOpen(null);
  }

  const last = useRef<Row[]>([]);
  const shown = useMemo(() => {
    if (!held || !open) return { list: last.current = [], history: null, speakers: 0 };
    const ids = new Set(held.items.map(i => i.run_id));
    const own = runs.filter(r => ids.has(r.run_id));
    const every = !!task.goal || !task.conversation;
    const list = last.current = keepUnchanged(last.current, beforeThose(messageRows(rows(held.items, own, !!task.conversation), own, every), open));
    return {
      list,
      history: task.conversation ? chatResults(task, held.items, own) : null,
      speakers: new Set(own.map(r => r.harness)).size,
    };
  }, [held, open, runs, task]);
  const { list, history, speakers } = shown;
  const byId = useMemo(() => new Map(runs.map(r => [r.run_id, r])), [runs]);

  return <>
    {offered && <div className="talk-log__earlier">
      <Button variant="quiet" size="sm" onClick={view}>View previous messages</Button>
    </div>}
    <Sheet open={!!open} onClose={close} title="Previous messages" size="tall" className="previous-sheet" keepWhenHidden>
      <Pages place={place} next={more && !error ? load : undefined}>
        {error ? <Notice tone="warn" title="Couldn’t load earlier messages" action={<Button size="sm" onClick={load}>Try again</Button>}>{error}</Notice>
          : !more ? !list.length && <p className="previous__note">No earlier messages.</p>
          : !online ? <p className="previous__note">Earlier messages load once {profile.name} is connected.</p>
          : <div className="previous__more"><Button variant="quiet" size="sm" pending={loading || !timeline.loaded} onClick={load}>
            {loading || !timeline.loaded ? "Loading earlier messages" : "Earlier messages"}
          </Button></div>}
        <PictureGroup order={list.filter(r => r.kind === "shown").map(r => r.key)}>
          <ol className="talk-log__list" aria-label="Previous messages">
            {list.map((r, i) => <Fragment key={r.key}>
              {startsPart(list[i - 1], r) && <li className="previous__time">{clockTime(r.at)}</li>}
              <li className={`talk-log__item talk-log__item--${r.kind}`}>
                <RowView summary row={r} agent={agent} taskId={task.task_id} conversation={!!task.conversation} showSpeaker={speakers > 1}
                  carries={r.kind === "user" && held ? sentPlan(r.text, r.carried, runs, { items: held.items, hasMore: more }) : undefined}
                  shownPlans={NO_PLANS} showDelivery={r.kind === "user"} unstarted={false} />
                {history && r.kind === "run_ended" && !r.resumed && <TurnWork task={task} run={byId.get(r.runId)} project={project} history={history.get(r.runId)} summary />}
              </li>
            </Fragment>)}
          </ol>
        </PictureGroup>
      </Pages>
    </Sheet>
  </>;
}

const startsPart = (before: Row | undefined, row: Row) =>
  !before || row.at - before.at >= PAUSE_MS || new Date(row.at).toDateString() !== new Date(before.at).toDateString();

/** Opens at the latest and reads back from there. The sheet scrolls from its
 * end (see previousMessages.css), so pages and pictures arriving above leave
 * what is being read where it is, and its place is the distance from the end. */
function Pages({ place, next, children }: { place: { current: number }; next?: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  // Read on before the top is reached, and until there is enough to scroll.
  const readOn = useEffectEvent(() => {
    const body = ref.current?.closest(".sheet__body");
    if (body && next && body.scrollHeight - body.clientHeight - Math.abs(body.scrollTop) <= body.clientHeight * 1.5) next();
  });
  useLayoutEffect(() => {
    const body = ref.current?.closest(".sheet__body");
    if (!body) return;
    // The sheet empties while another screen covers it.
    body.scrollTop = place.current;
    const scrolled = () => {
      place.current = body.scrollTop;
      readOn();
    };
    body.addEventListener("scroll", scrolled, { passive: true });
    return () => body.removeEventListener("scroll", scrolled);
  }, [place]);
  useEffect(() => readOn());
  return <div ref={ref} className="previous">{children}</div>;
}
