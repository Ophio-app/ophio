// SPDX-License-Identifier: Apache-2.0
import { useState, type ComponentProps } from "react";
import { act, cleanup, fireEvent, isInaccessible, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore, type AgentChoice } from "../../app/ui";
import { claudeModels } from "../../dev/sim/modelCatalog";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { AgentSheet } from "./AgentSheet";
import { readEffortMemory, saveEffortMemory } from "./effortMemory";
import { pickerModelLabel } from "./modelPicker";
import { readModelRouteMemory } from "./modelRoutes";
import type { HarnessInfo, Task } from "../../protocol/types";

let app: App;
beforeEach(async () => {
  localStorage.clear();
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start();
  await vi.advanceTimersByTimeAsync(900);
  session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "claude_code" ? { ...h, models: structuredClone(claudeModels) } : { ...h, installed: { state: "unsupported", reason: "Not installed for this fixture" } }) }));
});
afterEach(() => {
  cleanup();
  app.session.stop();
  window.__sim?.host.dispose();
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
});
const tick = async (ms = 250) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
const fixedExplanation = "Fixed versions stay on that version when a newer one comes out.";
const visibleFixedExplanations = () => screen.queryAllByText(fixedExplanation).filter(element => !isInaccessible(element));
const models = () => within(screen.getByRole("group", { name: "Model" }));
const efforts = () => within(screen.getByRole("group", { name: "Effort" }));
const modelNames = () => models().getAllByRole("button").map(button => button.textContent);
const modelButton = (name: string) => ({ name: name.startsWith("Claude ") ? new RegExp(`^(Claude )?${name.slice(7).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`) : name });
const selectedModel = (name: string) => expect(models().getByRole("button", modelButton(name)).getAttribute("aria-pressed")).toBe("true");

function mountSheet(options: Partial<ComponentProps<typeof AgentSheet>> = {}) {
  const onChange = vi.fn();
  const onClose = vi.fn();
  const project = app.session.state.get().projects[ids.pTide]!;
  function Parent() {
    const [open, setOpen] = useState(true);
    const [value, setValue] = useState<AgentChoice>(options.value ?? { harness: "claude_code", model: null, effort: "high", launchPolicy: "standard" });
    return <AppProvider app={app}>
      <button onClick={() => setOpen(true)}>Open agent picker</button>
      <AgentSheet project={project} {...options} open={open} value={value}
        onChange={choice => { onChange(choice); setValue(choice); }}
        onClose={() => { onClose(); setOpen(false); }} />
    </AppProvider>;
  }
  const mounted = render(<Parent />);
  return { ...mounted, onChange, onClose, project };
}

function chooseModel(name: string) {
  const visible = models().queryByRole("button", modelButton(name));
  if (visible) { fireEvent.click(visible); return; }
  if (!screen.queryByRole("group", { name: "More models" })) fireEvent.click(screen.getByRole("button", { name: "All models" }));
  fireEvent.click(within(screen.getByRole("group", { name: "More models" })).getByRole("button", modelButton(name)));
}

