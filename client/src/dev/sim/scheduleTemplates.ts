// SPDX-License-Identifier: Apache-2.0
import type { CommandResult, Grants, ProtocolError, ScheduleTemplate, ScheduleTemplatesView, TaskMode, TemplateAction } from "../../protocol/types";
import type { SimHost } from "./host";
import { ONE_OFFS } from "./launchers";
import { ids } from "./scenario";
import { schedulePreview } from "./scheduleTiming";

import morningBriefing from "../../../../crates/services/src/schedule_templates/morning-briefing.md?raw";
import projectBriefing from "../../../../crates/services/src/schedule_templates/project-briefing.md?raw";
import healthCheck from "../../../../crates/services/src/schedule_templates/health-check.md?raw";
import cleanUp from "../../../../crates/services/src/schedule_templates/clean-up.md?raw";
import failureInspector from "../../../../crates/services/src/schedule_templates/failure-inspector.md?raw";
import scheduledTaskInspector from "../../../../crates/services/src/schedule_templates/scheduled-task-inspector.md?raw";
import instructionsCheck from "../../../../crates/services/src/schedule_templates/instructions-check.md?raw";
import testReviewer from "../../../../crates/services/src/schedule_templates/test-reviewer.md?raw";
import codeHealthInspector from "../../../../crates/services/src/schedule_templates/code-health-inspector.md?raw";
import securityCheck from "../../../../crates/services/src/schedule_templates/security-check.md?raw";
import dependencyUpdates from "../../../../crates/services/src/schedule_templates/dependency-updates.md?raw";

export const SCHEDULE_TEMPLATES_FEATURE = "schedule_templates_v1";
const FOLDER = "Templates";
const MAX_NAME = 120;
const MAX_ID = 64;
const MAX_PROMPT = 20_000;
const MAX_FILE = 32 * 1024;
const MAX_OWN = 100;
const denied = "This device or chat wasn’t given permission for that";
const fail = (code: ProtocolError["code"], message: string): ProtocolError => ({ code, message });

// Match the computer’s gallery order; the Markdown comes from the same files.
export const BUILT_IN_TEMPLATES = new Map([
  ["morning-briefing", morningBriefing],
  ["project-briefing", projectBriefing],
  ["health-check", healthCheck],
  ["clean-up", cleanUp],
  ["failure-inspector", failureInspector],
  ["scheduled-task-inspector", scheduledTaskInspector],
  ["instructions-check", instructionsCheck],
  ["test-reviewer", testReviewer],
  ["code-health-inspector", codeHealthInspector],
  ["security-check", securityCheck],
  ["dependency-updates", dependencyUpdates],
]);

export function templateActionAllowed(grants: Grants, action: TemplateAction): boolean {
  return grants.library_write && (action.action !== "create" || action.from_task === undefined || grants.tasks);
}

