// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { MODEL_TOOL_RULES_FEATURE } from "../../app/modelTools";
import { UiStore, type Route } from "../../app/ui";
import { Toasts } from "../../design/Toast";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { HarnessKind, ModelOption, ModelToolRule } from "../../protocol/types";
import { RouteProvider } from "../../shell/Screen";
import { useStore } from "../../state/store";
import { RouteView } from "../routes";

let app: App | undefined;
const sim = () => window.__sim!;
const tick = async (ms = 900) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const loadRoute = async () => {
  await act(async () => { await vi.dynamicImportSettled(); });
  await tick();
};
const route = (harness: HarnessKind = "claude_code", id = "opus"): Route => ({ screen: "model_tools", model: { harness, id } });
const switchInput = () => screen.getByRole<HTMLInputElement>("switch", { name: "Allow native helpers" });
const visibility = () => screen.getByRole<HTMLSelectElement>("combobox", { name: "Show in the model picker" });
const helperButton = () => screen.getByRole("button", { name: "Choose allowed helper models" });

beforeEach(() => {
  localStorage.clear();
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
});
afterEach(() => {
  cleanup(); app?.session.stop(); app = undefined; window.__sim?.host.dispose();
  history.replaceState(null, "", "/");
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
});

async function start({ url = "/", available = true, admin = true, tasks = true } = {}) {
  history.replaceState(null, "", url);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const host = sim().host;
  if (!available) host.host.capabilities.features = host.host.capabilities.features.filter((f) => f !== MODEL_TOOL_RULES_FEATURE);
  if (!admin || !tasks) sim().permissions({ admin, tasks });
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  app.ui.selectProject(ids.pHome);
  app.ui.selectTab("library");
  session.start(); await tick();
  return app;
}

function LibraryStack({ ui }: { ui: UiStore }) {
  const stack = useStore(ui, (s) => s.stacks.library);
  const top = stack.at(-1)!;
  return <RouteProvider value={{ tab: "library", depth: stack.length - 1, active: true, route: top }}>
    <RouteView key={JSON.stringify(top)} route={top} />
  </RouteProvider>;
}

async function show(owner: App, dest?: Route) {
  if (dest) owner.ui.push(dest, "library");
  render(<AppProvider app={owner}><LibraryStack ui={owner.ui} /><Toasts /></AppProvider>);
  await loadRoute();
}

it("opens from Library and lists the current models by tool", async () => {
  const owner = await start();
  await show(owner);
  fireEvent.click(screen.getByRole("button", { name: "Models and helpers" }));
  await loadRoute();
  expect(within(screen.getByRole("region", { name: "Claude Code" })).getByRole("button", { name: "Claude Opus (latest) on Claude Code" })).toBeTruthy();
  const codex = within(screen.getByRole("region", { name: "Codex" }));
  const sol = codex.getByRole("button", { name: "GPT-6-Sol on Codex", description: "Shown in the model picker" });
  expect(sol.querySelector('[data-status="visible"]')).toBeTruthy();
  const host = sim().host;
  await act(async () => {
    host.harnesses = host.harnesses.map((h) => h.kind === "codex" ? { ...h, models: h.models.map((m) => m.id === "gpt-6-sol" ? { ...m, label: "Fresh model name" } : m) } : h);
    host.emit({ type: "harnesses_changed", harnesses: host.harnesses });
  });
  fireEvent.click(screen.getByRole("button", { name: "Fresh model name on Codex" }));
  await loadRoute();
  expect(screen.getByRole("heading", { name: "Fresh model name" })).toBeTruthy();
}, 15_000);

