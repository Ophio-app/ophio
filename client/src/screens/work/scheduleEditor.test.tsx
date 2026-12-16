// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, useUi, type App } from "../../app/context";
import { UiStore, type Route } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { ScheduleDraft, ScheduleTarget } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { useRepeatSchedule } from "./RepeatSchedule";
import { buildScheduleDraft } from "../../app/scheduleDraft";
import ScheduleEditor, { readScheduleTiming, scheduleCron } from "./ScheduleEditor";

vi.mock("./RepeatSchedule", () => ({ useRepeatSchedule: vi.fn() }));

let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const draft: ScheduleDraft = {
  name: "Read checks", target: { kind: "project", project_id: ids.pTide }, cron: "0 8 * * *", from_task: ids.tFlaky,
  work: { title: "Read checks", prompt: "Summarize the checks.", harness: "claude_code", mode: "ask", browser: false },
};
const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const save = () => screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });

function Front() {
  const tab = useUi((s) => s.tab);
  const stack = useUi((s) => s.stacks[tab]);
  const route = stack.at(-1);
  return route?.screen === "schedule_editor" ? <RouteProvider value={{ tab, route, depth: stack.length - 1, active: true }}>
    <ScheduleEditor route={route} />
  </RouteProvider> : null;
}

function open(editor: Extract<Route, { screen: "schedule_editor" }>, from: Route = { screen: "schedules" }) {
  app.ui.push(from, "work"); app.ui.push(editor);
  render(<AppProvider app={app}><Front /></AppProvider>);
}

beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear();
  vi.mocked(useRepeatSchedule).mockReturnValue({ draft: undefined, error: null });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), computerServices: false,
    switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: vi.fn() };
  session.start(); await advance(900);
});

afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});

it.each([
  ["0 8 * * *", "daily"], ["0 9 * * 1-5", "weekdays"], ["0 9 * * 1", "monday"],
  ["0 */6 * * *", "sixHours"], ["15 */3 * * MON", "custom"],
])("recognizes and round-trips %s as %s", (cron, preset) => {
  const timing = readScheduleTiming(cron);
  expect(timing.preset).toBe(preset);
  expect(scheduleCron(timing)).toBe(cron);
});

it("builds the draft with source settings, revision identity and optional template metadata", () => {
  const source: ScheduleDraft = { ...draft, schedule_id: "existing", work: { ...draft.work, launch_policy: "standard",
    access: { read: [ids.pTide], write: [], whole_read: false, whole_write: false, internet: true, local_network: false } } };
  const template = { template_id: "check", version: 3 };
  expect(buildScheduleDraft({ ...source, name: " New name " }, source, template)).toEqual({ ...source, name: "New name", template });
});

it("keeps pull request behavior only for Work in one project", () => {
  const work = { ...draft.work, mode: "work" } as const;
  const source: ScheduleDraft = { ...draft, work: { ...work, pull_request: true } };
  expect(buildScheduleDraft({ ...draft, work }, source).work.pull_request).toBe(true);
  for (const mode of ["ask", "plan"] as const) {
    expect(buildScheduleDraft({ ...draft, work: { ...work, mode, pull_request: true } }, source).work).not.toHaveProperty("pull_request");
  }
  const otherTargets: ScheduleTarget[] = [{ kind: "computer" }, { kind: "projects", project_ids: [ids.pTide] }];
  for (const target of otherTargets) {
    expect(buildScheduleDraft({ ...draft, work: source.work, target }, source).work).not.toHaveProperty("pull_request");
  }
});

it("previews presets, debounces custom timing and saves only after the latest valid preview", async () => {
  const query = vi.spyOn(app.session, "query");
  open({ screen: "schedule_editor", projectId: ids.pTide });
  await advance();
  change("Schedule name", "Check build notes");
  change("Instructions for each run", "Summarize the build notes.");
  change("Coding tool", "claude_code");
  expect(save().disabled).toBe(false);
  expect(within(screen.getByLabelText("Repeat")).getAllByRole("option").map((o) => o.textContent)).toEqual([
    "Every day at 8:00", "Weekdays at 9:00", "Every Monday at 9:00", "Every 6 hours", "Custom",
  ]);
  change("Repeat", "monday");
  expect(save().disabled).toBe(true);
  await advance();
  expect(query).toHaveBeenCalledWith({ kind: "schedule_preview", cron: "0 9 * * 1" });
  expect(save().disabled).toBe(false);

  change("Repeat", "custom"); change("Cron line", "bad");
  await advance(299);
  expect(query).not.toHaveBeenCalledWith({ kind: "schedule_preview", cron: "bad" });
  expect(save().disabled).toBe(true);
  await advance(601);
  expect(screen.getByText(/five fields/)).toBeTruthy();
  expect(save().disabled).toBe(true);
  change("Cron line", "10 6 * * MON,FRI");
  expect(save().disabled).toBe(true);
  await advance();
  expect(within(screen.getByRole("list", { name: "Next runs" })).getAllByRole("listitem")).toHaveLength(3);
  fireEvent.click(save());
  await advance();
  expect(app.ui.route()).toMatchObject({ screen: "schedule_detail", scheduleId: expect.any(String) });
  app.ui.back();
  expect(app.ui.route()).toEqual({ screen: "schedules" });
});