// Like the computer's template reader, this reads top-level strings only.
function frontmatter(raw: string): [Map<string, string>, string] {
  const text = raw.replace(/^﻿/, "");
  const [first, ...lines] = text.split("\n");
  const fields = new Map<string, string>();
  if (first?.trimEnd() !== "---") return [fields, text];
  const end = lines.findIndex(line => ["---", "..."].includes(line.trimEnd()));
  if (end < 0) return [fields, text];
  const block = lines.slice(0, end).map(line => line.trimEnd());
  for (let i = 0; i < block.length;) {
    const line = block[i++]!;
    const colon = line.indexOf(":");
    if (colon < 0 || /^[ \t#]/.test(line)) continue;
    const key = line.slice(0, colon).trim();
    const rest = line.slice(colon + 1).trim();
    const more: string[] = [];
    while (i < block.length && /^(?:[ \t]|$)/.test(block[i]!)) more.push(block[i++]!.trim());
    if (!rest) continue;
    let value: string;
    if (rest.startsWith("|")) value = more.join("\n").trimEnd();
    else if (rest.startsWith(">")) {
      value = "";
      for (const part of more) value += part ? `${value && !value.endsWith("\n") ? " " : ""}${part}` : "\n";
      value = value.trimEnd();
    } else if (rest.startsWith('"')) {
      value = ([rest.slice(1), ...more].join(" ").match(/^(?:[^"\\]|\\.)*/)?.[0] ?? "")
        .replace(/\\(.)/g, (_, c: string) => c === "n" ? "\n" : c === "t" ? "\t" : c);
    } else if (rest.startsWith("'")) {
      value = ([rest.slice(1), ...more].join(" ").match(/^(?:[^']|'')*/)?.[0] ?? "").replace(/''/g, "'");
    } else value = [rest, ...more].filter(Boolean).join(" ").split(" #", 1)[0]!;
    fields.set(key, value);
  }
  return [fields, lines.slice(end + 1).join("\n")];
}

function yesNo(text: string | undefined): boolean | undefined {
  const lower = text?.toLowerCase() ?? "";
  if (["yes", "true", "on"].includes(lower)) return true;
  if (["no", "false", "off"].includes(lower)) return false;
  return undefined;
}

function parse(template_id: string, source: ScheduleTemplate["source"], text: string): ScheduleTemplate {
  const [fields, body] = frontmatter(text);
  const field = (key: string) => fields.get(key)?.trim() || undefined;
  const problems: string[] = [];
  if (!fields.size) problems.push("It doesn't start with the settings block between two `---` lines.");
  const givenName = field("name");
  if (!givenName) problems.push("It has no name.");
  else if ([...givenName].length > MAX_NAME) problems.push("Its name is too long.");
  const name = givenName ? [...givenName].slice(0, MAX_NAME).join("") : template_id;
  const line = [...(field("line") ?? "")];
  if (line.length > 200) problems.push("Its line is too long.");
  const timing = field("timing") ?? "";
  const { when, problem: timingProblem } = schedulePreview(timing);
  if (!timing) problems.push("It has no timing.");
  else if (timingProblem) problems.push(`Its timing isn't one Ophio can read: ${timingProblem}`);
  const scopeField = field("scope");
  const scope = scopeField === "computer" ? "computer" : "project";
  if (scopeField && scopeField !== scope) problems.push(`Its scope is “${scopeField}”: use project or computer.`);
  const modeField = field("mode");
  const mode = modeField === "plan" || modeField === "work" ? modeField : "ask";
  if (modeField && modeField !== mode) problems.push(`Its mode is “${modeField}”: use ask, plan or work.`);
  const internetField = field("internet");
  const internet = yesNo(internetField);
  if (internetField && internet === undefined) problems.push("Say yes or no for internet.");
  if (internet === false && mode !== "ask") problems.push("Only an Ask template can keep its runs off the internet.");
  const usesAi = yesNo(field("uses_ai"));
  if (usesAi === undefined) problems.push("Say yes or no for uses_ai.");
  else if (!usesAi) problems.push("Templates that run without AI aren't supported yet. Set uses_ai to yes.");
  const versionField = field("version");
  const number = versionField && /^\+?\d+$/.test(versionField) ? Number(versionField) : 0;
  const version = number > 0 && number <= 0xffffffff ? number : 0;
  if (!versionField) problems.push("It has no version.");
  else if (!version) problems.push("Its version must be a whole number from 1.");
  const factsField = field("facts");
  const canonicalFacts = factsField?.replaceAll("-", "_");
  const facts = canonicalFacts === "health_check" || canonicalFacts === "clean_up" || canonicalFacts === "run_failures"
    || canonicalFacts === "schedules" || canonicalFacts === "devices" || canonicalFacts === "overnight" || canonicalFacts === "project_activity" ? canonicalFacts : undefined;
  if (factsField && !facts) problems.push(`Its facts are “${factsField}”: use health_check, clean_up, run_failures, schedules, devices, overnight or project_activity, or leave it out.`);
  const pullRequestField = field("pull_request");
  const pullRequest = yesNo(pullRequestField);
  if (pullRequestField && pullRequest === undefined) problems.push("Say yes or no for pull_request.");
  if (facts === "project_activity" && scope !== "project") problems.push("Project activity facts are for one project only.");
  if (pullRequest && (mode !== "work" || scope !== "project")) problems.push("Only Work for one project can save commits to a local branch. Scheduled runs never upload.");
  const prompt = body.trim();
  if (!prompt) problems.push("It has no instructions after the settings block.");
  else if ([...prompt].length > MAX_PROMPT) problems.push("Its instructions are too long for a scheduled task.");
  return { template_id, source, name, line: line.slice(0, 200).join(""), timing, when, scope, mode,
    internet: internet ?? true, uses_ai: usesAi ?? true, version: version || 1, facts, pull_request: pullRequest || undefined, prompt,
    customized: false, problem: problems.length ? problems.join(" ") : undefined };
}

function newTemplateText(name: string, from?: { prompt?: string; mode: TaskMode }): string {
  const mode = from?.mode ?? "ask";
  // As "Repeat this…": only the person's own instructions are copied.
  const instructions = from?.prompt?.trim() ? from.prompt.trim()
    : from ? "Say here what each run should do, in plain sentences. The task this came from was started by Ophio or an agent, or its instructions weren't recorded, so they aren't copied here."
    : "Say here what each run should do, in plain sentences, as you would ask in a task. Ask mode only reads and changes nothing; use plan or work in `mode` when runs should plan or make changes.";
  return `---\n# SPDX-License-Identifier: Apache-2.0\nname: ${name.trim().replace(/[\n\r]/g, " ")}\nline: Say in one line what this does.\ntiming: 0 9 * * 1\nscope: project\nmode: ${mode}\nuses_ai: yes\nversion: 1\n---\n${instructions}\n\n## Report\n\nWhat goes in the report Ophio asks every scheduled run for: a one-line headline, then what you found, then what you did. When there is nothing to report, the headline says so and the rest stays empty.\n`;
}

export class ScheduleTemplatesSim {
  readonly #kept = new Map<string, number>();

  constructor(private readonly host: SimHost, private readonly hash: (text: string) => Promise<string>) {}

  #requireFeature() {
    if (!this.host.host.capabilities.features.includes(SCHEDULE_TEMPLATES_FEATURE)) {
      throw fail("unsupported", "This computer doesn't support scheduled task templates.");
    }
  }

  view(grants: Grants): ScheduleTemplatesView {
    this.#requireFeature();
    if (!grants.tasks) throw fail("permission_denied", denied);
    const built = [...BUILT_IN_TEMPLATES].map(([id, text]) => parse(id, "built_in", text));
    if (!grants.library_read) return { templates: built };
    const own: ScheduleTemplate[] = [];
    for (const [path, text] of Object.entries(this.host.files[ids.rootOphio] ?? {})) {
      const id = /^Templates\/([a-z0-9-]+)\.md$/.exec(path)?.[1];
      if (!id || id.length > MAX_ID || new TextEncoder().encode(text).length > MAX_FILE) continue;
      const template = parse(id, "own", text);
      template.file = { root_id: ids.rootOphio, path };
      const original = built.find(b => b.template_id === id);
      if (original) {
        original.customized = true;
        if (original.version > Math.max(template.version, this.#kept.get(id) ?? 0)) template.newer_version = original.version;
      }
      own.push(template);
      if (own.length >= MAX_OWN) break;
    }
    own.sort((a, b) => {
      const left = a.name.toLowerCase(), right = b.name.toLowerCase();
      return left < right ? -1 : left > right ? 1 : 0;
    });
    return { templates: [...built, ...own], folder: `${ONE_OFFS}/${FOLDER}` };
  }

  async act(action: TemplateAction, grants: Grants): Promise<CommandResult> {
    this.#requireFeature();
    if (!templateActionAllowed(grants, action)) throw fail("permission_denied", denied);
    const root_id = ids.rootOphio;
    const files = this.host.files[root_id] ??= {};
    let id: string;
    let text: string;
    if (action.action === "create") {
      id = action.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
      if (!id) throw fail("invalid_request", "Give the template a name with at least one letter or number.");
      if (id.length > MAX_ID || [...action.name.trim()].length > MAX_NAME) throw fail("invalid_request", "That name is too long.");
      const original = BUILT_IN_TEMPLATES.get(id);
      if (original !== undefined) {
        const { name } = parse(id, "built_in", original);
        throw fail("conflict", `Ophio already has a template called ${name}. Customize it in Library, or choose another name.`);
      }
      const taskId = action.from_task;
      const task = this.host.tasks.find(item => item.task_id === taskId);
      if (taskId !== undefined && !task) throw fail("not_found", "That task is no longer on this computer.");
      text = newTemplateText(action.name, task && {
        prompt: task.instructions_from_person ? this.host.originalTaskPrompt(task.task_id) : undefined,
        mode: task.mode ?? "work",
      });
    } else {
      id = action.template_id;
      const original = BUILT_IN_TEMPLATES.get(id);
      if (original === undefined) throw fail("not_found", "Ophio has no template by that name.");
      text = original;
    }
    const path = `${FOLDER}/${id}.md`;
    this.host.library.assertWrite(root_id, path);
    const old = files[path];
    let write = old === undefined;
    if (action.action === "create" && !write) throw fail("conflict", "You already have a template with that name. Choose another name.");
    if (action.action === "choose_version") {
      write = !action.keep_mine && old !== text;
      if (write && old !== undefined) {
        await this.host.libraryWorkflows.deleted(root_id, path, old);
        delete files[path];
        this.host.emit({ type: "library_file_changed", root_id, path, revision: null });
      }
    }
    if (write) {
      files[path] = text;
      this.host.library.modified.set(`${root_id}/${path}`, Date.now());
      this.host.emit({ type: "library_file_changed", root_id, path, revision: await this.hash(text) });
    }
    if (action.action === "choose_version") this.#kept.set(id, parse(id, "built_in", text).version);
    return { kind: "template_file_made", template_id: id, host_path: `${ONE_OFFS}/${path}`, file: { root_id, path } };
  }
}
