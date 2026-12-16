// SPDX-License-Identifier: Apache-2.0
import { afterEach, expect, it, vi } from "vitest";
import type { Command, ScheduleAction, ScheduleDraft } from "../../protocol/types";
import { allGrants, SimHost } from "./host";
import { ids } from "./scenario";
import { schedulePreview } from "./scheduleTiming";
import { SCHEDULED_SUMMARY_CHAT_FEATURE, SCHEDULES_FEATURE } from "./schedules";
import { ANTIGRAVITY_UNATTENDED_FEATURE } from "../../app/antigravityUnattended";

let host: SimHost | undefined;
let id = 0;
const fixture = () => (host = new SimHost({ pace: 0 }));
afterEach(() => { host?.dispose(); vi.useRealTimers(); });

const command = (host: SimHost, body: Command, expected_revision: number | null = null, grants = allGrants) =>
  host.command({ command_id: `schedule-test-${++id}`, issued_at: Date.now(), expires_at: null, expected_revision, body }, () => grants);
const send = (host: SimHost, action: ScheduleAction, expected_revision: number | null = null, grants = allGrants) =>
  command(host, { command: "schedule", action }, expected_revision, grants);
const draft: ScheduleDraft = { name: " Project watch ", target: { kind: "project", project_id: ids.pTide }, cron: " 0   8 * * * ",
  work: { title: "Check what needs attention", prompt: "Summarize the current status.", mode: "ask", harness: "claude_code" },
  template: { template_id: "health_check", version: 1 }, from_task: ids.tHeaders };

async function schedules(host: SimHost) {
  const data = await host.query({ kind: "schedules" });
  if (data.kind !== "schedules") throw new Error("Expected a schedule list");
  return data.view;
}
async function detail(host: SimHost, schedule_id: string) {
  const data = await host.query({ kind: "schedule", schedule_id });
  if (data.kind !== "schedule") throw new Error("Expected a schedule detail");
  return data.detail;
}

it("advertises schedules and seeds healthy, waiting, and paused histories", async () => {
  const host = fixture();
  expect(host.host.capabilities.features).toContain(SCHEDULES_FEATURE);
  const list = await schedules(host);
  expect(list).toMatchObject({ computer: "studio", time_zone: "UTC" });
  expect(list.refused_tools).toBeUndefined();
  const [first, second] = list.schedules;
  const last = list.schedules.at(-1);
  expect(first?.next_run_at).toBeLessThanOrEqual(second!.next_run_at!);
  expect(last).toMatchObject({ paused: true, failures_in_a_row: 3, pause_reason: expect.any(String) });
  expect(last?.next_run_at).toBeUndefined();
  const paused = await detail(host, last!.schedule_id);
  expect(paused?.runs.map(run => run.outcome)).toEqual(["unanswered", "failed", "failed"]);
  expect(list.schedules.find(s => s.last_run?.outcome === "waiting")?.last_run?.task_id).toBe(ids.tFlaky);
  expect(list.schedules.find(s => s.name === "Daily project health check")?.when).toBe("Every day at 8:00");
  await expect(host.query({ kind: "schedule_preview", cron: "0 8 * * *" })).resolves.toMatchObject({
    kind: "schedule_preview", preview: { when: "Every day at 8:00", next: [expect.any(Number), expect.any(Number), expect.any(Number)] },
  });
});

async function healthRuns(host: SimHost) {
  const schedule = (await schedules(host)).schedules.find(s => s.name === "Daily project health check")!;
  return (await detail(host, schedule.schedule_id))!.runs;
}

it("links both successful schedule occurrences to their own task and report", async () => {
  const host = fixture();
  const [recent, quiet] = await healthRuns(host);
  expect(recent!.task_id).not.toBe(quiet!.task_id);
  expect(recent!.run_id).not.toBe(quiet!.run_id);
  for (const history of [recent!, quiet!]) {
    expect(history).toMatchObject({ task_id: expect.any(String), run_id: expect.any(String), outcome: "succeeded" });
    expect(host.tasks.find(task => task.task_id === history.task_id)).toMatchObject({ state: "completed", current_run: history.run_id });
  }
  const report = (id: string | undefined) => host.runs.find(run => run.run_id === id)?.outcome?.report;
  expect(report(recent!.run_id)).toMatchObject({ questions: [expect.any(String)], new_work: [{ mode: "ask" }, { mode: "work" }],
    scheduled: { nothing_new: false, findings: [expect.any(String), expect.any(String)], actions: [expect.any(String), expect.any(String)] } });
  expect(report(quiet!.run_id)).toMatchObject({ questions: [], new_work: [], scheduled: { nothing_new: true, findings: [], actions: [] } });
});

