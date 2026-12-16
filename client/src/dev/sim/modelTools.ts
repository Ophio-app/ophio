// SPDX-License-Identifier: Apache-2.0
import { MAX_ALLOWED_HELPERS, showsModelRoute } from "../../app/modelTools";
import type { HarnessInfo, ModelToolRule, ModelToolRules, ProtocolError } from "../../protocol/types";
import type { SimHost } from "./host";

const fail = (code: ProtocolError["code"], message: string): ProtocolError => ({ code, message });
const available = { state: "available" } as const;

/** Positive rules are a test fixture, not a promise about the native tools. */
export function simModelToolCatalog(harnesses: HarnessInfo[]): HarnessInfo[] {
  const demo = new URLSearchParams(location.search).get("managedHelpers");
  return harnesses.map((h) => {
    // Antigravity is only ever a read-only helper, never a parent with rules.
    if (h.kind === "antigravity" && demo === "1" && h.helper_support) return { ...h, helper_support: { ...h.helper_support, managed_target: available } };
    if (h.kind !== "claude_code" && h.kind !== "codex") return h;
    const helper_support: NonNullable<HarnessInfo["helper_support"]> = h.helper_support ?? {
      availability: { state: "unsupported", reason: `${h.display_name} can’t enforce a list of allowed helper models.` },
      disable: available,
      per_helper_effort: false,
    };
    if (demo !== "1" && demo !== "blocked") return { ...h, helper_support };
    return {
      ...h,
      helper_support: {
        ...helper_support,
        availability: available,
        managed_target: demo === "blocked" && h.kind === "codex"
          ? { state: "temporarily_unavailable", reason: "Sign in to Codex on this computer to use it for helpers." }
          : available,
        per_helper_effort: true,
      },
    };
  });
}

export class SimModelTools {
  readonly #rules: ModelToolRule[] = [];
  constructor(private host: SimHost) {}

  query(): ModelToolRules { return structuredClone({ rules: this.#rules }); }

  set(rule: ModelToolRule): void {
    const parent = this.host.harnesses.find((h) => h.kind === rule.harness);
    if (!parent || !parent.models.some((m) => m.id === rule.model)) throw fail("invalid_request", "This route is no longer in the tool’s model list.");
    const index = this.#rules.findIndex((r) => r.harness === rule.harness && r.model === rule.model);
    const previous = this.#rules[index];
    const choices = rule.helpers;
    if (choices && JSON.stringify(choices) !== JSON.stringify(previous?.helpers)) {
      if (parent.helper_support?.disable.state !== "available") throw fail("unsupported", "This tool can’t turn off its own helpers.");
      if (choices.length && parent.helper_support.availability.state !== "available") throw fail("unsupported", "This tool can’t enforce a list of allowed helper models.");
      if (choices.length > MAX_ALLOWED_HELPERS) throw fail("limit_exceeded", "A model can have up to twelve allowed helpers.");
      const seen = new Set<string>();
      for (const choice of choices) {
        const key = `${choice.harness}:${choice.model}`;
        if (seen.has(key)) throw fail("invalid_request", "Choose one effort per helper model and tool.");
        seen.add(key);
        const target = this.host.harnesses.find((h) => h.kind === choice.harness);
        const model = target?.models.find((m) => m.id === choice.model);
        if (!target || !model || !showsModelRoute(target, model.id)) throw fail("invalid_request", "That helper model is not offered in the selected tool.");
        if (!model.details || model.details.alias) throw fail("unsupported", "Choose a fixed model ID, not a model alias that the tool can change.");
        if (choice.effort !== null && !model.details?.efforts.some((e) => e.id === choice.effort)) throw fail("invalid_request", "That effort is not offered by this helper model and tool.");
        const support = target.helper_support?.managed_target;
        if (support?.state !== "available") throw fail("unsupported", support && "reason" in support ? support.reason : "This tool can’t run Øphio helpers.");
      }
    }
    if (index !== -1) this.#rules.splice(index, 1);
    if (rule.show_route !== null || choices !== null) this.#rules.push(structuredClone(rule));
    if ((previous?.show_route ?? null) === rule.show_route) return;
    this.host.harnesses = this.host.harnesses.map((h) => {
      if (h.kind !== rule.harness) return h;
      const identity = h.model_identities?.[rule.model] ?? { key: `${h.kind}:${rule.model}`, maker_tool: null, hidden_by_default: false, show_route: null };
      return { ...h, model_identities: { ...h.model_identities, [rule.model]: { ...identity, show_route: rule.show_route } } };
    });
    this.host.emit({ type: "harnesses_changed", harnesses: this.host.harnesses });
  }
}
