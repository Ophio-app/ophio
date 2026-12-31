// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, useHost, useUi, type App } from "../../app/context";
import { UiStore, type Route } from "../../app/ui";
import { Toasts } from "../../design/Toast";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { CommandError, HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { annotationStore, type SourceDraft } from "../../state/annotations";
import Annotate from "../annotate/Annotate";
import Desktop from "../control/Desktop";
import SafetyStrip from "../control/SafetyStrip";
import { TaskRow } from "../work/shared";
import { HandBack } from "./HandBack";
import Review from "./Review";
import { PATIENCE_MS } from "./send";
import Talk from "./Talk";
import { Transcript } from "./Transcript";

let app: App;
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  window.history.replaceState(null, "", "/?cards=1");
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => { cleanup(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose(); window.history.replaceState(null, "", "/"); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });
const tick = async (ms = 180) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
vi.mock("../control/useMedia", () => ({ useMedia: (target: { geometry: { revision: number } }) => {
  const picture = { at: Date.now(), revision: target?.geometry.revision, connected: true, error: null };
  return { picture, latest: { current: picture }, canvas: { current: null }, retry() {}, reopen() {} };
} }));

function Surfaces() {
  const task = useHost(s => s.tasks[ids.tDash]!);
  return <>
    <section aria-label="Talk"><HandBack task={task} /><Transcript task={task} agent="Claude Code" /></section>
    <section aria-label="Work"><TaskRow task={task} /></section>
    <section aria-label="Rail"><SafetyStrip /></section>
    <section aria-label="DP-1"><Desktop route={{ screen: "desktop", targetId: ids.tgDp1 }} /></section>
  </>;
}
const surface = (name: string) => within(screen.getByRole("region", { name }));

it("a message after control ended keeps Give input back on Chat, the rail, DP-1 and Tasks", async () => {
  app.ui.selectTask(ids.pTide, ids.tDash);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 1, active: true, route: { screen: "talk" } }}><Surfaces /></RouteProvider></AppProvider>);
  const take = app.session.command({ command: "take_over", geometry_revision: 3, target_id: ids.tgDp1 }, { label: "Take over" });
  await tick(1600); await take;
  const leave = app.session.command({ command: "release_lease", lease_id: app.session.state.get().control[ids.tgDp1]!.lease!.lease_id }, { label: "Leave" });
  await tick(500); await leave;
  const send = app.session.command({ command: "send_message", task_id: ids.tDash, text: "Also check the legend.", bundle: null, delivery: "next_turn" }, { label: "Send" });
  await tick(600); await send;
  await tick(5000);
  expect(app.session.state.get().tasks[ids.tDash]?.status_line).not.toMatch(/took over/i);

  fireEvent.click(surface("Rail").getByRole("button", { name: /^Safety/ }));
  const waiting = () => {
    expect(surface("Talk").getByText(/Your control ended · it can’t use Screen 1 \(DP-1\) until you resume it/)).toBeTruthy();
    expect(surface("Talk").queryByText("Your control ended · resume it when you’re ready")).toBeNull();
    expect(surface("Work").getByText("Agent paused on Screen 1 (DP-1) · Resume agent")).toBeTruthy();
    expect(surface("Rail").getByText("Screen 1 (DP-1) · Control ended")).toBeTruthy();
    for (const name of ["Talk", "Rail", "DP-1"]) expect(surface(name).getByRole("button", { name: "Resume agent" })).toBeTruthy();
    expect(surface("DP-1").getByRole("button", { name: "Take over" })).toBeTruthy();
  };
  waiting();
  // A second message while waiting changes nothing either.
  const again = app.session.command({ command: "send_message", task_id: ids.tDash, text: "And the axis.", bundle: null, delivery: "next_turn" }, { label: "Send" });
  await tick(600); await again; await tick(5000);
  waiting();

  fireEvent.click(surface("DP-1").getByRole("button", { name: "Resume agent" }));
  fireEvent.click(screen.getByRole("button", { name: "Resume now" }));
  await tick(900);
  expect(app.session.state.get().control[ids.tgDp1]?.input_state).toBe("agent");
  for (const name of ["Talk", "Rail", "DP-1"]) expect(surface(name).queryByRole("button", { name: "Resume agent" })).toBeNull();
  expect(surface("Work").queryByText(/Agent paused on Screen 1 \(DP-1\)/)).toBeNull();
});