it("uses the inherent default independently from the saved visibility override", async () => {
  const owner = await start();
  const model = { harness: "codex", model: "gpt-6-sol" } as const;
  const host = sim().host;
  await act(async () => {
    host.harnesses = host.harnesses.map((h) => h.kind !== "codex" ? h : {
      ...h, model_identities: { ...h.model_identities, [model.model]: { key: "test", maker_tool: "codex", hidden_by_default: true, show_route: null } },
    });
    host.emit({ type: "harnesses_changed", harnesses: host.harnesses });
  });
  await show(owner, route(model.harness, model.model));
  expect(visibility().selectedOptions[0]!.text).toMatch(/default \(hidden\)/);
  fireEvent.change(visibility(), { target: { value: "show" } });
  expect(visibility().value).toBe("show");
  await tick();
  expect(host.modelTools.query()).toEqual({ rules: [{ ...model, show_route: true, helpers: null }] });
  expect(owner.session.state.get().harnesses.find((h) => h.kind === "codex")!.model_identities?.[model.model]?.show_route).toBe(true);
  fireEvent.change(visibility(), { target: { value: "default" } });
  await tick();
  expect(host.modelTools.query()).toEqual({ rules: [] });
  expect(visibility().selectedOptions[0]!.text).toMatch(/default \(hidden\)/);
});