it("starts with the agent default and four current choices, without fixed-version explanation", () => {
  mountSheet();
  expect(claudeModels).toHaveLength(17);
  expect(modelNames()).toEqual(["Agent’s default", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"]);
  selectedModel("Agent’s default");
  expect(screen.getByRole("button", { name: "All models" })).toBeTruthy();
  expect(screen.queryByRole("group", { name: "More models" })).toBeNull();
  expect(visibleFixedExplanations()).toHaveLength(0);
  expect(efforts().getByRole("button", { name: "High" }).getAttribute("aria-pressed")).toBe("true");
});

it("discloses all 18 choices and gives exact versions readable, distinct labels", () => {
  mountSheet();
  fireEvent.click(screen.getByRole("button", { name: "All models" }));
  const more = within(screen.getByRole("group", { name: "More models" }));
  const names = [...modelNames(), ...more.getAllByRole("button").map(button => button.textContent)];
  expect(names).toHaveLength(18);
  expect(new Set(names).size).toBe(18);
  const harness = app.session.state.get().harnesses.find(h => h.kind === "claude_code")!;
  expect(names).toEqual(expect.arrayContaining(["Agent’s default", ...claudeModels.map(model => pickerModelLabel(model, harness.display_name))]));
  expect(more.getAllByRole("button").map(button => button.textContent)).toEqual([
    "Fable 5.1", "Fable 5", "Haiku 4.5", "Opus 5", "Opus 4.8", "Opus 4.7", "Opus 4.6", "Sonnet 4.6",
    "Fable 5.2 · fixed", "Haiku 5.5 · fixed", "Opus 5.5 · fixed", "Sonnet 5.5 · fixed", "Sonnet 5 · fixed",
  ]);
  expect(more.getByRole("button", { name: "Fable 5.2 · fixed" }).parentElement?.previousElementSibling?.textContent).toBe(fixedExplanation);
  expect(more.getByRole("button", { name: "Opus 5.5 · fixed" })).toBeTruthy();
  expect(more.getByRole("button", { name: "Sonnet 5 · fixed" })).toBeTruthy();
  expect(visibleFixedExplanations()).toHaveLength(1);
  fireEvent.click(screen.getByRole("button", { name: "Fewer models" }));
  expect(screen.queryByRole("group", { name: "More models" })).toBeNull();
  expect(visibleFixedExplanations()).toHaveLength(0);
});

it.each([
  ["opus4.6", "Opus 4.6", false],
  ["claude-opus-5-5", "Opus 5.5 · fixed", true],
] as const)("keeps an older or exact choice visible after collapsing and reopening (%s)", async (id, name, fixed) => {
  const { onChange } = mountSheet();
  chooseModel(name);
  selectedModel(name);
  expect(document.activeElement).toBe(models().getByRole("button", { name }));
  expect(models().getAllByRole("button").length).toBeLessThanOrEqual(5);
  expect(within(screen.getByRole("group", { name: "More models" })).queryByRole("button", { name })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Fewer models" }));
  selectedModel(name);
  expect(visibleFixedExplanations()).toHaveLength(fixed ? 1 : 0);
  expect(onChange).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: id }));
  fireEvent.click(screen.getByRole("button", { name: "Open agent picker" }));
  selectedModel(name);
  expect(screen.queryByRole("group", { name: "More models" })).toBeNull();
  expect(visibleFixedExplanations()).toHaveLength(fixed ? 1 : 0);
});

it("does not reshuffle the opening shortlist as choices and effort memory change", () => {
  mountSheet();
  const initial = modelNames();
  for (const name of ["Sonnet 5.5", "Fable 5.2", "Haiku 5.5", "Opus 5.5"]) {
    chooseModel(name);
    fireEvent.click(efforts().getByRole("button", { name: "Low" }));
    selectedModel(name);
    expect(modelNames()).toEqual(initial);
  }
});

it("keeps opening remembered choices stable even after the live effort memory changes", () => {
  saveEffortMemory(app.profile.profileId, {
    models: { claude_code: "opus4.6" },
    efforts: { "claude_code/claude-opus-5-5": "low" },
  });
  mountSheet();
  const initial = modelNames();
  expect(initial).toContain("Opus 4.6");
  expect(initial).not.toContain("Opus 5.5 · fixed");
  expect(visibleFixedExplanations()).toHaveLength(0);
  chooseModel("Fable 5.2");
  fireEvent.click(efforts().getByRole("button", { name: "Medium" }));
  chooseModel("Opus 5.5");
  expect(modelNames()).toEqual(initial);
  selectedModel("Opus 5.5");
});

