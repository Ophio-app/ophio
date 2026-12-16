// SPDX-License-Identifier: Apache-2.0
import { useEffect, useMemo, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { useSchedulesSupported } from "../../app/schedules";
import { Button } from "../../design/Button";
import type { HostSession } from "../../host/session";
import type { Run, ScheduleDraft, Task, TimelineItem } from "../../protocol/types";
import { receiptRequests } from "./receiptRequests";

function canRepeat(task: Task) {
  return task.kind === "coding" && !task.conversation && !!task.current_run
    && (task.state === "completed" || task.state === "failed" || task.state === "interrupted" || task.state === "archived");
}

function useRepeatPermission() {
  const supported = useSchedulesSupported();
  const permitted = useHost(s => s.grants?.tasks === true && s.grants.approvals === true);
  const online = useLink().state === "online";
  return { supported, permitted, online };
}

/** Keep one month label for consecutive requests in that month, without
 * changing the order or date style the phone normally uses. */
function askedDates(asked: number[]): string {
  const calendar = new Intl.DateTimeFormat(undefined, { month: "long", day: "numeric" });
  const list = new Intl.ListFormat("en-GB");
  const months: { key: string; parts: Intl.DateTimeFormatPart[]; days: string[] }[] = [];
  for (const at of asked) {
    const date = new Date(at);
    const key = `${date.getFullYear()}-${date.getMonth()}`;
    const parts = calendar.formatToParts(date);
    const day = parts.find(part => part.type === "day")?.value;
    if (!day) continue;
    const last = months.at(-1);
    if (last?.key === key) last.days.push(day);
    else months.push({ key, parts, days: [day] });
  }
  return months.map(({ parts, days }) => parts.map(part => part.type === "day" ? list.format(days) : part.value).join("")).join(", ");
}

export function RepeatScheduleAction({ task }: { task: Task }) {
  const { ui } = useApp();
  const { supported, permitted, online } = useRepeatPermission();
  if (!supported || !permitted || !canRepeat(task)) return null;
  const offer = task.repeat_offer;
  return <>
    {offer && <p className="work-muted work-repeat-offer">You’ve asked for this {offer.rhythm}: {askedDates(offer.asked)}.</p>}
    <Button disabled={!online} onClick={() => ui.push({ screen: "schedule_editor", fromTaskId: task.task_id })}>
      Repeat this…
    </Button>
  </>;
}

/** Read only from the beginning of the complete history. The start request
 * precedes all other entries with its run ID. For a queued task the request
 * has no run ID, but the first run's delivery points back to it, including
 * when the queued request was edited before launch. */
function originalPrompt(task: Task, items: TimelineItem[], runs: Record<string, Run>): string | undefined {
  const start = items.find(item => item.run_id !== null);
  if (!start?.run_id) return;
  const runId = start.run_id;
  const admitted = runs[runId]?.admitted_at ?? start.at;
  // A known earlier run without a timeline must not turn a continuation into
  // the original. Conversely, history can reach a run the phone doesn't hold.
  if (Object.values(runs).some(run => run.task_id === task.task_id && run.run_id !== runId
      && (run.admitted_at < admitted || (run.admitted_at === admitted && run.run_id < runId)))) return;
  const request = receiptRequests(items, runId).find(row => row.seq <= start.seq);
  if (!request || request.item.carried_plan) return;
  // Creation journals its prompt at the task's creation time. Require that
  // entry even for queued work: a delivery for a later queued continuation
  // can't establish the original if the beginning of the history is missing.
  const created = items.find(row => row.item.kind === "user_message");
  if (!created || created.at > task.created_at || (request.run_id && created.seq !== request.seq)) return;
  return request.item.text.trim() ? request.item.text : undefined;
}

/** Why the instructions start empty: Repeat copies only what the person
 * wrote. The companion records that when the task is made; a task from an
 * older companion has no record, so say only what is known. */
function unwrittenNote(task: Task): string {
  const byOphio = task.created_by.kind === "system" || !!task.origin || !!task.from_chat || !!task.github;
  return byOphio
    ? "Ophio started this task, so write the instructions you want repeated."
    : "Ophio can’t tell whether you wrote this task’s instructions, so write the ones you want repeated.";
}

type RepeatResult = { prompt: string; error?: never } | { prompt?: never; error: string };
type RepeatRead = { session: HostSession; taskId: string } & RepeatResult;

export type RepeatSchedule = { draft: ScheduleDraft | undefined; error: string | null; note?: string };

export function useRepeatSchedule(taskId: string | undefined): RepeatSchedule {
  const { session, profile } = useApp();
  const { supported, permitted, online } = useRepeatPermission();
  const task = useHost(s => taskId ? s.tasks[taskId] : undefined);
  const [read, setRead] = useState<RepeatRead>();
  const available = !task || canRepeat(task);
  useEffect(() => {
    if (!taskId || !supported || !permitted || !online || !available) return;
    let active = true;
    const release = session.watchTimeline(taskId);
    const finish = (result: { prompt: string } | { error: string }) => {
      if (active) setRead({ session, taskId, ...result });
    };
    void (async () => {
      if (!session.state.get().tasks[taskId]) await session.loadTask(taskId);
      if (!active) return;
      const source = session.state.get().tasks[taskId];
      if (!source) { finish({ error: "This task is no longer available." }); return; }
      if (!canRepeat(source)) return;
      // Check how the task was started, not what its first message says.
      if (source.instructions_from_person !== true) { finish({ prompt: "" }); return; }

      let timeline = session.state.get().timelines[taskId];
      if (!timeline?.loaded) {
        await session.loadTimeline(taskId);
        timeline = session.state.get().timelines[taskId];
      }
      while (active && timeline?.hasMore) {
        const before = timeline.items[0]?.seq;
        await session.loadTimeline(taskId, true);
        timeline = session.state.get().timelines[taskId];
        const oldest = timeline?.items[0]?.seq;
        if (timeline?.hasMore && (oldest === undefined || (before !== undefined && oldest >= before))) {
          finish({ error: "The computer didn’t provide all the earlier messages. The original prompt couldn’t be checked." });
          return;
        }
      }
      const prompt = timeline?.loaded && originalPrompt(source, timeline.items, session.state.get().runs);
      finish(prompt ? { prompt } : { error: "No original text prompt was recorded for this task." });
    })().catch(error => finish({ error: `Couldn’t read the original prompt. ${describeError(error, profile.name)}` })).finally(release);
    return () => { active = false; release(); };
  }, [taskId, supported, permitted, online, available, session, profile.name]);

  const current = read?.taskId === taskId && read?.session === session ? read : undefined;
  const prompt = taskId && supported && permitted && online && available ? current?.prompt : undefined;
  const draft = useMemo<ScheduleDraft | undefined>(() => task && prompt !== undefined ? {
    name: task.title,
    from_task: task.task_id,
    target: { kind: "project", project_id: task.project_id },
    cron: task.repeat_offer?.cron ?? "0 8 * * *",
    work: {
      title: task.title,
      prompt,
      harness: task.harness,
      model: task.model ?? undefined,
      effort: task.effort ?? undefined,
      mode: task.mode ?? "work",
      launch_policy: task.launch_policy,
      access: task.access,
      browser: task.browser,
    },
  } : undefined, [task, prompt]);

  if (!taskId) return { draft: undefined, error: null };
  if (!supported) return { draft: undefined, error: "This computer doesn’t support scheduled tasks." };
  if (!permitted) return { draft: undefined, error: "This device needs task and approval permissions to create a schedule." };
  if (!available) return { draft: undefined, error: "Only a finished coding task can be repeated as a schedule." };
  if (!online) return { draft: undefined, error: "Connect to the computer to load the original prompt." };
  const note = draft && !prompt && task ? unwrittenNote(task) : undefined;
  return { draft, error: current?.error ?? null, note };
}