it("links the busy and quiet Morning briefings and Security check to their own receipts", async () => {
  const host = fixture();
  const list = (await schedules(host)).schedules;
  const briefing = list.find(s => s.name === "Morning briefing")!;
  const security = list.find(s => s.name === "Security check")!;
  expect(briefing).toMatchObject({ target: { kind: "computer" }, work: { facts: "overnight" } });
  expect(security).toMatchObject({ target: { kind: "project", project_id: ids.pTide }, work: { facts: "devices" } });
  const [busy, quiet] = (await detail(host, briefing.schedule_id))!.runs;
  const [check] = (await detail(host, security.schedule_id))!.runs;
  expect(busy!.fired_at).toBeGreaterThan(quiet!.fired_at);
  expect(new Set([busy!.run_id, quiet!.run_id, check!.run_id]).size).toBe(3);
  for (const [history, project_id] of [[busy!, ids.pHome], [quiet!, ids.pHome], [check!, ids.pTide]] as const) {
    expect(history.outcome).toBe("succeeded");
    expect(host.schedules.hasRun(history.task_id!, history.run_id!)).toBe(true);
    expect(host.tasks.find(t => t.task_id === history.task_id)).toMatchObject({ project_id, current_run: history.run_id });
  }
  const report = async (run_id: string) => {
    const data = await host.query({ kind: "run", run_id });
    if (data.kind !== "run") throw new Error("Expected a run receipt");
    return data.run.outcome?.report;
  };
  expect(await report(busy!.run_id!)).toMatchObject({ questions: [expect.stringContaining("Garden planner")],
    scheduled: { headline: "One answer waits for you, and one run failed.", nothing_new: false,
      findings: expect.arrayContaining([expect.stringContaining("Garden planner")]), actions: [] } });
  expect(await report(quiet!.run_id!)).toMatchObject({ questions: [],
    scheduled: { headline: "A quiet night.", nothing_new: true, findings: [], actions: [] } });
  expect(await report(check!.run_id!)).toMatchObject({ questions: [expect.stringContaining("Revoke the exposed token")],
    scheduled: { headline: "A GitHub token was committed last week.", nothing_new: false,
      findings: expect.arrayContaining([expect.stringContaining("scripts/publish.sh")]), actions: [] } });
});

it("keeps Dependency updates local and starts its draft suggestion as a new task", async () => {
  const host = fixture();
  expect(host.host.capabilities.features).toContain(SCHEDULED_SUMMARY_CHAT_FEATURE);
  const schedule = (await schedules(host)).schedules.find(s => s.name === "Dependency updates")!;
  expect(schedule.template).toEqual({ template_id: "dependency-updates", version: 2 });
  const [run] = (await detail(host, schedule.schedule_id))!.runs;
  expect(run).toMatchObject({ outcome: "succeeded" });
  const task = host.tasks.find(t => t.task_id === run!.task_id)!;
  const branch = "ophio/dependency-updates-2026-11-23-4f9a1c";
  expect(task.github?.scheduled?.saved).toEqual([{ run_id: run!.run_id, branch, commits: 2 }]);
  expect(task.github?.pr).toBeUndefined();
  const report = host.runs.find(r => r.run_id === run!.run_id)!.outcome!.report!;
  const title = "Open a draft pull request";
  const brief = "Open a draft pull request into `main` with commits 3b7e0c1a5e9d3747c3fb610df9840b2c6118a0e5..9c41d2e7b05f3a68e1d4c2b9a7f60e5d3c8b1a24, which a scheduled “Dependency updates” run saved on `ophio/dependency-updates-2026-11-23-4f9a1c` on this computer. "
    + "Make a new branch from the latest `main` on GitHub, cherry-pick exactly that range onto it, and open the draft from it. "
    + "Don't push `ophio/dependency-updates-2026-11-23-4f9a1c` itself, and don't change, rebase or force-push the commits.";
  expect(report.scheduled?.nothing_new).toBe(false);
  expect(report.new_work).toEqual([{ title, brief, mode: "work" }]);

  const initialPrs = host.github.prs.size;
  const origin = { chat: task.task_id, run: run!.run_id!, index: 0 };
  const started = await command(host, { command: "create_task", project_id: ids.pTide, origin, kind: "coding", mode: "work",
    title, prompt: brief, harness: "claude_code", model: null, effort: null, bundle: null, target_id: null, mission: null,
    placement: { mode: "queue", position: null, authorization: "auto_start" } });
  if (started.result?.kind !== "task_created") throw new Error(started.error?.message ?? "Expected a new task");
  const { task_id } = started.result;
  expect(task_id).not.toBe(task.task_id);
  expect(host.tasks.find(t => t.task_id === task_id)).toMatchObject({ origin, mode: "work", title });
  expect(host.github.prs.size).toBe(initialPrs);
});

