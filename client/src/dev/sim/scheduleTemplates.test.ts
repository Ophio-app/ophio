// SPDX-License-Identifier: Apache-2.0
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Command, Grants, ScheduleDraft, TemplateAction } from "../../protocol/types";
import { allGrants, SimHost } from "./host";
import { ids } from "./scenario";
import { BUILT_IN_TEMPLATES, SCHEDULE_TEMPLATES_FEATURE } from "./scheduleTemplates";

let host: SimHost;
let id = 0;
beforeEach(() => {
  vi.useFakeTimers();
  host = new SimHost({ pace: 0 });
});
afterEach(() => {
  host.dispose();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const send = (body: Command, grants = allGrants) => host.command({
  command_id: `schedule-template-test-${++id}`, issued_at: Date.now(), expires_at: null, expected_revision: null, body,
}, () => grants);
const submitTemplate = (action: TemplateAction, grants = allGrants) => send({ command: "schedule_template", action }, grants);
async function template(action: TemplateAction) {
  const receipt = await submitTemplate(action);
  expect(receipt).toMatchObject({ status: "accepted", result: null });
  // Writing a file hashes it, which isn't on the fake clock: wait for the end.
  for (let tries = 0; ; tries++) {
    await vi.advanceTimersByTimeAsync(10);
    const settled = await host.query({ kind: "command_status", command_id: receipt.command_id });
    if (settled.kind !== "command_status") throw new Error("Expected the template command result");
    if (settled.stage === "observed" || settled.stage === "failed" || tries > 50) return settled;
  }
}
async function gallery(grants: Grants = allGrants) {
  const data = await host.query({ kind: "schedule_templates" }, grants);
  if (data.kind !== "schedule_templates") throw new Error("Expected the template gallery");
  return data.view;
}

const health = { action: "customize", template_id: "health-check" } as const;
const healthPath = "Templates/health-check.md";
const draft: ScheduleDraft = { name: "Computer health", target: { kind: "computer" }, cron: "0 9 * * 1",
  work: { title: "Health check", prompt: "Summarize what needs attention.", mode: "ask", harness: "claude_code", facts: "health_check" } };
const save = (schedule = draft, grants = allGrants) => send({ command: "schedule", action: { action: "save", schedule } }, grants);

it("advertises all eleven templates in gallery order and reads each one's settings", async () => {
  expect(host.host.capabilities.features).toContain(SCHEDULE_TEMPLATES_FEATURE);
  const view = await gallery();
  expect(view.folder).toBe("/home/sam/Ophio/Templates");
  const expected = [
    ["morning-briefing", "Morning briefing", "Weekdays at 7:30", "computer", "ask", "overnight", undefined],
    ["project-briefing", "Project briefing", "Every Monday at 8:30", "project", "ask", "project_activity", undefined],
    ["health-check", "Health check", "Every Monday at 9:00", "computer", "ask", "health_check", undefined],
    ["clean-up", "Clean-up", "Every Saturday at 10:00", "computer", "ask", "clean_up", undefined],
    ["failure-inspector", "Failure inspector", "Every Friday at 16:00", "computer", "ask", "run_failures", undefined],
    ["scheduled-task-inspector", "Scheduled task inspector", "On the 1st of every month at 11:00", "computer", "ask", "schedules", undefined],
    ["instructions-check", "Instructions check", "Every Tuesday at 8:00", "project", "ask", undefined, undefined],
    ["test-reviewer", "Test reviewer", "Every Wednesday at 13:00", "project", "ask", undefined, undefined],
    ["code-health-inspector", "Code health inspector", "Every Thursday at 13:00", "project", "ask", undefined, undefined],
    ["security-check", "Security check", "Every Tuesday at 14:00", "project", "ask", "devices", undefined],
    ["dependency-updates", "Dependency updates", "Every Monday at 6:00", "project", "work", undefined, true],
  ];
  expect(view.templates.map(({ template_id, name, when, scope, mode, facts, pull_request }) =>
    [template_id, name, when, scope, mode, facts, pull_request])).toEqual(expected);
  for (const item of view.templates) {
    expect(item).toMatchObject({ source: "built_in", uses_ai: true, problem: undefined });
    expect([...item.line].length).toBeLessThanOrEqual(80);
  }
});

it("offers Dependency updates version 2 to people who kept a version 1 copy", async () => {
  const templateId = "dependency-updates";
  const versionTwo = BUILT_IN_TEMPLATES.get(templateId)!;
  host.files[ids.rootOphio]![`Templates/${templateId}.md`] = versionTwo.replace("version: 2", "version: 1");
  const { templates } = await gallery();
  expect(templates.find(item => item.template_id === templateId && item.source === "own")).toMatchObject({
    source: "own", version: 1, newer_version: 2,
  });
});

it("uses the complete built-in list and exact Markdown the computer ships", async () => {
  const { readFileSync } = await vi.importActual<{ readFileSync(path: URL, encoding: "utf8"): string }>("node:fs");
  const { URL: NodeURL } = await vi.importActual<{ URL: typeof URL }>("node:url");
  const services = new NodeURL("../../../../crates/services/src/", import.meta.url);
  const rust = readFileSync(new NodeURL("schedule_templates.rs", services), "utf8");
  const builtIns = rust.split("const BUILT_INS:")[1]?.split("];", 1)[0] ?? "";
  const serverIds = [...builtIns.matchAll(/\(\s*"([a-z0-9-]+)"/g)].map(([, id]) => id!);
  expect([...BUILT_IN_TEMPLATES.keys()]).toEqual(serverIds);
  for (const id of serverIds) {
    expect(BUILT_IN_TEMPLATES.get(id)).toBe(readFileSync(new NodeURL(`schedule_templates/${id}.md`, services), "utf8"));
  }
});

it("validates pull request settings on custom templates like the computer", async () => {
  const files = host.files[ids.rootOphio]!;
  const original = BUILT_IN_TEMPLATES.get("dependency-updates")!;
  files["Templates/invalid-setting.md"] = original.replace("pull_request: yes", "pull_request: maybe");
  files["Templates/invalid-mode.md"] = original.replace("mode: work", "mode: ask");
  files["Templates/invalid-scope.md"] = original.replace("scope: project", "scope: computer");
  files["Templates/valid-off.md"] = original.replace("pull_request: yes", "pull_request: off").replace("mode: work", "mode: ask");
  files["Templates/facts-alias.md"] = BUILT_IN_TEMPLATES.get("failure-inspector")!.replace("facts: run_failures", "facts: run-failures");
  files["Templates/project-activity-alias.md"] = BUILT_IN_TEMPLATES.get("project-briefing")!.replace("facts: project_activity", "facts: project-activity");
  const { templates } = await gallery();
  const own = (id: string) => templates.find(item => item.template_id === id);
  expect(own("invalid-setting")?.problem).toBe("Say yes or no for pull_request.");
  for (const id of ["invalid-mode", "invalid-scope"]) {
    expect(own(id)?.problem).toBe("Only Work for one project can save commits to a local branch. Scheduled runs never upload.");
  }
  expect(own("valid-off")).toMatchObject({ pull_request: undefined, problem: undefined });
  expect(own("facts-alias")).toMatchObject({ facts: "run_failures", problem: undefined });
  expect(own("project-activity-alias")).toMatchObject({ facts: "project_activity", problem: undefined });
});

it("customizes once and keeps the person's edits on later requests", async () => {
  const file = { root_id: ids.rootOphio, path: healthPath };
  expect(await template(health)).toMatchObject({ stage: "observed", result: {
    kind: "template_file_made", template_id: "health-check", host_path: `/home/sam/Ophio/${healthPath}`, file,
  } });
  const files = host.files[ids.rootOphio]!;
  expect(files[healthPath]).toBe(BUILT_IN_TEMPLATES.get("health-check"));
  const edited = files[healthPath]!.replace("name: Health check", "name: My health check");
  files[healthPath] = edited;
  expect(await template(health)).toMatchObject({ stage: "observed", result: { file } });
  expect(files[healthPath]).toBe(edited);
  expect(host.journal.filter(({ event }) => event.type === "library_file_changed" && event.path === healthPath)).toHaveLength(1);
  const { templates } = await gallery();
  expect(templates.find(item => item.template_id === "health-check" && item.source === "built_in")).toMatchObject({ customized: true });
  expect(templates.at(-1)).toMatchObject({ source: "own", name: "My health check", file });
});

it("keeps or replaces a copy as requested, putting the replaced text in Recently deleted", async () => {
  const { webcrypto } = await vi.importActual<{ webcrypto: Crypto }>("node:crypto");
  vi.stubGlobal("crypto", webcrypto);
  const files = host.files[ids.rootOphio]!;
  const edited = "My edited template";
  files[healthPath] = edited;
  const choice = { action: "choose_version", template_id: "health-check" } as const;
  expect(await template({ ...choice, keep_mine: true })).toMatchObject({ stage: "observed" });
  expect(files[healthPath]).toBe(edited);
  expect(await template({ ...choice, keep_mine: false })).toMatchObject({ stage: "observed" });
  expect(files[healthPath]).toBe(BUILT_IN_TEMPLATES.get("health-check"));
  expect([...host.libraryWorkflows.trash.values()]).toMatchObject([{ item: { path: healthPath }, text: edited }]);
});

it("refuses to create a template with a built-in's name", async () => {
  expect(await template({ action: "create", name: "  HEALTH -- check!  " })).toMatchObject({ stage: "failed", error: {
    code: "conflict", message: "Ophio already has a template called Health check. Customize it in Library, or choose another name.",
  } });
  expect(host.files[ids.rootOphio]![healthPath]).toBeUndefined();
});

it("creates a new file with editable instructions and lists mistakes rather than hiding a file", async () => {
  expect(await template({ action: "create", name: "Good morning!" })).toMatchObject({ stage: "observed", result: {
    kind: "template_file_made", template_id: "good-morning",
  } });
  const files = host.files[ids.rootOphio]!;
  expect(files["Templates/good-morning.md"]).toContain("---\n# SPDX-License-Identifier: Apache-2.0\nname: Good morning!");
  files["Templates/broken.md"] = "---\nname: 'A test'\ntiming: every day\nscope: everywhere\nuses_ai: no\nversion: draft\n---\n";
  const own = (await gallery()).templates.filter(item => item.source === "own");
  expect(own.map(item => item.name)).toEqual(["A test", "Good morning!"]);
  for (const part of ["timing", "scope", "without AI", "version", "no instructions"]) expect(own[0]?.problem).toContain(part);
  expect(own[1]).toMatchObject({ scope: "project", mode: "ask", uses_ai: true, version: 1, prompt: expect.stringContaining("## Report") });
  expect(await template({ action: "create", name: "Good morning" })).toMatchObject({ stage: "failed", error: { code: "conflict" } });
});

it("needs Tasks for the gallery, hides the folder without Library read, and needs the right grants to edit", async () => {
  await template(health);
  const view = await gallery({ ...allGrants, library_read: false });
  expect(view.folder).toBeUndefined();
  expect(view.templates.map(item => item.template_id)).toEqual([...BUILT_IN_TEMPLATES.keys()]);
  expect(view.templates.every(item => item.source === "built_in" && !item.customized)).toBe(true);
  await expect(gallery({ ...allGrants, tasks: false })).rejects.toMatchObject({ code: "permission_denied" });
  expect((await submitTemplate(health, { ...allGrants, library_write: false })).error?.code).toBe("permission_denied");
  expect((await submitTemplate({ action: "create", name: "From task", from_task: ids.tHeaders }, { ...allGrants, tasks: false })).error?.code).toBe("permission_denied");
  await expect(host.inside({ command: "schedule_template", action: health })).rejects.toMatchObject({ code: "permission_denied" });
});

it("runs a whole-computer schedule in Home and keeps its facts out of the task's request", async () => {
  const saved = await save();
  if (saved.result?.kind !== "schedule_saved") throw new Error("Expected the saved schedule id");
  const { schedule_id } = saved.result;
  // It follows Home's Next up, which runs until someone pauses it, and never resumes it.
  expect(host.talk.queue(ids.pHome).paused).toBe(false);
  await host.command({ command_id: `schedule-template-test-${++id}`, issued_at: Date.now(), expires_at: null,
    expected_revision: host.talk.queue(ids.pHome).revision, body: { command: "queue_pause", project_id: ids.pHome } }, () => allGrants);
  expect((await send({ command: "schedule", action: { action: "run_now", schedule_id } })).error).toMatchObject({
    code: "conflict", message: expect.stringContaining("Next up in Home is paused") });
  expect(host.talk.queue(ids.pHome).paused).toBe(true);
  await host.command({ command_id: `schedule-template-test-${++id}`, issued_at: Date.now(), expires_at: null,
    expected_revision: host.talk.queue(ids.pHome).revision, body: { command: "queue_resume", project_id: ids.pHome } }, () => allGrants);
  const started = await send({ command: "schedule", action: { action: "run_now", schedule_id } });
  if (started.result?.kind !== "task_created") throw new Error("Expected the new task id");
  const { task_id } = started.result;
  expect(host.tasks.find(task => task.task_id === task_id)).toMatchObject({ project_id: ids.pHome, mode: "ask" });
  expect(host.journal.map(({ event }) => event)).toContainEqual(expect.objectContaining({
    type: "timeline_appended", task_id, item: expect.objectContaining({ item: expect.objectContaining({
      kind: "user_message", text: draft.work.prompt,
    }) }),
  }));
  expect(await host.query({ kind: "schedule", schedule_id })).toMatchObject({ detail: { schedule: { work: { prompt: draft.work.prompt } } } });
  expect(await template({ action: "create", name: "My check", from_task: task_id })).toMatchObject({ stage: "observed" });
  // A scheduled run's instructions are Ophio's, so they aren't copied; the mode is.
  const copy = (await gallery()).templates.find(item => item.template_id === "my-check");
  expect(copy).toMatchObject({ mode: "ask", prompt: expect.stringContaining("aren't copied here") });
  expect(copy?.prompt).not.toContain(draft.work.prompt);
  // The person's own instructions are.
  const mine = host.tasks.find(task => task.task_id === task_id)!;
  mine.instructions_from_person = true;
  expect(await template({ action: "create", name: "My own check", from_task: task_id })).toMatchObject({ stage: "observed" });
  const own = (await gallery()).templates.find(item => item.template_id === "my-own-check");
  expect(own?.prompt).toContain(draft.work.prompt);
  expect(own?.prompt).not.toContain("copied here");
});

it("refuses whole-computer schedules without the feature or a Home project", async () => {
  host.host.capabilities.features = host.host.capabilities.features.filter(feature => feature !== SCHEDULE_TEMPLATES_FEATURE);
  expect((await save()).error?.code).toBe("unsupported");
  host.host.capabilities.features.push(SCHEDULE_TEMPLATES_FEATURE);
  host.projects = host.projects.filter(project => !project.home);
  expect((await save()).error).toMatchObject({ code: "not_found", message: "This computer has no Home project to run in." });
});

it("refuses a schedule with facts when the phone cannot manage the computer", async () => {
  expect((await save(draft, { ...allGrants, admin: false })).error).toMatchObject({
    code: "permission_denied", message: "Only a phone that may manage this computer can schedule a check of it.",
  });
});

it("refuses to use Home for project activity, directly or as the whole computer", async () => {
  const work = { ...draft.work, facts: "project_activity" as const };
  const targets: ScheduleDraft["target"][] = [{ kind: "project", project_id: ids.pHome }, { kind: "computer" }];
  for (const target of targets) {
    expect((await save({ ...draft, target, work })).error).toMatchObject({
      code: "invalid_request", message: "Project briefing needs one project; Home isn't one.",
    });
  }
});

it("lets a phone with Tasks and Approvals save a Project briefing without Manage", async () => {
  const projectBriefing = { ...draft, target: { kind: "project" as const, project_id: ids.pTide },
    work: { ...draft.work, facts: "project_activity" as const } };
  expect(await save(projectBriefing, { ...allGrants, admin: false }))
    .toMatchObject({ status: "accepted", result: { kind: "schedule_saved" } });
});
