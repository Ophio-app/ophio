// SPDX-License-Identifier: Apache-2.0
//
// A chat's schedule suggestions: a new one opens the schedule editor filled
// in and is set up only by its Save, once; a change applies with one tap
// only to the schedule as the agent saw it, and a stop asks once more.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CHAT_SCHEDULES_FEATURE } from "../../app/chatSchedules";
import { AppProvider, useUi, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { HostSession } from "../../host/session";
import type { Grants, ScheduleAction } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import ScheduleEditor from "../work/ScheduleEditor";
import { ScheduleDetails } from "../work/Schedules";
import { resetPath } from "./pathState";
import Talk from "./Talk";

let app: App;
const sim = () => window.__sim!.host;
const all = { tasks: true, approvals: true, admin: true } as unknown as Grants;
const tick = async (ms = 300) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

beforeEach(async () => {
  localStorage.clear(); resetPath(); vi.useFakeTimers();
  window.history.replaceState(null, "", "/?cards=1");
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  // A stop for the weekday follow-up, beside the two changes the scenario has.
  const run = sim().runs.find((r) => r.run_id === ids.rScheduleChange)!;
  run.outcome!.report!.new_work.push({ title: "Stop “Weekday retry-test follow-up”", mode: "ask", brief: "Delete it.",
    refused: "Update Øphio on your phone to set up schedules from a chat.",
    schedule: { action: "delete", schedule_id: "0192f7a1-0000-7000-8000-00000000e002", name: "Weekday retry-test follow-up", revision: 1, when: "Weekdays at 9:00" } });
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose();
  window.history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

/** The front screen: the chat, or the schedule editor its card opened. */
function Front() {
  const tab = useUi((s) => s.tab);
  const stack = useUi((s) => s.stacks[tab]);
  const route = stack.at(-1) ?? { screen: "talk" as const };
  return <RouteProvider value={{ tab, route, depth: Math.max(0, stack.length - 1), active: true }}>
    {route.screen === "schedule_editor" ? <ScheduleEditor route={route} /> : route.screen === "talk" ? <Talk route={route} />
      : route.screen === "schedule_detail" ? <ScheduleDetails route={route} /> : <p>Opened {route.screen}</p>}
  </RouteProvider>;
}

async function openChat(chat: string) {
  app.ui.selectProject(ids.pTide);
  app.ui.selectTask(ids.pTide, chat);
  render(<AppProvider app={app}><Front /></AppProvider>);
  await tick(600); await tick(600);
  seeConversation();
}
const card = (name: RegExp | string) => screen.getAllByRole("region", { name: /Suggested schedule/ })
  .find((c) => within(c).queryByText(name))!;
type Sent = { command: string; action?: ScheduleAction };
const scheduleCommands = (spy: { mock: { calls: unknown[][] } }) => spy.mock.calls.map((c) => c[0] as Sent)
  .filter((b) => b.command === "schedule");

it("says what a suggested schedule is, and sets it up only from the editor's Save, once", async () => {
  await openChat(ids.tScheduleNew);
  const c = card("Weekly dependency check");
  for (const words of [/Instructions written by this chat’s agent: “Check this project's dependencies/, "Every Monday at 9:00",
    /^In tidewater-api\./, /^Ask: answers from the project\. changes nothing\. It may use the internet\./i, /while it’s awake\. Nothing is set up until you save it\./]) {
    expect(within(c).getByText(words)).toBeTruthy();
  }
  const command = vi.spyOn(app.session, "command");
  act(() => within(c).getByRole("button", { name: "Review and save" }).click());
  await tick(600); await tick(600);
  // Nothing was sent: the editor is open, filled in, and says who wrote it.
  expect(scheduleCommands(command)).toHaveLength(0);
  expect(screen.getByText(/Suggested in/)).toBeTruthy();
  expect(screen.getByText("The chat’s agent wrote the name, the instructions and when it runs.")).toBeTruthy();
  expect(screen.getByLabelText<HTMLInputElement>("Schedule name").value).toBe("Weekly dependency check");
  expect(screen.getByLabelText<HTMLTextAreaElement>("Instructions for each run").value).toMatch(/^Check this project's dependencies/);
  expect(screen.getByText("Written by the chat’s agent.")).toBeTruthy();
  expect(screen.getByLabelText<HTMLSelectElement>("Repeat").value).toBe("monday");
  expect(screen.getByLabelText<HTMLSelectElement>("Project").value).toBe(ids.pTide);
  fireEvent.change(screen.getByLabelText("Instructions for each run"), { target: { value: "Check the dependencies. Don't change files." } });
  expect(screen.getByText("Written by the chat’s agent, with your changes.")).toBeTruthy();
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });
  await tick(600);
  expect(save.disabled).toBe(false);
  act(() => save.click());
  await tick(1500);
  const saves = scheduleCommands(command);
  expect(saves).toHaveLength(1);
  expect(saves[0]!.action).toMatchObject({ action: "save", schedule: { name: "Weekly dependency check", cron: "0 9 * * 1",
    suggested: { chat: ids.tScheduleNew, run: ids.rScheduleNew, index: 0 }, work: { mode: "ask", prompt: "Check the dependencies. Don't change files." } } });
  expect(screen.getByRole("heading", { name: "Weekly dependency check" })).toBeTruthy();
  expect(screen.getByText("Suggested in a chat. Its agent wrote the first version of these instructions.")).toBeTruthy();

  // Back in the chat, the card says it is set up and opens it.
  act(() => app.ui.selectTab("talk"));
  await tick(600); await tick(600);
  seeConversation();
  const done = card("Weekly dependency check");
  expect(within(done).getByText("Set up")).toBeTruthy();
  expect(within(done).queryByRole("button", { name: "Review and save" })).toBeNull();
  // The same card can't set up a second one, on this phone or another.
  await expect(sim().schedules.act(saves[0]!.action!, null, all)).rejects.toMatchObject({ code: "conflict", message: "This suggestion is already set up." });
});

it("credits the person’s instructions on the card, in the editor, and on the saved schedule", async () => {
  const prompt = "Can you check whether any of our dependencies have updates, and tell me which ones matter?";
  await openChat(ids.tRepeatChat);
  const c = card("Monday dependency check");
  expect(within(c).getByText(`Your own words from this chat: “${prompt}”`)).toBeTruthy();
  expect(within(c).queryByText(/Instructions written by this chat’s agent/)).toBeNull();
  expect(within(c).getByText("Every Monday at 8:00")).toBeTruthy();
  act(() => within(c).getByRole("button", { name: "Review and save" }).click());
  await tick(600); await tick(600);
  expect(screen.getByText("Your own message in this chat is the instructions; the chat’s agent chose the name and when it runs.")).toBeTruthy();
  expect(screen.getByText(/Nothing is set up on .* until you save/)).toBeTruthy();
  expect(screen.getByLabelText<HTMLTextAreaElement>("Instructions for each run").value).toBe(prompt);
  expect(screen.getByText("Your own words from the chat.")).toBeTruthy();
  expect(screen.queryByText(/The chat’s agent wrote|Written by the chat’s agent/)).toBeNull();
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });
  expect(save.disabled).toBe(false);
  act(() => save.click());
  await tick(1500); await tick(600);
  expect(screen.getByRole("heading", { name: "Monday dependency check" })).toBeTruthy();
  expect(screen.getByText("Suggested in a chat, from your own words there.")).toBeTruthy();
  expect(screen.queryByText(/Its agent wrote the first version/)).toBeNull();
});