it("explains a refused prefilled tool and waits for an explicit replacement", async () => {
  // A computer from before Google's December 2026 terms refuses Antigravity
  // on a Google sign-in for schedules.
  const sim = window.__sim!.host.host.capabilities;
  sim.features = sim.features.filter((f) => f !== "antigravity_unattended_v1");
  vi.mocked(useRepeatSchedule).mockImplementation((taskId) => ({
    draft: taskId ? { ...draft, work: { ...draft.work, harness: "antigravity", mode: "work" } } : undefined, error: null,
  }));
  const command = vi.spyOn(app.session, "command");
  open({ screen: "schedule_editor", fromTaskId: ids.tFlaky }, { screen: "receipt", taskId: ids.tFlaky });
  await advance();
  const picker = screen.getByLabelText<HTMLSelectElement>("Coding tool");
  expect(picker.value).toBe("");
  expect(within(picker).queryByRole("option", { name: /Antigravity/ })).toBeNull();
  expect(screen.getByText(/Google sign-in/)).toBeTruthy();
  expect(save().disabled).toBe(true);
  expect(command).not.toHaveBeenCalled();
  change("Coding tool", "claude_code");
  fireEvent.click(save());
  await advance();
  expect(command).toHaveBeenCalledWith(expect.objectContaining({ action: { action: "save", schedule: expect.objectContaining({
    from_task: ids.tFlaky, work: expect.objectContaining({ harness: "claude_code", browser: false }),
  }) } }), expect.anything());
  expect(app.ui.route().screen).toBe("schedule_detail");
  app.ui.back();
  expect(app.ui.route()).toEqual({ screen: "receipt", taskId: ids.tFlaky });
});

it("opens Repeat with empty instructions and the reason when Ophio wrote the task", async () => {
  const note = "Ophio started this task, so write the instructions you want repeated.";
  vi.mocked(useRepeatSchedule).mockImplementation(taskId => ({
    draft: taskId ? { ...draft, work: { ...draft.work, prompt: "" } } : undefined, error: null, note,
  }));
  open({ screen: "schedule_editor", fromTaskId: ids.tFlaky }, { screen: "receipt", taskId: ids.tFlaky });
  await advance();
  expect(screen.getByLabelText<HTMLTextAreaElement>("Instructions for each run").value).toBe("");
  expect(screen.getByText(note)).toBeTruthy();
  expect(screen.getByLabelText<HTMLInputElement>("Schedule name").value).toBe(draft.name);
  expect(save().disabled).toBe(true);
  change("Instructions for each run", "Summarize the checks.");
  expect(screen.queryByText(note)).toBeNull();
  expect(save().disabled).toBe(false);
});

it("resumes the chosen project's paused Next up from the editor's notice", async () => {
  const asked = app.session.query({ kind: "queue", project_id: ids.pTide });
  await advance();
  const { queue } = await asked;
  act(() => app.session.state.set((s) => ({ ...s, queues: { ...s.queues, [ids.pTide]: { ...queue, paused: true } } })));
  const send = vi.spyOn(app.session, "command");
  open({ screen: "schedule_editor", projectId: ids.pTide });
  await advance();
  expect(screen.getByText(/is paused, so this schedule’s times are skipped/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Resume Next up" }));
  expect(screen.queryByText(/is paused, so this schedule’s times are skipped/)).toBeNull();
  expect(send.mock.calls.at(-1)?.[0]).toEqual({ command: "queue_resume", project_id: ids.pTide });
  await advance();
  expect(app.session.state.base().queues[ids.pTide]?.paused).toBe(false);
});

it("edits at the loaded revision and returns to the existing detail", async () => {
  const scheduleId = "0192f7a1-0000-7000-8000-00000000e001";
  const detail = { screen: "schedule_detail", scheduleId } as const;
  const command = vi.spyOn(app.session, "command");
  open({ screen: "schedule_editor", scheduleId }, detail);
  await advance();
  change("Schedule name", "Morning project health check");
  fireEvent.click(save());
  await advance();
  expect(command).toHaveBeenCalledWith(expect.objectContaining({ action: { action: "save", schedule: expect.objectContaining({
    schedule_id: scheduleId, name: "Morning project health check", work: expect.objectContaining({ title: "Check project health" }),
  }) } }), expect.objectContaining({ expectedRevision: 1 }));
  expect(app.ui.route()).toBe(detail);
  app.ui.back();
  expect(app.ui.route().screen).not.toBe("schedule_detail");
});

it("does not drop the original task’s folder and network access to make a Work schedule save", async () => {
  const access = { read: [ids.pTide], write: [], whole_read: false, whole_write: false, internet: false, local_network: false };
  vi.mocked(useRepeatSchedule).mockImplementation(taskId => ({
    draft: taskId ? { ...draft, work: { ...draft.work, mode: "work", access } } : undefined, error: null,
  }));
  const command = vi.spyOn(app.session, "command");
  open({ screen: "schedule_editor", fromTaskId: ids.tFlaky }, { screen: "receipt", taskId: ids.tFlaky });
  await advance();
  expect(screen.getByText(/Only Ask can keep the original folder and network access/)).toBeTruthy();
  expect(save().disabled).toBe(true);
  expect(command).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("radio", { name: "Ask" }));
  expect(save().disabled).toBe(false);
  fireEvent.click(save()); await advance();
  expect(command).toHaveBeenCalledWith(expect.objectContaining({ action: { action: "save", schedule: expect.objectContaining({
    work: expect.objectContaining({ mode: "ask", access }),
  }) } }), expect.anything());
});
