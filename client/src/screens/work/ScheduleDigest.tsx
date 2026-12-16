// SPDX-License-Identifier: Apache-2.0
import { CalendarClock, CircleAlert, CircleCheck, Clock, Search } from "lucide-react";
import { useEffect, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { useScheduleDigestSupported } from "../../app/scheduleDigest";
import { Button } from "../../design/Button";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { useHandledOnScreen } from "../../platform/handled";
import type { ScheduleDigest, ScheduleDigestRun } from "../../protocol/types";
import { Screen, useOnScreen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import "./work.css";

const GROUPS = [
  { result: "needs_you", title: "Needs you", icon: CircleAlert },
  { result: "found_something", title: "Found something", icon: Search },
  { result: "failed", title: "Couldn’t finish", icon: Clock },
  { result: "nothing_new", title: "Nothing new", icon: CircleCheck },
] as const satisfies ReadonlyArray<{ result: ScheduleDigestRun["result"]; title: string; icon: typeof Clock }>;

export default function ScheduleDigestScreen({ route }: RouteProps<"schedule_digest">) {
  return <Digest key={route.attentionId} attentionId={route.attentionId} />;
}

function Digest({ attentionId }: { attentionId: string }) {
  const { profile, session, ui, platform } = useApp();
  const active = useOnScreen();
  const supported = useScheduleDigestSupported();
  const allowed = useHost(s => s.grants?.tasks === true);
  const online = useLink().state === "online";
  const [attempt, retry] = useState(0);
  const [read, setRead] = useState<{ digest: ScheduleDigest | null; next: number | null; total?: number } | { error: string }>();
  const [more, setMore] = useState<{ loading: boolean; error?: string }>({ loading: false });

  useEffect(() => {
    if (!online || !supported || !allowed) return;
    let current = true;
    setRead(undefined);
    setMore({ loading: false });
    void session.query({ kind: "schedule_digest", attention_id: attentionId }).then(
      ({ digest, next_offset, total_runs }) => {
        if (current) setRead({ digest, next: next_offset ?? null, total: total_runs ?? undefined });
      },
      (error: unknown) => { if (current) setRead({ error: describeError(error, profile.name) }); },
    );
    return () => { current = false; };
  }, [session, profile.name, attentionId, online, supported, allowed, attempt]);

  const page = read && "digest" in read ? read : undefined;
  const digest = page?.digest;
  const loadMore = async () => {
    if (!digest || page?.next == null || more.loading) return;
    setMore({ loading: true });
    try {
      const { digest: next, next_offset } = await session.query({ kind: "schedule_digest", attention_id: attentionId, offset: page.next });
      if (!next) throw new Error("This digest is no longer available");
      setRead(before => before === page ? { ...page, digest: { ...digest, runs: [...digest.runs, ...next.runs] }, next: next_offset ?? null } : before);
      setMore({ loading: false });
    } catch (error) {
      setMore({ loading: false, error: describeError(error, profile.name) });
    }
  };
  useHandledOnScreen(platform, profile.profileId, digest ? [attentionId] : [], active && online && supported && allowed, session);
  const error = read && "error" in read ? read.error : undefined;
  const total = page?.total ?? digest?.runs.length ?? 0;
  return <Screen title={digest?.daytime ? "Schedule digest" : "Morning schedule digest"} subtitle={profile.name} className="work-screen">
    {!online ? <Notice tone="unknown" report={false}>Connect to this computer to see its schedule digest.</Notice>
      : !supported ? <Notice report={false}>Update Øphio on this computer to see its schedule digest.</Notice>
      : !allowed ? <Notice tone="warn" report={false}>This phone needs Tasks permission to see the schedule digest.</Notice>
      : error ? <Notice tone="warn" report={false} action={<Button size="sm" onClick={() => retry(n => n + 1)}>Try again</Button>}>{error}</Notice>
      : digest === undefined ? <p className="work-muted" role="status">Reading digest…</p>
      : digest === null ? <Empty icon={CalendarClock} title="This digest is no longer available" />
      : !digest.runs.length ? <Empty icon={CalendarClock} title="No scheduled runs in this digest" />
      : <div className="work-stack">
        <p className="work-muted">Results from {total === 1 ? "one scheduled run" : `${total} scheduled runs`}.{digest.runs.some(run => run.run_id) && " Open a result to see what happened."}</p>
        {GROUPS.map(({ result, title, icon }) => {
          const runs = digest.runs.filter(run => run.result === result);
          return runs.length > 0 && <Section key={result} title={title} id={`digest-${result}`}>
            <div className="group">
              {runs.map(run => {
                const runId = run.run_id;
                return <ListRow key={`${run.task_id}/${runId ?? ""}`} title={run.headline} icon={icon} chevron={!!runId}
                  subtitle={runId ? undefined : "No receipt for this run"}
                  onClick={runId ? () => ui.push({ screen: "receipt", taskId: run.task_id, runId, fromSchedule: true }) : undefined} />;
              })}
            </div>
          </Section>;
        })}
        {more.error && <Notice tone="warn" report={false}>{more.error}</Notice>}
        {page?.next != null && <Button disabled={more.loading} onClick={() => void loadMore()}>{more.loading ? "Reading…" : "Show more results"}</Button>}
      </div>}
  </Screen>;
}
