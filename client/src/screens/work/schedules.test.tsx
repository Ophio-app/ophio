// SPDX-License-Identifier: Apache-2.0
import { showFull } from "../../dev/sim/showFull";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { SCHEDULES_FEATURE, scheduleTime } from "../../app/schedules";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { CommandError, HostSession } from "../../host/session";
import type { ScheduledBranch } from "../../protocol/types";
import { Shell } from "../../shell/Shell";
import { CLEANUP_ACTIONS_FEATURE } from "./CleanupReview";

let app: App;
async function ready() {
  for (let i = 0; i < 2; i++) await act(async () => {
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(750);
  });
}

beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  app.ui.selectProject(ids.pTide); app.ui.selectTab("work");
  session.start(); await ready();
});

afterEach(() => {
  cleanup(); app.session.stop(); app.ui.retire(); window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

async function work() {
  render(<AppProvider app={app}><Shell /></AppProvider>);
  await ready();
  fireEvent.click(screen.getByRole("radio", { name: /^Open/ }));
}
const row = () => screen.getByRole("button", { name: /^Scheduled\b/ });
const daily = /^Daily project health check\b/;
const weekdays = /^Weekday retry-test follow-up\b/;
const paused = /^Nightly notes index check\b/;
const current = () => app.ui.get().stacks.work.at(-1);

async function list() {
  await work();
  fireEvent.click(row()); await ready();
}
async function detail(name = daily) {
  await list();
  fireEvent.click(screen.getByRole("button", { name })); await ready();
}

async function completedReceipt(name: RegExp) {
  await detail(name);
  const recent = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(recent.getByRole("button", { name: /^Done/ }));
  await ready();
}
const cleanupReceipt = () => completedReceipt(/^Nightly Clean-up\b/);
const dependencies = /^Dependency updates\b/;
const dependencyReceipt = () => completedReceipt(dependencies);
const savedHeading = () => screen.queryByRole("heading", { name: "Saved on this computer" });
function expectSavedBranch(branch: string, commits: number) {
  const saved = within(screen.getByRole("heading", { name: "Saved on this computer" }).closest("section")!);
  const line = saved.getByText(branch, { selector: "code" }).parentElement!.textContent;
  expect(line).toBe(`This run saved ${commits} ${commits === 1 ? "commit" : "commits"} on the branch ${branch} on this computer. Øphio uploaded nothing for this run.`);
}

function shownDependencyRun() {
  const receipt = current();
  if (receipt?.screen !== "receipt" || !receipt.runId) throw new Error("Expected a run receipt");
  return { taskId: receipt.taskId, runId: receipt.runId };
}

it("shows saved commits and the local fallback only for the matching run, including a continuation", async () => {
  await dependencyReceipt();
  const { taskId, runId } = shownDependencyRun();
  const laterId = "0192f7a1-0000-7000-8000-00000000e029";
  const note = "GitHub couldn’t be reached, so the run started from the default branch on this computer.";
  function setBranch(change: (branch: ScheduledBranch) => ScheduledBranch) {
    act(() => app.session.state.set(s => {
      const task = s.tasks[taskId]!;
      const github = task.github!;
      return { ...s, tasks: { ...s.tasks, [taskId]: { ...task, github: { ...github, scheduled: change(github.scheduled!) } } } };
    }));
  }
  act(() => app.session.state.set(s => {
    const first = structuredClone(s.runs[runId]!);
    first.outcome!.report!.scheduled!.nothing_new = true;
    first.outcome!.report!.new_work = [];
    const later = { ...structuredClone(first), run_id: laterId, admitted_at: first.admitted_at + 60_000 };
    delete later.outcome!.report!.scheduled;
    return { ...s, tasks: { ...s.tasks, [taskId]: { ...s.tasks[taskId]!, current_run: laterId } },
      runs: { ...s.runs, [runId]: first, [laterId]: later } };
  }));
  const firstSave = app.session.state.get().tasks[taskId]!.github!.scheduled!.saved![0]!;
  const { branch } = firstSave;
  const laterSave = { run_id: laterId, branch, commits: 1 };
  setBranch(scheduled => ({ ...scheduled, local: true, saved: [laterSave] }));
  expect(screen.getByRole("heading", { name: "Nothing new" })).toBeTruthy();
  expect(savedHeading()).toBeNull();
  expect(screen.queryByText(note)).toBeNull();

  setBranch(scheduled => ({ ...scheduled, saved: [firstSave, laterSave] }));
  expect(savedHeading()?.closest(".scheduled-summary")).toBeTruthy();
  expectSavedBranch(branch, 2);
  expect(screen.getByText(note)).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Nothing new" })).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: /^Choose a run:/ }));
  fireEvent.click(screen.getByRole("button", { name: /^Run 2, Work, .*latest$/ }));
  expect(savedHeading()?.closest(".scheduled-summary")).toBeNull();
  expectSavedBranch(branch, 1);
});

it("shows saved commits when a receipt with no structured report is opened from Tasks", async () => {
  const state = app.session.state.get();
  const task = Object.values(state.tasks).find(t => t.title === "Dependency updates")!;
  const runId = task.current_run!;
  const saved = task.github!.scheduled!.saved![0]!;
  const run = structuredClone(state.runs[runId]!);
  delete run.outcome!.report!.scheduled;
  act(() => app.session.state.set(s => ({ ...s, runs: { ...s.runs, [runId]: run } })));

  await work();
  fireEvent.click(screen.getByRole("radio", { name: /^Finished/ }));
  fireEvent.click(screen.getByRole("button", { name: /^Dependency updates/ }));
  await ready();
  expect(current()).toMatchObject({ screen: "receipt", taskId: task.task_id, taskEntry: true });
  expect(savedHeading()?.closest(".scheduled-summary")).toBeNull();
  expectSavedBranch(saved.branch, saved.commits);
});

it("gives Run now its own branch and shows its saved commits even without a structured summary", async () => {
  const sim = window.__sim!;
  sim.host.projects = sim.host.projects.map(project => project.project_id === ids.pTide
    ? { ...project, active_writer: null } : project);
  // Keep the new run in progress long enough to check the branch before it saves anything.
  sim.pace(3);
  await detail(dependencies);
  const before = app.session.state.get().tasks;
  const day = new Date().toISOString().slice(0, 10);
  fireEvent.click(screen.getByRole("button", { name: "Run now" }));
  await ready();
  const task = Object.values(app.session.state.get().tasks).find(t => t.title === "Dependency updates" && !before[t.task_id])!;
  const branch = task.branch!.name;
  expect(branch).toMatch(new RegExp(`^ophio/dependency-updates-${day}-[a-f0-9]{6}$`));
  expect(task.github).toMatchObject({ link: { type: "new_pr" }, scheduled: {
    default_branch: "main", start: expect.stringMatching(/^[a-f0-9]{40}$/), saved: [],
  } });
  const runId = task.current_run!;
  expect(runId).toBeTruthy();

  await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
  const finished = app.session.state.get();
  expect(finished.runs[runId]).toMatchObject({ state: "completed" });
  expect(finished.runs[runId]?.outcome?.report?.scheduled).toBeUndefined();
  expect(finished.tasks[task.task_id]?.github?.scheduled?.saved).toEqual([{ run_id: runId, branch, commits: 2 }]);
  const recent = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(recent.getByRole("button", { name: /^Done.*Started manually/ }));
  await ready();
  expect(current()).toMatchObject({ screen: "receipt", taskId: task.task_id, runId, fromSchedule: true });
  expectSavedBranch(branch, 2);
});

it("starts the draft pull request suggestion as a new task from the scheduled receipt", async () => {
  await dependencyReceipt();
  const { taskId, runId } = shownDependencyRun();
  const suggestions = app.session.state.get().runs[runId]!.outcome!.report!.new_work;
  expect(suggestions).toHaveLength(1);
  const suggested = suggestions[0]!;
  const section = within(screen.getByRole("heading", { name: "Suggested follow-ups" }).closest("section")!);
  expect(section.getByRole("heading", { name: /^1\.\s*Open a draft pull request$/ })).toBeTruthy();
  expect(section.getByText((_, el) => el?.tagName === "P" && el.textContent === suggested.brief.replaceAll("`", ""))).toBeTruthy();
  expect(section.queryByRole("button", { name: /Start all|Do it here/ })).toBeNull();
  const send = vi.spyOn(app.session, "command");
  fireEvent.click(section.getByRole("button", { name: "Start" }));
  await ready();
  expect(send.mock.calls.flatMap(([body]) => body.command === "create_task" ? [body] : [])).toEqual([
    expect.objectContaining({ command: "create_task", project_id: ids.pTide, mode: "work",
      title: suggested.title, prompt: suggested.brief, origin: { chat: taskId, run: runId, index: 0 } }),
  ]);
});

it("reviews one batch and uses the computer's mixed results without claiming unconfirmed removals", async () => {
  await cleanupReceipt();
  expect(screen.getByText("Removed automatically", { exact: false })).toBeTruthy();
  const left = within(screen.getByRole("heading", { name: "Left alone" }).closest("section")!);
  expect(left.getByText("Save this work first")).toBeTruthy();
  expect(left.getByText(/Ophio does not remove whole worktrees/)).toBeTruthy();
  expect(left.queryByRole("button")).toBeNull();
  const host = window.__sim!.host;
  const execute = host.command.bind(host);
  vi.spyOn(host, "command").mockImplementation(async (envelope, grants) => {
    if (envelope.body.command === "approve_cleanup") await new Promise<void>(resolve => setTimeout(resolve, 250));
    return execute(envelope, grants);
  });
  const send = vi.spyOn(app.session, "command");
  fireEvent.click(screen.getByRole("button", { name: "Remove 2 items" }));
  const pending = screen.getByRole("button", { name: "Removing items…" });
  expect(pending).toHaveProperty("disabled", true);
  expect(pending.getAttribute("aria-busy")).toBe("true");
  fireEvent.click(pending);
  expect(screen.queryByText("Skipped", { exact: true })).toBeNull();
  expect(send.mock.calls.filter(([body]) => body.command === "approve_cleanup").map(([body]) => body)).toEqual([
    { command: "approve_cleanup", run_id: "0192f7a1-0000-7000-8000-00000000e023", candidate_ids: ["cleanup-build", "cleanup-old-build"] },
  ]);
  await ready();
  expect(screen.getByText("Ophio removed 2 items and skipped 1 item.")).toBeTruthy();
  expect(screen.getByText("This build folder is now in use.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Remov/ })).toBeNull();
  act(() => app.ui.back());
  await ready();
  fireEvent.click(within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!).getByRole("button", { name: /^Done/ }));
  await ready();
  expect(screen.getByText("Ophio removed 2 items and skipped 1 item.")).toBeTruthy();
});

it("reads the recorded results if the cleanup receipt arrives before its run update", async () => {
  await cleanupReceipt();
  const route = current();
  if (route?.screen !== "receipt" || !route.runId) throw new Error("Expected the run receipt");
  const run = structuredClone(app.session.state.get().runs[route.runId]!);
  const review = run.outcome?.report?.scheduled?.cleanup;
  if (!review) throw new Error("Expected a Clean-up review");
  review.results.push(
    { id: "cleanup-build", status: "removed", bytes: 768 * 1024 ** 2, reason: null },
    { id: "cleanup-old-build", status: "skipped", bytes: null, reason: "This build folder is now in use." },
  );
  const read = vi.spyOn(app.session, "loadRun").mockResolvedValue(run);
  vi.spyOn(app.session, "command").mockResolvedValue({ command_id: "batch", status: "accepted", seq: 1, result: null, error: null });
  fireEvent.click(screen.getByRole("button", { name: "Remove 2 items" }));
  await ready();
  expect(read).toHaveBeenCalledWith(run.run_id);
  expect(screen.getByText("Ophio removed 2 items and skipped 1 item.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Remov/ })).toBeNull();
});

it.each(["no Manage grant", "older computer"])("keeps item detail and removal off the receipt for %s", async restriction => {
  await cleanupReceipt();
  const send = vi.spyOn(app.session, "command");
  act(() => app.session.state.set(s => restriction === "no Manage grant" ? { ...s, grants: { ...s.grants!, admin: false } }
    : { ...s, capabilities: { ...s.capabilities!, features: s.capabilities!.features.filter(f => f !== CLEANUP_ACTIONS_FEATURE) } }));
  expect(screen.getByText("Removed the temporary folder from a finished task.")).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Clean-up review" })).toBeNull();
  expect(screen.queryByText(/\/home\/sam\//)).toBeNull();
  expect(screen.queryByRole("button", { name: /^Remove/ })).toBeNull();
  expect(send.mock.calls.some(([body]) => body.command === "approve_cleanup")).toBe(false);
});

it("shows aggregate results but no locations when another phone approves the batch", async () => {
  const sim = window.__sim!;
  sim.permissions({ admin: false, approvals: false });
  await ready();
  await cleanupReceipt();
  const route = current();
  if (route?.screen !== "receipt" || !route.runId) throw new Error("Expected the run receipt");
  const runId = route.runId;
  await act(async () => {
    const result = await sim.host.command({ command_id: "another-phone-cleanup", issued_at: Date.now(), expires_at: null, expected_revision: null,
      body: { command: "approve_cleanup", run_id: runId, candidate_ids: ["cleanup-build", "cleanup-old-build"] } });
    expect(result.status).toBe("accepted");
  });
  await ready();
  expect(screen.getByText(/Removed 1 project item after approval/)).toBeTruthy();
  expect(screen.getByText(/Skipped 1 project item/)).toBeTruthy();
  expect(app.session.state.get().runs[runId]?.outcome?.report?.scheduled?.cleanup).toBeUndefined();
  expect(screen.queryByText(/\/home\/sam\//)).toBeNull();
  expect(screen.queryByRole("button", { name: /^Remove/ })).toBeNull();
});

it("lets a Manage device without the approvals grant read the review but not approve it", async () => {
  await cleanupReceipt();
  act(() => app.session.state.set(s => ({ ...s, grants: { ...s.grants!, approvals: false } })));
  expect(screen.getByRole("heading", { name: "Clean-up review" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /^Remove/ })).toBeNull();
});

it("hides the Scheduled row and sends no schedule read to an older computer", async () => {
  act(() => app.session.state.set(s => ({ ...s, capabilities: s.capabilities && {
    ...s.capabilities, features: s.capabilities.features.filter(f => f !== SCHEDULES_FEATURE),
  } })));
  const ask = vi.spyOn(app.session, "query");
  await work();
  expect(screen.queryByRole("button", { name: /^Scheduled\b/ })).toBeNull();
  expect(ask.mock.calls.some(([q]) => q.kind === "schedules")).toBe(false);
});

it("puts Scheduled beside Next up and shows a healthy, a waiting and a paused schedule", async () => {
  await list();
  expect(screen.getByRole("heading", { name: "Scheduled" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "New schedule" })).toBeTruthy();
  expect(screen.getByRole("button", { name: daily }).textContent).toMatch(/Every day at 8:00.*Next run.*Last run: Done/);
  expect(screen.getByRole("button", { name: weekdays }).textContent).toMatch(/Weekdays at 9:00.*Waiting for you/);
  expect(screen.getByRole("button", { name: paused }).textContent).toContain("Paused");
});

it("shows the project, prompt, host time zone and waiting run, and opens its Receipt", async () => {
  await detail(weekdays);
  expect(screen.getByRole("heading", { name: "Weekday retry-test follow-up" })).toBeTruthy();
  expect(screen.getByText(/Investigate the flaky retry test/)).toBeTruthy();
  expect(screen.getAllByText("tidewater-api").length).toBeGreaterThan(0);
  expect(screen.getByText(/only while it’s awake\. Times are in its time zone \(UTC\)/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Run now" })).toHaveProperty("disabled", true);
  expect(screen.getByText("Waiting for approval to run the retry tests one at a time.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Waiting for you/ }));
  expect(current()).toMatchObject({ screen: "receipt", taskId: ids.tFlaky });
});

it("explains why the computer paused a schedule and keeps the failed runs visible", async () => {
  await detail(paused);
  expect(screen.getByText("Paused after three runs in a row did not finish successfully.")).toBeTruthy();
  const runs = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  expect(runs.getByText("Stopped because nobody answered within 4 hours")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Resume" })).toBeTruthy();
});

it("opens the exact quiet occurrence with details and a single reply field", async () => {
  await detail();
  const runs = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(runs.getAllByRole("button", { name: /^Done/ })[1]!);
  await ready();
  expect(current()).toMatchObject({ screen: "receipt", fromSchedule: true, runId: expect.any(String) });
  expect(screen.getByRole("heading", { name: "Nothing new" })).toBeTruthy();
  expect(screen.queryByRole("heading", { name: "Suggested follow-ups" })).toBeNull();
  expect(screen.getByRole("textbox", { name: "Reply in Chat" })).toBeTruthy();
  expect(screen.queryByText("Run details")).toBeNull();
  showFull();
  expect(screen.getByText("Run details").closest("details")!.open).toBe(false);
});

it("shows findings, actions and questions in order, and leaves follow-ups unsent when replying", async () => {
  await detail();
  const runs = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(runs.getAllByRole("button", { name: /^Done/ })[0]!);
  await ready();
  const originalReceipt = current();
  const summary = screen.getByRole("heading", { name: "One failing check needs a closer look" }).closest(".scheduled-summary")! as HTMLElement;
  expect(within(summary).getAllByRole("heading", { level: 2 })[0]?.textContent).toBe("Needs you");
  showFull();
  const headings = within(summary).getAllByRole("heading", { level: 2 }).map(h => h.textContent);
  expect(headings).toEqual(["What it found", "What it did", "Needs you"]);
  expect(screen.getByRole("heading", { name: "Suggested follow-ups" })).toBeTruthy();
  expect(screen.getByRole("heading", { name: /^1\.\s*Trace the retry-test timeout$/ })).toBeTruthy();
  expect(screen.getByRole("heading", { name: /^2\.\s*Add timing to the retry test$/ })).toBeTruthy();
  expect(screen.queryByRole("button", { name: /Start all|Do it here/ })).toBeNull();
  const send = vi.spyOn(app.session, "command");
  fireEvent.change(screen.getByRole("textbox", { name: "Reply in Chat" }), { target: { value: "Why did the retry test fail?" } });
  fireEvent.click(screen.getByRole("button", { name: "Send reply" }));
  await ready();
  const calls = send.mock.calls.flatMap(([body]) => body.command === "reply_to_scheduled_run" || body.command === "create_task" ? [body] : []);
  expect(calls).toEqual([expect.objectContaining({ command: "reply_to_scheduled_run", text: "Why did the retry test fail?" })]);
  expect(app.ui.get().tab).toBe("talk");
  await ready();
  expect(screen.getByText("Why did the retry test fail?")).toBeTruthy();
  act(() => { app.ui.back(); });
  await ready();
  expect(current()).toEqual(originalReceipt);
  expect(screen.getByRole("heading", { name: "One failing check needs a closer look" })).toBeTruthy();
});

it.each([[0, false], [1, true]])("shows failed steps on a scheduled receipt that needs a look, and folds them on a quiet one (run %i)", async (index, folded) => {
  await detail();
  const runs = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(runs.getAllByRole("button", { name: /^Done/ })[index]!);
  await ready();
  const route = current();
  const runId = route?.screen === "receipt" ? route.runId! : "";
  const struggle = { failed_calls: 3, failures: [{ label: "Run the retry test", count: 3 }] };
  await act(async () => app.session.state.set(s => ({ ...s, runs: { ...s.runs,
    [runId]: { ...s.runs[runId]!, outcome: { ...s.runs[runId]!.outcome!, struggle } } } })));
  showFull();
  const line = screen.getByText(/3 steps failed along the way/).closest("details.run-struggle")!;
  expect(line.parentElement!.closest("details.scheduled-summary__details") !== null).toBe(folded);
});

it("marks only the tapped scheduled suggestion as starting while the computer answers", async () => {
  await detail();
  const runs = within(screen.getByRole("heading", { name: "Recent runs" }).closest("section")!);
  fireEvent.click(runs.getAllByRole("button", { name: /^Done/ })[0]!);
  await ready();
  const start = screen.getAllByRole("button", { name: "Start" })[0]!;
  const send = vi.spyOn(app.session, "command");
  fireEvent.click(start);
  const first = screen.getByRole("heading", { name: /^1\.\s*Trace the retry-test timeout$/ }).closest(".work-card-item")!;
  const second = screen.getByRole("heading", { name: /^2\.\s*Add timing to the retry test$/ }).closest(".work-card-item")!;
  expect(first.querySelector('[data-status="starting"] .visually-hidden')?.textContent).toBe("Starting");
  expect(second.querySelector('[data-status="starting"]')).toBeNull();
  await ready();
  expect(send.mock.calls.flatMap(([body]) => body.command === "create_task" ? [body.origin] : [])).toEqual([expect.objectContaining({ index: 0 })]);
  expect(screen.getByRole("heading", { name: /^2\.\s*Add timing to the retry test$/ })).toBeTruthy();
});

it("says on an active schedule that its times are skipped while its project’s Next up is paused", async () => {
  await detail(daily);
  const notice = () => screen.queryByText((_, el) => !!el?.classList.contains("notice__body")
    && el.textContent === "Next up in tidewater-api is paused, so this schedule’s times are skipped until you resume it there.");
  expect(app.session.state.get().queues[ids.pTide]?.paused).toBe(false);
  expect(notice()).toBeNull();
  await act(async () => app.session.state.set(s => ({ ...s, queues: { ...s.queues, [ids.pTide]: { ...s.queues[ids.pTide]!, paused: true } } })));
  expect(notice()).toBeTruthy();
});

it("resumes a paused Next up from the notice at once, and puts the notice back if the computer refuses", async () => {
  await detail(daily);
  const queue = app.session.state.get().queues[ids.pTide]!;
  const pausing = app.session.command({ command: "queue_pause", project_id: ids.pTide }, { label: "Pause queue", expectedRevision: queue.revision });
  await ready(); await pausing;
  const notice = () => screen.queryByText((_, el) => !!el?.classList.contains("notice__body")
    && el.textContent === "Next up in tidewater-api is paused, so this schedule’s times are skipped until you resume it there.");
  expect(notice()).toBeTruthy();
  // Next up's own card, lower down, has the same button.
  const resume = () => within(notice()!.closest<HTMLElement>(".notice")!).getByRole("button", { name: "Resume Next up" });
  const refused = refuse();
  fireEvent.click(resume());
  expect(notice()).toBeNull();
  expect(refused.mock.calls.at(-1)?.[0]).toEqual({ command: "queue_resume", project_id: ids.pTide });
  await ready(); stopped();
  expect(app.session.state.get().queues[ids.pTide]?.paused).toBe(true);
  expect(notice()).toBeTruthy();
  refused.mockRestore();
  fireEvent.click(resume());
  expect(notice()).toBeNull();
  await ready();
  expect(app.session.state.base().queues[ids.pTide]?.paused).toBe(false);
  expect(notice()).toBeNull();
});

function refuse() {
  return vi.spyOn(app.session, "command").mockImplementation(() => new Promise((_, reject) => {
    setTimeout(() => reject(new CommandError({ code: "conflict", message: "This schedule changed on the computer." }, null)), 400);
  }));
}
function stopped() {
  const note = screen.getByText(/This schedule changed on the computer/).closest<HTMLElement>(".toast")!;
  expect(note.className).toContain("toast--stop");
  fireEvent.click(within(note).getByRole("button", { name: "Dismiss" }));
}

it("pauses and resumes immediately, settles on success, and restores state on refusal", async () => {
  await detail();
  fireEvent.click(screen.getByRole("button", { name: "Pause" }));
  expect(screen.getByRole("button", { name: "Resume" })).toHaveProperty("disabled", true);
  await ready();
  expect(screen.getByRole("button", { name: "Resume" })).toHaveProperty("disabled", false);
  const refused = refuse();
  fireEvent.click(screen.getByRole("button", { name: "Resume" }));
  expect(screen.getByRole("button", { name: "Pause" })).toHaveProperty("disabled", true);
  await ready(); stopped();
  expect(screen.getByRole("button", { name: "Resume" })).toHaveProperty("disabled", false);
  refused.mockRestore();
  fireEvent.click(screen.getByRole("button", { name: "Resume" })); await ready();
  expect(screen.getByRole("button", { name: "Pause" })).toHaveProperty("disabled", false);
});

it("shows Run now in the history immediately and removes it on refusal", async () => {
  await detail();
  const refused = refuse();
  fireEvent.click(screen.getByRole("button", { name: "Run now" }));
  expect(screen.getByText("Started manually", { exact: false })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Run now" })).toHaveProperty("disabled", true);
  await ready(); stopped();
  expect(screen.queryByText("Started manually", { exact: false })).toBeNull();
  expect(screen.getByRole("button", { name: "Run now" })).toHaveProperty("disabled", false);
  refused.mockRestore();
  fireEvent.click(screen.getByRole("button", { name: "Run now" }));
  await ready();
  expect(screen.getByRole("button", { name: /Started manually/ })).toBeTruthy();
});

it("tells the person when Run now is waiting for Clean-up", async () => {
  await detail();
  const message = "This run is waiting for Clean-up to finish in its folder. You don’t need to tap Run now again.";
  vi.spyOn(app.session, "command").mockResolvedValueOnce({
    command_id: "held-start", status: "accepted", seq: null, error: null, result: { kind: "schedule_start_waiting", message },
  });
  fireEvent.click(screen.getByRole("button", { name: "Run now" }));
  await ready();
  expect(within(screen.getByRole("region", { name: "Notifications" })).getByText(message)).toBeTruthy();
  expect(screen.queryByText("Started manually", { exact: false })).toBeNull();
});

it("removes a schedule at once, restores it if refused, then leaves the detail if accepted", async () => {
  await detail();
  const remove = () => {
    fireEvent.click(screen.getByRole("button", { name: "Delete schedule" }));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Delete schedule" }));
  };
  const refused = refuse();
  remove();
  expect(screen.getByText("Deleting schedule…")).toBeTruthy();
  expect(screen.queryByRole("heading", { name: daily })).toBeNull();
  await ready(); stopped();
  expect(screen.getByRole("heading", { name: daily })).toBeTruthy();
  refused.mockRestore();
  remove(); await ready();
  expect(current()).toEqual({ screen: "schedules" });
  expect(screen.queryByRole("button", { name: daily })).toBeNull();
});

it("uses the computer’s calendar day when the phone and computer cross midnight at different times", () => {
  const now = Date.parse("2026-11-21T05:00:00Z");
  const then = Date.parse("2026-11-21T09:00:00Z");
  expect(scheduleTime(then, "America/Los_Angeles", now)).toMatch(/^tomorrow at /);
  expect(scheduleTime(then, "UTC", now)).toMatch(/^today at /);
});

it("refreshes both the detail and the Tasks row when the computer changes a schedule", async () => {
  await detail();
  const route = current();
  if (route?.screen !== "schedule_detail") throw new Error("Expected the schedule detail");
  const query = vi.spyOn(app.session, "query");
  await act(async () => {
    await window.__sim!.host.schedules.act({ action: "set_paused", schedule_id: route.scheduleId, paused: true },
      null, app.session.state.base().grants!);
  });
  await ready();
  expect(query).toHaveBeenCalledWith({ kind: "schedule", schedule_id: route.scheduleId });
  expect(query).toHaveBeenCalledWith({ kind: "schedules" });
  expect(screen.getByRole("button", { name: "Resume" })).toBeTruthy();
});

it("allows reading schedules but does not offer changes without Approvals permission", async () => {
  act(() => app.session.state.set(s => ({ ...s, grants: s.grants && { ...s.grants, approvals: false } })));
  await list();
  expect(screen.getByRole("button", { name: daily })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "New schedule" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: daily })); await ready();
  expect(screen.getByRole("button", { name: "Run now" })).toHaveProperty("disabled", true);
  expect(screen.queryByRole("button", { name: "Edit schedule" })).toBeNull();
});