it("restores effort separately for a shortlisted model and an exact model", async () => {
  mountSheet({ value: { harness: "claude_code", model: "opus", effort: "high", launchPolicy: "standard" } });
  fireEvent.click(efforts().getByRole("button", { name: "Low" }));
  chooseModel("Opus 5.5 · fixed");
  fireEvent.click(efforts().getByRole("button", { name: "Maximum" }));
  chooseModel("Opus 5.5");
  expect(efforts().getByRole("button", { name: "Low" }).getAttribute("aria-pressed")).toBe("true");
  chooseModel("Opus 5.5 · fixed");
  expect(efforts().getByRole("button", { name: "Maximum" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  const memory = readEffortMemory(app.profile.profileId);
  expect(memory.efforts["claude_code/opus"]).toBe("low");
  expect(memory.efforts["claude_code/claude-opus-5-5"]).toBe("max");
  fireEvent.click(screen.getByRole("button", { name: "Open agent picker" }));
  chooseModel("Opus 5.5");
  expect(efforts().getByRole("button", { name: "Low" }).getAttribute("aria-pressed")).toBe("true");
});

it("applies compact picks immediately and keeps them after closing without saving profile memory", async () => {
  const { onChange, onClose } = mountSheet({ compact: true });
  chooseModel("Opus 5.5 · fixed");
  expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: "claude-opus-5-5", effort: null }));
  fireEvent.click(efforts().getByRole("button", { name: "Maximum" }));
  expect(onChange).toHaveBeenLastCalledWith(expect.objectContaining({ model: "claude-opus-5-5", effort: "max" }));
  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  await tick();
  expect(onClose).toHaveBeenCalledOnce();
  expect(readEffortMemory(app.profile.profileId)).toEqual({ efforts: {}, models: {} });
  fireEvent.click(screen.getByRole("button", { name: "Open agent picker" }));
  selectedModel("Opus 5.5 · fixed");
  expect(efforts().getByRole("button", { name: "Maximum" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.queryByRole("group", { name: "More models" })).toBeNull();
});

it("saves compact per-model effort memory when Done is used", async () => {
  const { onClose } = mountSheet({ compact: true });
  chooseModel("Opus 5.5 · fixed");
  fireEvent.click(efforts().getByRole("button", { name: "Maximum" }));
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(onClose).toHaveBeenCalledOnce();
  const memory = readEffortMemory(app.profile.profileId);
  expect(memory.models.claude_code).toBe("claude-opus-5-5");
  expect(memory.efforts["claude_code/claude-opus-5-5"]).toBe("max");
});

it("still saves full-picker project defaults and the chosen permission prompts without starting work", async () => {
  const command = vi.spyOn(app.session, "command");
  const { onChange, onClose, project } = mountSheet();
  chooseModel("Sonnet 5.5");
  fireEvent.click(efforts().getByRole("button", { name: "Medium" }));
  const permissions = within(screen.getByRole("group", { name: "Permission prompts" }));
  fireEvent.click(permissions.getByRole("button", { name: "Accept edits" }));
  expect(permissions.getByRole("button", { name: "Accept edits" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: `Also use this agent, model and effort for new tasks in ${project.name}` }));
  expect(onChange).not.toHaveBeenCalled();
  expect(command).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(command).toHaveBeenCalledWith({ command: "update_project_defaults", project_id: project.project_id, harness: "claude_code", model: "sonnet", effort: "medium" }, expect.anything());
  expect(onChange).toHaveBeenLastCalledWith({ harness: "claude_code", model: "sonnet", effort: "medium", launchPolicy: "accept_edits" });
  expect(onClose).toHaveBeenCalledOnce();
  expect(app.session.state.get().projects[project.project_id]).toMatchObject({ default_harness: "claude_code", default_model: "sonnet", default_effort: "medium" });
  expect(command.mock.calls.every(([body]) => body.command === "update_project_defaults")).toBe(true);
});

it("a next-message pick never changes saved model, effort or project defaults", async () => {
  app.session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "codex" ? { ...h, installed: { state: "available" as const }, modes: s.harnesses.find(x => x.kind === "claude_code")!.modes } : h) }));
  const before = readEffortMemory(app.profile.profileId);
  const command = vi.spyOn(app.session, "command");
  const { onChange } = mountSheet({ nextMessage: true, launchFlags: false, mode: "ask" });
  chooseModel("GPT-6-Astra");
  expect(screen.queryByRole("button", { name: /Also use this agent/ })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ harness: "codex" }));
  expect(readEffortMemory(app.profile.profileId)).toEqual(before);
  expect(command).not.toHaveBeenCalled();
});

it("lists an unavailable conversation agent with its reason and disables it", () => {
  app.session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "codex" ? { ...h, installed: { state: "available" as const }, account: { state: "signed_out" as const, remedy: "Sign in again on the computer." } } : h) }));
  mountSheet({ nextMessage: true, launchFlags: false, mode: "ask" });
  expect(screen.queryByRole("button", { name: "GPT-6-Astra" })).toBeNull();
  expect(screen.getByText(/Codex: Not signed in/)).toBeTruthy();
});