it("saves completed Dependency updates runs separately on their local branch", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-11-24T12:00:00Z"));
  const host = fixture();
  host.projects = host.projects.map(project => project.project_id === ids.pTide ? { ...project, active_writer: null } : project);
  const schedule = (await schedules(host)).schedules.find(s => s.name === "Dependency updates")!;
  const initialPrs = host.github.prs.size;
  const started = await send(host, { action: "run_now", schedule_id: schedule.schedule_id });
  if (started.result?.kind !== "task_created") throw new Error(started.error?.message ?? "Expected a new task");
  const { task_id } = started.result;
  const task = () => host.tasks.find(t => t.task_id === task_id)!;
  const branch = task().branch?.name;
  expect(branch).toMatch(/^ophio\/dependency-updates-2026-11-24-[0-9a-f]{6}$/);
  expect(task().github).toMatchObject({ link: { type: "new_pr" }, scheduled: {
    default_branch: "main", start: expect.stringMatching(/^[0-9a-f]{40}$/), saved: [],
  } });
  const firstRun = task().current_run;
  expect(firstRun).toBeTruthy();
  await vi.advanceTimersByTimeAsync(50);
  const firstSave = { run_id: firstRun, branch, commits: 2 };
  expect(task().github?.scheduled?.saved).toEqual([firstSave]);
  expect((await detail(host, schedule.schedule_id))?.runs[0]).toMatchObject({ run_id: firstRun, outcome: "succeeded" });

  expect((await command(host, { command: "resume_task", task_id, text: "Update the remaining dependencies." }, task().revision)).status).toBe("accepted");
  const nextRun = task().current_run;
  expect(nextRun).toBeTruthy();
  expect(nextRun).not.toBe(firstRun);
  expect(task().github?.scheduled?.saved).toEqual([firstSave]);
  await vi.advanceTimersByTimeAsync(50);
  const continuedSave = { run_id: nextRun, branch, commits: 2 };
  expect(task().github?.scheduled?.saved).toEqual([firstSave, continuedSave]);

  // After the 33rd run, the computer's 32-count history drops the oldest count only.
  const expected = [continuedSave];
  for (let i = 0; i < 31; i++) {
    expect((await command(host, { command: "resume_task", task_id, text: "Continue updating dependencies." }, task().revision)).status).toBe("accepted");
    expected.push({ run_id: task().current_run, branch, commits: 2 });
    await vi.advanceTimersByTimeAsync(50);
  }
  expect(task().github?.scheduled?.saved).toEqual(expected);
  expect(task().github?.pr).toBeUndefined();
  expect(host.github.prs.size).toBe(initialPrs);
});

it("opens the Project briefing receipt in its project and reports findings without taking action", async () => {
  const host = fixture();
  const briefing = (await schedules(host)).schedules.find(s => s.name === "Project briefing")!;
  expect(briefing).toMatchObject({ target: { kind: "project", project_id: ids.pTide },
    template: { template_id: "project-briefing", version: 1 }, work: { mode: "ask", facts: "project_activity" } });
  const [run] = (await detail(host, briefing.schedule_id))!.runs;
  expect(run).toMatchObject({ outcome: "succeeded" });
  expect(host.tasks.find(t => t.task_id === run!.task_id)).toMatchObject({ project_id: ids.pTide, current_run: run!.run_id });
  await expect(host.query({ kind: "run", run_id: run!.run_id! })).resolves.toMatchObject({ kind: "run", run: { outcome: {
    changed_files: [], report: { new_work: [], scheduled: { nothing_new: false,
      findings: expect.arrayContaining([expect.stringContaining("test database was missing"), expect.stringContaining("Next up")]), actions: [] } },
  } } });
});

