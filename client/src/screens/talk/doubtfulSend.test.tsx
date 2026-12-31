// SPDX-License-Identifier: Apache-2.0
// A message whose fate is unknown because the computer went out of reach.
// Once it is back, a chat reply that never arrived goes by itself, once, and
// anything else comes back to the person.
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { draftKey, UiStore } from "../../app/ui";
import { Toasts } from "../../design/Toast";
import { allGrants } from "../../dev/sim/host";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession, OutcomeUnknownError } from "../../host/session";
import type { CommandEnvelope, Task } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { watchDoubts, type Whereabouts } from "./send";
import Talk from "./Talk";

let app: App;
let stops: (() => void)[] = [];
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => { cleanup(); for (const stop of stops.splice(0)) stop(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });
const tick = async (ms = 180) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

const said = "Now do the same for the exports.";
const host = () => window.__sim!.host;
const attempt = () => app.ui.draft(ids.pTide, ids.tHeaders)?.attempt;
/** How often the words are in the computer's own record of the chat. */
const arrived = async () => {
  const page = await host().query({ kind: "task_timeline", task_id: ids.tHeaders, before_seq: null, limit: 100 }, allGrants);
  return page.kind === "task_timeline" ? page.items.filter((i) => i.item.kind === "user_message" && i.item.text === said).length : null;
};

function change(taskId: string, over: Partial<Task>): Task {
  const task = { ...host().tasks.find((t) => t.task_id === taskId)!, ...over };
  host().tasks = host().tasks.map((t) => t.task_id === taskId ? task : t);
  host().emit({ type: "task_upserted", task });
  return task;
}
/** A chat whose last reply has ended, open with a message written in it. */
async function chat(text = said, over: Partial<Task> = {}) {
  change(ids.tHeaders, { conversation: true, mode: "ask", state: "completed", github: undefined, ...over });
  const project = { ...host().projects.find((p) => p.project_id === ids.pTide)!, active_writer: null };
  host().projects = host().projects.map((p) => p.project_id === project.project_id ? project : p);
  host().emit({ type: "project_upserted", project });
  await tick();
  app.ui.selectTask(ids.pTide, ids.tHeaders);
  app.ui.saveDraft(ids.pTide, ids.tHeaders, { text });
}
async function view(place?: Whereabouts) {
  if (place) stops.push(watchDoubts(app, place));
  render(<AppProvider app={app}><Toasts /><RouteProvider value={{ tab: "talk", depth: 0, active: true, route: { screen: "talk" } }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(900);
}
/** Every send from here on; the first `lost` of them never reach the computer. */
function sends(lost: number) {
  const seen: CommandEnvelope[] = [], real = host().command.bind(host());
  vi.spyOn(host(), "command").mockImplementation((env, grants) => {
    if (!["resume_task", "send_message", "create_task"].includes(env.body.command)) return real(env, grants);
    seen.push(env);
    return seen.length <= lost ? new Promise(() => {}) : real(env, grants);
  });
  return seen;
}
async function tapSend() {
  fireEvent.click(screen.getByRole("button", { name: /^(Send|Continue)$/ }));
  await tick(200);
}
async function away() { await act(async () => window.__sim!.offline()); await tick(600); }
async function back(ms = 3000) {
  await act(async () => window.__sim!.online());
  while (app.session.link.get().state !== "online") await tick(100);
  await tick(ms);
}

it("says it is waiting for the computer, then sends the message that never arrived, once", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await away();
  expect(screen.getByText("Waiting for studio")).toBeTruthy();
  expect(screen.getByText("Øphio will check when it’s back, and send your message if it didn’t arrive.")).toBeTruthy();
  // One card says it all: nothing that can't work, and no second "Offline".
  for (const name of ["Check", "Send again", "Report"]) expect(screen.queryByRole("button", { name })).toBeNull();
  expect(document.querySelector(".composer__connection")).toBeNull();
  await back();
  expect(seen).toHaveLength(2);
  // Under its first id, so the computer could never have acted on both.
  expect(seen[1]!.command_id).toBe(seen[0]!.command_id);
  expect(await arrived()).toBe(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
  await away(); await back();
  expect(seen).toHaveLength(2);
});

it("does not send again a message the computer already has", async () => {
  await chat(); await view();
  const seen = sends(0);
  window.__sim!.dropNextReceipt();
  await tapSend(); await away(); await back();
  expect(seen).toHaveLength(1);
  expect(await arrived()).toBe(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});

it("“Don’t send again” keeps the message here, and it is still checked", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await away();
  fireEvent.click(screen.getByRole("button", { name: "Don’t send again" })); await tick();
  expect(screen.getByText("Your message may have arrived. Øphio will check when it’s back.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Don’t send again" })).toBeNull();
  await back();
  expect(seen).toHaveLength(1);
  expect(screen.getByText("Not sent yet")).toBeTruthy();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(said);
});

it("leaves a message the person has since edited for them to send", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await away();
  fireEvent.change(screen.getByRole("textbox"), { target: { value: `${said} And the imports.` } }); await tick();
  expect(screen.getByText("Your message may have arrived. Øphio will check when it’s back.")).toBeTruthy();
  await back();
  expect(seen).toHaveLength(1);
  expect(screen.getByText("Not sent yet")).toBeTruthy();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(`${said} And the imports.`);
});