function savedConversation(model: string | null = "haiku4.5", effort: string | null = "low") {
  const state = app.session.state.get();
  const templateTask = Object.values(state.tasks)[0]!;
  const templateRun = Object.values(state.runs)[0]!;
  const task: Task = { ...templateTask, task_id: "memory-chat", conversation: true, harness: "codex", model: "gpt-6-astra", effort: "high", current_run: "latest-codex", updated_at: 30 };
  const current = { ...templateRun, task_id: task.task_id, run_id: "latest-codex", harness: "codex" as const, requested_model: task.model, requested_effort: task.effort, admitted_at: 30 };
  const earlier = { ...templateRun, task_id: task.task_id, run_id: "earlier-claude", harness: "claude_code" as const, requested_model: model, requested_effort: effort, actual_model: "claude-opus-5-5", actual_effort: "high", admitted_at: 20 };
  app.session.state.set(s => ({ ...s,
    harnesses: s.harnesses.map(h => h.kind === "codex" ? { ...h, installed: { state: "available" as const }, modes: s.harnesses.find(x => x.kind === "claude_code")!.modes } : h),
    runs: { ...s.runs, [current.run_id]: current, [earlier.run_id]: earlier },
  }));
  return task;
}
it("recovers a conversation's exact model effort when reconnect history omits its earlier run", async () => {
  const chat = savedConversation();
  saveEffortMemory(app.profile.profileId, { models: { claude_code: "opus" }, efforts: { "claude_code/opus": "max" } });
  const options = { nextMessage: true, launchFlags: false, mode: "ask" as const, conversationTask: chat, value: { harness: chat.harness, model: chat.model, effort: chat.effort } };
  const first = mountSheet(options);
  chooseModel("Claude Haiku 4.5");
  selectedModel("Claude Haiku 4.5");
  expect(efforts().getByRole("button", { name: "Low" }).getAttribute("aria-pressed")).toBe("true");
  chooseModel("GPT-6-Astra");
  expect(efforts().getByRole("button", { name: "High" }).getAttribute("aria-pressed")).toBe("true");
  first.unmount();
  act(() => app.session.state.set(s => ({ ...s, runs: { "latest-codex": s.runs["latest-codex"]! } })));
  const cold = mountSheet(options);
  chooseModel("Claude Haiku 4.5");
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(cold.onChange).toHaveBeenLastCalledWith(expect.objectContaining({ harness: "claude_code", model: "haiku4.5", effort: "low" }));
  expect(readEffortMemory(app.profile.profileId).models.claude_code).toBe("opus");
  expect(readModelRouteMemory(app.profile.profileId)).toEqual({});
});

it("keeps an explicit current model and effort ahead of saved history while switching away and back", () => {
  const chat = savedConversation();
  mountSheet({ nextMessage: true, launchFlags: false, mode: "ask", conversationTask: chat, value: { harness: "claude_code", model: "sonnet", effort: "medium" } });
  chooseModel("GPT-6-Astra");
  chooseModel("Claude Sonnet 5.5");
  selectedModel("Claude Sonnet 5.5");
  expect(efforts().getByRole("button", { name: "Medium" }).getAttribute("aria-pressed")).toBe("true");
});

it("keeps an invalid explicit current selection visible and blocked instead of silently replacing it", () => {
  const chat = savedConversation();
  mountSheet({ nextMessage: true, launchFlags: false, mode: "ask", conversationTask: chat, value: { harness: "claude_code", model: "explicit-removed-model", effort: "low" } });
  expect(screen.getByText(/selected model \(explicit-removed-model\) is unavailable/)).toBeTruthy();
  expect(screen.getByRole("button", { name: "Use this agent" }).hasAttribute("disabled")).toBe(true);
  expect(models().getByRole("button", { name: "Default model · Claude Code" }).getAttribute("aria-pressed")).toBe("false");
});

it("keeps a conversation's explicit native model and effort defaults independent of its other choices", () => {
  const chat = savedConversation(null, null);
  mountSheet({ nextMessage: true, launchFlags: false, mode: "ask", conversationTask: chat, value: { harness: chat.harness, model: chat.model, effort: chat.effort } });
  chooseModel("Default model · Claude Code");
  selectedModel("Default model · Claude Code");
  expect(efforts().getByRole("button", { name: "Agent’s default" }).getAttribute("aria-pressed")).toBe("true");
});

it("explains an unsupported historical effort while retaining its model", () => {
  const chat = savedConversation("haiku4.5", "removed-effort");
  mountSheet({ nextMessage: true, launchFlags: false, mode: "ask", conversationTask: chat, value: { harness: chat.harness, model: chat.model, effort: chat.effort } });
  chooseModel("Claude Haiku 4.5");
  selectedModel("Claude Haiku 4.5");
  expect(efforts().getByRole("button", { name: "Agent’s default" }).getAttribute("aria-pressed")).toBe("true");
  expect(screen.getByText(/doesn’t offer Removed-effort effort.*default/)).toBeTruthy();
});

