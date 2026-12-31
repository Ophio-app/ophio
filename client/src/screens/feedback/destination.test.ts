// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import * as fx from "../../dev/sim/scenario";
import type { Task } from "../../protocol/types";
import { emptyHostState } from "../../state/projection";
import { CHAT_CARRY_ON_FEATURE, CHAT_REPLY_BESIDE_FEATURE, CHAT_REPLY_HELD_FEATURE } from "../talk/intent";
import { destination } from "./destination";

const task: Task = { ...fx.tasks(100)[0]!, state: "completed", current_run: null, harness: "claude_code", model: null };
const withInputs = (inputs: string[], kind = task.harness) => {
  const harness = fx.harnesses.find(h => h.kind === kind) ?? fx.harnesses[0]!;
  const models = harness.models.map(m => ({ ...m, input_modalities: inputs }));
  return { ...emptyHostState, harnesses: [{ ...harness, kind, models }] };
};

it("distinguishes older catalogs from an explicitly text-only model and trusts only advertised audio", () => {
  expect(destination(withInputs([]), task)).toMatchObject({ images: true, audio: false, reason: null });
  expect(destination(withInputs(["text"]), task)).toMatchObject({ images: false, audio: false, reason: expect.stringContaining("can’t read pictures") });
  expect(destination(withInputs(["image", "audio"], "codex"), { ...task, harness: "codex" })).toMatchObject({ images: true, audio: true });
});

it("promises a recording's sound only to the agent that is given it, whatever its model can hear", () => {
  const hears = (kind: Task["harness"]) => {
    const state = withInputs(["image", "audio"], kind);
    return destination(state, { ...task, harness: kind, model: state.harnesses[0]!.models[0]!.id }).audio;
  };
  expect(hears("codex")).toBe(true);
  expect(hears("antigravity")).toBe(false);
  expect(hears("claude_code")).toBe(false);
});

it("never starts a queued task, overrides its agent, or claims it can continue without a usable agent", () => {
  const pick = { harness: "codex" as const, model: "other", effort: null };
  const state = withInputs(["image"]);
  expect(destination(state, { ...task, conversation: false, state: "accepted" }, pick))
    .toMatchObject({ reason: expect.any(String), choice: undefined, name: "Claude Opus 5.5" });
  expect(destination(emptyHostState, task).reason).toMatch(/isn’t available/);
});

it("uses the same held and cut-off reply rules as the chat composer", () => {
  const run = { ...fx.runs(100)[0]!, state: "completed" as const, ended_at: 99, holds_writer: true };
  const chat = { ...task, conversation: true, current_run: run.run_id };
  const capabilities = fx.capabilities();
  capabilities.features.push(CHAT_REPLY_HELD_FEATURE, CHAT_CARRY_ON_FEATURE);
  const state = { ...withInputs(["image"]), capabilities, runs: { [run.run_id]: run } };
  expect(destination(state, chat)).toMatchObject({ after: true, reason: null });
  const cut = { ...run, state: "reconciliation_required" as const, nothing_running: true, cleanup_pending: false, children: [] };
  expect(destination({ ...state, runs: { [run.run_id]: cut } }, { ...chat, state: "reconciliation_required" }))
    .toMatchObject({ after: false, reason: null });
});

it("knows a chat whose agent takes a message beside its helpers", () => {
  const helper = { ...fx.runs(100)[0]!, state: "completed" as const, ended_at: 99, holds_writer: true, harness: "claude_code" as const,
    children: [{ child_id: "c", state: "active" }] as never };
  const chat = { ...task, conversation: true, current_run: helper.run_id, state: "completed" as const, harness: helper.harness, model: helper.requested_model, effort: helper.requested_effort };
  const seen = (features: string[]) => {
    const capabilities = fx.capabilities();
    capabilities.features = features;
    return destination({ ...withInputs(["image"]), capabilities, runs: { [helper.run_id]: helper } }, chat);
  };
  expect(seen([CHAT_REPLY_HELD_FEATURE, CHAT_REPLY_BESIDE_FEATURE])).toMatchObject({ after: true, now: true, reason: null });
  expect(seen([CHAT_REPLY_HELD_FEATURE])).toMatchObject({ after: true, now: false, reason: null });
});