it("applies a change with one tap at the revision its agent saw, and a stop only after asking", async () => {
  await openChat(ids.tScheduleChange);
  const command = vi.spyOn(app.session, "command");
  const retime = card("Run “Daily project health check” at a new time");
  expect(within(retime).getByText("Now: Every day at 8:00.")).toBeTruthy();
  expect(within(retime).getByText("New: Weekdays at 9:00.")).toBeTruthy();
  act(() => within(retime).getByRole("button", { name: "Change the time" }).click());
  await tick(1500);
  const pause = card("Pause “Project briefing”");
  // Before the tap it says what pausing would do, not that it is paused.
  expect(within(pause).getByText(/If you pause it, it doesn’t run until you resume it\./)).toBeTruthy();
  act(() => within(pause).getByRole("button", { name: "Pause" }).click());
  await tick(1500);
  const sent = command.mock.calls.filter((c) => c[0].command === "schedule");
  expect(sent.map((c) => [c[0], c[1]?.expectedRevision])).toEqual([
    [expect.objectContaining({ action: expect.objectContaining({ action: "save", schedule: expect.objectContaining({ schedule_id: ids.sHealth, cron: "0 9 * * 1-5" }) }) }), 1],
    [expect.objectContaining({ action: { action: "set_paused", schedule_id: ids.sProjectBriefing, paused: true } }), 1],
  ]);
  expect(within(card("Run “Daily project health check” at a new time")).getByText("Time changed")).toBeTruthy();
  expect(within(card("Pause “Project briefing”")).getByText("Paused")).toBeTruthy();

  // A stop asks once more; Keep it sends nothing.
  const stop = card("Stop “Weekday retry-test follow-up”");
  act(() => within(stop).getByRole("button", { name: "Delete…" }).click());
  await tick();
  act(() => screen.getByRole("button", { name: "Keep it" }).click());
  await tick();
  expect(command.mock.calls.filter((c) => c[0].command === "schedule")).toHaveLength(2);
  act(() => within(card("Stop “Weekday retry-test follow-up”")).getByRole("button", { name: "Delete…" }).click());
  await tick();
  act(() => screen.getByRole("button", { name: "Delete schedule" }).click());
  await tick(1500);
  expect(command.mock.calls.filter((c) => c[0].command === "schedule").at(-1)![0]).toMatchObject({ action: { action: "delete" } });
  expect(within(card("Stop “Weekday retry-test follow-up”")).getByText("Deleted")).toBeTruthy();

  // Opened again later, this phone's cards still say what it did.
  cleanup();
  await openChat(ids.tScheduleChange);
  expect(within(card("Pause “Project briefing”")).getByText("Paused")).toBeTruthy();
  expect(within(card("Stop “Weekday retry-test follow-up”")).getByText("Deleted")).toBeTruthy();
});