/** Every label the Review's primary action shows from its press until the Review closes. */
type ReviewRoute = Extract<Route, { screen: "review" }>;
async function pressAndWatch(route: ReviewRoute, name: string, during: () => void = () => {}) {
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: app.ui.get().stacks.talk.indexOf(route), active: true, route }}><Review route={route} /></RouteProvider></AppProvider>);
  await tick(600);
  window.__sim!.latency(1500);
  fireEvent.click(screen.getByRole("button", { name }));
  const labels = new Set<string>();
  while (app.ui.get().stacks.talk.includes(route)) {
    await tick(50);
    if (!app.ui.get().stacks.talk.includes(route)) break;
    labels.add(document.querySelector(".review-foot .btn--primary")?.textContent ?? "");
    during();
  }
  return [...labels];
}

it("Start task says Starting… until it has started, though the new task takes the project's writer", async () => {
  const route: ReviewRoute = { screen: "review", projectId: ids.pGarden, taskId: null, intent: "new_task" };
  app.ui.saveDraft(ids.pGarden, null, { text: "Tidy the planting notes", mode: "work" });
  app.ui.push(route, "talk");
  let writer = false;
  const labels = await pressAndWatch(route, "Start task", () => { writer ||= !!app.session.state.get().projects[ids.pGarden]?.active_writer; });
  // The new task held the writer while the Review still waited for the answer.
  expect(writer).toBe(true);
  expect(labels).toEqual(["Starting…"]);
});

it("Start task hands focus to the new task's heading once Chat shows it", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const route: ReviewRoute = { screen: "review", projectId: ids.pGarden, taskId: null, intent: "new_task" };
  app.ui.selectTask(ids.pGarden, null);
  app.ui.saveDraft(ids.pGarden, null, { text: "Tidy the planting notes", mode: "work" });
  app.ui.push(route, "talk");
  render(<AppProvider app={app}>
    <RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider>
    <RouteProvider value={{ tab: "talk", depth: 1, active: true, route }}><Review route={route} /></RouteProvider>
  </AppProvider>);
  await tick(600);
  // Review's, not the message box's behind it.
  const start = screen.getAllByRole("button", { name: "Start task" }).find((b) => !b.classList.contains("composer__send"))!;
  start.focus();
  fireEvent.click(start);
  await tick(3000);
  expect(app.ui.get().stacks.talk).toEqual([{ screen: "talk" }]);
  const heading = document.activeElement!;
  expect(heading.matches("h1.chat-head__heading")).toBe(true);
  expect(heading.textContent).toContain("Tidy the planting notes");
});

it("Add to Next up says Adding to Next up… until it is added", async () => {
  const route: ReviewRoute = { screen: "review", projectId: ids.pTide, taskId: null, intent: "new_task" };
  app.ui.saveDraft(ids.pTide, null, { text: "Tidy the retry notes", mode: "work" });
  app.ui.push(route, "talk");
  expect(await pressAndWatch(route, "Add to Next up")).toEqual(["Adding to Next up…"]);
});

const said = "Zoom the chart to the last 15 minutes.";
const inConversation = () => screen.queryByRole("list", { name: "Conversation" })?.textContent?.includes(said) ?? false;
async function talkWithDraft() {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  app.ui.selectTask(ids.pTide, ids.tDash);
  app.ui.saveDraft(ids.pTide, ids.tDash, { text: said });
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(900);
}