it("resets disclosure when reopening the sheet", () => {
  mountSheet();
  fireEvent.click(screen.getByRole("button", { name: "All models" }));
  expect(screen.getByRole("group", { name: "More models" })).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  fireEvent.click(screen.getByRole("button", { name: "Open agent picker" }));
  expect(screen.queryByRole("group", { name: "More models" })).toBeNull();
  expect(screen.getByRole("button", { name: "All models" })).toBeTruthy();
});

function addSharedRoute(showRoute: boolean | null = null, hidden = false) {
  const state = app.session.state.get();
  const maker = state.harnesses.find(h => h.kind === "claude_code")!;
  const model = maker.models.find(m => m.id === "claude-opus-5-5")!;
  const identity = { key: "opus-fixed", maker_tool: maker.kind, hidden_by_default: false, show_route: null };
  const alternative: HarnessInfo = {
    ...maker, kind: "codex", display_name: "Alternate tool",
    models: [{ ...model, id: "remote/opus", details: { alias: false, default_effort: "medium", efforts: [{ id: "medium", label: "Medium" }] } }],
    model_identities: { "remote/opus": { ...identity, hidden_by_default: hidden, show_route: showRoute } },
  };
  app.session.state.set(s => ({ ...s, harnesses: [alternative, { ...maker, model_identities: { ...maker.model_identities, [model.id]: identity } }] }));
}
const runsIn = () => within(screen.getByRole("group", { name: "Runs in" }));