it("asks the person when the computer restarted, since it can't tell a repeat any more", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await away();
  (host() as { bootEpoch: string }).bootEpoch = "0192f7a1-0000-7000-8000-00000000b002";
  await back();
  expect(seen).toHaveLength(1);
  expect(attempt()?.phase).toBe("unknown");
  expect(screen.getByText("It may have arrived")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Send anyway" })).toBeTruthy();
});

it("still sends when only the chat's version moved while the phone was away", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await away();
  change(ids.tHeaders, { revision: host().tasks.find((t) => t.task_id === ids.tHeaders)!.revision + 1, title: "Response headers" });
  await back();
  expect(await arrived()).toBe(1);
  expect(seen.length).toBeGreaterThan(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toBeNull();
});

it("does not send into a chat that has moved on", async () => {
  await chat(); await view();
  sends(1);
  await tapSend(); await away();
  change(ids.tHeaders, { revision: host().tasks.find((t) => t.task_id === ids.tHeaders)!.revision + 1, state: "failed" });
  await back();
  expect(await arrived()).toBe(0);
  expect(attempt()?.phase).toMatch(/not_delivered|rejected/);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(said);
});

it("goes at most once over each connection", async () => {
  await chat(); await view();
  const seen = sends(Infinity);
  await tapSend(); await away(); await back(60_000);
  expect(seen).toHaveLength(2);
  await away(); await back(60_000);
  expect(seen).toHaveLength(3);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(said);
});

it("comes back to the person when the repeat fails too", async () => {
  await chat(); await view();
  sends(1);
  await tapSend(); await away();
  const again = vi.spyOn(app.session, "command").mockRejectedValue(new OutcomeUnknownError("unanswered"));
  await back(30_000);
  expect(again).toHaveBeenCalledTimes(1);
  expect(screen.getByText("Not sent yet")).toBeTruthy();
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(said);
});

it("sends it while another chat is open, and says so there only when it could not", async () => {
  await chat();
  const open = vi.fn();
  await view({ visible: () => [app.ui], open });
  const seen = sends(1);
  await tapSend(); await away();
  await act(async () => app.ui.selectTask(ids.pTide, ids.tDash)); await tick();
  await back();
  expect(seen).toHaveLength(2);
  expect(await arrived()).toBe(1);

  await act(async () => { app.ui.selectTask(ids.pTide, ids.tHeaders); }); await tick(20_000);
  change(ids.tHeaders, { state: "completed" }); await tick();
  await act(async () => { app.ui.saveDraft(ids.pTide, ids.tHeaders, { text: "And one more." }); }); await tick();
  const more = sends(1);
  await tapSend(); await away();
  await act(async () => {
    app.ui.saveDraft(ids.pTide, ids.tHeaders, { text: "And two more." });
    app.ui.selectTask(ids.pTide, ids.tDash);
  });
  await back();
  expect(more).toHaveLength(1);
  const title = host().tasks.find((t) => t.task_id === ids.tHeaders)!.title;
  expect(screen.getByText(`Your message in “${title}” wasn’t sent.`)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Open conversation" }));
  expect(open).toHaveBeenCalledWith(ids.pTide, ids.tHeaders);
});

it("never sends a message into a reply that has ended since", async () => {
  await chat(said, { state: "working", current_run: ids.rHeaders }); await view();
  const seen = sends(1);
  await tapSend();
  expect(seen[0]?.body.command).toBe("send_message");
  await away();
  expect(screen.getByRole("button", { name: "Don’t send again" })).toBeTruthy();
  change(ids.tHeaders, { current_run: ids.rRepeatChat, revision: 99 });
  await back();
  expect(seen).toHaveLength(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)?.text).toBe(said);
});