it("a send whose answer is lost keeps its words until the computer says it has them", async () => {
  await talkWithDraft();
  window.__sim!.latency(1500);
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(200);
  // The computer has told the phone of the message, but not that it is kept.
  expect(inConversation()).toBe(true);
  await act(async () => window.__sim!.offline());
  await tick(600);
  expect(app.ui.draft(ids.pTide, ids.tDash)).toMatchObject({ text: said, attempt: { phase: "unknown" } });
  // Connected again, the phone asks by itself.
  window.__sim!.latency(100);
  await act(async () => window.__sim!.online());
  for (let i = 0; i < 40 && app.ui.draft(ids.pTide, ids.tDash)?.attempt; i++) await tick(100);
  expect(app.ui.draft(ids.pTide, ids.tDash)?.attempt ?? null).toBeNull();
  expect(screen.queryByText("It may have arrived")).toBeNull();
  expect(screen.getByRole<HTMLTextAreaElement>("textbox").value).toBe("");
  expect(inConversation()).toBe(true);
});

it("while a send's fate is unknown, Send waits, and a slow answer brings back Check and Send again", async () => {
  await talkWithDraft();
  // The request is lost on its way, then the link drops.
  vi.spyOn(window.__sim!.host, "command").mockImplementationOnce(() => new Promise(() => {}));
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(200);
  await act(async () => window.__sim!.offline());
  await tick(600);
  expect(screen.getByText("Waiting for studio")).toBeTruthy();
  const box = screen.getByRole<HTMLTextAreaElement>("textbox");
  fireEvent.change(box, { target: { value: `${said} Also the legend.` } });
  // Reconnected, before the computer has answered whether it has the message.
  window.__sim!.latency(6000);
  await act(async () => window.__sim!.online());
  while (app.session.link.get().state !== "online") await tick(100);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send" }).disabled).toBe(true);
  expect(screen.getByText("Checking with studio")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Check" })).toBeNull();
  await tick(PATIENCE_MS);
  expect(screen.getByText("It may have arrived")).toBeTruthy();
  expect(screen.getByText("Check whether studio received your last message first, or choose Send again.")).toBeTruthy();
  fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
  await tick(100);
  expect(app.ui.draft(ids.pTide, ids.tDash)?.attempt?.phase).toBe("unknown");
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Check" }).disabled).toBe(false);
  expect(screen.getByRole("button", { name: "Send again" })).toBeTruthy();
  // The computer never received it, and the edit is still there to send.
  await tick(2500);
  // Nothing is in doubt and the computer is back, so the note no longer warns.
  expect(screen.getByText("Not sent yet")).toBeTruthy();
  expect(document.querySelector(".composer__notice .notice__body")?.textContent).toBe("studio never received it. studio is connected now.");
  expect(inConversation()).toBe(false);
  expect(box.value).toBe(`${said} Also the legend.`);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Send" }).disabled).toBe(false);
});

it("a withdrawn message put back in the composer says so until the draft changes, and cannot be put back twice", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === ids.tDash)!;
  const words = "Also check the p99 line.";
  await host.command({ command_id: crypto.randomUUID(), issued_at: Date.now(), expires_at: null, expected_revision: null,
    body: { command: "send_message", task_id: task.task_id, text: words, bundle: null, delivery: "next_turn" } });
  await host.command({ command_id: crypto.randomUUID(), issued_at: Date.now(), expires_at: null, expected_revision: null,
    body: { command: "stop_task", task_id: task.task_id } });
  await tick(1500);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 1, active: true, route: { screen: "talk" } }}>
    <Transcript task={app.session.state.get().tasks[task.task_id]!} agent="Claude Code" />
  </RouteProvider></AppProvider>);
  await tick();
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Put back in composer" })));
  expect(app.ui.draft(task.project_id, task.task_id)?.text).toBe(words);
  expect(screen.getByText("Back in the composer")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Put back in composer" })).toBeNull();
  // Once the composer no longer holds those words, they can be put back again.
  await act(async () => app.ui.set(s => ({ ...s, drafts: {} })));
  expect(screen.queryByText("Back in the composer")).toBeNull();
  expect(screen.getByRole("button", { name: "Put back in composer" })).toBeTruthy();
});

