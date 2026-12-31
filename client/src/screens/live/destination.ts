// SPDX-License-Identifier: Apache-2.0
import type { App } from "../../app/context";
import { showsModelRoute } from "../../app/modelTools";
import { draftKey, type AgentChoice } from "../../app/ui";
import type { LiveSource } from "../../host/liveMedia";
import { LIVE_TURNS_FEATURE } from "../../host/requestPolicy";
import type { Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { reportedDefaultModelId } from "../talk/catalog";

export type LiveApp = Pick<App, "session" | "profile" | "platform" | "ui">;
export interface Destination {
  task: Task;
  model: string;
  label: string;
  alias?: string;
  speech: boolean;
  images: boolean;
  audio: boolean;
  transfers: boolean;
  steering: boolean;
}

/** A new composer selection isn't the agent running this conversation yet. */
export function destination(state: HostState, id: string, pick?: AgentChoice | null, pinned?: Destination): Destination | string {
  if (!state.capabilities?.features.includes(LIVE_TURNS_FEATURE)) return "Update Øphio on the computer to use Live.";
  if (!state.grants?.tasks) return "This phone needs permission to send tasks.";
  const task = state.tasks[id];
  if (!task || task.kind !== "coding" || !task.current_run || task.checking || task.github || task.asked_by || task.report || task.wake || task.goal && task.goal.state !== "done")
    return "Open Live in an existing chat or coding task without an active goal.";
  if (!["claude_code", "codex", "antigravity"].includes(task.harness)) return "This agent doesn’t have a verified subscription sign-in for Live.";
  const h = state.harnesses.find(h => h.kind === task.harness);
  if (h?.installed.state !== "available" || h.account.state !== "signed_in") return "Sign in to the agent on your computer with your subscription first.";
  if (h.usage_limit && (!h.usage_limit.resets_at || h.usage_limit.resets_at > Date.now())) return "Wait until the agent’s included usage resets.";
  const defaultId = reportedDefaultModelId(h);
  const selected = h.models.find(m => m.id === (task.model ?? defaultId));
  if (pick && (pick.harness !== task.harness || (pick.model ?? defaultId) !== selected?.id || pick.effort !== task.effort))
    return "Send your model change in the chat first. Live uses the current agent.";
  const run = state.runs[task.current_run];
  const alias = selected?.details?.alias ? selected.id : undefined;
  let model = selected;
  if (alias) {
    // Use an observed exact ID, never guess what “latest” means. Between
    // admission and native acknowledgement the new run has no actual ID yet.
    const waiting = pinned?.alias === alias && !run?.actual_model && (!run || ["admitted", "dispatching"].includes(run.state));
    const exact = waiting ? pinned.model : run?.actual_model;
    const matches = run?.harness === task.harness && (run.requested_model === alias || run.requested_model === exact ||
      task.model === null && run.requested_model === null);
    model = task.harness === "claude_code" && exact?.startsWith("claude-") && (waiting || matches) && showsModelRoute(h, alias)
      ? h.models.find(m => m.id === exact) : undefined;
  }
  if (!model || !showsModelRoute(h, model.id) || model.details?.alias !== false || h.capabilities.model_selection.state !== "available" || h.catalog && h.catalog.availability.state !== "available")
    return "Choose a specific available model and send it a message before starting Live.";
  return {
    task, model: model.id, label: model.label, alias, transfers: state.grants.transfers,
    // As in dictation, a phone without administrator access never gets this report.
    speech: state.capabilities.speech.state === "available" && !state.readiness?.checks.some(c => c.area === "speech" && c.status !== "passed"),
    images: !!model.input_modalities?.includes("image"),
    audio: task.harness === "codex" && !!model.input_modalities?.includes("audio"),
    steering: task.harness !== "antigravity" && h.capabilities.steer_running.state === "available" && run?.state === "working" &&
      run.harness === task.harness && !run.chat_report && run.actual_model === model.id &&
      (task.harness !== "claude_code" || run.requested_model === model.id && model.id.startsWith("claude-")),
  };
}

export function current(app: LiveApp, id: string, pinned?: Destination): Destination | string {
  if (app.session.link.get().state !== "online") return "Connect to your computer to use Live.";
  const state = app.session.state.base(), task = state.tasks[id];
  const pick = task?.conversation ? app.ui.get().drafts[draftKey(task.project_id, id)]?.agent : null;
  return destination(state, id, pick, pinned);
}

export function blocked(d: Destination, active: LiveSource[]): string | null {
  if (d.task.attention_count || d.task.state === "awaiting_decision") return "Answer the pending question before asking another.";
  if (d.task.state === "working" && d.steering && !active.some(s => s !== "mic")) return null;
  if (!["completed", "interrupted", "failed"].includes(d.task.state)) return "Wait for the agent to finish. Live won’t queue your question.";
  return null;
}

export function sourceProblem(d: Destination, source: LiveSource): string | null {
  if (source === "mic") return d.speech ? null : "Set up speech recognition on your computer first.";
  if (!d.transfers) return "File transfer permission is off for this phone.";
  if (source === "phone") return null;
  return d.images ? null : "This model doesn’t accept pictures. You can still talk or type.";
}
