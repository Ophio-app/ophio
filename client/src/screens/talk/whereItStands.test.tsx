// SPDX-License-Identifier: Apache-2.0
// What a chat says at its end: what the agent is doing, what it came to,
// what it asks, and what happens next.
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { flowIds, seedFlow } from "../../dev/sim/flow";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { seeConversation } from "../../dev/sim/showFull";
import { HostSession } from "../../host/session";
import type { Shown, TaskProgress } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { resetAnswering } from "../work/answering";
import Receipt from "../work/Receipt";
import { resetSetAside } from "../work/setAside";
import { readAnswers, writeAnswers } from "./previewAnswers";
import Talk from "./Talk";
import { TurnNow } from "./TurnNow";

let app: App;
const tick = (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const host = () => window.__sim!.host;
const runId = (task: string) => host().tasks.find((t) => t.task_id === task)!.current_run!;

beforeEach(async () => {
  vi.useFakeTimers(); localStorage.clear(); resetSetAside(); resetAnswering();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => {} };
  session.start(); await tick(900);
  act(() => {
    seedFlow(host());
    // Nothing else changes files in the project.
    const project = { ...host().projects.find((p) => p.project_id === ids.pTide)!, active_writer: null };
    host().projects = host().projects.map((p) => p.project_id === ids.pTide ? project : p);
    host().emit({ type: "project_upserted", project });
  });
  await tick();
});
afterEach(() => { cleanup(); app.ui.retire(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

async function chat(taskId: string) {
  app.ui.selectTask(ids.pTide, taskId);
  render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", route: { screen: "talk" }, depth: 0, active: true }}><Talk route={{ screen: "talk" }} /></RouteProvider></AppProvider>);
  await tick(900);
  seeConversation();
}
async function receipt(taskId: string) {
  const route = { screen: "receipt" as const, taskId };
  render(<AppProvider app={app}><RouteProvider value={{ tab: "work", route, depth: 1, active: true }}><Receipt route={route} /></RouteProvider></AppProvider>);
  await tick(900);
}
const sent = (command: { mock: { calls: unknown[][] } }) => command.mock.calls.map((c) => c[0] as { command: string; text?: string; task_id?: string })
  .filter((c) => ["send_message", "resume_task", "queue_continuation"].includes(c.command));

it("says what a working chat is doing, the step it is on and the one after", async () => {
  await chat(flowIds.working);
  const now = screen.getByRole("region", { name: "What it’s doing now" });
  expect(now.textContent).toContain("The account and alert settings are on the new page.");
  expect(now.textContent).toContain("Step 5 of 7");
  expect(now.textContent).toContain("Move the billing settings");
  expect(now.textContent).toMatch(/Next\s*Send old links to the new page/);
  expect(within(now).queryByRole("list")).toBeNull();
  fireEvent.click(within(now).getByRole("button", { name: /Step 5 of 7/ }));
  expect(within(now).getAllByRole("listitem")).toHaveLength(7);
  expect(within(now).getByText("Move the billing settings", { selector: "[aria-current] span" })).toBeTruthy();
});

it("doesn't say again below what its last message already says", async () => {
  await chat(flowIds.working);
  const say = async (over: Partial<TaskProgress>) => {
    const task = host().tasks.find((t) => t.task_id === flowIds.working)!;
    const next = { ...task, progress: { run_id: task.current_run!, at: Date.now(), steps: [], ...over } };
    host().tasks = host().tasks.map((t) => t === task ? next : t);
    act(() => host().emit({ type: "task_upserted", task: next }));
    await tick();
  };
  const words = "I moved the alert settings over. Now I’m checking the links.";
  act(() => host().emit({ type: "timeline_appended", task_id: flowIds.working,
    item: { seq: host().seq + 1, at: Date.now(), run_id: runId(flowIds.working), item: { kind: "agent_message", text: words, partial: false } } }));
  await say({ saying: words });
  expect(document.body.textContent!.split("I moved the alert settings over.")).toHaveLength(2);
});

it("says what the computer saw it do while neither it nor the conversation has said anything", () => {
  const task = app.session.state.get().tasks[flowIds.working]!;
  const silent = { ...task, progress: { run_id: task.current_run!, at: Date.now(), doing: "Running the export tests", steps: [] } };
  const now = (lastStep: string | null) => <AppProvider app={app}><TurnNow task={silent} summary waiting={false} lastStep={lastStep} /></AppProvider>;
  const { rerender } = render(now(null));
  expect(document.body.textContent).toContain("Running the export tests");
  rerender(now("Edited src/export.ts"));
  expect(document.body.textContent).toContain("Edited src/export.ts");
  expect(document.body.textContent).not.toContain("Running the export tests");
});

it("says a finished turn needs nothing, and keeps what was left for later a tap away", async () => {
  await chat(flowIds.settled);
  expect(screen.getByText("Done. Nothing needed from you.")).toBeTruthy();
  expect(screen.getByText("Left for later · 2")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Carry on" })).toBeNull();
});

it("lists the tasks a chat started, the one that asks first, answered without leaving the chat", async () => {
  await chat(flowIds.going);
  const tasks = screen.getByRole("region", { name: "1 of 2 tasks from this chat needs you" });
  const rows = within(tasks).getAllByRole("listitem");
  expect(rows[0]!.textContent).toContain("Keep yesterday’s totals ready");
  expect(rows[1]!.textContent).toContain("Load the charts after the numbers");
  expect(within(tasks).getByText("The result will show up here.")).toBeTruthy();
  expect(screen.queryByText("Done. Nothing needed from you.")).toBeNull();
});

it("sends several answers together, in one message", async () => {
  await chat(flowIds.asks);
  const command = vi.spyOn(app.session, "command");
  const [first, second] = screen.getAllByRole("group").filter((g) => g.className === "ask__question");
  expect(first!.textContent).toContain("Should people stay signed in for a week or until they sign out?");
  fireEvent.click(within(first!).getByRole("button", { name: /^Do what it suggests/ }));
  expect(sent(command)).toEqual([]);
  fireEvent.click(within(second!).getAllByRole("button")[0]!);
  fireEvent.click(screen.getByRole("button", { name: "Send 2 answers" }));
  expect(screen.getByText(/^You answered: /)).toBeTruthy();
  await tick();
  expect(sent(command)).toHaveLength(1);
  expect(sent(command)[0]!.text).toMatch(/^1\. .*stay signed in.*Go with what you recommend\.\n2\. .*sender address.*done it/s);
});

it("keeps the answers when they don't arrive, and sends those again, not what is typed since", async () => {
  await chat(flowIds.asks);
  const first = () => screen.getAllByRole("group").filter((g) => g.className === "ask__question")[0]!;
  fireEvent.click(within(first()).getByRole("button", { name: /^Do what it suggests/ }));
  const command = vi.spyOn(app.session, "command").mockRejectedValue(new Error("offline"));
  fireEvent.click(screen.getByRole("button", { name: "Send 1 of 2 answers" }));
  await tick();
  expect(screen.queryByText(/^You answered: /)).toBeNull();
  expect(within(first()).getByRole("button", { name: /^Do what it suggests/ }).getAttribute("aria-pressed")).toBe("true");
  // Said once, with the way to send it again.
  const said = screen.getByRole("alert");
  expect(said.textContent).toContain("Couldn’t send");
  act(() => app.ui.saveDraft(ids.pTide, flowIds.asks, { text: "Something else I was writing" }));
  command.mockClear().mockRestore();
  const again = vi.spyOn(app.session, "command");
  fireEvent.click(within(said).getByRole("button", { name: "Try again" }));
  await tick();
  expect(sent(again)).toHaveLength(1);
  expect(sent(again)[0]!.text).toContain("Go with what you recommend.");
  expect(app.ui.draft(ids.pTide, flowIds.asks)?.text).toBe("Something else I was writing");
});

it("says why a failed turn ended, and that nothing is running", async () => {
  await chat(flowIds.failed);
  const card = screen.getByRole("region", { name: "Didn’t finish" });
  expect(card.textContent).toContain("The connection to the model dropped three times in a row.");
  expect(within(card).getByRole("button", { name: "Try again" })).toBeTruthy();
  expect(within(card).getByText("Nothing is running now.")).toBeTruthy();
});

const PAGE: Extract<Shown, { what: "preview" }> = { what: "preview", preview_id: "pv", label: "Export", url: "http://127.0.0.1:5173", note: "Try it.",
  questions: [
    { question: "Is the button easy to find?", multi_select: false, secret: false, options: [] },
    { question: "Does the date range read well?", multi_select: false, secret: false, options: [] },
  ] };
async function showsPage(taskId: string): Promise<number> {
  const at = host().runs.find((r) => r.run_id === runId(taskId))!.ended_at! - 500;
  act(() => host().emit({ type: "timeline_appended", task_id: taskId, item: { seq: host().seq + 1, at, run_id: runId(taskId), item: { kind: "shown", shown: PAGE } } }));
  await tick();
  return at;
}

it.each([["chat", chat], ["receipt", receipt]] as const)("counts what it asks about a page before saying nothing is needed, in the %s", async (_, open) => {
  await open(flowIds.settled);
  const at = await showsPage(flowIds.settled);
  seeConversation();
  expect(screen.getByText(/It asks 2 questions about the page it showed you\.$/)).toBeTruthy();
  expect(screen.queryByText(/Nothing needed from you/)).toBeNull();
  act(() => { writeAnswers(flowIds.settled, at, { ...readAnswers(flowIds.settled, at, PAGE.questions!), submitted: true, sentAt: Date.now() }); });
  expect(screen.queryByText(/questions about the page it showed you/)).toBeNull();
});

it("opens what changed, one file after the other", async () => {
  const run = host().runs.find((r) => r.run_id === runId(flowIds.settled))!;
  const file = (path: string, diff: boolean) => ({ path, change: "modified" as const, provenance: "native" as const, added: 1, removed: 1,
    ...(diff ? { diff: { text: `--- a/${path}\n+++ b/${path}\n@@ -1 +1 @@\n-old\n+new in ${path}`, truncated: false } } : {}) });
  const next = { ...run, outcome: { ...run.outcome!, changed_files: [file("a.ts", true), file("b.ts", false), file("c.ts", true)] } };
  host().runs = host().runs.map((r) => r === run ? next : r);
  act(() => host().emit({ type: "run_upserted", run: next }));
  await receipt(flowIds.settled);
  fireEvent.click(screen.getByRole("button", { name: "See changes · 3 files" }));
  const sheet = screen.getByRole("dialog", { name: /What changed/ });
  expect(sheet.textContent).toContain("File 1 of 2");
  expect(sheet.textContent).toContain("new in a.ts");
  fireEvent.click(within(sheet).getByRole("button", { name: "Next file" }));
  expect(sheet.textContent).toContain("new in c.ts");
  expect((within(sheet).getByRole("button", { name: "Next file" }) as HTMLButtonElement).disabled).toBe(true);
});

it("offers no See changes on a receipt whose list is all there is", async () => {
  await receipt(flowIds.settled);
  expect(screen.getByText("src/export/screen.tsx")).toBeTruthy();
  expect(screen.getByText(/What changed inside it wasn’t recorded/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: /See changes/ })).toBeNull();
});