it("opens a read-only Chat for a reply, without reusing or editing the scheduled task", async () => {
  vi.useFakeTimers();
  const host = fixture();
  const [recent, quiet] = await healthRuns(host);
  const body = { command: "reply_to_scheduled_run", task_id: recent!.task_id!, run_id: recent!.run_id!, text: " What should I check first? " } as const;
  expect((await command(host, body, null, { ...allGrants, tasks: false })).error?.code).toBe("permission_denied");
  expect((await command(host, { ...body, run_id: quiet!.run_id! })).error?.code).toBe("not_found");
  const reply = await command(host, body);
  if (reply.result?.kind !== "task_created") throw new Error("Expected a new Chat task");
  const { task_id } = reply.result;
  expect(task_id).not.toBe(body.task_id);
  expect(host.tasks.find(t => t.task_id === task_id)).toMatchObject({ project_id: ids.pTide, conversation: true, mode: "ask",
    access: { read: [ids.pTide], write: [], whole_read: false, whole_write: false, internet: false, local_network: false } });
  await vi.advanceTimersByTimeAsync(50);
  const messages = host.journal.flatMap(({ event }) => event.type === "timeline_appended" && event.task_id === task_id ? [event.item.item] : []);
  expect(messages).toContainEqual(expect.objectContaining({ kind: "user_message", text: body.text.trim() }));
  expect(messages).toContainEqual(expect.objectContaining({ kind: "agent_message", text: expect.stringContaining("two consecutive builds") }));
  expect(host.tasks.find(t => t.task_id === body.task_id)).toMatchObject({ state: "completed", current_run: body.run_id });
  host.host.capabilities.features = host.host.capabilities.features.filter(f => f !== SCHEDULED_SUMMARY_CHAT_FEATURE);
  expect((await command(host, body)).error?.code).toBe("unsupported");
});

it("starts scheduled suggested work using the original run without granting writes", async () => {
  const host = fixture();
  const [recent] = await healthRuns(host);
  const suggestion = host.runs.find(run => run.run_id === recent!.run_id)!.outcome!.report!.new_work[0]!;
  const origin = { chat: recent!.task_id!, run: recent!.run_id!, index: 0 };
  const started = await command(host, { command: "create_task", project_id: ids.pTide, origin, kind: "coding", mode: suggestion.mode,
    title: suggestion.title, prompt: suggestion.brief, harness: "claude_code", model: null, effort: null, bundle: null, target_id: null,
    mission: null, placement: { mode: "start_now" }, access: { read: [ids.pTide], write: [], whole_read: false, whole_write: false,
      internet: false, local_network: false }, });
  if (started.result?.kind !== "task_created") throw new Error(started.error?.message ?? "Expected a new task");
  const { task_id } = started.result;
  expect(host.tasks.find(t => t.task_id === task_id)).toMatchObject({ origin, mode: "ask", access: { write: [] } });
});

it("saves with revisions, pauses, resumes and deletes with change events", async () => {
  const host = fixture();
  const saved = await send(host, { action: "save", schedule: draft });
  if (saved.result?.kind !== "schedule_saved") throw new Error("Expected the saved schedule id");
  const { schedule_id } = saved.result;
  expect((await detail(host, schedule_id))?.schedule).toMatchObject({ name: "Project watch", cron: "0 8 * * *", revision: 1,
    template: draft.template, from_task: draft.from_task });
  const edited = { ...draft, schedule_id, name: "Check tomorrow's work" };
  expect((await send(host, { action: "save", schedule: edited })).error).toMatchObject({ code: "stale_revision", detail: { revision: 1 } });
  expect((await send(host, { action: "save", schedule: edited }, 1)).status).toBe("accepted");
  expect((await send(host, { action: "set_paused", schedule_id, paused: true }, 1)).error?.code).toBe("stale_revision");
  expect((await send(host, { action: "set_paused", schedule_id, paused: true })).status).toBe("accepted");
  const paused = (await detail(host, schedule_id))?.schedule;
  expect(paused).toMatchObject({ paused: true, revision: 3, name: edited.name });
  expect(paused?.next_run_at).toBeUndefined();
  expect((await send(host, { action: "set_paused", schedule_id, paused: false })).status).toBe("accepted");
  expect((await detail(host, schedule_id))?.schedule.next_run_at).toBeGreaterThan(Date.now());
  expect((await send(host, { action: "delete", schedule_id })).status).toBe("accepted");
  expect(await detail(host, schedule_id)).toBeNull();
  expect(host.journal.filter(e => e.event.type === "schedule_changed" && e.event.schedule_id === schedule_id)).toHaveLength(5);
});

