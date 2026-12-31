// SPDX-License-Identifier: Apache-2.0
//
// A task whose turn has ended while something it started still runs holds its
// own project. The line that says what a reply waits for once offered to open
// that task, which was the one on screen, so the button did nothing.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import Review from "./Review";
import Talk from "./Talk";

let app: App;
let taskId: string;
const tick = async (ms = 200) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const host = () => window.__sim!.host;
const phone = () => app.session.state.get();
const field = () => screen.getAllByRole("textbox").at(-1)! as HTMLTextAreaElement;

beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

/** @param ahead keeps what the scenario already has waiting in Next up. */
async function open(helpers: number, commands: number, labels: string[] = [], ahead = false) {
  const task = host().tasks.find((t) => !t.conversation && t.current_run && !t.attention_count && t.state === "completed" && (t.mode ?? "work") === "work")!;
  taskId = task.task_id;
  const queue = host().talk.queue(task.project_id);
  if (!ahead) await act(async () => host().talk.put({ ...queue, items: queue.items.filter((i) => i.state.state === "started") }));
  await act(async () => host().children.atWork(taskId, helpers, commands));
  const run = host().runs.find((r) => r.run_id === task.current_run)!;
  labels.forEach((label, i) => { run.children[i]!.label = label; });
  await act(async () => host().emit({ type: "run_upserted", run: structuredClone(run) }));
  app.ui.openTask(task.project_id, taskId);
  const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>);
  await tick(600);
  expect(phone().projects[task.project_id]!.active_writer).toBe(run.run_id);
  return run;
}

it("names the background command a reply waits for, and shows and stops it from there", async () => {
  const run = await open(0, 1, ["Open the preview page"]);
  expect(screen.getByText("Waits in Next up until “Open the preview page” ends")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Open the blocking task" })).toBeNull();
  expect(screen.queryByText(/helpers from/i)).toBeNull();

  fireEvent.click(screen.getByRole("button", { name: "Show what is still running" }));
  const sheet = within(screen.getByRole("dialog", { name: "Still running" }));
  expect(sheet.getByText(/started this and has finished its turn\. A message you send waits until it ends\. Stop it if you don’t need it\./)).toBeTruthy();
  expect(sheet.getByRole("heading", { name: "Open the preview page" })).toBeTruthy();
  fireEvent.click(sheet.getByRole("button", { name: "Stop command · Open the preview page" }));
  await tick(900);
  expect(host().runs.find((r) => r.run_id === run.run_id)!.children[0]!.state).toBe("stopped");
  expect(sheet.getByText(/can take your message now/)).toBeTruthy();
  expect(sheet.getByText("Stopped")).toBeTruthy();
  fireEvent.click(sheet.getByRole("button", { name: "Write your message" }));
  await tick();
  expect(screen.queryByText(/Waits in Next up/)).toBeNull();
});

it("says what a sent reply waits for, and sends it once that is stopped", async () => {
  await open(0, 1, ["Open the preview page"]);
  fireEvent.change(field(), { target: { value: "done" } });
  fireEvent.click(screen.getByRole("button", { name: "Put in Next up" }));
  await tick(900);
  // The task itself still reads as finished; its next message waits.
  expect(phone().queues[phone().tasks[taskId]!.project_id]!.items.some((i) => i.task_id === taskId && i.state.state !== "started")).toBe(true);
  expect(screen.getByText("Your message waits until “Open the preview page” ends")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Show what is still running" }));
  const sheet = within(screen.getByRole("dialog", { name: "Still running" }));
  expect(sheet.getByText(/Your message waits until it ends\./)).toBeTruthy();
  fireEvent.click(sheet.getByRole("button", { name: "Stop command · Open the preview page" }));
  await tick(1500);
  expect(sheet.getByText(/your message is on its way/)).toBeTruthy();
  expect(["dispatching", "working"]).toContain(phone().tasks[taskId]!.state);
});

it("opens the message that waits to change it, instead of offering a second the computer refuses", async () => {
  await open(0, 1, ["Open the preview page"]);
  fireEvent.change(field(), { target: { value: "Check the totals" } });
  fireEvent.click(screen.getByRole("button", { name: "Put in Next up" }));
  await tick(900);
  const project = phone().tasks[taskId]!.project_id;
  const waiting = () => phone().queues[project]!.items.find((i) => i.task_id === taskId && i.state.state !== "started")!;
  expect(screen.queryByRole("button", { name: "Put in Next up" })).toBeNull();
  expect(document.querySelector(".composer__bubble")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Edit your waiting message" }));
  const route = { screen: "review" as const, projectId: project, taskId, queueItemId: waiting().item_id };
  expect(app.ui.get().stacks.talk.at(-1)).toEqual(route);
  cleanup();

  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 1, active: true, route }}><Review route={route} /></RouteProvider></AppProvider>);
  await tick(600);
  expect(screen.getByText("Review waiting message")).toBeTruthy();
  expect(screen.queryByText("This task has left Next up")).toBeNull();
  const box = screen.getByRole("textbox", { name: "Your message" }) as HTMLTextAreaElement;
  expect(box.value).toBe("Check the totals");
  fireEvent.change(box, { target: { value: "Check the totals and the tax" } });
  fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
  await tick(900);
  expect(waiting().request?.prompt).toBe("Check the totals and the tax");
});

it("keeps words already written beside a message that waits, and says why they can’t go yet", async () => {
  await open(0, 1, ["Open the preview page"]);
  const task = host().tasks.find((t) => t.task_id === taskId)!;
  fireEvent.change(field(), { target: { value: "And the tax" } });
  await act(async () => host().talk.continueLater(task, "Check the totals", null, "auto_start"));
  await tick(300);
  expect(field().value).toBe("And the tax");
  expect(screen.getByText(/A message already waits in Next up/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Edit your waiting message" })).toBeTruthy();
  expect((screen.getByRole("button", { name: "Put in Next up" }) as HTMLButtonElement).disabled).toBe(true);
});

it("says so when another task starts first", async () => {
  await open(0, 1, ["Open the preview page"], true);
  fireEvent.click(screen.getByRole("button", { name: "Show what is still running" }));
  const sheet = within(screen.getByRole("dialog", { name: "Still running" }));
  fireEvent.click(sheet.getByRole("button", { name: "Stop command · Open the preview page" }));
  await tick(1500);
  expect(sheet.getByText("Everything has ended. Another task has started since, so a message you send will wait for that to finish.")).toBeTruthy();
  fireEvent.click(sheet.getByRole("button", { name: "Write your message" }));
  await tick();
  // The other task isn't the one on screen, so it can be opened again.
  fireEvent.click(screen.getByRole("button", { name: "Open the blocking task" }));
  expect(app.ui.get().taskByProject[phone().tasks[taskId]!.project_id]).not.toBe(taskId);
});

it.each([
  [2, 0, "its 2 helpers finish"],
  [0, 2, "its 2 background commands end"],
  [1, 2, "the 3 things it left running end"],
])("counts %i helpers and %i commands it left", async (helpers, commands, words) => {
  await open(helpers, commands);
  expect(screen.getByText(`Waits in Next up until ${words}`)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Show what is still running" }));
  const sheet = within(screen.getByRole("dialog", { name: "Still running" }));
  expect(sheet.queryAllByRole("button", { name: /^Stop helper · / })).toHaveLength(helpers);
  expect(sheet.queryAllByRole("button", { name: /^Stop command · / })).toHaveLength(commands);
});
