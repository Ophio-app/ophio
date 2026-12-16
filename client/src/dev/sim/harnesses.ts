// SPDX-License-Identifier: Apache-2.0
import type { HarnessInfo } from "../../protocol/types";
import { claudeModels } from "./modelCatalog";
const effortLabels: Record<string, string> = { low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Maximum" };
const unavailable = { state: "unsupported" as const, reason: "Installed, not supported by this version of the app yet" };
/** The agents the computer reports, with the models and efforts each offers. */
export function simCatalog(base: HarnessInfo[]): HarnessInfo[] {
  const managed = structuredClone(base.filter((h) => h.integration === "managed"));
  for (const h of managed) {
    if (h.kind === "antigravity") {
      const account = new URLSearchParams(location.search).get("antigravity");
      if (account === "api-key") h.account = { state: "signed_in", account_label: "Gemini API key", plan: null };
      if (account === "paid") {
        h.account = { state: "signed_in", account_label: "Personal", plan: "Antigravity paid plan" };
        h.models.push({ id: "gemini-4-neon", label: "Gemini 4 Neon", suggested_for_computer_use: false, is_default: false, details: { alias: false, default_effort: null, efforts: [] } });
      }
      h.catalog = { checked_at: Date.now() - 120_000, source: "Antigravity account catalog", availability: { state: "available" }, default_model: h.models.find(m => m.is_default)?.id ?? null, default_effort: "medium" };
      // As the computer reports it: agy has no per-task switch for its own helpers.
      h.helper_support = {
        availability: { state: "unsupported", reason: "Antigravity can’t limit its own helpers to the models you chose." },
        disable: { state: "unsupported", reason: "Antigravity can’t turn off its own helpers for one task yet, so Ophio can’t apply helper rules to it." },
        per_helper_effort: false,
        // A Linux computer that can hold it to reading offers it as a helper (see modelTools.ts).
        managed_target: { state: "unsupported", reason: "Ophio can run Antigravity as a controlled helper only on Linux, where its sandbox can hold it to reading the project." },
      };
      // The companion groups exact Claude IDs with Claude Code and hides them here by default.
      h.model_identities = Object.fromEntries(h.models.map(model => {
        const claude = model.id.startsWith("claude-");
        return [model.id, claude
          ? { key: `anthropic:${model.id}`, maker_tool: "claude_code" as const, hidden_by_default: true, show_route: null }
          : { key: `tool:Antigravity:${model.id}`, maker_tool: null, hidden_by_default: false, show_route: null }];
      }));
      continue;
    }
    h.catalog = { checked_at: Date.now() - 120_000, source: h.kind === "codex" ? "Codex app-server model/list and config/read" : "Installed Claude Code's model list and user settings", availability: { state: "available" }, default_model: h.models.find((m) => m.is_default)?.id ?? null, default_effort: "high" };
    if (h.kind === "codex") h.models = [h.models[0]!, { id: "gpt-6-sol", label: "GPT-6-Sol", suggested_for_computer_use: false, is_default: false }];
    if (h.kind === "claude_code") h.models = [h.models[0]!, { id: "opus", label: "Claude Opus (latest)", suggested_for_computer_use: false, is_default: false }, { id: "fable", label: "Claude Fable (latest)", suggested_for_computer_use: false, is_default: false }];
    for (const m of h.models) m.details = { alias: !m.id.includes("-"), default_effort: m.id === "gpt-6-sol" ? "low" : "high", efforts: (m.id === "gpt-6-sol" ? ["low", "medium"] : h.efforts).map((id) => ({ id, label: effortLabels[id] ?? id })) };
    // Opt in to the crowded native catalog without changing existing simulator journeys.
    if (h.kind === "claude_code" && new URLSearchParams(location.search).get("models") === "full") {
      h.models = structuredClone(claudeModels);
      h.catalog.default_model = "opus";
      h.native_version = "2.1.321 (Claude Code)";
    }
    h.model_identities = Object.fromEntries(h.models.map(model => {
      const provider = h.kind === "codex" ? "openai" : "anthropic";
      const key = model.details?.alias ? `${h.kind}:${model.id}` : `${provider}:${model.id}`;
      return [model.id, { key, maker_tool: h.kind, hidden_by_default: false, show_route: null }];
    }));
  }
  const example = managed[0];
  if (!example) return [];
  const args = new URLSearchParams(location.search);
  const mockRoutes = args.get("modelRoutes") === "1";
  if (mockRoutes) {
    const codex = managed.find(h => h.kind === "codex");
    const claude = managed.find(h => h.kind === "claude_code");
    const gpt = codex?.models.find(m => m.id === "gpt-6-astra");
    const opus = claude?.models.find(m => m.id === "claude-opus-5-5");
    const gptIdentity = gpt && codex?.model_identities?.[gpt.id];
    const opusIdentity = opus && claude?.model_identities?.[opus.id];
    if (gpt && opus && gptIdentity && opusIdentity) {
      // An opt-in demo uses an existing fixture kind as a managed gateway.
      // Neither the real app nor the default simulator infers gateway support.
      managed.push({
        ...example, kind: "pi", display_name: "Model Gateway", native_version: "1.0 fixture",
        catalog: undefined, helper_support: undefined,
        account: { state: "signed_in", account_label: "Gateway demo", plan: null },
        models: [
          { ...gpt, id: "gateway/astra", is_default: false, suggested_for_computer_use: false },
          { ...opus, id: "gateway/opus", is_default: false, suggested_for_computer_use: false },
          { id: "gateway/express", label: "Express", is_default: true, suggested_for_computer_use: false },
        ],
        model_identities: {
          "gateway/astra": gptIdentity,
          "gateway/opus": { ...opusIdentity, hidden_by_default: true },
          "gateway/express": { key: "gateway:express", maker_tool: null, hidden_by_default: false, show_route: null },
        },
        capabilities: { ...example.capabilities, computer_use_delegation: unavailable },
      });
    }
  }
  return [...managed, ...(["hermes", "open_claw", "pi"] as const).filter(kind => !managed.some(h => h.kind === kind)).map((kind): HarnessInfo => ({
    ...example, kind, display_name: kind === "hermes" ? "Hermes" : kind === "pi" ? "Pi" : "OpenClaw", native_version: kind === "open_claw" ? null : "1.0 fixture",
    integration: "not_integrated", installed: kind === "open_claw" ? { state: "unsupported", reason: "Not found on this computer" } : { state: "available" },
    account: { state: "unknown", reason: "Sign-in is not checked for an unsupported agent" }, catalog: undefined, helper_support: undefined, model_identities: undefined, models: [], efforts: [], modes: [],
    capabilities: { start_run: unavailable, steer_running: unavailable, interrupt: unavailable, native_approvals: unavailable, resume_session: unavailable, child_agents: unavailable, computer_use_delegation: unavailable, model_selection: unavailable, effort_selection: unavailable },
  }))];
}
