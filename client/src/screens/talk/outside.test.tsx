// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { showFull } from "../../dev/sim/showFull";
import { OUTSIDE_CONVERSATIONS_FEATURE } from "../../host/requestPolicy";
import { HostSession } from "../../host/session";
import type { Command, OutsideConversation } from "../../protocol/types";
import { Shell } from "../../shell/Shell";
import { defaultAccess } from "./access";

let app: App | undefined;
const sim = () => window.__sim!;
const button = (name: string | RegExp) => screen.getByRole("button", { name });
const front = () => document.querySelector<HTMLElement>(".tab:not(.is-hidden) .route:not(.is-hidden)")!;
const current = () => within(front());
const commands = () => Object.values(app!.session.commands.get()).map(c => c.body);
const tick = async (ms = 400) => {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); await vi.dynamicImportSettled(); });
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
};

beforeAll(async () => {
  await Promise.all([import("./Talk"), import("./OutsideChats"), import("./CarryOn")]);
});
beforeEach(() => {
  localStorage.clear(); vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(() => {
  cleanup(); app?.session.stop(); sim()?.host.dispose(); app = undefined;
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

async function start({ project = ids.pNotes, feature = true, codexAsk = true, patchList }: {
  project?: string; feature?: boolean; codexAsk?: boolean; patchList?: (rows: OutsideConversation[]) => OutsideConversation[];
} = {}) {
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  if (!feature) sim().host.host.capabilities.features = sim().host.host.capabilities.features.filter(f => f !== OUTSIDE_CONVERSATIONS_FEATURE);
  // The ordinary simulator fixture represents an older Codex that cannot
  // prove it will hold Ask read-only. Exercise a computer that can, too.
  if (codexAsk) sim().host.harnesses = sim().host.harnesses.map(h => h.kind !== "codex" ? h : ({
    ...h, modes: h.modes?.map(m => m.mode !== "ask" ? m : ({ ...m, availability: { state: "available" }, enforcement: "Read-only" })),
  }));
  const read = sim().host.query.bind(sim().host);
  const query = vi.spyOn(sim().host, "query").mockImplementation(async q => {
    const data = await read(q);
    if (patchList && data.kind === "outside_conversations") data.view.conversations = patchList(data.view.conversations);
    return data;
  });
  app.ui.selectProject(project);
  app.ui.showTaskList();
  session.start(); await vi.advanceTimersByTimeAsync(900);
  render(<AppProvider app={app}><Shell /></AppProvider>);
  await tick();
  return query;
}

async function open(title: RegExp) {
  fireEvent.click(button(title));
  await tick();
}
function send(prompt: string) {
  fireEvent.change(current().getByRole("textbox"), { target: { value: prompt } });
  const submit = current().getByRole("button", { name: "Start conversation" }) as HTMLButtonElement;
  expect(submit.disabled, front().querySelector(".composer__hint")?.textContent).toBe(false);
  fireEvent.click(submit);
}

it("hides the section on an older computer, without sending either new query or the new command field", async () => {
  const query = await start({ feature: false });
  expect(screen.queryByRole("heading", { name: "On your computer" })).toBeNull();
  expect(query.mock.calls.some(([q]) => q.kind.startsWith("outside_conversation"))).toBe(false);
  const hostCommand = vi.spyOn(sim().host, "command");
  const cmd = { command: "create_task", continue_outside: { harness: "codex", native_session: "example" } } as Command;
  await expect(app!.session.command(cmd)).rejects.toMatchObject({ error: { code: "incompatible_version" } });
  expect(hostCommand).not.toHaveBeenCalled();
});

it("omits an empty project section, even on a computer that can list outside conversations", async () => {
  const query = await start({ project: ids.pGarden });
  expect(query).toHaveBeenCalledWith({ kind: "outside_conversations", project_id: ids.pGarden });
  expect(screen.queryByRole("heading", { name: "On your computer" })).toBeNull();
});

it("names each app and agent, shows busy and waiting only where reported, and reads again on a pull", async () => {
  const query = await start();
  expect(screen.getByRole("heading", { name: "On your computer" })).toBeTruthy();
  expect(button(/Make offline notes sync reliably/).textContent).toMatch(/T3 Code · Claude Code · [12] min ago.*Open on the computer/);
  expect(button(/Trace duplicate tags in exports/).textContent).toMatch(/Terminal · Codex · [89] min ago/);
  expect(button(/Trace duplicate tags in exports/).textContent).not.toContain("Open on the computer");
  expect(button(/Check the new import preview/)).toBeTruthy();
  const listReads = () => query.mock.calls.filter(([q]) => q.kind === "outside_conversations").length;
  const first = listReads();
  await tick(5000);
  expect(listReads()).toBe(first);
  const body = front().querySelector(".screen__body")!;
  fireEvent.touchStart(body, { touches: [{ identifier: 1, clientX: 80, clientY: 30 }] });
  fireEvent.touchEnd(body, { changedTouches: [{ identifier: 1, clientX: 82, clientY: 130 }] });
  await tick();
  expect(listReads()).toBe(first + 1);
  act(() => app!.ui.selectTalkProject(ids.pTide));
  await tick();
  const row = button(/Decide how long to retry a webhook/);
  expect(row.querySelector('[data-status="attention"]')?.textContent).toBe("Needs you");
  expect(row.textContent).toContain("Waits for you on the computer");
  expect(row.querySelector('[data-status="desktop"]')?.textContent).toBe("Open on the computer");
});

it("puts only the three most recent matching chats in the quiet section, and opens the broader list", async () => {
  await start({ patchList: rows => {
    if (rows.length !== 3) return rows;
    const c = rows[0]!;
    return [
      { ...c, title: "Too old for the small list", native_session: "old", last_activity: Date.now() - 8 * 86_400_000 },
      ...rows.slice().reverse(),
      { ...c, title: "An extra recent conversation", native_session: "extra", last_activity: rows.at(-1)!.last_activity - 1000 },
      { ...c, title: "A different project", native_session: "another", project_id: ids.pGarden },
      { ...c, title: "An unsupported agent", native_session: "unsupported", harness: "pi" },
    ];
  } });
  const section = within(screen.getByRole("heading", { name: "On your computer" }).closest("section")!);
  expect(section.getAllByRole("button").map(el => el.textContent)).toEqual([
    "See all", expect.stringContaining("Make offline notes sync reliably"), expect.stringContaining("Trace duplicate tags in exports"), expect.stringContaining("Check the new import preview"),
  ]);
  await open(/^See all$/);
  expect(button(/An extra recent conversation/)).toBeTruthy();
  expect(button(/Too old for the small list/)).toBeTruthy();
  fireEvent.click(current().getByRole("radio", { name: "All projects" })); await tick();
  expect(current().getByRole("heading", { name: "Other folders" })).toBeTruthy();
  expect(current().getByText("seed-library")).toBeTruthy();
});

it("uses the first available words for a conversation the other app did not title", async () => {
  await start({ patchList: rows => rows.map((row, i) => i === 0 ? { ...row, title: null } : row) });
  expect(button(/Two notes I wrote offline synced in the wrong order/)).toBeTruthy();
});

it("shows the copied chat immediately, sends the exact first message, and reads only history before the copy", async () => {
  const query = await start();
  await open(/Trace duplicate tags in exports/);
  expect(current().getByRole("heading", { name: "Earlier, in Terminal" })).toBeTruthy();
  expect(commands().filter(c => c.command === "create_task")).toHaveLength(0);
  send("What would a small fix look like?");
  expect(current().getByRole("heading", { name: "New conversation" })).toBeTruthy();
  expect(within(current().getByRole("list", { name: "New conversation" })).getByText("What would a small fix look like?")).toBeTruthy();
  expect(current().getByText("Sending", { exact: true })).toBeTruthy();
  await tick(1400);
  const body = commands().find(c => c.command === "create_task");
  expect(body).toEqual({
    command: "create_task", agent_chosen: true, project_id: ids.pNotes, kind: "coding", mode: "ask", conversation: true,
    continue_outside: { harness: "codex", native_session: "019ce635-399a-7b54-8e4f-d980c4a1789c" },
    harness: "codex", model: "gpt-6-astra", effort: "medium", title: null, bundle: null, mission: null, target_id: null,
    placement: { mode: "start_now" }, launch_policy: "bypass_permissions", access: defaultAccess(ids.pNotes), prompt: "What would a small fix look like?",
  });
  const copied = sim().host.tasks.find(t => t.continued_from)!;
  expect(app!.ui.get().taskByProject[ids.pNotes]).toBe(copied.task_id);
  expect(current().queryByRole("region", { name: /^Earlier, in/ })).toBeNull();
  showFull(front()); await tick(100);
  expect(query).toHaveBeenCalledWith({ kind: "outside_conversation", ...body?.continue_outside, before: copied.continued_from!.at });
  expect(current().getByRole("heading", { name: "Earlier, in Terminal" })).toBeTruthy();
});

it("opens T3 Code from the busy preview and collapses older history in the copied chat", async () => {
  await start();
  const openExternal = vi.spyOn(app!.platform, "openExternal").mockResolvedValue(undefined);
  await open(/Make offline notes sync reliably/);
  expect(current().getByText(/^Reply here and .+ carries on in a copy\. The conversation on the computer stays as it is and won’t see your reply\.$/)).toBeTruthy();
  fireEvent.click(button("Open in T3 Code"));
  expect(openExternal).toHaveBeenCalledWith("t3code://thread/29f19846-515e-4281-ad21-f875681135ea");
  send("Please explain how to verify the order."); await tick(1400);
  expect(current().queryByRole("region", { name: /^Earlier, in/ })).toBeNull();
  showFull(front()); await tick(100);
  const earlier = within(current().getByRole("region", { name: "Earlier, in T3 Code" }));
  expect(earlier.getAllByRole("listitem")).toHaveLength(2);
  expect(earlier.queryByText(/^Two notes I wrote offline/)).toBeNull();
  fireEvent.click(earlier.getByRole("button", { name: "Show earlier" }));
  expect(earlier.getAllByRole("listitem")).toHaveLength(4);
  expect(earlier.getByText(/^Two notes I wrote offline/)).toBeTruthy();
  const created = commands().find(c => c.command === "create_task");
  expect(created).toMatchObject({ harness: "claude_code", model: null, effort: null });
});

it("opens web links in imported history without interpreting its local paths", async () => {
  const query = await start();
  const openExternal = vi.spyOn(app!.platform, "openExternal").mockResolvedValue(undefined);
  const href = "https://example.invalid/sync-guide";
  const read = query.getMockImplementation()!;
  query.mockImplementation(async q => {
    const data = await read(q);
    if (data.kind === "outside_conversation" && "preview" in data) {
      data.preview.messages = [...data.preview.messages, { role: "agent", at: null, text: `Read the [sync guide](${href}) or [local notes](docs/notes.md).` }];
    }
    return data;
  });
  await open(/Make offline notes sync reliably/);
  expect(current().queryByRole("link", { name: "local notes" })).toBeNull();
  fireEvent.click(current().getByRole("link", { name: "sync guide" }));
  expect(openExternal).toHaveBeenCalledExactlyOnceWith(href);
});

it("adds the exact worktree folder before enabling the composer", async () => {
  await start();
  await open(/Check the new import preview/);
  expect(current().getByText(/separate copy of the project/)).toBeTruthy();
  expect(current().queryByRole("textbox")).toBeNull();
  fireEvent.click(button("Add this folder as a project")); await tick();
  expect(commands()).toContainEqual({ command: "add_project", host_path: "/home/sam/.t3/worktrees/field-notes/import-preview", name: "import-preview" });
  expect(current().getByRole("textbox")).toBeTruthy();
  send("Check this preview again."); await tick(1400);
  const project = sim().host.projects.find(p => p.name === "import-preview");
  expect(commands().find(c => c.command === "create_task")).toMatchObject({ project_id: project?.project_id, harness: "codex" });
});

it("shows a stop toast with the refusal and restores the draft instead of opening a chat", async () => {
  await start();
  await open(/Make offline notes sync reliably/);
  const handle = sim().host.command.bind(sim().host);
  vi.spyOn(sim().host, "command").mockImplementation((env, grants) => env.body.command === "create_task"
    ? Promise.resolve({ command_id: env.command_id, status: "rejected", seq: null, result: null, error: { code: "permission_denied", message: "Copying this conversation is not allowed." } })
    : handle(env, grants));
  send("Keep this draft."); await tick();
  expect(document.querySelector(".toast--stop")?.textContent).toContain("Copying this conversation is not allowed.");
  expect((current().getByRole("textbox") as HTMLTextAreaElement).value).toBe("Keep this draft.");
  expect(sim().host.tasks.some(t => !!t.continued_from)).toBe(false);
});

it("does not start a chat if its agent cannot hold the normal chat permissions", async () => {
  await start({ codexAsk: false });
  await open(/Trace duplicate tags in exports/);
  fireEvent.change(current().getByRole("textbox"), { target: { value: "Check again, please." } });
  expect((button("Start conversation") as HTMLButtonElement).disabled).toBe(true);
  expect(current().getByText(/Codex can’t hold a read-only conversation/)).toBeTruthy();
  expect(commands().filter(c => c.command === "create_task")).toHaveLength(0);
});

it("keeps the copied chat usable if the original transcript has gone", async () => {
  const query = await start();
  await open(/Make offline notes sync reliably/);
  const read = query.getMockImplementation()!;
  query.mockImplementation(async q => {
    if (q.kind === "outside_conversation" && q.before !== undefined) throw { code: "not_found", message: "It was removed" };
    return read(q);
  });
  send("Keep going with the copy."); await tick(1400);
  expect(current().queryByRole("region", { name: /^Earlier, in/ })).toBeNull();
  showFull(front()); await tick(100);
  expect(current().getByText("The original conversation is no longer on your computer.")).toBeTruthy();
  expect(current().getByText("Keep going with the copy.")).toBeTruthy();
});
