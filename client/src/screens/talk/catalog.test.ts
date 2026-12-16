// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { harnesses, runs, tasks } from "../../dev/sim/scenario";
import { simCatalog } from "../../dev/sim/harnesses";
import names from "../../../../crates/ports/test-fixtures/model-names.json";
import { effortForModel, modelName } from "./catalog";
it("retains supported effort and uses the default only for an unsupported choice", () => {
  const h = simCatalog(harnesses).find(h => h.kind === "codex");
  if (!h) throw new Error("Missing Codex fixture");
  const model = h.models.find(m => m.details?.efforts.some(e => e.id === "high"));
  if (!model) throw new Error("Missing effort fixture");
  expect(effortForModel(h, model.id, "high")).toBe("high");
  expect(effortForModel(h, model.id, "unsupported")).toBeNull();
  expect(effortForModel(h, model.id, null)).toBeNull();
});

it("names a model as the computer does, and a catalog's own name as published", () => {
  for (const { id, name } of names.names) expect(modelName(id), id).toBe(name);
  const codex = harnesses.find(h => h.kind === "codex")!;
  expect(modelName("gpt-6-astra", codex)).toBe(codex.models.find(m => m.id === "gpt-6-astra")!.label);
  expect(modelName("claude-opus-5-5", codex)).toBe("Claude Opus 5.5");
  const olderComputer = { ...codex, models: [{ id: "claude-opus-5-5", label: "claude-opus-5-5", is_default: false, suggested_for_computer_use: false }] };
  expect(modelName("claude-opus-5-5", olderComputer, "Claude Code")).toBe("Opus 5.5");
});

it("reads the ids harnesses and the simulator report as their catalogs name them, once beside the agent", () => {
  for (const { id, agent, shown } of names.beside) expect(modelName(id, undefined, agent), id).toBe(shown);
  for (const h of [...harnesses, ...simCatalog(harnesses)]) for (const m of h.models) expect(modelName(m.id, h.kind === "antigravity" ? h : undefined), m.id).toBe(m.label);
  const reported = [...runs(0).flatMap(r => [r.requested_model, r.actual_model]), ...tasks(0).map(t => t.model)];
  for (const id of reported) if (id) expect(modelName(id), id).not.toBe(id);
});

import { keepEffort, readEffortMemory, saveEffortMemory, switchEffort } from "./effortMemory";
import type { AgentChoice } from "../../app/ui";
/** What the agent sheet saves when a choice is applied outside a chat. */
function rememberEffort(profile: string, choice: AgentChoice): void {
  const value = readEffortMemory(profile);
  keepEffort(value, choice);
  saveEffortMemory(profile, value);
}
it("restores applied Astra effort after Sol, including a fresh memory read", () => {
  localStorage.clear();
  const h = simCatalog(harnesses).find(h => h.kind === "codex")!;
  const astra = { harness: "codex" as const, model: "gpt-6-astra", effort: "xhigh" };
  rememberEffort("test", astra);
  const solModel = h.models.find(m => m.label.includes("Sol"))!.id;
  const sol = switchEffort("test", h, solModel, astra);
  expect(sol.effort).toBeNull();
  expect(sol.notice).toContain("doesn’t offer Extra high");
  rememberEffort("test", { ...astra, model: solModel, effort: sol.effort });
  expect(switchEffort("test", h, astra.model, { ...astra, model: solModel, effort: null }).effort).toBe("xhigh");
});
it("explains effort fallback when changing agents", () => {
  localStorage.clear();
  const codex = simCatalog(harnesses).find(h => h.kind === "codex")!;
  const pick = switchEffort("test", codex, null, { harness: "claude_code", model: "claude-opus-5-5", effort: "max" });
  expect(pick.effort).toBeNull();
  expect(pick.notice).toMatch(/Codex.*doesn’t offer Max.*default/);
  const claude = simCatalog(harnesses).find(h => h.kind === "claude_code")!;
  expect(switchEffort("test", claude, "claude-opus-5-5", { harness: "codex", model: "gpt-6-astra", effort: "minimal" }).notice)
    .toBe("Claude Code · Opus 5.5 doesn’t offer Minimal effort. Effort changed to the agent’s default.");
});


it.each(["paid", "api-key"])("uses the Antigravity %s account fixture without changing the base catalog", (variant) => {
  const current = location.href;
  try {
    history.replaceState(null, "", `/?antigravity=${variant}`);
    const h = simCatalog(harnesses).find(h => h.kind === "antigravity")!;
    const neon = h.models.find(m => m.id === "gemini-4-neon");
    if (variant === "paid") expect(neon?.label).toBe("Gemini 4 Neon");
    else {
      expect(h.account).toMatchObject({ state: "signed_in", account_label: "Gemini API key" });
      expect(neon).toBeUndefined();
    }
    expect(harnesses.find(h => h.kind === "antigravity")?.models).toHaveLength(4);
  } finally {
    history.replaceState(null, "", current);
  }
});