it("runs a task once, refuses overlapping starts, and records its outcome", async () => {
  vi.useFakeTimers();
  const host = fixture();
  const view = await schedules(host);
  const waiting = view.schedules.find(s => s.last_run?.outcome === "waiting")!;
  expect((await send(host, { action: "run_now", schedule_id: waiting.schedule_id })).error?.code).toBe("conflict");
  expect((await detail(host, waiting.schedule_id))?.runs).toHaveLength(1);
  const good = view.schedules.find(s => s.name === "Daily project health check")!;
  const action = { action: "run_now", schedule_id: good.schedule_id } as const;
  const first = send(host, action);
  expect((await send(host, action)).error).toMatchObject({ code: "conflict", message: expect.stringContaining("still active") });
  const started = await first;
  if (started.result?.kind !== "task_created") throw new Error("Expected the new task id");
  const { task_id } = started.result;
  expect(host.tasks.find(task => task.task_id === task_id)).toMatchObject({ title: good.work.title, mode: "ask" });
  expect((await detail(host, good.schedule_id))?.runs[0]).toMatchObject({ task_id, manual: true, outcome: "running" });
  await vi.advanceTimersByTimeAsync(50);
  expect((await detail(host, good.schedule_id))?.runs[0]).toMatchObject({ task_id, outcome: "succeeded", ended_at: expect.any(Number) });
  expect((await detail(host, good.schedule_id))?.schedule.next_run_at).toBe(good.next_run_at);
});

it("says Next up is paused instead of starting a run or resuming it", async () => {
  const host = fixture();
  const good = (await schedules(host)).schedules.find(s => s.name === "Daily project health check")!;
  const target = good.target.kind === "project" ? good.target.project_id : "";
  const queue = host.talk.queue(target);
  expect(queue.paused).toBe(false);
  await host.command({ command_id: `schedule-test-${++id}`, issued_at: Date.now(), expires_at: null,
    expected_revision: queue.revision, body: { command: "queue_pause", project_id: target } }, () => allGrants);
  expect(host.talk.queue(target).paused).toBe(true);
  const tasks = host.tasks.length;
  expect((await send(host, { action: "run_now", schedule_id: good.schedule_id })).error).toMatchObject({
    code: "conflict", message: expect.stringMatching(/^Next up in .+ is paused, so Ophio didn’t start this run\./) });
  expect(host.talk.queue(target).paused).toBe(true);
  expect(host.tasks).toHaveLength(tasks);
  expect((await detail(host, good.schedule_id))?.runs[0]?.outcome).toBe("succeeded");
});

it("refuses missing grants, unsupported targets and, on an older computer, personal Google tools", async () => {
  const host = fixture();
  const schedule = { ...draft, work: { ...draft.work, mode: "work" as const, harness: "antigravity" as const } };
  // Google's December 2026 terms let the computer run Antigravity on a schedule.
  expect((await send(host, { action: "save", schedule })).status).toBe("accepted");
  host.host.capabilities.features = host.host.capabilities.features.filter(feature => feature !== ANTIGRAVITY_UNATTENDED_FEATURE);
  expect((await send(host, { action: "save", schedule: draft }, null, { ...allGrants, approvals: false })).error?.code).toBe("permission_denied");
  expect((await send(host, { action: "save", schedule: { ...draft, cron: "2 9 * *" } })).error?.message).toContain("five fields");
  expect((await send(host, { action: "save", schedule: { ...draft, target: { kind: "projects", project_ids: [ids.pTide] } } })).error?.code).toBe("unsupported");
  expect((await send(host, { action: "save", schedule })).error?.message).toContain("Google sign-in");
  host.accounts.act({ action: "set_key", account_id: "antigravity", key: "synthetic-key" });
  expect((await schedules(host)).refused_tools).toBeUndefined();
  expect((await send(host, { action: "save", schedule })).status).toBe("accepted");
  host.host.capabilities.features = host.host.capabilities.features.filter(feature => feature !== SCHEDULES_FEATURE);
  await expect(schedules(host)).rejects.toMatchObject({ code: "unsupported" });
  expect((await send(host, { action: "save", schedule: draft })).error?.code).toBe("unsupported");
});

