// SPDX-License-Identifier: Apache-2.0
import type { AgentChoice } from "../../app/ui";
import type { Task } from "../../protocol/types";
import type { HostState } from "../../state/projection";
import { reportedDefaultModelId } from "../talk/catalog";
import { CHAT_AGENT_SWITCH_FEATURE, nextChoice } from "../talk/conversation";
import { CHAT_CARRY_ON_FEATURE, CHAT_REPLY_BESIDE_FEATURE, CHAT_REPLY_HELD_FEATURE, composerMode, repliesBeside, writerHold } from "../talk/intent";

/** A recording is a separate reply, not the message in the composer. Honour
 * the model shown there without consuming the person's text or attachments. */
export function destination(state: Pick<HostState, "tasks" | "runs" | "queues" | "projects" | "control" | "checkJobs" | "harnesses" | "capabilities">,
  task: Task, pick?: AgentChoice | null) {
  const canSwitch = state.capabilities?.features.includes(CHAT_AGENT_SWITCH_FEATURE);
  const choice = task.conversation ? nextChoice(task, pick, canSwitch) : undefined;
  const current = state.harnesses.find(h => h.kind === task.harness) ?? null;
  const harness = choice ? state.harnesses.find(h => h.kind === choice.harness) : current ?? undefined;
  const modelId = (choice ? choice.model : task.model) ?? reportedDefaultModelId(harness);
  const model = harness?.models.find(m => m.id === modelId);
  const inputs = model?.input_modalities;
  // An older catalog omits this field or reports an empty list. Audio
  // always requires an explicit yes from both the agent and the model, and
  // only Codex is given a recording's sound: the others get its transcript.
  const images = !inputs?.length || inputs.includes("image");
  const audio = harness?.kind === "codex" && !!inputs?.includes("audio");
  const name = model?.label || modelId || harness?.display_name || "The agent";
  const project = state.projects[task.project_id];
  const run = task.current_run ? state.runs[task.current_run] ?? null : null;
  const writer = writerHold(state.queues[task.project_id]?.writer ?? project?.active_writer, state);
  const features = state.capabilities?.features;
  const beside = features?.includes(CHAT_REPLY_BESIDE_FEATURE) ? repliesBeside(task, run, choice) : null;
  const mode = composerMode(task, run, current, writer, project?.name, features?.includes(CHAT_CARRY_ON_FEATURE),
    current === harness ? undefined : harness ?? null, features?.includes(CHAT_REPLY_HELD_FEATURE), beside);
  // A completed chat can still need a held reply until its helpers finish.
  // Follow the same action as the composer instead of inferring it from state.
  const option = mode.mode === "running" || mode.mode === "ended" ? mode.options.find(({ intent }) =>
    intent.kind === "continue" || (intent.kind === "message" && intent.delivery === "next_turn")) : undefined;
  const after = option?.intent.kind === "message";
  const reason = !images ? `${name} can’t read pictures. Pick a different chat or task.`
    : !harness ? "This agent isn’t available on this computer."
    : !option ? "This chat or task can’t take a message right now. Choose another or try again later."
    : option.unavailable;
  return { task, name, images, after, now: beside === "now", choice, audio, reason };
}
