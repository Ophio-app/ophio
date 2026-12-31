// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { openMore } from "../../dev/sim/showFull";
import { ids } from "../../dev/sim/scenario";
import type { Task } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { stopStore } from "../control/stops";
import { openMayDo } from "./MayDoLine";
import Talk from "./Talk";

let app: App;
const tick = (ms = 1500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

/** Talk on tidewater-api, after `change` has had its way with the computer's tasks. */
async function setup(change: (tasks: Task[]) => void = () => {}) {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  change(window.__sim!.host.tasks);
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  app.ui.selectProject(ids.pTide);
  await tick(100);
  const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>);
  await tick(100);
}
afterEach(() => { cleanup(); stopStore(app.session).dispose(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const line = () => document.querySelector(".chat-head__sub .may-do") as HTMLButtonElement | null;

async function startConversation() {
  fireEvent.click(screen.getByRole("button", { name: "New conversation" }));
  await tick(100);
  fireEvent.change(screen.getAllByRole("textbox").at(-1)!, { target: { value: "How does the rate limiter decide when to back off?" } });
  fireEvent.click(screen.getByRole("button", { name: "Start conversation" }));
  await tick(4000);
}

it("says what a chat may reach in a word beside its model, and opens the rest from there and its ⋯", async () => {
  await setup();
  await startConversation();
  // The heading's second line has the model and that word, never Ask or the whole sentence.
  expect(line()).toBeNull();
  expect(document.querySelector(".chat-head")?.textContent).not.toMatch(/\bAsk\b|can read/);
  expect(document.querySelector(".chat-head__model")).toBeTruthy();
  expect(document.querySelector(".access__line")).toBeNull();
  const word = within(document.querySelector<HTMLElement>(".chat-head")!).getByRole("button", { name: /^Access: Read only\. Can read tidewater-api/ });
  expect(word.textContent).toBe("Read only");
  fireEvent.click(word);
  await tick(50);
  fireEvent.click(within(screen.getByRole("dialog", { name: "This chat’s access" })).getByRole("button", { name: "Close" }));
  await tick(500);
  const row = () => openMore().getByRole("button", { name: /^Access/ });
  expect(row().textContent).toMatch(/Can read tidewater-api/);
  fireEvent.click(row());
  await tick(50);
  const sheet = within(screen.getByRole("dialog", { name: "This chat’s access" }));
  // Turning the internet off is said once the computer has it in force.
  const internet = within(sheet.getByRole("group", { name: "What the agent may reach" })).getByRole("button", { name: "Internet" });
  expect(internet.getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(internet);
  await tick(1500);
  expect(internet.getAttribute("aria-pressed")).toBe("false");
});

it("opens the access controls when something asks for them", async () => {
  await setup();
  await startConversation();
  const task = window.__sim!.host.tasks.find((t) => t.conversation)!;
  act(() => openMayDo(app.ui, task));
  await tick(50);
  const sheet = within(screen.getByRole("dialog", { name: "This chat’s access" }));
  expect(sheet.getByRole("group", { name: "What the agent may reach" })).toBeTruthy();
  expect(sheet.getByRole("button", { name: /^Read: / })).toBeTruthy();
});

it("says nothing of a Work task's mode, which is the usual one, and keeps it in its ⋯", async () => {
  await setup();
  act(() => app.ui.selectTask(ids.pTide, ids.tDash));
  await tick(100);
  expect(line()).toBeNull();
  expect(screen.queryByText(/read-only/)).toBeNull();
  const row = openMore().getByRole("button", { name: /^What it may do/ });
  expect(row.textContent).toContain("can change tidewater-api");
  fireEvent.click(row);
  await tick(50);
  const sheet = screen.getByRole("dialog", { name: "What this task may do" });
  expect((within(sheet).getByRole("radio", { name: "Work" }) as HTMLInputElement).checked).toBe(true);
  expect((within(sheet).getByRole("radio", { name: /^Plan/ }) as HTMLInputElement).disabled).toBe(true);
  expect(sheet.textContent).toContain("A task keeps the mode it started in.");
  expect(sheet.textContent).toContain("It can change files and run commands in tidewater-api");
});

it("says a Plan task changes nothing", async () => {
  await setup((tasks) => { tasks.find((t) => t.task_id === ids.tDash)!.mode = "plan"; });
  act(() => app.ui.selectTask(ids.pTide, ids.tDash));
  await tick(100);
  expect(line()?.textContent).toBe("Plan");
  expect(line()?.getAttribute("aria-label")).toBe("Task in Plan mode, changes nothing. About its mode");
  fireEvent.click(line()!);
  await tick(50);
  const sheet = screen.getByRole("dialog", { name: "What this task may do" });
  expect((within(sheet).getByRole("radio", { name: "Plan" }) as HTMLInputElement).checked).toBe(true);
  expect(sheet.textContent).toContain("It only reads.");
});

it("opens a task and its controls from elsewhere", async () => {
  await setup();
  act(() => app.ui.showTaskList());
  await tick(100);
  expect(line()).toBeNull();
  const task = app.session.state.get().tasks[ids.tDash]!;
  act(() => openMayDo(app.ui, task));
  await tick(500);
  expect(screen.getByRole("dialog", { name: "What this task may do" })).toBeTruthy();
});
