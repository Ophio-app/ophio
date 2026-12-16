// SPDX-License-Identifier: Apache-2.0
import { ANTIGRAVITY_UNATTENDED_FEATURE } from "../../app/antigravityUnattended";
import { uuidv7 } from "../../protocol/ids";
import type { AttentionItem, CommandResult, Event, Grants, ProtocolError, Query, QueryData, Run, RunReport, Schedule, ScheduleAction, ScheduleDetail, ScheduleDigest, ScheduleDigestRun, ScheduleDigestSettings, ScheduleDraft, ScheduleRun, ScheduledRunSummary, ScheduledWork, Task, UnattendedRefusal } from "../../protocol/types";
import { cleanupReport } from "./cleanup";
import type { SimHost } from "./host";
import { SCHEDULE_DIGEST_FEATURE } from "../../host/requestPolicy";
import { ids } from "./scenario";
import { quietWindowEnd, schedulePreview, SIM_SCHEDULE_ZONE } from "./scheduleTiming";
import { factsNeedManage, factsNeedProject, PROJECT_BRIEFING_NEEDS_PROJECT } from "../../app/scheduleTemplates";
import { SCHEDULE_TEMPLATES_FEATURE } from "./scheduleTemplates";

export const SCHEDULES_FEATURE = "schedules_v1";
export const SCHEDULED_SUMMARY_CHAT_FEATURE = "scheduled_summary_chat_v1";
export const CHAT_SCHEDULES_FEATURE = "chat_schedules_v1";
/** What a phone that can't set up a chat's schedule suggestion is told. */
export const CHAT_SCHEDULES_UPDATE = "Update Øphio on your phone to set up schedules from a chat.";
export const DEMO_DIGEST_ID = "0192f7a1-0000-7000-8000-00000000e030";
const MAX_HISTORY = 50;
const MAX_SAVED_COUNTS = 32;
const DAY = 86_400_000;
const DEPENDENCIES_START = "3b7e0c1a5e9d3747c3fb610df9840b2c6118a0e5";
/** What a computer from before Google's December 2026 Antigravity terms says. */
const GOOGLE_ONLY = "A Google sign-in can only run a turn you start yourself. Use an API key to run Antigravity on a schedule.";
const denied = "This device or chat wasn’t given permission for that";
const fail = (code: ProtocolError["code"], message: string): ProtocolError => ({ code, message });
const active = (run: ScheduleRun | undefined) => run?.outcome === "running" || run?.outcome === "waiting";
const failed = (run: ScheduleRun) => ["failed", "refused", "unanswered", "not_started"].includes(run.outcome);

type ScheduleQuery = Extract<Query, { kind: "schedules" | "schedule" | "schedule_preview" }>;
type HeldDigestRun = ScheduleDigestRun & { notable: boolean };
interface DigestState {
  settings: ScheduleDigestSettings;
  night: { id: string; dueAt: number; runs: HeldDigestRun[] } | null;
  closed: string[];
  delivered?: { digest: ScheduleDigest; item: AttentionItem };
  released?: AttentionItem[];
}
const DIGEST_KEY = "sim.schedule-digest";
const openAlert = (item: AttentionItem) => item.resolved_at === null && item.alert_handled_at == null;

// The seeded briefing and security check run at least once a week.
function lastDue(cron: string, before: number): number {
  let at = schedulePreview(cron, before - 8 * DAY).next[0]!;
  for (let next = schedulePreview(cron, at).next[0]!; next < before; next = schedulePreview(cron, at).next[0]!) at = next;
  return at;
}