const shot: SourceDraft = { key: "S1", blobKey: null, artifactId: "artifact", sha256: "abc", mediaType: "image/png", width: 640, height: 360,
  durationMs: null, origin: { kind: "phone_import", original_name: null }, capturedAt: 123, derivedFrom: null, derivation: null };
/** Keeps the composer mounted under Annotate, as the phone shell does. */
function PictureRoutes() {
  const route = useUi((s) => s.stacks[s.tab].at(-1)!);
  return <>
    <div hidden={route.screen !== "talk"}>
      <RouteProvider value={{ tab: "talk", depth: 0, active: route.screen === "talk", route: { screen: "talk" } }}>
        <Talk route={{ screen: "talk" }} />
      </RouteProvider>
    </div>
    {route.screen === "annotate" && <RouteProvider value={{ tab: "talk", depth: 1, active: true, route }}>
      <Annotate route={route} />
    </RouteProvider>}
    {route.screen === "review" && <RouteProvider value={{ tab: "talk", depth: 1, active: true, route }}>
      <Review route={route} />
    </RouteProvider>}
    <Toasts />
  </>;
}
async function openPicture(taskId: string, chip?: string, words = "") {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  app.ui.selectTask(ids.pTide, taskId);
  if (words) app.ui.saveDraft(ids.pTide, taskId, { text: words });
  render(<AppProvider app={app}><PictureRoutes /></AppProvider>);
  await tick(900);
  seeConversation();
  // With text already written, the Attach action is in Message tools.
  if (words) {
    fireEvent.click(screen.getByRole("button", { name: "Message tools" }));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Message tools" })).getByRole("button", { name: /^Attach/ }));
  }
  if (chip) {
    const tools = () => within(screen.getByRole("dialog", { name: "Message tools" }));
    const how = () => {
      fireEvent.click(screen.getByRole("button", { name: "Message tools" }));
      return tools().getByRole("button", { name: /^How to send/ });
    };
    if (how().querySelector(".row__subtitle")?.textContent !== chip) {
      fireEvent.click(tools().getByRole("button", { name: /^How to send/ }));
      fireEvent.click(within(screen.getByRole("dialog", { name: "How to send" })).getByText(chip));
      how();
    }
    expect(tools().getByRole("button", { name: /^How to send/ }).querySelector(".row__subtitle")?.textContent).toBe(chip);
    fireEvent.click(tools().getByRole("button", { name: "Close" }));
  }
  if (!words) fireEvent.click(screen.getByRole("button", { name: "Attach" }));
  fireEvent.click(within(screen.getByRole("dialog", { name: "Attach" })).getByRole("button", { name: /^Mark up/ }));
  const markup = app.ui.route();
  if (markup.screen !== "annotate") throw new Error(`Expected Annotate, not ${markup.screen}`);
  const store = annotationStore(app.profile.profileId);
  act(() => store.record(markup.annotationId, v => ({ ...v, sources: [shot], selectedSource: shot.key })));
  return { id: markup.annotationId, store };
}

it("sends a picture-only message once, using the working chat’s selected delivery without Review", async () => {
  // Use the working simulator turn as a Chat so its selected steer path can run.
  const host = window.__sim!.host;
  const task = { ...host.tasks.find((t) => t.task_id === ids.tDash)!, conversation: true };
  host.tasks = host.tasks.map((t) => t.task_id === task.task_id ? task : t);
  host.emit({ type: "task_upserted", task });
  const { id, store } = await openPicture(ids.tDash);
  const command = vi.spyOn(app.session, "command");
  const button = screen.getByRole("button", { name: "Send" });
  expect(button.getAttribute("aria-disabled")).toBeNull();
  act(() => { fireEvent.click(button); fireEvent.click(button); });
  expect(app.ui.route()).toEqual({ screen: "talk" });
  await tick(1500);
  const outgoing = command.mock.calls.map(([body]) => body).filter((body) => body.command === "send_message");
  expect(outgoing).toHaveLength(1);
  expect(outgoing[0]).toMatchObject({ task_id: ids.tDash, delivery: "steer", text: "", bundle: { sources: [{ key: "S1" }], comments: [], marks: [] } });
  expect(store.get()[id]?.sentRevision).toBe(1);
  expect(app.ui.draft(ids.pTide, ids.tDash)?.annotationId ?? null).toBeNull();
});

