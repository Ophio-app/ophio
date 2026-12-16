// SPDX-License-Identifier: Apache-2.0
import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";

import ProjectSheet from "./ProjectSheet";


let app: App;
const advance = async (ms = 600) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const wrapper = ({ children }: { children: ReactNode }) => <AppProvider app={app}><RouteProvider value={{ tab: "work", route: { screen: "work" }, depth: 1, active: true }}>{children}</RouteProvider></AppProvider>;
beforeEach(async () => {
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  localStorage.clear();
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0];
  if (!profile) throw new Error("Missing simulated profile");
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo: vi.fn(), pairAnother: vi.fn(), rename: vi.fn(), forget: async () => undefined };
  session.start();
  await advance(900);
  app.ui.selectTask(ids.pTide, null);
});
afterEach(() => {
  cleanup(); app.session.stop(); window.__sim?.host.dispose(); app.ui.persistNow();
  vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks();
});



it("shows the project defaults result beside its pinned Save button", async () => {
  const project = app.session.state.get().projects[ids.pTide]!;
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  fireEvent.click(screen.getByRole("button", { name: "Save defaults" })); await advance();
  const footer = screen.getByRole("button", { name: "Save defaults" }).closest(".sheet__footer");
  expect(footer?.textContent).toContain("Save project defaults");
  expect(footer?.textContent).toContain("Sent to studio");
});

function chooseOption(label: string, name: RegExp) {
  const option = screen.getByRole<HTMLOptionElement>("option", { name });
  fireEvent.change(screen.getByLabelText(label), { target: { value: option.value } });
}

it("saves a model with effort on the same tool, then clears the tool with the computer default", async () => {
  const project = app.session.state.get().projects[ids.pTide]!;
  const command = vi.spyOn(app.session, "command");
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  chooseOption("Model", /Fable \(latest\)/);
  expect(screen.queryByLabelText("Runs in")).toBeNull();
  expect(screen.getByLabelText<HTMLSelectElement>("Effort").value).toBe("");
  chooseOption("Effort", /^High$/);
  fireEvent.click(screen.getByRole("button", { name: "Save defaults" })); await advance();
  expect(command.mock.lastCall?.[0]).toMatchObject({ command: "update_project_defaults", harness: "claude_code", model: "fable", effort: "high" });

  chooseOption("Model", /Use the computer’s default/);
  expect(screen.queryByLabelText("Effort")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Save defaults" })); await advance();
  expect(command.mock.lastCall?.[0]).toMatchObject({ command: "update_project_defaults", harness: null, model: null, effort: null });
});

it("clears effort when the newly chosen model does not support it", () => {
  const project = app.session.state.get().projects[ids.pTide]!;
  app.session.state.set((s) => ({ ...s, harnesses: s.harnesses.map((h) => h.kind !== "claude_code" ? h : {
    ...h,
    models: h.models.map((m) => ({ ...m, details: {
      alias: false,
      efforts: [{ id: m.is_default ? "high" : "low", label: m.is_default ? "High" : "Low" }],
      default_effort: null,
    } })),
  }) }));
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  chooseOption("Model", /Fable \(latest\)/);
  expect(screen.getByLabelText<HTMLSelectElement>("Effort").value).toBe("");
  expect(screen.queryByRole("option", { name: "High" })).toBeNull();
  expect(screen.getByRole("option", { name: "Low" })).toBeTruthy();
});

it("shows a hidden saved model without saving it again and lets the person pick another tool", async () => {
  const project = app.session.state.get().projects[ids.pTide]!;
  const command = vi.spyOn(app.session, "command");
  app.session.state.set((s) => ({ ...s, harnesses: s.harnesses.map((h) => h.kind !== "claude_code" ? h : {
    ...h,
    model_identities: { ...h.model_identities, "claude-opus-5-5": {
      key: "anthropic:claude-opus-5-5", maker_tool: "claude_code", hidden_by_default: false, show_route: false,
    } },
  }) }));
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  expect(screen.getByRole<HTMLOptionElement>("option", { name: /Opus 5.5.*current choice/ }).disabled).toBe(true);
  expect(screen.queryByRole("option", { name: /Default model.*Claude Code/ })).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "Save defaults" }).disabled).toBe(true);
  chooseOption("Model", /Default model.*Codex/);
  fireEvent.click(screen.getByRole("button", { name: "Save defaults" })); await advance();
  expect(command.mock.lastCall?.[0]).toMatchObject({ command: "update_project_defaults", harness: "codex", model: null, effort: null });
});

it("lets the person return to the first tool when two tools offer the chosen model", async () => {
  const project = app.session.state.get().projects[ids.pNotes]!;
  const command = vi.spyOn(app.session, "command");
  app.session.state.set((s) => {
    const codex = s.harnesses.find((h) => h.kind === "codex")!;
    return { ...s, harnesses: [...s.harnesses.filter((h) => h.kind !== "pi"), {
      ...codex, kind: "pi", display_name: "Model Gateway",
    }] };
  });
  render(<ProjectSheet project={project} onClose={() => {}} />, { wrapper });
  chooseOption("Runs in", /^Model Gateway$/);
  expect(screen.getByLabelText<HTMLSelectElement>("Effort").value).toBe("");
  chooseOption("Runs in", /^Codex$/);
  expect(screen.getByLabelText<HTMLSelectElement>("Effort").value).toBe("medium");
  fireEvent.click(screen.getByRole("button", { name: "Save defaults" })); await advance();
  expect(command.mock.lastCall?.[0]).toMatchObject({ command: "update_project_defaults", harness: "codex", model: "gpt-6-astra", effort: "medium" });
});
