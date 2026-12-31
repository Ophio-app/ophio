// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { openMore, seeConversation, showFull, summaryShown } from "../../dev/sim/showFull";
import { SurfaceActive } from "../../design/surface";
import { RouteProvider } from "../../shell/Screen";
import { stopStore } from "../control/stops";
import Talk from "./Talk";
import { appLock, unavailableLock } from "../../platform/lock";
import type { Task } from "../../protocol/types";

let app: App;
const tick = (ms = 1500) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  appLock(platform).accept(unavailableLock);
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  app.ui.selectProject(ids.pTide);
  await tick(100);
  const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>);
  await tick(100);
});
afterEach(() => { cleanup(); stopStore(app.session).dispose(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const conversation = () => window.__sim!.host.tasks.find((t) => t.conversation)!;
const composer = () => screen.getAllByRole("textbox").at(-1)!;

/** New conversation, its first message, and its reply. */
async function begin(text = "How does the rate limiter decide when to back off?") {
  fireEvent.click(screen.getByRole("button", { name: "New conversation" }));
  await tick(100);
  fireEvent.change(composer(), { target: { value: text } });
  fireEvent.click(screen.getByRole("button", { name: "Start conversation" }));
  await tick(4000);
  return conversation();
}

it("opens a short Chat by default, surfaces a buried question and file, and keeps all original text", async () => {
  const chat = await begin();
  expect(summaryShown()).toBe(true);
  const question = "Should I also update the mobile guide?";
  const long = `I fixed the broken links.\n\n${"I checked the redirects. ".repeat(40)}\n\n${question}\n\n[Release checklist](docs/guides/release.md)`;
  act(() => app.session.state.set(s => {
    const log = s.timelines[chat.task_id]!;
    const items = log.items.map(row => row.item.kind === "agent_message" ? { ...row, item: { ...row.item, text: long } } : row);
    return { ...s, timelines: { ...s.timelines, [chat.task_id]: { ...log, items } } };
  }));
  expect(screen.getByText(question)).toBeTruthy();
  expect(screen.getByText("I fixed the broken links.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "Release checklist" })).toBeTruthy();
  expect(screen.queryByText(/I checked the redirects/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Full reply" }));
  expect(screen.getByText(/I checked the redirects/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Show less" }));
  expect(screen.queryByText(/I checked the redirects/)).toBeNull();
  showFull();
  expect(screen.getByText(/I checked the redirects/)).toBeTruthy();
  expect(JSON.parse(localStorage.getItem("prefs")!).chatSummary).toBe(false);
  act(() => app.ui.openTask(ids.pTide, ids.tFlaky));
  await tick(300);
  expect(summaryShown()).toBe(true);
  act(() => app.ui.openTask(ids.pTide, chat.task_id));
  await tick(300);
  expect(summaryShown()).toBe(false);
});

it.each(["Allow", "Reject"])("puts the current request ahead of Task history and lets you %s without opening it", async choice => {
  act(() => app.ui.openTask(ids.pTide, ids.tFlaky));
  await tick(300);
  expect(summaryShown()).toBe(true);
  expect(screen.getAllByText("printf fixture")[0]!.closest(".approval")).toBeTruthy();
  expect(screen.queryByText(/Found it\. The test/)).toBeNull();
  expect(document.querySelector(".talk-log__item--steps")).toBeNull();
  const action = screen.getByRole("button", { name: choice });
  expect(action.compareDocumentPosition(screen.getByRole("list", { name: "Conversation" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  fireEvent.click(action);
  await tick(450);
  expect(screen.queryByRole("button", { name: "Allow" })).toBeNull();
  expect(app.session.state.get().approvals[ids.aTest]?.state).toBe(choice === "Allow" ? "allowed" : "denied");
  showFull();
  expect(document.querySelector(".talk-log__item--steps")).toBeTruthy();
  expect(screen.getByText(/Found it\. The test/)).toBeTruthy();
  expect(JSON.parse(localStorage.getItem("prefs")!).taskSummary).toBe(false);
});

it("asks a turn's question right after its reply, until it is answered", async () => {
  const chat = await begin("An earlier question");
  const id = chat.current_run!;
  const ask = "Which date should I use?";
  act(() => app.session.state.set(s => {
    const run = s.runs[id]!;
    const outcome = { summary: "Updated the notes.", changed_files: [], checks: [], still_active: [], unknowns: [], usage: null,
      report: { status: "needs_you" as const, questions: [ask], remaining: [], new_work: [] } };
    return { ...s, runs: { ...s.runs, [id]: { ...run, outcome } } };
  }));
  // Summary puts it on its own; the conversation holds it in its place.
  expect(within(screen.getByRole("region", { name: "What needs you" })).getByText(ask)).toBeTruthy();
  seeConversation();
  const card = screen.getByRole("region", { name: "A question for you" });
  expect(within(card).getByText(ask)).toBeTruthy();
  // The message it answers stays above it: a chat reads down.
  const asked = within(screen.getByRole("list", { name: "Conversation" })).getByText("An earlier question");
  expect(asked.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  fireEvent.change(composer(), { target: { value: "Use Friday." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  expect(screen.queryByText(ask)).toBeNull();
  expect(screen.getByText("Use Friday.")).toBeTruthy();
});

const goalWords = "Check the release instructions.\nList any missing steps.";
const goalCheck = "Goal check: Ophio asked the agent whether the goal is done.";

function enterGoal() {
  fireEvent.click(screen.getByRole("button", { name: "New goal" }));
  const field = screen.getByRole("textbox", { name: "What should the agent get done?" });
  fireEvent.change(field, { target: { value: goalWords } });
  fireEvent.click(screen.getByRole("button", { name: "Start goal" }));
}

it("only offers New goal on a computer that advertises chat goals", async () => {
  const capabilities = app.session.state.get().capabilities!;
  const hideGoals = () => app.session.state.set(s => ({ ...s, capabilities: {
    ...capabilities, features: capabilities.features.filter(feature => feature !== "chat_goal_v1"),
  } }));
  act(hideGoals);
  expect(screen.getByRole("button", { name: "New conversation" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "New goal" })).toBeNull();
  act(() => app.session.state.set(s => ({ ...s, capabilities })));
  fireEvent.click(screen.getByRole("button", { name: "New goal" }));
  expect(screen.getByRole("textbox", { name: "What should the agent get done?" })).toBeTruthy();
  act(hideGoals);
  expect(screen.queryByRole("button", { name: "New goal" })).toBeNull();
  expect(screen.queryByRole("textbox", { name: "What should the agent get done?" })).toBeNull();
  expect(screen.getByRole("heading", { name: "Conversations" })).toBeTruthy();
});

it("keeps a goal draft separate from a regular new conversation", () => {
  fireEvent.click(screen.getByRole("button", { name: "New goal" }));
  fireEvent.change(composer(), { target: { value: goalWords } });
  fireEvent.click(screen.getByRole("button", { name: /^Conversations/ }));
  fireEvent.click(screen.getByRole("button", { name: "New conversation" }));
  expect(composer()).toHaveProperty("value", "");
  expect(screen.queryByRole("button", { name: "Start goal" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /^Conversations/ }));
  fireEvent.click(screen.getByRole("button", { name: "New goal" }));
  expect(composer()).toHaveProperty("value", goalWords);
});

it("starts a new chat with the goal flag and shows working, checking, and done", async () => {
  const command = vi.spyOn(app.session, "command");
  enterGoal();
  await tick(500);
  expect(command.mock.calls.find(([body]) => body.command === "create_task")?.[0]).toMatchObject({
    command: "create_task", goal: true, conversation: true, prompt: goalWords,
  });
  // While it is worked on, the heading's one mark says so and has its Stop;
  // no row under it repeats either.
  const head = () => within(document.querySelector<HTMLElement>(".chat-head")!);
  expect(head().getByText("Working on the goal")).toBeTruthy();
  expect(screen.queryByLabelText("Goal")).toBeNull();
  expect(screen.getAllByRole("button", { name: /^Stop/ }).map((b) => b.getAttribute("aria-label"))).toEqual(["Stop goal"]);
  for (let i = 0; i < 40 && !head().queryByText("Checking whether it’s done"); i++) await tick(100);
  expect(head().getByText("Checking whether it’s done")).toBeTruthy();
  expect(head().getByRole("button", { name: "Stop goal" })).toBeTruthy();
  await tick(4000);
  const line = within(screen.getByLabelText("Goal"));
  expect(line.getByRole("button", { name: "Goal done" })).toBeTruthy();
  expect(line.getByRole("button", { name: "Dismiss goal summary" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Stop goal" })).toBeNull();
  expect(screen.queryByText(goalCheck)).toBeNull();
  showFull();
  const note = screen.getByText(goalCheck);
  expect(note.matches("p.talk-note")).toBe(true);
  expect(note.closest(".talk-user")).toBeNull();

  fireEvent.change(composer(), { target: { value: "Thanks. Tell me more about that." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  expect(command.mock.calls.find(([body]) => body.command === "resume_task")?.[0]).toMatchObject({
    command: "resume_task", task_id: conversation().task_id, text: "Thanks. Tell me more about that.",
  });
});

it("keeps long results out of the header, remembers dismissal and retains the full report under More", async () => {
  enterGoal();
  await tick(5000);
  const { task_id: id, project_id } = conversation();
  const note = "I checked the guide. ".repeat(100) + "The final page is ready.";
  const update = (later = false) => act(() => app.session.state.set(s => {
    const task = s.tasks[id]!;
    const goal = { ...task.goal!, note, started_at: task.goal!.started_at + (later ? 1 : 0) };
    return { ...s, tasks: { ...s.tasks, [id]: { ...task, goal } } };
  }));
  update();
  const commands = vi.spyOn(app.session, "command");
  fireEvent.change(composer(), { target: { value: "Keep this draft" } });
  const open = () => screen.getByRole("button", { name: "Goal done" });
  const report = () => within(screen.getByRole("dialog", { name: "Goal done" }));
  expect(screen.getByLabelText("Goal").textContent).not.toContain(note);
  fireEvent.click(open());
  expect(report().getByText(note)).toBeTruthy();
  expect(report().getByText("Check the release instructions. List any missing steps.")).toBeTruthy();
  fireEvent.click(report().getByRole("button", { name: "Close" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Dismiss goal summary" }));
  update();
  expect(screen.queryByLabelText("Goal")).toBeNull();
  act(() => app.ui.openTask(ids.pTide, ids.tFlaky));
  await tick(300);
  act(() => app.ui.openTask(project_id, id));
  await tick(300);
  expect(screen.queryByLabelText("Goal")).toBeNull();
  const saved = new UiStore(app.profile.profileId);
  expect(saved.get().dismissedGoals).toHaveLength(1);
  expect(saved.fork("right").get().dismissedGoals).toEqual(app.ui.get().dismissedGoals);
  expect(new UiStore("another-computer").get().dismissedGoals).toEqual([]);
  fireEvent.click(screen.getByRole("button", { name: "More about this conversation" }));
  fireEvent.click(screen.getByRole("button", { name: /^Goal details/ }));
  expect(report().getByText(note)).toBeTruthy();
  fireEvent.click(report().getByRole("button", { name: "Close" }));
  expect(screen.queryByLabelText("Goal")).toBeNull();
  expect(composer()).toHaveProperty("value", "Keep this draft");
  expect(commands).not.toHaveBeenCalled();
  update(true);
  expect(open()).toBeTruthy();
});

it("shows why an unable goal stopped and lets a normal message carry it on", async () => {
  const command = vi.spyOn(app.session, "command");
  enterGoal();
  await tick(5000);
  const id = conversation().task_id;
  act(() => app.session.state.set(s => ({ ...s, tasks: { ...s.tasks, [id]: {
    ...s.tasks[id]!, goal: { ...s.tasks[id]!.goal!, state: "unable", note: "The release checklist is missing." },
  } } })));
  const line = within(screen.getByLabelText("Goal"));
  expect(line.queryByRole("button", { name: "Dismiss goal summary" })).toBeNull();
  expect(line.getByText("Reply to continue")).toBeTruthy();
  fireEvent.click(line.getByRole("button", { name: /On hold/ }));
  const details = within(screen.getByRole("dialog", { name: "On hold" }));
  expect(details.getByText("The release checklist is missing.")).toBeTruthy();
  expect(details.getByText("The goal carries on when you reply.")).toBeTruthy();
  fireEvent.click(details.getByRole("button", { name: "Close" }));
  expect(screen.getByRole("button", { name: "Stop goal" })).toBeTruthy();
  fireEvent.change(composer(), { target: { value: "Use the checklist in the docs folder." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  expect(command.mock.calls.find(([body]) => body.command === "resume_task")?.[0]).toMatchObject({
    command: "resume_task", task_id: id, text: "Use the checklist in the docs folder.",
  });
});

it("says a goal waits for the person while its turn needs checking", async () => {
  enterGoal();
  await tick(500);
  const id = conversation().task_id;
  const set = (state: Task["state"], attention_count: number) => act(() => app.session.state.set(s => ({
    ...s, tasks: { ...s.tasks, [id]: { ...s.tasks[id]!, state, attention_count, goal: { ...s.tasks[id]!.goal!, state: "working" } } },
  })));
  const working = () => screen.queryByText("Working on the goal");
  expect(working()).toBeTruthy();
  set("reconciliation_required", 1);
  expect(within(screen.getByLabelText("Goal")).getByText("Waiting for you to check what happened")).toBeTruthy();
  expect(working()).toBeNull();
  // Cut off with nothing left running, it carries on by itself.
  set("reconciliation_required", 0);
  expect(screen.queryByLabelText("Goal")).toBeNull();
  expect(working()).toBeTruthy();
});

it("reacts immediately to a tap on Stop goal and keeps the computer’s confirmation", async () => {
  enterGoal();
  await tick(500);
  const send = app.session.command.bind(app.session);
  let confirm!: () => void;
  const delay = new Promise<void>(resolve => { confirm = resolve; });
  const command = vi.spyOn(app.session, "command").mockImplementationOnce(async (...args) => {
    await delay;
    return send(...args);
  });
  fireEvent.click(screen.getByRole("button", { name: "Stop goal" }));
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Stopping goal…" }).disabled).toBe(true);
  expect(screen.queryByRole("button", { name: "Stop goal" })).toBeNull();
  expect(command).toHaveBeenCalledWith({ command: "stop_task", task_id: conversation().task_id }, expect.anything());
  expect(screen.queryByLabelText("Goal")).toBeNull();
  confirm();
  await tick(6000);
  // The person knows they stopped it, so no row tells them; ⋯ keeps it.
  expect(screen.queryByLabelText("Goal")).toBeNull();
  expect(screen.queryByRole("button", { name: /^Stop/ })).toBeNull();
  fireEvent.click(openMore().getByRole("button", { name: /^Goal details/ }));
  expect(within(screen.getByRole("dialog", { name: "Goal stopped" })).getByText("You stopped the goal.")).toBeTruthy();
});

it("restores the stop control if the computer refuses to stop the goal", async () => {
  enterGoal();
  await tick(500);
  vi.spyOn(app.session, "command").mockRejectedValueOnce(new Error("Could not stop this goal."));
  fireEvent.click(screen.getByRole("button", { name: "Stop goal" }));
  expect(screen.getByRole("button", { name: "Stopping goal…" })).toBeTruthy();
  await tick(100);
  expect(screen.getByText("Working on the goal")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Stop goal" })).toBeTruthy();
});

it("starts a conversation in Ask from Chat, and its first reply is in the chat (D-065)", async () => {
  // New conversation first, with no description, then the conversations.
  expect(screen.getAllByRole("button").find((b) => b.textContent?.includes("conversation"))?.textContent).toBe("New conversation");
  expect(screen.getByRole("heading", { name: "Conversations" })).toBeTruthy();
  expect(screen.getByText("None here yet. Start one, or carry on one from your computer below.")).toBeTruthy();
  const started = await begin();
  expect(started).toMatchObject({ mode: "ask", conversation: true, project_id: ids.pTide });
  expect(app.ui.get()).toMatchObject({ taskList: false, taskByProject: { [ids.pTide]: started.task_id } });
  const model = screen.getByRole("button", { name: /^Agent for your next message: Claude Code/ });
  expect(model.textContent).toBe("Opus 5.5");
  // Turn into a task is in the chat's menu, not beside the message.
  expect(screen.queryByRole("button", { name: /Turn into a task/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "More about this conversation" }));
  await tick(100);
  expect(within(screen.getByRole("dialog", { name: /This conversation/ })).getByRole("button", { name: /^Turn into a task/ })).toBeTruthy();
  fireEvent.click(within(screen.getByRole("dialog", { name: /This conversation/ })).getByRole("button", { name: /^Close/ }));
  await tick(100);
  // Between messages it hasn't ended: no "Finished", in the header or the chat.
  expect(document.querySelector(".chat-head__state")).toBeNull();
  expect(screen.queryByText(/^Finished/)).toBeNull();
  expect(screen.queryByText(/^Replied · /)).toBeNull();
  showFull();
  expect(screen.getByText(/^Replied · /)).toBeTruthy();
  // The count on the way back is Work's tasks, which a conversation doesn't hold.
  expect(screen.getByRole("button", { name: /^Conversations, \d+ needs? attention in Tasks$/ })).toBeTruthy();
});

it("keeps a reply unread while its selected conversation is in the background", async () => {
  await begin();
  const command = vi.spyOn(app.session, "command");
  fireEvent.change(composer(), { target: { value: "Reply while the app is in the background." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  await tick(4000);
  const acknowledgements = () => command.mock.calls.filter(([c]) => c.command === "acknowledge_attention");
  expect(acknowledgements()).toHaveLength(0);

  visibility.mockReturnValue("visible");
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  await tick(1500);
  expect(acknowledgements()).toHaveLength(1);
});

it("marks a reply read without the tap a person's own command gives", async () => {
  await begin();
  const command = vi.spyOn(app.session, "command");
  fireEvent.change(composer(), { target: { value: "Reply while the app is in the background." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("hidden");
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  await tick(4000);
  const haptic = vi.fn();
  app.platform.haptic = haptic;

  visibility.mockReturnValue("visible");
  act(() => document.dispatchEvent(new Event("visibilitychange")));
  await tick(1500);
  expect(command.mock.calls.filter(([c]) => c.command === "acknowledge_attention")).toHaveLength(1);
  expect(haptic).not.toHaveBeenCalled();
});

it("does not mark a reply read behind the app lock", async () => {
  await begin();
  const command = vi.spyOn(app.session, "command");
  act(() => appLock(app.platform).accept({ ...unavailableLock, available: true, enabled: true, locked: true }));
  fireEvent.change(composer(), { target: { value: "Reply while the app is locked." } });
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(4000);
  const acknowledgements = () => command.mock.calls.filter(([c]) => c.command === "acknowledge_attention");
  expect(acknowledgements()).toHaveLength(0);
  act(() => appLock(app.platform).accept(unavailableLock));
  await tick(1500);
  expect(acknowledgements()).toHaveLength(1);
});

it("switches the model for the next message without asking which agent should get it", async () => {
  const started = await begin();
  const before = started.model;
  fireEvent.click(screen.getByRole("button", { name: /^Agent for your next message/ }));
  await tick(100);
  const sheet = screen.getByRole("dialog", { name: /Agent for your next message/ });
  // Antigravity is ready too, so the model names keep their maker.
  fireEvent.click(within(sheet).getByRole("button", { name: "All models" }));
  fireEvent.click(within(sheet).getByRole("button", { name: "Claude Fable (latest)" }));
  fireEvent.click(within(sheet).getByRole("button", { name: "Use from the next message" }));
  await tick(100);
  fireEvent.change(composer(), { target: { value: "And what about 429s?" } });
  expect(screen.queryByText(/uses a different agent or model/)).toBeNull();
  const send = screen.getByRole("button", { name: "Send" });
  expect(send.hasAttribute("disabled")).toBe(false);
  fireEvent.click(send);
  await tick(4000);
  const after = conversation();
  expect(after.model).not.toBe(before);
  expect(after).toMatchObject({ mode: "ask", conversation: true });
  showFull();
  // The first reply needs no name; the one from the new model gives it.
  expect(screen.getAllByText(/^Replied · /).map((d) => d.textContent)).toEqual([expect.stringMatching(/^Replied · \d/), expect.stringMatching(/^Replied · Claude .+ · \d/)]);
});

/** Turn into a task, from the chat's menu. */
async function intoTask() {
  fireEvent.click(screen.getByRole("button", { name: "More about this conversation" }));
  await tick(100);
  fireEvent.click(within(screen.getByRole("dialog", { name: /This conversation/ })).getByRole("button", { name: /^Turn into a task/ }));
  await tick(100);
}

/** A control of what this chat may reach, from its ⋯. */
async function control(name: string | RegExp): Promise<HTMLElement> {
  if (!document.querySelector("dialog[open] .access__bar")) { fireEvent.click(openMore().getByRole("button", { name: /^Access/ })); await tick(50); }
  return screen.getByRole("button", { name });
}

/** Frees pTide, which tFlaky holds while it waits for approval. */
function freeWriter() {
  const host = window.__sim!.host;
  const project = { ...host.projects.find((p) => p.project_id === ids.pTide)!, active_writer: null };
  act(() => { host.projects = host.projects.map((p) => (p.project_id === ids.pTide ? project : p)); host.emit({ type: "project_upserted", project }); });
}

it("Turn into a task carries the conversation on in Work mode, moving it from Chat to Tasks", async () => {
  const started = await begin();
  freeWriter();
  await tick(100);
  await intoTask();
  const sheet = screen.getByRole("dialog", { name: /Turn into a task/ });
  fireEvent.click(within(sheet).getByRole("button", { name: "Start the task" }));
  await tick(4000);
  const task = window.__sim!.host.tasks.find((t) => t.task_id === started.task_id)!;
  expect(task).toMatchObject({ mode: "work" });
  expect(task.conversation).toBeFalsy();
});

it("Turn into a task keeps what was typed while another screen is in front, and has it back on Back", async () => {
  const started = await begin();
  freeWriter();
  // Mount Chat again inside a screen the shell can hide, as a tapped notification does.
  cleanup();
  const route = { screen: "talk" as const };
  const tree = (active: boolean) => <AppProvider app={app}><SurfaceActive.Provider value={active}><RouteProvider value={{ tab: "talk", depth: 0, active, route }}><Talk route={route} /></RouteProvider></SurfaceActive.Provider></AppProvider>;
  const mounted = render(tree(true)); await tick(100);
  await intoTask();
  const sheet = () => within(screen.getByRole("dialog", { name: /Turn into a task/ }));
  fireEvent.change(sheet().getByRole("textbox"), { target: { value: "Add the backoff cap we talked about." } });
  mounted.rerender(tree(false)); await tick(100);
  expect(document.querySelector("dialog[open]")).toBeNull();
  mounted.rerender(tree(true)); await tick(100);
  expect(sheet().getByRole<HTMLTextAreaElement>("textbox").value).toBe("Add the backoff cap we talked about.");
  fireEvent.click(sheet().getByRole("button", { name: "Start the task" }));
  await tick(4000);
  expect(window.__sim!.host.tasks.find((t) => t.task_id === started.task_id)).toMatchObject({ mode: "work" });
});

it("Turn into a task keeps the conversation's access, says all of it, and keeps the access bar", async () => {
  const started = await begin();
  freeWriter();
  fireEvent.click(await control("Internet"));
  await tick(2000);
  fireEvent.click(within(screen.getByRole("dialog", { name: "This chat’s access" })).getByRole("button", { name: "Close" }));
  expect(conversation().access).toMatchObject({ internet: false, write: [] });
  await intoTask();
  const sheet = screen.getByRole("dialog", { name: /Turn into a task/ });
  const name = window.__sim!.host.projects.find((p) => p.project_id === ids.pTide)!.name;
  expect(sheet.textContent).toContain(`It keeps this conversation’s access, and may change ${name}.`);
  expect(sheet.textContent).toContain("It can’t reach the internet.");
  fireEvent.click(within(sheet).getByRole("button", { name: "Start the task" }));
  await tick(4000);
  const task = window.__sim!.host.tasks.find((t) => t.task_id === started.task_id)!;
  expect(task.conversation).toBeFalsy();
  expect(task.access).toMatchObject({ internet: false, write: [ids.pTide] });
  expect((await control("Internet")).getAttribute("aria-pressed")).toBe("false");
  expect((await control(/^Change & run: /)).getAttribute("aria-label")).toBe(`Change & run: ${name}`);
});

it("says which task holds the project when a conversation can't become a task yet, and opens it", async () => {
  await begin();
  await intoTask();
  const sheet = screen.getByRole("dialog", { name: /Turn into a task/ });
  expect(sheet.textContent).toMatch(/Fix the flaky retry test in the payments client/);
  expect(within(sheet).getByRole("button", { name: "Start the task" }).hasAttribute("disabled")).toBe(true);
  fireEvent.click(within(sheet).getByRole("button", { name: "Open the blocking task" }));
  await tick(100);
  expect(app.ui.get().taskByProject[ids.pTide]).toBe(ids.tFlaky);
});

it("renames a conversation from its More sheet", async () => {
  const started = await begin();
  fireEvent.click(screen.getByRole("button", { name: "More about this conversation" }));
  await tick(100);
  fireEvent.click(within(screen.getByRole("dialog", { name: /This conversation/ })).getByRole("button", { name: /^Rename/ }));
  await tick(100);
  const sheet = screen.getByRole("dialog", { name: /Rename conversation/ });
  fireEvent.change(within(sheet).getByRole("textbox", { name: "Conversation title" }), { target: { value: "Rate limiter backoff" } });
  fireEvent.click(within(sheet).getByRole("button", { name: "Save title" }));
  await tick(1500);
  expect(window.__sim!.host.tasks.find((t) => t.task_id === started.task_id)?.title).toBe("Rate limiter backoff");
  expect(screen.queryByRole("dialog", { name: /Rename conversation/ })).toBeNull();
  expect(screen.getByRole("heading", { level: 1, name: /Rate limiter backoff/ })).toBeTruthy();
});

it("opens a conversation started where a conversation the computer no longer has was open", async () => {
  // As after a reinstall: the phone kept a conversation the computer doesn't have.
  act(() => app.ui.set((s) => ({ ...s, conversing: true, taskList: false, taskByProject: { ...s.taskByProject, [ids.pTide]: "0192f7a1-0000-7000-8000-00000000dead" } })));
  await tick(4000);
  expect(screen.getByText("That conversation isn’t on this computer any more")).toBeTruthy();
  fireEvent.change(composer(), { target: { value: "Where do we log retries?" } });
  fireEvent.click(screen.getByRole("button", { name: "Start conversation" }));
  await tick(4000);
  const started = conversation();
  expect(app.ui.get().taskByProject[ids.pTide]).toBe(started.task_id);
  expect(screen.getByRole("heading", { level: 1, name: /Where do we log retries/ })).toBeTruthy();
});

it("shows Sum up so far as what was asked, and opens to the words sent", async () => {
  await begin();
  fireEvent.click(screen.getByRole("button", { name: "Message tools" }));
  await tick(100);
  fireEvent.click(within(screen.getByRole("dialog", { name: "Message tools" })).getByRole("button", { name: /^Sum up so far/ }));
  await tick(4000);
  const asked = document.querySelector<HTMLDetailsElement>(".talk-user__asked")!;
  expect(asked.querySelector("summary")?.textContent).toBe("Sum up so far");
  expect(asked.open).toBe(false);
  expect(asked.querySelector("p")?.textContent).toMatch(/^Sum up this conversation so far/);
});

it("an archived conversation is kept to read, and talking on starts a new one", async () => {
  const started = await begin();
  fireEvent.click(screen.getByRole("button", { name: /^Conversations/ }));
  await tick(100);
  fireEvent.click(screen.getByRole("button", { name: `Archive ${started.title}` }));
  await tick(100);
  // At once, with Undo, in place of asking first.
  expect(screen.queryByRole("dialog", { name: /Archive conversation/ })).toBeNull();
  await tick(1500);
  expect(app.session.state.base().tasks[started.task_id]?.state).toBe("archived");
  // As when opened from Work: Back says it goes there.
  act(() => { app.ui.selectTab("work"); app.ui.openTask(ids.pTide, started.task_id); });
  await tick(100);
  expect(screen.getByRole("button", { name: /^Back to Tasks, \d+ needs? attention$/ })).toBeTruthy();
  expect(screen.getByText("This conversation is kept to read. To keep chatting, start a new one.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "New conversation" }));
  await tick(100);
  expect(app.ui.get()).toMatchObject({ conversing: true });
  expect(document.querySelector(".chat-head__title-text")?.textContent).toBe("New conversation");
});