export class SchedulesSim {
  readonly #details = new Map<string, ScheduleDetail>();
  readonly #starting = new Set<string>();
  /** Chat cards that have set up a schedule: each sets up one, even after it is deleted. */
  readonly #usedSuggestions = new Set<string>();
  readonly #scheduledRuns = new Map<string, string>();
  readonly openedDigestRuns = new Set<string>();
  #digestState: DigestState = {
    settings: { enabled: true, start_minute: 22 * 60, end_minute: 7 * 60 }, night: null, closed: [],
  };
  #digestTimer?: ReturnType<typeof setTimeout>;

  constructor(private readonly host: SimHost, now: number) {
    const seed = (suffix: string, draft: ScheduleDraft, runs: ScheduleRun[], pauseReason?: string) => {
      const schedule_id = `0192f7a1-0000-7000-8000-00000000e00${suffix}`;
      const preview = schedulePreview(draft.cron, now);
      this.#details.set(schedule_id, {
        schedule: { ...draft, schedule_id, revision: 1, when: preview.when!, paused: !!pauseReason,
          ...(pauseReason ? { pause_reason: pauseReason } : { next_run_at: preview.next[0] }),
          created_at: now - 14 * DAY, updated_at: runs[0]?.fired_at ?? now, failures_in_a_row: pauseReason ? 3 : 0,
          last_run: runs[0] },
        runs,
      });
    };
    const daily = schedulePreview("0 8 * * *", now).next[0]! - DAY;
    const health: ScheduleDraft = { name: "Daily project health check", target: { kind: "project", project_id: ids.pTide },
      work: { title: "Check project health", prompt: "Summarize failing checks and anything that needs attention. Don't change files.", harness: "claude_code", mode: "ask" },
      cron: "0 8 * * *" };
    seed("1", health, [
      this.#seedCompletedRun(ids.pTide, health.work, "1", daily, now, {
        status: "done", remaining: [],
        scheduled: {
          headline: "One failing check needs a closer look",
          findings: ["The retry test timed out on two consecutive builds.", "All 18 other checks passed."],
          actions: ["Compared the last three build reports.", "Read the retry-test logs without changing files."],
          nothing_new: false,
        },
        questions: ["Is the timeout already being tracked, or should it get a new issue?"],
        new_work: [
          { title: "Trace the retry-test timeout", mode: "ask", brief: "Compare the two failed retry-test logs with the last passing run. Identify where execution stalls without changing files or running commands." },
          { title: "Add timing to the retry test", mode: "work", brief: "Add elapsed-time logging to the retry test so failures show which request stalled. Keep production code unchanged." },
        ],
      }),
      this.#seedCompletedRun(ids.pTide, health.work, "2", daily - DAY, now, {
        status: "done", remaining: [], questions: [], new_work: [],
        scheduled: { headline: "Nothing new", findings: [], actions: [], nothing_new: true },
      }),
    ]);
    const waitingTask = host.tasks.find(task => task.task_id === ids.tFlaky);
    if (waitingTask) {
      const fired = waitingTask.created_at;
      seed("2", { name: "Weekday retry-test follow-up", target: { kind: "project", project_id: waitingTask.project_id },
        work: { title: waitingTask.title, prompt: "Investigate the flaky retry test in the payments client and fix what is causing it.",
          harness: waitingTask.harness, mode: "work", model: waitingTask.model ?? undefined, effort: waitingTask.effort ?? undefined },
        cron: "0 9 * * 1-5" },
      [{ due_at: fired, fired_at: fired, outcome: "waiting", task_id: waitingTask.task_id, run_id: waitingTask.current_run ?? undefined,
        note: "Waiting for approval to run the retry tests one at a time." }]);
    }
    const nightly = schedulePreview("0 2 * * *", now).next[0]! - DAY;
    const notes: ScheduleDraft = { name: "Nightly notes index check", target: { kind: "project", project_id: ids.pNotes },
      work: { title: "Check the notes index", prompt: "Check whether the notes index is current and report any missing entries.", harness: "claude_code", mode: "ask" },
      cron: "0 2 * * *" };
    seed("3", notes, ["Nobody answered the question about a missing folder.", "The notes index was unavailable.", "The notes index was unavailable."]
      .map((note, index): ScheduleRun => {
        const due = nightly - index * DAY;
        if (host.scheduleDigestDemo && index === 1) {
          const run = this.#seedCompletedRun(ids.pNotes, notes.work, "9", due, now, {
            status: "unfinished", remaining: [note], questions: [], new_work: [],
            scheduled: { headline: note, findings: [], actions: [], nothing_new: false },
          });
          host.tasks.find(task => task.task_id === run.task_id)!.state = "failed";
          host.runs.find(entry => entry.run_id === run.run_id)!.state = "failed";
          return { ...run, note, outcome: "failed" };
        }
        return { note, outcome: index === 0 ? "unanswered" : "failed", due_at: due, fired_at: due,
          ended_at: Math.min(now, due + (index === 0 ? 3_600_000 : 60_000)) };
      }), "Paused after three runs in a row did not finish successfully.");
    const cleanup: ScheduleDraft = { name: "Nightly Clean-up", target: { kind: "computer" },
      work: { title: "Clean-up", prompt: "Report what Ophio cleaned up and what still needs review.",
        harness: "claude_code", mode: "ask", facts: "clean_up" }, cron: "0 2 * * *",
      template: { template_id: "clean-up", version: 2 } };
    seed("4", cleanup, [this.#seedCompletedRun(ids.pHome, cleanup.work, "3", nightly, now, cleanupReport())]);

    const briefing: ScheduleDraft = { name: "Morning briefing", target: { kind: "computer" }, cron: "30 7 * * 1-5",
      template: { template_id: "morning-briefing", version: 1 },
      work: { title: "Morning briefing", prompt: "Summarize what happened overnight and what needs my attention this morning.",
        mode: "ask", harness: "claude_code", facts: "overnight" } };
    const morning = lastDue(briefing.cron, now);
    seed("5", briefing, [
      this.#seedCompletedRun(ids.pHome, briefing.work, "4", morning, now, {
        status: "done", remaining: [], new_work: [],
        questions: ["Answer the Garden planner task’s question about frost dates in Tasks."],
        scheduled: { headline: "One answer waits for you, and one run failed.", nothing_new: false, actions: [], findings: [
          "Garden planner is waiting for an answer about which frost dates to use.",
          "Field notes couldn’t finish indexing its notes.",
          "Three runs finished across Garden planner and Field notes.",
          "This briefing only covers what Ophio knows. GitHub wasn’t available.",
        ] },
      }),
      this.#seedCompletedRun(ids.pHome, briefing.work, "5", lastDue(briefing.cron, morning), now, {
        status: "done", remaining: [], questions: [], new_work: [],
        scheduled: { headline: "A quiet night.", findings: [], actions: [], nothing_new: true },
      }),
    ]);

    const projectBriefing: ScheduleDraft = { name: "Project briefing", target: { kind: "project", project_id: ids.pTide }, cron: "30 8 * * 1",
      template: { template_id: "project-briefing", version: 1 },
      work: { title: "Project briefing", prompt: "Summarize recent activity and anything waiting for me in this project. Don't change anything.",
        mode: "ask", harness: "claude_code", facts: "project_activity" } };
    seed("7", projectBriefing, [this.#seedCompletedRun(ids.pTide, projectBriefing.work, "7", lastDue(projectBriefing.cron, now), now, {
      status: "done", remaining: [], new_work: [], questions: [],
      scheduled: { headline: "One task failed, one stopped, and three finished.", nothing_new: false, actions: [], findings: [
        "Done: Three tasks finished, including the release notes.",
        "Failed or stopped: The export test failed because its test database was missing. The cache audit was stopped.",
        "Waiting on you: Choose which sample files to keep.",
        "Coming up: Two tasks are in Next up. The test review runs Wednesday.",
      ] },
    })]);

    const dependencies: ScheduleDraft = { name: "Dependency updates", target: { kind: "project", project_id: ids.pTide }, cron: "0 6 * * 1",
      template: { template_id: "dependency-updates", version: 2 },
      work: { title: "Dependency updates", prompt: "Update dependencies on their own branch, then run the tests.",
        mode: "work", harness: "claude_code", pull_request: true } };
    const branch = "ophio/dependency-updates-2026-11-23-4f9a1c";
    const base = { default_branch: "main", start: DEPENDENCIES_START };
    seed("8", dependencies, [this.#seedCompletedRun(ids.pTide, dependencies.work, "8", lastDue(dependencies.cron, now), now, {
      status: "done", remaining: [], questions: [],
      new_work: [{
        title: "Open a draft pull request",
        mode: "work",
        brief: `Open a draft pull request into \`main\` with commits ${base.start}..9c41d2e7b05f3a68e1d4c2b9a7f60e5d3c8b1a24, which a scheduled “Dependency updates” run saved on \`${branch}\` on this computer. `
          + `Make a new branch from the latest \`main\` on GitHub, cherry-pick exactly that range onto it, and open the draft from it. `
          + `Don't push \`${branch}\` itself, and don't change, rebase or force-push the commits.`,
      }],
      scheduled: { headline: "Two dependencies updated; tests passed.", nothing_new: false,
        findings: ["Updated Serde to 1.0.220 and anyhow to 1.0.100.", "All 24 tests passed."],
        actions: ["Saved two commits on a separate branch. The default branch was left unchanged."],
      },
    }, (run_id) => ({
      branch: { name: branch },
      github: { link: { type: "new_pr" }, repo: "samrivera/tidewater-api", rounds: 0,
        scheduled: { ...base, saved: [{ run_id, branch, commits: 2 }] },
      },
    }))]);

    const security: ScheduleDraft = { name: "Security check", target: { kind: "project", project_id: ids.pTide }, cron: "0 14 * * 2",
      template: { template_id: "security-check", version: 1 },
      work: { title: "Security check", prompt: "Look for exposed secrets and risky settings. Report what needs attention without changing anything.",
        mode: "ask", harness: "claude_code", facts: "devices" } };
    seed("6", security, [this.#seedCompletedRun(ids.pTide, security.work, "6", lastDue(security.cron, now), now, {
      status: "done", remaining: [], new_work: [],
      questions: ["Revoke the exposed token in GitHub, then replace it wherever the publish script uses it."],
      scheduled: { headline: "A GitHub token was committed last week.", nothing_new: false, actions: [], findings: [
        "A token was removed from scripts/publish.sh but is still in the project’s commit history.",
        "One paired computer hasn’t been seen in four months and can still approve work. Review its permissions in Ophio settings.",
      ] },
    })]);
    if (host.scheduleDigestDemo) this.#loadDigest(now);
  }

  #loadDigest(now: number): void {
    try {
      const saved = JSON.parse(localStorage.getItem(DIGEST_KEY) ?? "null") as DigestState | null;
      if (saved?.settings && Array.isArray(saved.closed)) this.#digestState = saved;
    } catch { /* Ignore unreadable fixture storage. */ }
    const state = this.#digestState;
    if (state.delivered) this.host.attention.push(state.delivered.item);
    for (const item of state.released ?? []) {
      if (openAlert(item) && !this.host.attention.some(existing => existing.attention_id === item.attention_id)) {
        this.host.attention.push(item);
      }
    }
    // Keep released alerts only until they're cleared. Restoration is silent:
    // the computer's snapshot contains the same item, not a second release.
    this.host.attach(frame => {
      if (frame.type !== "event" || !state.released?.length) return;
      const { event } = frame;
      const closedId = event.type === "attention_resolved" ? event.attention_id
        : event.type === "attention_upserted" && !openAlert(event.item) ? event.item.attention_id : null;
      if (!closedId) return;
      const remaining = state.released.filter(item => item.attention_id !== closedId);
      if (remaining.length === state.released.length) return;
      state.released = remaining;
      this.#saveDigest();
    });
    if (!state.night && state.settings.enabled && !state.closed.includes(DEMO_DIGEST_ID)) {
      const runs: HeldDigestRun[] = [];
      const add = (id: string, index: number, result: ScheduleDigestRun["result"]) => {
        const recorded = this.#details.get(id)?.runs[index];
        if (!recorded?.task_id) return;
        const run = this.host.runs.find(r => r.run_id === recorded.run_id);
        runs.push({ task_id: recorded.task_id, run_id: recorded.run_id ?? null, result,
          notable: result === "found_something" || result === "failed",
          headline: recorded.note ?? run?.outcome?.report?.scheduled?.headline ?? "Scheduled result" });
      };
      add(ids.sHealth, 1, "nothing_new");
      add("0192f7a1-0000-7000-8000-00000000e002", 0, "needs_you");
      add("0192f7a1-0000-7000-8000-00000000e008", 0, "found_something");
      add("0192f7a1-0000-7000-8000-00000000e003", 1, "failed");
      state.night = { id: DEMO_DIGEST_ID, dueAt: now - 1, runs };
      this.#saveDigest();
    }
    if (state.night) {
      // Give the preview a moment to mount before announcing an already-due night.
      this.#digestTimer = setTimeout(() => this.deliverDigest(), state.night.dueAt > now ? state.night.dueAt - now : 1_200);
    }
  }

  #saveDigest(): void {
    if (!this.host.scheduleDigestDemo) return;
    try { localStorage.setItem(DIGEST_KEY, JSON.stringify(this.#digestState)); }
    catch { /* The preview can still deliver for this visit. */ }
  }

  dispose(): void {
    clearTimeout(this.#digestTimer);
    this.#digestTimer = undefined;
  }

  deliverDigest(): void {
    this.dispose();
    const state = this.#digestState;
    const { night } = state;
    if (!night) return;
    const now = Date.now();
    if (state.settings.enabled && night.dueAt > now) {
      this.#digestTimer = setTimeout(() => this.deliverDigest(), night.dueAt - now);
      return;
    }
    state.night = null;
    state.closed.push(night.id);
    const items: AttentionItem[] = [];
    if (!state.settings.enabled) {
      for (const row of night.runs) {
        // Findings and nothing new don't alert on their own, and the waiting
        // run already has an approval alert. The seeded failure has no item yet.
        if (row.result !== "failed") continue;
        items.push({ attention_id: uuidv7(now), kind: "failure",
          title: this.host.tasks.find(task => task.task_id === row.task_id)?.title ?? row.headline,
          body: row.headline, task_id: row.task_id, run_id: row.run_id, approval_id: null,
          created_at: now, resolved_at: null, priority: 5, quiet: false });
      }
      if (items.length) (state.released ??= []).push(...items);
    } else if (night.runs.some(row => row.notable)) {
      const runs = night.runs.map(({ task_id, run_id, result, headline }) => ({ task_id, run_id, result, headline }));
      const needs = runs.filter(row => row.result === "needs_you").length;
      const item: AttentionItem = {
        attention_id: night.id, kind: "completed", title: "Morning schedule digest",
        body: `${runs.length} ran overnight${needs ? `, ${needs} ${needs === 1 ? "needs" : "need"} you` : ""}`,
        task_id: null, run_id: null, approval_id: null, created_at: now, resolved_at: null,
        priority: 0, schedule_digest: true, alert: "schedule_digest",
      };
      state.delivered = { digest: { attention_id: night.id, due_at: night.dueAt, runs }, item };
      items.push(item);
    }
    this.#saveDigest();
    for (const item of items) {
      this.host.attention.push(item);
      this.host.emit({ type: "attention_upserted", item });
    }
  }

  acknowledgeDigest(item: AttentionItem): void {
    if (item.alert_handled_at != null) return;
    item.alert_handled_at = Date.now();
    this.#saveDigest();
    this.host.emit({ type: "attention_upserted", item });
  }

  #requireDigest() {
    if (!this.host.host.capabilities.features.includes(SCHEDULE_DIGEST_FEATURE))
      throw fail("unsupported", "This computer does not support the schedule digest.");
  }

  digestQuery(q: Extract<Query, { kind: "schedule_digest" | "schedule_digest_settings" }>): QueryData {
    this.#requireDigest();
    if (q.kind === "schedule_digest_settings") return { kind: q.kind, settings: { ...this.#digestState.settings } };
    const saved = this.#digestState.delivered?.digest;
    const digest = saved?.attention_id === q.attention_id ? structuredClone(saved) : null;
    if (!digest) return { kind: q.kind, digest };
    const order: ScheduleDigestRun["result"][] = ["needs_you", "found_something", "failed", "nothing_new"];
    digest.runs.sort((a, b) => order.indexOf(a.result) - order.indexOf(b.result));
    const offset = q.offset ?? 0, total = digest.runs.length, end = Math.min(offset + 128, total);
    digest.runs = digest.runs.slice(offset, end);
    return { kind: q.kind, digest, total_runs: total, ...(end < total ? { next_offset: end } : {}) };
  }

  markDigestRunOpened(taskId: string, runId: string, grants: Grants): null {
    this.#requireDigest();
    if (!grants.tasks) throw fail("permission_denied", denied);
    if (!this.host.runs.some(run => run.run_id === runId && run.task_id === taskId))
      throw fail("not_found", "That scheduled run is not available.");
    const night = this.#digestState.night;
    const matches = (row: HeldDigestRun) => row.run_id === runId && row.task_id === taskId;
    const held = night?.runs.some(matches);
    if (held || this.hasRun(taskId, runId)) this.openedDigestRuns.add(runId);
    if (night && held) {
      night.runs = night.runs.filter(row => !matches(row));
      this.#saveDigest();
    }
    return null;
  }

  setDigestSettings(settings: ScheduleDigestSettings, grants: Grants): null {
    this.#requireDigest();
    if (!grants.tasks && !grants.admin) throw fail("permission_denied", denied);
    const { start_minute: start, end_minute: end } = settings;
    const valid = (minute: number) => Number.isInteger(minute) && minute >= 0 && minute < 1440;
    if (!valid(start) || !valid(end) || start === end) throw fail("invalid_request", "Start and delivery times must be different times of day.");
    const state = this.#digestState;
    if (settings.enabled && state.night && (start !== state.settings.start_minute || end !== state.settings.end_minute)) {
      const now = Date.now();
      state.night.dueAt = quietWindowEnd(start, end, now) ?? now;
    }
    state.settings = { ...settings };
    this.#saveDigest();
    this.deliverDigest();
    return null;
  }

  #seedCompletedRun(project_id: Task["project_id"], work: ScheduledWork, suffix: string, due_at: number, now: number, report: RunReport & { scheduled: ScheduledRunSummary }, workTree?: (runId: string) => Pick<Task, "branch" | "github">): ScheduleRun {
    const task_id = `0192f7a1-0000-7000-8000-00000000e01${suffix}`;
    const run_id = `0192f7a1-0000-7000-8000-00000000e02${suffix}`;
    const ended_at = Math.min(now, due_at + 20_000);
    const summary = report.scheduled.headline;
    const task: Task = {
      task_id, project_id, current_run: run_id, kind: "coding", mode: work.mode,
      title: work.title, state: "completed", revision: 1, harness: work.harness, model: null, effort: null,
      created_by: { kind: "system" }, created_at: due_at, updated_at: ended_at,
      target_id: null, mission: null, attention_count: 0, status_line: summary, ...workTree?.(run_id),
    };
    const run: Run = {
      run_id, task_id, harness: work.harness, mode: work.mode, state: "completed", holds_writer: false,
      admitted_at: due_at, dispatched_at: due_at, acknowledged_at: due_at, ended_at,
      requested_model: null, actual_model: null, requested_effort: null, actual_effort: null,
      account_label: null, native_session: null, children: [],
      outcome: { summary, report, changed_files: [], checks: [], still_active: [], unknowns: [], usage: null },
    };
    this.#scheduledRuns.set(run_id, task_id);
    this.host.tasks.push(task);
    this.host.runs.push(run);
    return { due_at, fired_at: due_at, ended_at, task_id, run_id, outcome: "succeeded" };
  }

  hasRun(taskId: string, runId: string): boolean {
    return this.#scheduledRuns.get(runId) === taskId;
  }

  savedBranch(task: Task, run: Run): Pick<Task, "github"> {
    const { github, branch } = task;
    const scheduled = github?.scheduled;
    if (!github || !scheduled || !branch || run.mode !== "work" || !run.outcome?.changed_files.length) return {};
    const saved = scheduled.saved ?? [];
    if (saved.some(entry => entry.run_id === run.run_id)) return {};
    return { github: { ...github, scheduled: { ...scheduled, saved: [...saved,
      { run_id: run.run_id, branch: branch.name, commits: 2 },
    ].slice(-MAX_SAVED_COUNTS) } } };
  }

  clearFixtures() {
    this.#details.clear(); this.#scheduledRuns.clear();
    this.#digestState.night = null;
    delete this.#digestState.delivered;
    this.dispose();
  }

  query(q: ScheduleQuery): QueryData {
    this.#requireFeature();
    switch (q.kind) {
      case "schedules": {
        const schedules = [...this.#details.values()].map(detail => detail.schedule)
          .sort((a, b) => Number(a.paused) - Number(b.paused) || (a.next_run_at ?? 0) - (b.next_run_at ?? 0) || a.name.localeCompare(b.name));
        const refused_tools = this.#refusedTools();
        return { kind: q.kind, view: { schedules: structuredClone(schedules), computer: this.host.host.name,
          time_zone: SIM_SCHEDULE_ZONE, ...(refused_tools.length ? { refused_tools } : {}) } };
      }
      case "schedule": return { kind: q.kind, detail: structuredClone(this.#details.get(q.schedule_id) ?? null) };
      case "schedule_preview": return { kind: q.kind, preview: schedulePreview(q.cron) };
    }
  }

  async act(action: ScheduleAction, expected: number | null, grants: Grants): Promise<CommandResult | null> {
    this.#requireFeature();
    if (!grants.tasks || !grants.approvals) throw fail("permission_denied", denied);
    const now = Date.now();
    if (action.action === "save") {
      if (factsNeedManage(action.schedule.work.facts) && !grants.admin) {
        throw fail("permission_denied", "Only a phone that may manage this computer can schedule a check of it.");
      }
      return this.#save(action.schedule, expected, now);
    }
    const detail = this.#get(action.schedule_id);
    const { schedule } = detail;
    if (expected !== null && expected !== schedule.revision) this.#stale(schedule);
    switch (action.action) {
      case "set_paused": {
        if (action.paused === schedule.paused) return null;
        schedule.paused = action.paused;
        delete schedule.pause_reason;
        if (action.paused) delete schedule.next_run_at;
        else {
          schedule.failures_in_a_row = 0;
          schedule.next_run_at = schedulePreview(schedule.cron, now).next[0];
        }
        schedule.updated_at = now;
        schedule.revision++;
        this.#changed(schedule.schedule_id);
        return null;
      }
      case "delete":
        this.#details.delete(schedule.schedule_id);
        this.#changed(schedule.schedule_id);
        return null;
      case "run_now": return this.#runNow(detail, now);
    }
  }

  // Schedule progress follows the same simulated task the phone can open from the run.
  taskChanged(event: Extract<Event, { type: "task_upserted" }>): void {
    const { task } = event;
    for (const detail of this.#details.values()) {
      const last = detail.runs[0];
      if (!last || !active(last) || last.task_id !== task.task_id) continue;
      const outcome = task.state === "completed" ? "succeeded" : task.state === "failed" ? "failed"
        : task.state === "interrupted" || task.state === "archived" ? "stopped"
        : task.state === "awaiting_decision" || task.state === "reconciliation_required" ? "waiting" : "running";
      const run_id = last.run_id ?? task.current_run ?? undefined;
      if (outcome === last.outcome && run_id === last.run_id) continue;
      const now = Date.now();
      const run: ScheduleRun = { ...last, outcome, run_id };
      if (outcome === "waiting" && task.status_line) run.note = task.status_line;
      else delete run.note;
      if (!active(run)) run.ended_at = now;
      detail.runs[0] = run;
      this.#record(detail, run, now);
    }
  }

  #requireFeature() {
    if (!this.host.host.capabilities.features.includes(SCHEDULES_FEATURE)) {
      throw fail("unsupported", "This computer doesn't support scheduled tasks.");
    }
  }

  /** Only a computer without ANTIGRAVITY_UNATTENDED_FEATURE refuses a tool. */
  #refusedTools(): UnattendedRefusal[] {
    if (this.host.host.capabilities.features.includes(ANTIGRAVITY_UNATTENDED_FEATURE)) return [];
    const harness = this.host.harnesses.find(tool => tool.kind === "antigravity");
    const account = this.host.accounts.view.accounts.find(item => item.account_id === "antigravity");
    return harness?.capabilities.start_run.state === "available" && account?.state.state === "active"
      && account.sign_in_method !== "gemini_api_key"
      ? [{ harness: "antigravity", reason: GOOGLE_ONLY }] : [];
  }

  #get(id: string): ScheduleDetail {
    const detail = this.#details.get(id);
    if (!detail) throw fail("not_found", "That schedule is no longer on this computer.");
    return detail;
  }

  #changed(schedule_id: string) { this.host.emit({ type: "schedule_changed", schedule_id }); }

  #stale(schedule: Schedule): never {
    throw { ...fail("stale_revision", "This schedule changed. Refresh it before trying again."), detail: { revision: schedule.revision } };
  }

  #checkWork({ target, work }: Pick<ScheduleDraft, "target" | "work">) {
    const templates = this.host.host.capabilities.features.includes(SCHEDULE_TEMPLATES_FEATURE);
    const needsProject = factsNeedProject(work.facts);
    if (needsProject && target.kind === "computer") throw fail("invalid_request", PROJECT_BRIEFING_NEEDS_PROJECT);
    if (target.kind === "projects") throw fail("unsupported", "Schedules for several projects can't run yet. Choose one project, or the whole computer.");
    if (work.pull_request && (work.mode !== "work" || target.kind !== "project")) {
      throw fail("invalid_request", "Only Work for one project can save commits to a local branch. Scheduled runs never upload.");
    }
    if (target.kind === "computer" && !templates) throw fail("unsupported", "This computer can only run a schedule in one project.");
    const project = target.kind === "computer"
      ? this.host.projects.find(p => p.home)
      : this.host.projects.find(p => p.project_id === target.project_id);
    if (!project) throw fail("not_found", target.kind === "computer"
      ? "This computer has no Home project to run in." : "That project is no longer on this computer.");
    if (needsProject && project.home) throw fail("invalid_request", PROJECT_BRIEFING_NEEDS_PROJECT);
    if (!work.title.trim()) throw fail("invalid_request", "Give the scheduled task a title.");
    if (!work.prompt.trim()) throw fail("invalid_request", "Say what each run should do.");
    if (work.prompt.length > 20_000) throw fail("limit_exceeded", "The instructions are too long.");
    const refusal = this.#refusedTools().find(tool => tool.harness === work.harness);
    if (refusal) throw fail("unsupported", refusal.reason);
    const harness = this.host.harnesses.find(tool => tool.kind === work.harness);
    if (harness?.capabilities.start_run.state !== "available") throw fail("unsupported", "That coding tool can't start tasks on this computer.");
    const support = harness.modes?.find(mode => mode.mode === work.mode)?.availability;
    if (support ? support.state !== "available" : work.mode !== "work") {
      throw fail("unsupported", support && "reason" in support ? support.reason : "That coding tool doesn't support this task mode.");
    }
    if (work.access && work.mode !== "ask") throw fail("invalid_request", "Only an Ask schedule can use chosen folder access.");
    if (work.access && (work.access.whole_write || work.access.write.length)) throw fail("invalid_request", "An Ask schedule can't have write access.");
    if (work.access?.read.some(id => !this.host.projects.some(p => p.project_id === id))) throw fail("not_found", "A folder in the schedule's access is no longer on this computer.");
    return project;
  }

  #save(draft: ScheduleDraft, expected: number | null, now: number): CommandResult {
    const existing = draft.schedule_id ? this.#get(draft.schedule_id) : undefined;
    if (existing && expected !== existing.schedule.revision) this.#stale(existing.schedule);
    if (!existing && this.#details.size >= 200) throw fail("limit_exceeded", "This computer already has 200 schedules.");
    // Only a new schedule records the chat card it came from, once.
    const suggested = existing ? existing.schedule.suggested : draft.suggested;
    let personWroteInstructions = existing?.schedule.instructions_from_person === true;
    if (!existing && suggested) {
      const run = this.host.runs.find(r => r.run_id === suggested.run && r.task_id === suggested.chat);
      const card = run?.outcome?.report?.new_work[suggested.index]?.schedule;
      if (card?.action !== "new") {
        throw fail("invalid_request", "That chat didn't suggest this schedule.");
      }
      personWroteInstructions = card.instructions_from_person === true;
      const made = [...this.#details.values()].find(d => d.schedule.suggested?.chat === suggested.chat
        && d.schedule.suggested.run === suggested.run && d.schedule.suggested.index === suggested.index);
      if (made) throw { ...fail("conflict", "This suggestion is already set up."), detail: { schedule_id: made.schedule.schedule_id } };
      if (this.#usedSuggestions.has(`${suggested.run}:${suggested.index}`))
        throw fail("conflict", "This suggestion was set up once already, and that schedule has since been deleted. Make a new one from Scheduled.");
    }
    const name = draft.name.trim();
    if (!name) throw fail("invalid_request", "Give this schedule a name.");
    if (name.length > 120) throw fail("limit_exceeded", "The schedule name is too long.");
    this.#checkWork(draft);
    const cron = draft.cron.trim().replace(/\s+/g, " ");
    const preview = schedulePreview(cron, now);
    if (!preview.when) throw fail("invalid_request", preview.problem ?? "That timing can't be read.");
    const before = existing?.schedule;
    const schedule_id = before?.schedule_id ?? uuidv7(now);
    const schedule: Schedule = { ...structuredClone(draft), schedule_id, name, cron, when: preview.when, suggested,
      ...(personWroteInstructions ? { instructions_from_person: true } : {}),
      revision: (before?.revision ?? 0) + 1, created_at: before?.created_at ?? now, updated_at: now,
      paused: before?.paused ?? false, pause_reason: before?.pause_reason, failures_in_a_row: before?.failures_in_a_row ?? 0,
      next_run_at: before?.paused ? undefined : preview.next[0], last_run: before?.last_run,
    };
    if (existing) existing.schedule = schedule;
    else this.#details.set(schedule_id, { schedule, runs: [] });
    if (!existing && suggested) this.#usedSuggestions.add(`${suggested.run}:${suggested.index}`);
    this.#changed(schedule_id);
    return { kind: "schedule_saved", schedule_id };
  }

  async #runNow(detail: ScheduleDetail, now: number): Promise<CommandResult> {
    const { schedule } = detail;
    const id = schedule.schedule_id;
    if (active(schedule.last_run) || this.#starting.has(id)) throw fail("conflict", "The previous run of this schedule is still active.");
    const project = this.#checkWork(schedule);
    // A scheduled run never resumes a paused Next up.
    if (this.host.talk.queue(project.project_id).paused)
      throw fail("conflict", `Next up in ${project.name} is paused, so Ophio didn’t start this run. Resume Next up there, then Run now.`);
    const work: ScheduledWork = schedule.work;
    const github = this.host.github.project(project.project_id);
    const repo = work.pull_request && github.settings.mode !== "off" ? github.repo : undefined;
    // The host names a fresh branch for each occurrence, using the day in UTC.
    const slug = schedule.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-/, "").slice(0, 48).replace(/-$/, "") || "task";
    const branch = repo ? { name: `${github.settings.branch_prefix}${slug}-${new Date(now).toISOString().slice(0, 10)}-${uuidv7(now).slice(-6)}` } : undefined;
    // Like the computer, facts go to the run's first turn, not its request.
    const prompt = work.prompt;
    this.#starting.add(id);
    try {
      const result = await this.host.inside({ command: "create_task", project_id: project.project_id,
        kind: "coding", mode: work.mode, title: work.title, prompt, harness: work.harness,
        model: work.model ?? null, effort: work.effort ?? null, agent_chosen: true,
        launch_policy: work.launch_policy, access: work.access, browser: work.browser,
        ...(branch ? { branch, github: { type: "new_pr" } } : {}),
        bundle: null, target_id: null, mission: null,
        placement: work.mode === "work" && project.active_writer
          ? { mode: "queue", position: null, authorization: "auto_start" } : { mode: "start_now" },
      });
      if (result?.kind !== "task_created") throw fail("internal", "The simulator couldn't start the scheduled task.");
      // Ophio, not the person, started it: Repeat leaves its instructions empty.
      const made = this.host.tasks.find(task => task.task_id === result.task_id);
      if (made) delete made.instructions_from_person;
      if (made?.github && repo && branch) {
        this.host.touchTask(made.task_id, { github: { ...made.github, repo: `${repo.owner}/${repo.name}`,
          scheduled: { default_branch: repo.default_branch, start: DEPENDENCIES_START, saved: [] },
        } });
      }
      if (this.#details.get(id) === detail) {
        const run_id = made?.current_run ?? undefined;
        const run: ScheduleRun = { due_at: now, fired_at: now, manual: true, task_id: result.task_id, run_id, outcome: "running" };
        detail.runs = [run, ...detail.runs].slice(0, MAX_HISTORY);
        this.#record(detail, run, now);
      }
      return result;
    } finally {
      this.#starting.delete(id);
    }
  }

  #record({ schedule }: ScheduleDetail, run: ScheduleRun, now: number) {
    schedule.last_run = run;
    if (run.task_id && run.run_id) this.#scheduledRuns.set(run.run_id, run.task_id);
    if (run.outcome === "succeeded") schedule.failures_in_a_row = 0;
    else if (failed(run)) {
      schedule.failures_in_a_row++;
      if (!schedule.paused && schedule.failures_in_a_row >= 3) {
        schedule.paused = true;
        schedule.pause_reason = "Paused after three runs in a row did not finish successfully.";
        delete schedule.next_run_at;
      }
    }
    schedule.updated_at = now;
    this.#changed(schedule.schedule_id);
  }
}