it("only offers the native toggle without positive support, and queues another instant choice without losing the first", async () => {
  const owner = await start();
  await show(owner, route());
  expect(screen.getByText("A list of allowed helper models isn’t available")).toBeTruthy();
  expect(screen.getByText(/also turns off Claude Code’s slash commands and skills/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Choose allowed helper models" })).toBeNull();
  expect(switchInput().checked).toBe(true);
  sim().latency(450);
  fireEvent.click(switchInput());
  expect(switchInput().checked).toBe(false);
  fireEvent.change(visibility(), { target: { value: "hide" } });
  expect(visibility().value).toBe("hide");
  await tick(1600);
  expect(sim().host.modelTools.query()).toEqual({ rules: [{ harness: "claude_code", model: "opus", show_route: false, helpers: [] }] });
  fireEvent.click(switchInput());
  expect(switchInput().checked).toBe(true);
  await tick(1600);
  expect(sim().host.modelTools.query().rules[0]!.helpers).toBeNull();
});

it("shows a rejected native change at once, then restores the confirmed value and explains the refusal", async () => {
  const owner = await start();
  await show(owner, route());
  // Capability disappears on the computer between viewing the catalog and saving.
  const host = sim().host;
  host.harnesses = host.harnesses.map((h) => h.kind !== "claude_code" ? h : {
    ...h, helper_support: { ...h.helper_support!, disable: { state: "unsupported", reason: "Turned off on the computer" } },
  });
  fireEvent.click(switchInput());
  expect(switchInput().checked).toBe(false);
  await tick();
  expect(switchInput().checked).toBe(true);
  expect(screen.getByText(/Couldn’t change native helper settings\. This tool can’t turn off its own helpers\./)).toBeTruthy();
  expect(host.modelTools.query()).toEqual({ rules: [] });
});

it.each([{ available: false }, { admin: false }])("does not show the entry or query a gated editor with %o", async (options) => {
  const owner = await start(options);
  const query = vi.spyOn(owner.session, "query");
  await show(owner);
  expect(screen.queryByRole("button", { name: "Models and helpers" })).toBeNull();
  act(() => owner.ui.push(route(), "library"));
  await loadRoute();
  expect(screen.queryByRole("switch", { name: "Allow native helpers" })).toBeNull();
  expect(query.mock.calls.some(([query]) => query.kind === "model_tool_rules")).toBe(false);
  if (options.admin === false) {
    const read = expect(owner.session.query({ kind: "model_tool_rules" })).rejects.toMatchObject({ error: { code: "permission_denied" } });
    const write = expect(owner.session.command({ command: "set_model_tool_rule", rule: { harness: "claude_code", model: "opus", show_route: false, helpers: [] } }, { label: "Change model rule" })).rejects.toMatchObject({ error: { code: "permission_denied" } });
    await tick(); await read; await write;
  }
});

it("uses the live catalog with Manage access even without Tasks access", async () => {
  const owner = await start({ tasks: false });
  await show(owner, route());
  expect(switchInput().checked).toBe(true);
});

it("saves an eligible cross-tool list with the chosen model’s effort and reads it back on reopen", async () => {
  const owner = await start({ url: "/?managedHelpers=1" });
  await show(owner, route());
  fireEvent.click(helperButton());
  expect(screen.getByText(/can edit only its project, and only when the main run can edit without asking/)).toBeTruthy();
  expect(screen.getByText(/Runs with restricted access to files or the network can’t use helpers from another tool/)).toBeTruthy();
  const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save allowed models" });
  expect(save.disabled).toBe(true);
  fireEvent.click(screen.getByRole("checkbox", { name: "GPT-6-Sol on Codex" }));
  const effort = screen.getByRole<HTMLSelectElement>("combobox", { name: "Effort for GPT-6-Sol" });
  expect(Array.from(effort.options).map((option) => option.value)).toEqual(["", "low", "medium"]);
  fireEvent.change(effort, { target: { value: "medium" } });
  fireEvent.click(save);
  await tick();
  const expected: ModelToolRule = { harness: "claude_code", model: "opus", show_route: null, helpers: [{ harness: "codex", model: "gpt-6-sol", effort: "medium" }] };
  expect(sim().host.modelTools.query().rules).toEqual([expected]);
  expect(switchInput().checked).toBe(false);
  act(() => owner.ui.back());
  await loadRoute();
  act(() => owner.ui.push(route(), "library"));
  await loadRoute();
  expect(screen.getByText(/Saved helper models: GPT-6-Sol \(Codex\)/)).toBeTruthy();
});

const catalogModel = (id: string, label = id, alias = false): ModelOption => ({
  id, label, is_default: false, suggested_for_computer_use: false,
  details: { alias, efforts: [], default_effort: null },
});

async function setClaudeModels(models: ModelOption[]) {
  const host = sim().host;
  await act(async () => {
    host.harnesses = host.harnesses.map((h) => h.kind === "claude_code" ? { ...h, models } : h);
    host.emit({ type: "harnesses_changed", harnesses: host.harnesses });
  });
}

const helperOption = (name: string) => screen.getByRole<HTMLInputElement>("checkbox", { name: `${name} on Claude Code` });
const claudeHelperNames = () => within(screen.getByRole("group", { name: "Allowed helper models" }))
  .getAllByRole("checkbox", { name: / on Claude Code$/ }).map((option) => option.getAttribute("aria-label"));

it("puts each current fixed Claude model in its shortcut’s place and saves the exact IDs", async () => {
  const owner = await start({ url: "/?managedHelpers=1" });
  await setClaudeModels([
    catalogModel("opus", "Claude Opus 5.5", true),
    catalogModel("fable", "Claude Fable 5.2", true),
    catalogModel("sonnet", "Claude Sonnet 5.5", true),
    catalogModel("haiku", "Claude Haiku 5.5", true),
    catalogModel("claude-fable-5-1", "Claude Fable 5.1"),
    catalogModel("claude-opus-5", "Claude Opus 5"),
    ...["claude-opus-5-5", "claude-fable-5-2", "claude-sonnet-5-5", "claude-haiku-5-5"].map((id) => catalogModel(id)),
  ]);
  const host = sim().host;
  const savedHelper = { harness: "claude_code", model: "claude-sonnet-5-5", effort: null } as const;
  host.modelTools.set({ harness: "claude_code", model: "opus", show_route: null, helpers: [savedHelper] });
  await show(owner, route());
  expect(screen.getByText(/Saved helper models: Claude Sonnet 5\.5 \(Claude Code\)/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Edit allowed helper models" }));
  expect(claudeHelperNames()).toEqual(["Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5", "Fable 5.1", "Opus 5"]
    .map((name) => `${name} · fixed on Claude Code`));
  expect(helperOption("Sonnet 5.5 · fixed").checked).toBe(true);
  expect(screen.queryByText("Choose a fixed model, not a tool alias that can change.")).toBeNull();
  for (const name of ["Haiku 5.5", "Fable 5.2", "Opus 5.5"]) {
    const option = helperOption(`${name} · fixed`);
    expect(option.disabled).toBe(false);
    fireEvent.click(option);
  }
  fireEvent.click(screen.getByRole("button", { name: "Save allowed models" }));
  await tick();
  expect(host.modelTools.query().rules[0]?.helpers).toEqual([
    savedHelper,
    ...["claude-haiku-5-5", "claude-fable-5-2", "claude-opus-5-5"].map((model) => ({ harness: "claude_code", model, effort: null })),
  ]);
});

it("keeps the order of unmatched models and explains hidden models and the selection limit", async () => {
  const owner = await start({ url: "/?managedHelpers=1" });
  const fixedIds = Array.from({ length: 14 }, (_, i) => `claude-opus-5-${i}`);
  await setClaudeModels([
    catalogModel("opus", "Claude Opus 6", true),
    ...fixedIds.map((id) => catalogModel(id)),
  ]);
  const host = sim().host;
  host.modelTools.set({ harness: "claude_code", model: fixedIds[12]!, show_route: false, helpers: null });
  host.modelTools.set({ harness: "claude_code", model: "opus", show_route: null, helpers: fixedIds.slice(0, 12)
    .map((model) => ({ harness: "claude_code", model, effort: null })) });
  await show(owner, route());
  fireEvent.click(screen.getByRole("button", { name: "Edit allowed helper models" }));
  expect(claudeHelperNames()).toEqual(fixedIds.map((_, i) => `Opus 5.${i} · fixed on Claude Code`));
  for (const [name, reason] of [["Opus 5.12", /hidden in the picker/], ["Opus 5.13", /Remove a model to add another/]] as const) {
    const option = helperOption(`${name} · fixed`);
    expect(option.disabled).toBe(true);
    expect(document.getElementById(option.getAttribute("aria-describedby")!)?.textContent).toMatch(reason);
  }
});

it("explains an unavailable cross-tool target and never lets it be selected or saved", async () => {
  const owner = await start({ url: "/?managedHelpers=blocked" });
  await show(owner, route());
  fireEvent.click(helperButton());
  const target = screen.getByRole<HTMLInputElement>("checkbox", { name: "GPT-6-Sol on Codex" });
  expect(target.disabled).toBe(true);
  const reason = target.getAttribute("aria-describedby")!;
  expect(document.getElementById(reason)?.textContent).toMatch(/Sign in to Codex/);
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save allowed models" }).disabled).toBe(true);
  const refusal = expect(owner.session.command({ command: "set_model_tool_rule", rule: { harness: "claude_code", model: "opus", show_route: null, helpers: [{ harness: "codex", model: "gpt-6-sol", effort: null }] } }, { label: "Change model rule" })).rejects.toMatchObject({ error: { code: "unsupported" } });
  await tick(); await refusal;
  expect(sim().host.modelTools.query()).toEqual({ rules: [] });
});

it("shows that Antigravity can’t take helper rules, with the reason", async () => {
  const owner = await start();
  await show(owner, route("antigravity", "gemini-3.8-flash"));
  expect(screen.queryByRole("switch", { name: "Allow native helpers" })).toBeNull();
  expect(screen.getByText(/Antigravity can’t turn off its own helpers for one task yet/)).toBeTruthy();
});

it("offers Antigravity as a helper for another tool where the computer can hold it to reading", async () => {
  const owner = await start({ url: "/?managedHelpers=1" });
  await show(owner, route());
  fireEvent.click(helperButton());
  expect(screen.getByText("An Antigravity helper only reads, even when the main run can edit.")).toBeTruthy();
  const target = screen.getByRole<HTMLInputElement>("checkbox", { name: "Gemini 3.8 Flash on Antigravity" });
  expect(target.disabled).toBe(false);
  fireEvent.click(target);
  fireEvent.click(screen.getByRole("button", { name: "Save allowed models" }));
  await tick();
  expect(sim().host.modelTools.query().rules).toEqual([{ harness: "claude_code", model: "opus", show_route: null, helpers: [{ harness: "antigravity", model: "gemini-3.8-flash", effort: null }] }]);
});

it("doesn’t offer Antigravity as a helper where the computer can’t hold it to reading, and says why", async () => {
  const owner = await start({ url: "/?managedHelpers=blocked" });
  await show(owner, route());
  fireEvent.click(helperButton());
  const target = screen.getByRole<HTMLInputElement>("checkbox", { name: "Gemini 3.8 Flash on Antigravity" });
  expect(target.disabled).toBe(true);
  expect(screen.queryByText(/An Antigravity helper only reads/)).toBeNull();
  expect(document.getElementById(target.getAttribute("aria-describedby")!)?.textContent).toMatch(/only on Linux, where its sandbox can hold it to reading/);
});