it("refuses a change to a schedule that changed or went since the chat suggested it", async () => {
  // Someone else, elsewhere, paused two of them and deleted the third.
  await sim().schedules.act({ action: "set_paused", schedule_id: ids.sHealth, paused: true }, null, all);
  await sim().schedules.act({ action: "set_paused", schedule_id: ids.sProjectBriefing, paused: true }, null, all);
  await sim().schedules.act({ action: "delete", schedule_id: "0192f7a1-0000-7000-8000-00000000e002" }, null, all);
  await openChat(ids.tScheduleChange);
  await tick(600);
  const retime = card("Run “Daily project health check” at a new time");
  expect(within(retime).getByText(/This schedule changed after the chat suggested this/)).toBeTruthy();
  expect(within(retime).queryByRole("button", { name: "Change the time" })).toBeNull();
  expect(within(retime).getByRole("button", { name: "Open schedule" })).toBeTruthy();
  // Paused by someone else: not this card's doing, so not "Paused".
  const pause = card("Pause “Project briefing”");
  expect(within(pause).getByText(/This schedule changed after the chat suggested this/)).toBeTruthy();
  expect(within(pause).queryByText("Paused")).toBeNull();
  expect(within(pause).queryByRole("button", { name: "Pause" })).toBeNull();
  const stop = card("Stop “Weekday retry-test follow-up”");
  expect(within(stop).getByText("This schedule is no longer on the computer, so there is nothing to change.")).toBeTruthy();
  expect(within(stop).queryByText("Deleted")).toBeNull();
  // The computer refuses it too, whatever a phone shows.
  await expect(sim().schedules.act({ action: "set_paused", schedule_id: ids.sHealth, paused: false }, 1, all)).rejects.toMatchObject({ code: "stale_revision" });
});

it("tells the person to update the computer when it doesn't set up schedules from a chat", async () => {
  sim().host.capabilities.features = sim().host.capabilities.features.filter((f) => f !== CHAT_SCHEDULES_FEATURE);
  app.session.stop();
  app.session.start(); await vi.advanceTimersByTimeAsync(900);
  await openChat(ids.tScheduleNew);
  const c = card("Weekly dependency check");
  expect(within(c).getByText("Update Øphio on this computer to set up schedules from a chat.")).toBeTruthy();
  expect(within(c).queryByRole("button")).toBeNull();
});

it("needs Library permission for the person's own template, and never opens Øphio's of the same id instead", async () => {
  const run = sim().runs.find((r) => r.run_id === ids.rScheduleNew)!;
  run.outcome!.report!.new_work.push({ title: "My project briefing", mode: "ask", brief: "Set it up.",
    refused: "Update Øphio on your phone to set up schedules from a chat.",
    schedule: { action: "new", name: "My project briefing", template: { template_id: "project-briefing", version: 1 }, template_source: "own",
      target: { kind: "project", project_id: ids.pTide }, mode: "ask", internet: false, cron: "30 8 * * 1", when: "Every Monday at 8:30" } });
  window.__sim!.permissions({ library_read: false, library_write: false });
  app.session.stop();
  app.session.start(); await vi.advanceTimersByTimeAsync(900);
  await openChat(ids.tScheduleNew);
  const c = card("My project briefing");
  expect(within(c).getByText("This phone needs Library permission to use your own templates.")).toBeTruthy();
  expect(within(c).getByRole<HTMLButtonElement>("button", { name: "Review and save" }).disabled).toBe(true);
  // Opened anyway, the editor says so and offers nothing to save.
  act(() => app.ui.push({ screen: "schedule_editor", suggestion: { chat: ids.tScheduleNew, run: ids.rScheduleNew, index: 1 }, projectId: ids.pTide }));
  await tick(600); await tick(600);
  expect(screen.getByText("This phone needs Library permission to use your own templates.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Save schedule" })).toBeNull();
});