const outgoingPictures = (calls: [Parameters<HostSession["command"]>[0], ...unknown[]][]) =>
  calls.map(([body]) => body).filter(body =>
    (body.command === "send_message" || body.command === "resume_task") && body.bundle);
const pictureNotice = () => within(screen.getByRole("region", { name: "Notifications" }));

it("returns to Chat with the picture and words when disconnected, without sending on reconnect", async () => {
  const { id, store } = await openPicture(ids.tOneCard, undefined, "Here is what I saw");
  fireEvent.change(screen.getByLabelText("What should change?"), { target: { value: "It stays blank" } });
  const online = app.session.link.get();
  act(() => app.session.link.set({ state: "idle" }));
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  expect(app.ui.route()).toEqual({ screen: "talk" });
  expect(app.ui.draft(ids.pTide, ids.tOneCard)).toMatchObject({ annotationId: id, text: "Here is what I saw" });
  expect(store.get()[id]?.comments.map(c => c.text)).toEqual(["It stays blank"]);
  const notice = screen.queryByRole("region", { name: "Notifications" })?.textContent ?? "";
  act(() => app.session.link.set(online));
  await tick(1500);
  expect(outgoingPictures(command.mock.calls)).toHaveLength(0);
  expect(notice).toContain("Picture not sent. Reconnect to studio, then send the picture from here. Your draft is kept.");
});

it.each([
  ["sending", "Wait for your last message to finish"],
  ["unknown", "Check whether studio received your last message first"],
] as const)("keeps the picture when a previous send is %s, without sending once it settles", async (phase, reason) => {
  const { id } = await openPicture(ids.tOneCard);
  act(() => app.ui.saveDraft(ids.pTide, ids.tOneCard, {
    attempt: { phase, at: Date.now(), commandId: null, detail: "Waiting for the previous message", text: "Earlier message" },
  }));
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  expect(app.ui.route()).toEqual({ screen: "talk" });
  expect(app.ui.draft(ids.pTide, ids.tOneCard)).toMatchObject({ annotationId: id, attempt: { phase } });
  const notice = screen.queryByRole("region", { name: "Notifications" })?.textContent ?? "";
  act(() => app.ui.saveDraft(ids.pTide, ids.tOneCard, { attempt: null }));
  await tick(1500);
  expect(outgoingPictures(command.mock.calls)).toHaveLength(0);
  expect(notice).toContain("Picture not sent.");
  expect(notice).toContain(reason);
  expect(notice).toContain("Your draft is kept.");
});

it("does not change 'Steer now' to 'After this turn' when the agent starts waiting", async () => {
  const { id } = await openPicture(ids.tDash, "Steer now");
  const run = app.session.state.get().runs[ids.rDash]!;
  act(() => app.session.state.set(s => ({ ...s, runs: { ...s.runs, [run.run_id]: { ...run, state: "awaiting_input" } } })));
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  expect(app.ui.route()).toEqual({ screen: "talk" });
  await tick(1500);
  expect(outgoingPictures(command.mock.calls)).toHaveLength(0);
  expect(app.ui.draft(ids.pTide, ids.tDash)?.annotationId).toBe(id);
  expect(pictureNotice().getByText("Picture not sent. The way this message would be sent has changed. Choose how to send it before trying again. Your draft is kept.")).toBeTruthy();
});