it("saves a pull request schedule only in Work mode for one project", async () => {
  const host = fixture();
  const work = { ...draft.work, pull_request: true, mode: "work" } as const;
  const invalid = { code: "invalid_request", message: "Only Work for one project can save commits to a local branch. Scheduled runs never upload." };
  expect((await send(host, { action: "save", schedule: { ...draft, work: { ...work, mode: "ask" } } })).error).toMatchObject(invalid);
  expect((await send(host, { action: "save", schedule: { ...draft, target: { kind: "computer" }, work } })).error).toMatchObject(invalid);
  const saved = await send(host, { action: "save", schedule: { ...draft, work } });
  if (saved.result?.kind !== "schedule_saved") throw new Error("Expected the saved schedule id");
  expect((await detail(host, saved.result.schedule_id))?.schedule.work).toMatchObject({ mode: "work", pull_request: true });
});

it("previews presets and custom cron lines strictly after the current time", () => {
  const at = (iso: string) => Date.parse(`${iso}Z`);
  const now = at("2026-11-20T09:00");
  expect(schedulePreview("0 9 * * MON-FRI", now)).toEqual({ when: "Weekdays at 9:00", next: [
    at("2026-11-23T09:00"), at("2026-11-24T09:00"), at("2026-11-25T09:00"),
  ] });
  expect(schedulePreview("0 9 * * 1", now).when).toBe("Every Monday at 9:00");
  expect(schedulePreview("0 */6 * * *", now).when).toBe("Every 6 hours");
  expect(schedulePreview("15,45 8-12/2 * NOV MON,FRI", now).next).toEqual([
    at("2026-11-20T10:15"), at("2026-11-20T10:45"), at("2026-11-20T12:15"),
  ]);
  expect(schedulePreview("0 8 L * *", now).next[0]).toBe(at("2026-11-30T08:00"));
  expect(schedulePreview("0 8 * * FRI#L", now).next[0]).toBe(at("2026-11-27T08:00"));
  expect(schedulePreview("0 8 1 * +MON", now).next[0]).toBe(at("2027-02-01T08:00"));
  expect(schedulePreview("0 8 1 * MON", now).next[0]).toBe(at("2026-11-23T08:00"));
  expect(schedulePreview("0 8 29 FEB *", now).next[0]).toBe(at("2028-02-29T08:00"));
  expect(schedulePreview("0 8 1W AUG *", now).next[0]).toBe(at("2027-08-02T08:00"));
});

it("explains invalid cron instead of returning invented times", () => {
  for (const [cron, problem] of [["", "Write when"], ["@daily", "five fields"], ["59 24 * * *", "Hour"],
    ["*/0 * * * *", "positive whole number"], ["0 8 31 FEB *", "never comes due"]] as const) {
    expect(schedulePreview(cron)).toEqual({ next: [], problem: expect.stringContaining(problem) });
  }
});


it("keeps the person’s instruction credit from a chat card when saving and editing", async () => {
  const sim = (host = new SimHost({ cards: true, pace: 0 }));
  const chat = ids.tRepeatChat;
  const run = ids.rRepeatChat;
  const suggestion = sim.runs.find(r => r.run_id === run)?.outcome?.report?.new_work[0]?.schedule;
  if (suggestion?.action !== "new") throw new Error("Expected a new schedule suggestion");
  const { name, target, cron, mode, prompt } = suggestion;
  const fromChat: ScheduleDraft = { name, target, cron, suggested: { chat, run, index: 0 },
    work: { title: name, prompt: prompt!, mode, harness: "claude_code" } };
  const save = await send(sim, { action: "save", schedule: fromChat });
  expect(save.status).toBe("accepted");
  if (save.result?.kind !== "schedule_saved") throw new Error("Expected a saved schedule");
  const { schedule_id } = save.result;
  const saved = (await detail(sim, schedule_id))!.schedule;
  expect(saved).toMatchObject({ instructions_from_person: true, work: { prompt }, suggested: { chat, run, index: 0 } });
  const { suggested: _, ...edit } = fromChat;
  const edited = await send(sim, { action: "save", schedule: { ...edit, schedule_id, name: "Weekly check" } }, saved.revision);
  expect(edited.status).toBe("accepted");
  expect((await detail(sim, schedule_id))!.schedule).toMatchObject({ name: "Weekly check", instructions_from_person: true });
});