it("never starts something new by itself", async () => {
  await chat(); app.ui.selectTask(ids.pTide, null);
  app.ui.saveDraft(ids.pTide, null, { text: "Look at the flaky login test" });
  await view();
  const seen = sends(1);
  fireEvent.click(screen.getByRole("button", { name: /^(Send|Start task|Start)$/ })); await tick(200);
  expect(seen[0]?.body.command).toBe("create_task");
  await away();
  expect(screen.getByText("Waiting for studio")).toBeTruthy();
  expect(screen.getByText(/^Your (message|request) may have arrived\. Øphio will check when it’s back\.$/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Don’t send again" })).toBeNull();
  await back();
  expect(seen).toHaveLength(1);
  expect(app.ui.draft(ids.pTide, null)).toMatchObject({ text: "Look at the flaky login test", attempt: { phase: "not_delivered" } });
});

/** Typed under the message while it was on its way, before the phone lost touch. */
const next = "And then the imports.";
const typeNext = async () => { fireEvent.change(screen.getByRole("textbox"), { target: { value: next } }); await tick(0); };
const saved = () => Object.values(app.ui.get().savedDrafts).flat().map((d) => d.text);

it("brings back what was typed under a message in doubt once that message turns out to have arrived", async () => {
  await chat(); await view();
  const seen = sends(0);
  window.__sim!.dropNextReceipt();
  fireEvent.click(screen.getByRole("button", { name: /^(Send|Continue)$/ }));
  await typeNext(); await tick(200); await away();
  expect(attempt()?.phase).toBe("unknown");
  expect(saved()).toEqual([next]);
  await back();
  expect(seen).toHaveLength(1);
  expect(await arrived()).toBe(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: next });
  expect(attempt()).toBeFalsy();
  expect(saved()).toEqual([]);
});

it("brings it back too when the message in doubt went again by itself", async () => {
  await chat(); await view();
  const seen = sends(1);
  await tapSend(); await typeNext(); await away(); await back();
  expect(seen).toHaveLength(2);
  expect(await arrived()).toBe(1);
  expect(app.ui.draft(ids.pTide, ids.tHeaders)).toMatchObject({ text: next });
  expect(saved()).toEqual([]);
});

it.each([null, "Already written there"])("keeps it with the chat a first message in doubt had started (with %s in it)", async (there) => {
  await chat(); await view();
  act(() => app.ui.newConversation(ids.pTide)); await tick();
  const before = new Set(host().tasks.map((t) => t.task_id));
  window.__sim!.dropNextReceipt();
  fireEvent.change(screen.getByRole("textbox"), { target: { value: "Where are rate limits set?" } });
  fireEvent.click(screen.getByRole("button", { name: "Start conversation" }));
  await typeNext(); await tick(200); await away();
  expect(saved()).toEqual([next]);
  const { task_id } = host().tasks.find((t) => !before.has(t.task_id))!;
  if (there) act(() => app.ui.saveDraft(ids.pTide, task_id, { text: there }));
  await back();
  expect(app.ui.draft(ids.pTide, task_id)?.text).toBe(there ?? next);
  // Never over words that were there: then it waits in that chat's Saved drafts.
  expect(app.ui.get().savedDrafts[draftKey(ids.pTide, task_id)]?.map((d) => d.text) ?? []).toEqual(there ? [next] : []);
  expect(saved()).toEqual(there ? [next] : []);
});