it("expires the picture send if Chat has no composer, even when it comes back immediately", async () => {
  const { id } = await openPicture(ids.tOneCard);
  const task = app.session.state.get().tasks[ids.tOneCard]!;
  const displayTask = (state: typeof task.state) => app.session.state.set(s => ({ ...s, tasks: { ...s.tasks, [task.task_id]: { ...task, state } } }));
  act(() => displayTask("archived"));
  const command = vi.spyOn(app.session, "command");
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  expect(app.ui.route()).toEqual({ screen: "talk" });
  expect(screen.queryByRole("textbox")).toBeNull();
  const notice = screen.queryByRole("region", { name: "Notifications" })?.textContent ?? "";
  act(() => displayTask(task.state));
  expect(screen.getByRole("textbox")).toBeTruthy();
  await tick(1500);
  expect(outgoingPictures(command.mock.calls)).toHaveLength(0);
  expect(app.ui.draft(ids.pTide, ids.tOneCard)?.annotationId).toBe(id);
  expect(notice).toContain("Picture not sent. The screen you returned to can’t send this picture right now. Your draft is kept.");
});

it("continues a finished chat with the picture, its pending comment, and the words from Chat", async () => {
  const { id, store } = await openPicture(ids.tOneCard, undefined, "Here is what I saw");
  act(() => store.record(id, (d) => ({ ...d, comments: [{ comment_id: "speech", text: "I mean it never loads", mark_ids: [], link_origins: [], origin: { kind: "spoken", segment_ids: ["s1"], edited: false } }], commentState: { speech: "suggested" } })));
  fireEvent.change(screen.getByLabelText("What should change?"), { target: { value: "It stays blank" } });
  const command = vi.spyOn(app.session, "command");
  const button = screen.getByRole("button", { name: "Send" });
  expect(button.getAttribute("aria-disabled")).toBeNull();
  fireEvent.click(button);
  expect(app.ui.route()).toEqual({ screen: "talk" });
  await tick(1500);
  const resumed = command.mock.calls.map(([body]) => body).filter((body) => body.command === "resume_task");
  expect(resumed).toEqual([expect.objectContaining({ task_id: ids.tOneCard, text: "Here is what I saw", bundle: expect.objectContaining({
    sources: [expect.objectContaining({ key: "S1" })],
    comments: [expect.objectContaining({ text: "I mean it never loads", mark_ids: [] }), expect.objectContaining({ text: "It stays blank", mark_ids: [] })],
  }) })]);
  expect(store.get()[id]?.composer?.text).toBe("");
  expect(store.get()[id]?.sentRevision).toBe(1);
});

it("keeps the picture and its new typed comment in Chat when the send is refused", async () => {
  const { id, store } = await openPicture(ids.tOneCard);
  fireEvent.change(screen.getByLabelText("What should change?"), { target: { value: "Keep my wording" } });
  vi.spyOn(app.session, "command").mockRejectedValueOnce(new CommandError({ code: "permission_denied", message: "Try again later" }, null));
  fireEvent.click(screen.getByRole("button", { name: "Send" }));
  await tick(1500);
  expect(app.ui.route()).toEqual({ screen: "talk" });
  expect(app.ui.draft(ids.pTide, ids.tOneCard)).toMatchObject({ annotationId: id, attempt: { phase: "rejected" } });
  expect(store.get()[id]?.comments[0]?.text).toBe("Keep my wording");
  expect(store.get()[id]?.sentRevision).toBe(0);
});

it("a way to send chosen before marking up carries through to the Review", async () => {
  // Another task's hold on the project would leave no chip to change.
  const host = window.__sim!.host;
  const project = { ...host.projects.find(p => p.project_id === ids.pTide)!, active_writer: null };
  host.projects = host.projects.map(p => p.project_id === project.project_id ? project : p);
  host.emit({ type: "project_upserted", project });
  await openPicture(ids.tHeaders, "Start a new task");
  fireEvent.click(screen.getByRole("button", { name: "Review and send" }));
  await tick(600);
  expect(app.ui.route()).toMatchObject({ screen: "review", intent: "new_task" });
  expect(screen.queryByText("Continue.")).toBeNull();
  expect(screen.getByText("This becomes a separate task. “Add rate-limit headers to /v1/orders” isn’t changed.")).toBeTruthy();
});
