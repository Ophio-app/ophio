// SPDX-License-Identifier: Apache-2.0
import type { ScheduleDraft, ScheduledWork, TemplateRef } from "../protocol/types";

/** Keep the source settings not edited here. A new tool cannot inherit another
 * tool's launch policy, and folder access can only be sent for Ask. */
export function buildScheduleDraft(
  fields: Pick<ScheduleDraft, "name" | "target" | "cron"> & { work: ScheduledWork },
  source?: ScheduleDraft,
  template: TemplateRef | undefined = source?.template,
): ScheduleDraft {
  const { work } = fields;
  const launchPolicy = work.launch_policy ?? (work.harness === source?.work.harness ? source.work.launch_policy : undefined);
  const access = work.mode === "ask" ? work.access ?? source?.work.access : undefined;
  const browser = work.browser ?? source?.work.browser;
  // Facts and pull request behavior come from the template, not a field.
  const facts = work.facts ?? source?.work.facts;
  const pullRequest = work.mode === "work" && fields.target.kind === "project" && (work.pull_request ?? source?.work.pull_request);
  return {
    name: fields.name.trim(), target: fields.target, cron: fields.cron.trim(),
    work: {
      title: work.title.trim(), prompt: work.prompt, harness: work.harness, mode: work.mode,
      ...(work.model ? { model: work.model } : {}), ...(work.effort ? { effort: work.effort } : {}),
      ...(launchPolicy ? { launch_policy: launchPolicy } : {}), ...(access ? { access } : {}),
      ...(browser !== undefined ? { browser } : {}), ...(facts ? { facts } : {}),
      ...(pullRequest ? { pull_request: true } : {}),
    },
    ...(source?.schedule_id ? { schedule_id: source.schedule_id } : {}),
    ...(source?.from_task ? { from_task: source.from_task } : {}),
    ...(template ? { template } : {}),
    // Only a new schedule records the chat card it was suggested on.
    ...(source?.suggested && !source.schedule_id ? { suggested: source.suggested } : {}),
  };
}
