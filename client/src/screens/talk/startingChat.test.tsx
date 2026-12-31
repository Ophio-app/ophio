// SPDX-License-Identifier: Apache-2.0
//
// A chat opens on the tap that starts it: its first message is there, on its
// way, before the computer answers.
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { CommandError, HostSession } from "../../host/session";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { RouteProvider } from "../../shell/Screen";
import { stopStore } from "../control/stops";
import { NEW_CONVERSATION } from "./conversation";
import Talk from "./Talk";

let app: App;
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.stubGlobal("crypto", { getRandomValues: crypto.getRandomValues.bind(crypto), randomUUID: crypto.randomUUID.bind(crypto) });
  const platform = createSimPlatform(); const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await tick(900);
  app.ui.selectProject(ids.pTide);
  await tick(100);
  const route = { screen: "talk" as const };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 0, active: true, route }}><Talk route={route} /></RouteProvider></AppProvider>);
  await tick(100);
  act(() => app.ui.newConversation(ids.pTide));
  await tick(100);
});
afterEach(() => { cleanup(); stopStore(app.session).dispose(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const QUESTION = "Where are rate limits set?\nI can’t find them.";
const field = () => screen.getAllByRole("textbox").at(-1) as HTMLTextAreaElement;
const type = (value: string) => fireEvent.change(field(), { target: { value } });
const start = () => { type(QUESTION); fireEvent.click(screen.getByRole("button", { name: "Start conversation" })); };
const bubbles = () => [...document.querySelectorAll(".talk-user")].map((b) => b.querySelector(".talk-user__text")?.textContent);
const title = () => document.querySelector(".chat-head__title-text")?.textContent;

it("opens the conversation with its message on tap, and becomes the computer's without a second copy or a page to load", async () => {
  window.__sim!.latency(1000);
  const query = vi.spyOn(app.session, "query");
  start();
  // Nothing has been waited for: this is the tap's own render.
  expect(bubbles()).toEqual([QUESTION]);
  expect(document.querySelector(".talk-user")?.textContent).toContain("Sending");
  expect(title()).toBe("Where are rate limits set?");
  expect(document.querySelector(".talk-new")).toBeNull();
  expect(field().value).toBe("");
  // It isn't the computer's yet, and nothing says it is.
  expect(app.ui.get().taskByProject[ids.pTide]).toBeNull();

  type("Only the public ones");
  const seen = new Set<string>();
  for (let i = 0; i < 60; i++) {
    await tick(50);
    seen.add(JSON.stringify(bubbles()));
    expect(screen.queryByLabelText(/^Loading/)).toBeNull();
  }
  expect([...seen]).toEqual([JSON.stringify([QUESTION])]);
  const taskId = app.ui.get().taskByProject[ids.pTide]!;
  expect(app.session.state.get().tasks[taskId]?.conversation).toBe(true);
  expect(query.mock.calls.filter(([q]) => q.kind === "timeline_brief" || q.kind === "task_timeline")).toEqual([]);
  // What was typed meanwhile is that chat's next message, not a new chat's.
  expect(field().value).toBe("Only the public ones");
  expect(app.ui.draft(ids.pTide, taskId)?.text).toBe("Only the public ones");
  expect(app.ui.draft(ids.pTide, NEW_CONVERSATION)).toBeNull();
  expect(Object.values(app.ui.get().savedDrafts).flat()).toEqual([]);
});

it("gives the words back with the reason when the computer refuses, and keeps what was typed since", async () => {
  let refuse!: () => void;
  vi.spyOn(app.session, "command").mockImplementation(() => new Promise((_, no) => {
    refuse = () => no(new CommandError({ code: "temporarily_unavailable", message: "The agent is updating." }, null));
  }));
  start();
  expect(bubbles()).toEqual([QUESTION]);
  type("Only the public ones");
  await tick(0);
  await act(async () => { refuse(); await vi.advanceTimersByTimeAsync(100); });
  expect(bubbles()).toEqual([]);
  expect(title()).toBe("New conversation");
  expect(field().value).toBe(QUESTION);
  expect(document.querySelector(".composer")?.textContent).toContain("The agent is updating.");
  expect(Object.values(app.ui.get().savedDrafts).flat().map((d) => d.text)).toEqual(["Only the public ones"]);
});

it("leaves someone who went elsewhere where they are, and keeps their next message with the chat", async () => {
  window.__sim!.latency(1000);
  start();
  type("Only the public ones");
  act(() => app.ui.leaveTask(false));
  await tick(100);
  expect(app.ui.get().taskList).toBe(true);
  // Going back before the answer shows the same conversation, still on its way.
  act(() => app.ui.newConversation(ids.pTide));
  expect(bubbles()).toEqual([QUESTION]);
  expect(field().value).toBe("Only the public ones");
  act(() => app.ui.leaveTask(false));
  await tick(4000);
  expect(app.ui.get().taskList).toBe(true);
  const chat = Object.values(app.session.state.get().tasks).find((t) => t.conversation && t.title === "Where are rate limits set?")!;
  expect(app.ui.draft(ids.pTide, chat.task_id)?.text).toBe("Only the public ones");
});

it("already looks like the chat it becomes: its model under its name, and nothing to change until it is there", async () => {
  window.__sim!.latency(1000);
  const line = () => document.querySelector(".chat-head__sub .chat-head__model-text")?.textContent;
  expect(document.querySelector(".access__line")).not.toBeNull();
  start();
  expect(document.querySelector(".access__line")).toBeNull();
  expect(document.querySelector(".chat-head__sub--model")).toBeNull();
  const model = line();
  expect(model).toBeTruthy();
  expect(document.querySelector(".chat-head button.chat-head__model")).toBeNull();
  await tick(4000);
  expect(document.querySelector(".chat-head button.chat-head__model")).not.toBeNull();
  expect(line()).toBe(model);
  expect(document.querySelector(".access__line")).toBeNull();
});