it("groups verified identities, prefers the maker, and remembers the last chosen route", async () => {
  addSharedRoute();
  const mounted = mountSheet();
  expect(screen.queryByRole("group", { name: "Runs in" })).toBeNull();
  chooseModel("Claude Opus 5.5 · fixed");
  expect(runsIn().getByRole("button", { name: "Claude Code" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(efforts().getByRole("button", { name: "Low" }));
  fireEvent.click(within(screen.getByRole("group", { name: "Permission prompts" })).getByRole("button", { name: "Accept edits" }));
  fireEvent.click(runsIn().getByRole("button", { name: "Alternate tool" }));
  fireEvent.click(efforts().getByRole("button", { name: "Medium" }));
  fireEvent.click(runsIn().getByRole("button", { name: "Claude Code" }));
  expect(efforts().getByRole("button", { name: "Low" }).getAttribute("aria-pressed")).toBe("true");
  expect(within(screen.getByRole("group", { name: "Permission prompts" })).getByRole("button", { name: "Accept edits" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(runsIn().getByRole("button", { name: "Alternate tool" }));
  expect(efforts().getByRole("button", { name: "Medium" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(mounted.onChange).toHaveBeenCalledWith(expect.objectContaining({ harness: "codex", model: "remote/opus", effort: "medium" }));
  mounted.unmount();
  mountSheet();
  chooseModel("Claude Opus 5.5 · fixed");
  expect(runsIn().getByRole("button", { name: "Alternate tool" }).getAttribute("aria-pressed")).toBe("true");
});

it("does not turn automatically choosing a maker into a saved tool preference", async () => {
  addSharedRoute();
  const { onChange } = mountSheet();
  chooseModel("Claude Opus 5.5 · fixed");
  expect(runsIn().getByRole("button", { name: "Claude Code" }).getAttribute("aria-pressed")).toBe("true");
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(onChange).toHaveBeenCalledWith(expect.objectContaining({ harness: "claude_code", model: "claude-opus-5-5" }));
  expect(readModelRouteMemory(app.profile.profileId)).toEqual({});
});

it("keeps reasoning effort and permission prompts separate for two models on the same tool", () => {
  mountSheet({ value: { harness: "claude_code", model: "opus", effort: "high", launchPolicy: "standard" } });
  const permissions = () => within(screen.getByRole("group", { name: "Permission prompts" }));
  fireEvent.click(permissions().getByRole("button", { name: "Accept edits" }));
  chooseModel("Sonnet 5.5");
  expect(efforts().getByRole("button", { name: "Agent’s default" }).getAttribute("aria-pressed")).toBe("true");
  expect(permissions().getByRole("button", { name: "Accept edits" }).getAttribute("aria-pressed")).toBe("false");
  fireEvent.click(permissions().getByRole("button", { name: "Ask for approval" }));
  fireEvent.click(efforts().getByRole("button", { name: "Medium" }));
  chooseModel("Opus 5.5");
  expect(efforts().getByRole("button", { name: "High" }).getAttribute("aria-pressed")).toBe("true");
  expect(permissions().getByRole("button", { name: "Accept edits" }).getAttribute("aria-pressed")).toBe("true");
  chooseModel("Sonnet 5.5");
  expect(efforts().getByRole("button", { name: "Medium" }).getAttribute("aria-pressed")).toBe("true");
  expect(permissions().getByRole("button", { name: "Ask for approval" }).getAttribute("aria-pressed")).toBe("true");
});

it("does not select a hidden route but labels an existing hidden choice", () => {
  addSharedRoute(null, true);
  const mounted = mountSheet({ value: { harness: "codex", model: "remote/opus", effort: null } });
  expect(screen.getByText(/current choice/)).toBeTruthy();
  expect(screen.getByText(/turned off in Library/)).toBeTruthy();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Use this agent" }).disabled).toBe(true);
  expect(screen.queryByRole("group", { name: "Runs in" })).toBeNull();
  chooseModel("Claude Opus 5.5 · fixed");
  expect(screen.queryByText(/current choice/)).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Use this agent" }).disabled).toBe(false);
  mounted.unmount();
  addSharedRoute(true, true);
  mountSheet();
  chooseModel("Claude Opus 5.5 · fixed");
  expect(runsIn().getByRole("button", { name: "Alternate tool" })).toBeTruthy();
});

it("does not count a tool that cannot run this task mode as an alternate route", () => {
  addSharedRoute();
  app.session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "codex" ? {
    ...h,
    modes: [{ mode: "plan", availability: { state: "unsupported", reason: "The alternate tool can’t plan here." }, enforcement: "Unavailable" }],
  } : h) }));
  mountSheet({ mode: "plan" });
  chooseModel("Claude Opus 5.5 · fixed");
  expect(screen.queryByRole("group", { name: "Runs in" })).toBeNull();
  expect(screen.getByText(/The alternate tool can’t plan here/)).toBeTruthy();
});

function readyAntigravity() {
  app.session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "antigravity" ? { ...h, installed: { state: "available" } } : h.kind === "claude_code" ? {
    ...h,
    models: [...h.models, { id: "claude-sonnet-4-6", label: "Claude Sonnet 4.6", suggested_for_computer_use: false, is_default: false, details: { alias: false, default_effort: "high", efforts: [{ id: "high", label: "High" }] } }],
    model_identities: { ...h.model_identities, "claude-sonnet-4-6": { key: "anthropic:claude-sonnet-4-6", maker_tool: "claude_code", hidden_by_default: false, show_route: null } },
  } : h) }));
}

it("offers Antigravity’s own models and keeps its Claude routes hidden until Library shows them", async () => {
  readyAntigravity();
  const mounted = mountSheet();
  fireEvent.click(screen.getByRole("button", { name: "All models" }));
  const everyModel = () => [...modelNames(), ...within(screen.getByRole("group", { name: "More models" })).getAllByRole("button").map(button => button.textContent)];
  expect(everyModel()).toContain("Default model · Antigravity");
  expect(everyModel()).toContain("GPT-OSS 120B (Medium)");
  expect(everyModel().filter(name => /Thinking/.test(name ?? ""))).toEqual([]);
  chooseModel("Claude Sonnet 4.6 · fixed");
  expect(screen.queryByRole("group", { name: "Runs in" })).toBeNull();
  chooseModel("Gemini 3.8 Flash");
  expect(efforts().getAllByRole("button").map(button => button.textContent)).toEqual(expect.arrayContaining(["Low", "Medium", "High"]));
  fireEvent.click(efforts().getByRole("button", { name: "Low" }));
  fireEvent.click(screen.getByRole("button", { name: "Use this agent" }));
  await tick();
  expect(mounted.onChange).toHaveBeenCalledWith(expect.objectContaining({ harness: "antigravity", model: "gemini-3.8-flash", effort: "low" }));
  mounted.unmount();
  app.session.state.set(s => ({ ...s, harnesses: s.harnesses.map(h => h.kind === "antigravity" ? {
    ...h, model_identities: { ...h.model_identities, "claude-sonnet-4-6": { ...h.model_identities!["claude-sonnet-4-6"]!, show_route: true } },
  } : h) }));
  mountSheet();
  chooseModel("Claude Sonnet 4.6 · fixed");
  expect(runsIn().getByRole("button", { name: "Claude Code" }).getAttribute("aria-pressed")).toBe("true");
  expect(runsIn().getByRole("button", { name: "Antigravity" })).toBeTruthy();
});
