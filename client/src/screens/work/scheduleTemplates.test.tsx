// SPDX-License-Identifier: Apache-2.0
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { factsWords, galleryTemplates, SCHEDULE_TEMPLATES_FEATURE, setupBlocker, templateDraft, templateId, USES_AI, withTaps } from "../../app/scheduleTemplates";
import { UiStore } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import type { HarnessInfo, Project, ScheduleTemplate, ScheduleTemplatesView } from "../../protocol/types";
import { Shell } from "../../shell/Shell";
import { buildScheduleDraft } from "../../app/scheduleDraft";

const health: ScheduleTemplate = {
  template_id: "health-check", source: "built_in", name: "Health check", line: "Checks this computer.", timing: "0 8 * * *",
  when: "Every day at 8:00", scope: "computer", mode: "ask", internet: true, uses_ai: true, version: 2, facts: "health_check", prompt: "Read the facts.",
};
const tidy: ScheduleTemplate = { ...health, template_id: "clean-up", name: "Clean-up", facts: "clean_up", version: 1 };
const view: ScheduleTemplatesView = { templates: [health, tidy] };

describe("template helpers", () => {
  it("names a template the way the computer does", () => {
    expect(templateId("  Weekly Test   Run! ")).toBe("weekly-test-run");
    expect(templateId("Café ünder")).toBe("caf-nder");
    expect(templateId("!!!")).toBe("");
  });

  it("shows a customized copy, a new template and a version choice before the computer confirms them", () => {
    const own: ScheduleTemplate = { ...tidy, source: "own", version: 1, newer_version: 2 };
    const shown = withTaps({ ...view, templates: [health, tidy, own] }, [
      { action: "customize", template_id: "health-check" },
      { action: "create", name: " Weekly test run " },
      { action: "choose_version", template_id: "clean-up", keep_mine: true },
    ]);
    expect(shown.templates.map((t) => `${t.source}/${t.template_id}${t.saving ? " saving" : ""}`)).toEqual([
      "built_in/health-check", "built_in/clean-up", "own/clean-up", "own/health-check saving", "own/weekly-test-run saving",
    ]);
    expect(shown.templates[0]!.customized).toBe(true);
    expect(shown.templates.find((t) => t.template_id === "clean-up" && t.source === "own")!.newer_version).toBeUndefined();
    expect(shown.templates.find((t) => t.template_id === "weekly-test-run")!.name).toBe("Weekly test run");
  });

  it("doesn't show a tap twice once the computer has confirmed it", () => {
    const own: ScheduleTemplate = { ...health, source: "own" };
    const shown = withTaps({ ...view, templates: [{ ...health, customized: true }, tidy, own] }, [{ action: "customize", template_id: "health-check" }]);
    expect(shown.templates.filter((t) => t.template_id === "health-check")).toHaveLength(2);
    expect(shown.templates.some((t) => t.saving)).toBe(false);
  });

  it("puts the person's own version on the gallery card in place of Ophio's", () => {
    const own: ScheduleTemplate = { ...health, source: "own", name: "My health check" };
    const mine: ScheduleTemplate = { ...health, template_id: "mine", source: "own", name: "Mine" };
    expect(galleryTemplates({ ...view, templates: [health, tidy, own, mine] }).map((t) => t.name)).toEqual(["My health check", "Clean-up", "Mine"]);
  });

  it("says why a template can't be set up, in a sentence", () => {
    const can = { manage: true, features: ["conversation_access_v1"] };
    expect(setupBlocker(health, can)).toBeNull();
    expect(setupBlocker({ ...health, saving: true }, can)).toMatch(/Being made/);
    expect(setupBlocker({ ...health, problem: "Its timing isn’t readable." }, can)).toBe("Its timing isn’t readable.");
    expect(setupBlocker(health, { ...can, manage: false })).toMatch(/needs Manage permission/);
    expect(setupBlocker({ ...health, scope: "project", facts: "project_activity" }, { ...can, manage: false })).toBeNull();
    expect(setupBlocker({ ...health, facts: undefined, internet: false }, { manage: true, features: [] })).toMatch(/off the internet needs an update/);
  });

  it("fills in a whole-computer schedule in Home, with the template's facts and identity", () => {
    const home = { project_id: "home", name: "Home", home: true } as Project;
    const other = { project_id: ids.pTide, name: "Tide" } as Project;
    const harnesses: HarnessInfo[] = [];
    const draft = templateDraft(health, { project: other, home, harnesses });
    expect(draft).toMatchObject({
      name: "Health check", target: { kind: "computer" }, cron: "0 8 * * *",
      work: { title: "Health check", prompt: "Read the facts.", mode: "ask", facts: "health_check" },
      template: { template_id: "health-check", version: 2 },
    });
    expect(draft.work.access).toBeUndefined();
    const project = templateDraft({ ...health, scope: "project", facts: undefined, internet: false }, { project: other, home, harnesses });
    expect(project.target).toEqual({ kind: "project", project_id: ids.pTide });
    expect(project.work.facts).toBeUndefined();
    expect(project.work.access).toMatchObject({ internet: false, read: [], write: [] });
  });

  it("describes each kind of added facts and falls back for a kind from a newer computer", () => {
    expect(factsWords("run_failures")).toContain("by project and tool");
    expect(factsWords("schedules")).toContain("never its instructions");
    expect(factsWords("devices")).toContain("never their names");
    expect(factsWords("overnight")).toContain("since the last briefing");
    expect(factsWords("project_activity")).toContain("in this project");
    for (const unknown of ["future_facts", "constructor"]) {
      expect(factsWords(unknown)).toContain("This phone doesn’t know what information this template uses yet.");
    }
  });

  it("keeps a template's facts when the editor builds the schedule", () => {
    const draft = templateDraft(health, { home: { project_id: "home", name: "Home", home: true } as Project, harnesses: [] });
    expect(buildScheduleDraft({ ...draft, name: " Morning check " }, draft, draft.template).work.facts).toBe("health_check");
  });
});

let app: App;
async function ready() {
  for (let i = 0; i < 2; i++) await act(async () => {
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(750);
  });
}

describe("on screen", () => {
  beforeEach(async () => {
    vi.useFakeTimers(); localStorage.clear();
    vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () { this.open = false; };
    const platform = createSimPlatform();
    const profile = (await platform.profiles())[0]!;
    const session = new HostSession(profile.profileId, platform.control(profile.profileId));
    app = { platform, profile, profiles: [profile], session, ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
    app.ui.selectProject(ids.pTide); app.ui.selectTab("work");
    session.start(); await ready();
  });

  afterEach(() => {
    cleanup(); app.session.stop(); app.ui.retire(); window.__sim?.host.dispose();
    vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals();
  });

  const current = () => app.ui.get().stacks[app.ui.get().tab].at(-1);

  async function scheduled() {
    render(<AppProvider app={app}><Shell /></AppProvider>);
    await ready();
    fireEvent.click(screen.getByRole("radio", { name: /^Open/ }));
    fireEvent.click(screen.getByRole("button", { name: /^Scheduled\b/ })); await ready();
  }

  async function chooser() {
    await scheduled();
    fireEvent.click(screen.getByRole("button", { name: "New schedule" })); await ready();
    return within(screen.getByRole("dialog", { name: /New schedule/ }));
  }

  it("offers scratch or a compact gallery, with one note about AI for all eleven templates", async () => {
    const sheet = await chooser();
    expect(sheet.getByRole("button", { name: /Start from scratch/ })).toBeTruthy();
    expect(sheet.getAllByRole("article")).toHaveLength(11);
    expect(sheet.getAllByRole("article").slice(0, 2).map((card) => within(card).getByRole("heading").textContent))
      .toEqual(["Morning briefing", "Project briefing"]);
    const briefing = within(sheet.getByRole("article", { name: "Project briefing" }));
    expect(briefing.getByText("One project")).toBeTruthy();
    expect(briefing.getByText("Changes nothing")).toBeTruthy();
    expect(sheet.getAllByText(USES_AI)).toHaveLength(1);
    const card = within(sheet.getByRole("article", { name: "Health check" }));
    expect(card.getByText("Whole computer")).toBeTruthy();
    expect(card.getByText("Changes nothing")).toBeTruthy();
    expect(card.getByRole("button", { name: "Set up Health check" })).toBeTruthy();
    expect(card.queryByText(USES_AI)).toBeNull();
    expect(card.queryByText(/never file names or contents/)).toBeNull();
    expect(within(sheet.getByRole("article", { name: "Dependency updates" })).getByText("Saves a branch here")).toBeTruthy();
  });

  it("sets up Project briefing for the selected project and explains its facts", async () => {
    const sheet = await chooser();
    fireEvent.click(sheet.getByRole("button", { name: "Set up Project briefing" })); await ready();
    expect(current()).toMatchObject({ screen: "schedule_editor", templateId: "project-briefing", projectId: ids.pTide });
    expect(screen.getByRole("heading", { name: "Set up Project briefing" })).toBeTruthy();
    expect(screen.getByText(factsWords("project_activity"))).toBeTruthy();
    const projects = screen.getByRole<HTMLSelectElement>("combobox", { name: "Project" });
    expect(projects.value).toBe(ids.pTide);
    expect(within(projects).queryByRole("option", { name: "Home" })).toBeNull();
  });

  it("clears a Project briefing selection if a project becomes Home", async () => {
    const sheet = await chooser();
    fireEvent.click(sheet.getByRole("button", { name: "Set up Project briefing" })); await ready();
    const projects = screen.getByRole<HTMLSelectElement>("combobox", { name: "Project" });
    const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });
    const markHome = (home: boolean) => act(() => app.session.state.set((s) => ({ ...s,
      projects: { ...s.projects, [ids.pTide]: { ...s.projects[ids.pTide]!, home } },
    })));
    expect(projects.value).toBe(ids.pTide);
    for (let i = 0; i < 4 && save.disabled; i++) await ready();
    expect(save.disabled).toBe(false);
    markHome(true);
    expect(projects.value).toBe("");
    expect(save.disabled).toBe(true);
    markHome(false);
    expect(projects.value).toBe("");
    expect(save.disabled).toBe(true);
    fireEvent.change(projects, { target: { value: ids.pTide } });
    expect(save.disabled).toBe(false);
  });

  it("identifies a template without AI in its own card", async () => {
    window.__sim!.host.files[ids.rootOphio]!["Templates/manual-check.md"] = [
      "---", "name: Manual check", "mode: work", "uses_ai: no", "---", "Check the build notes.",
    ].join("\n");
    const sheet = await chooser();
    const card = within(sheet.getByRole("article", { name: "Manual check" }));
    expect(card.getByText("Doesn’t use AI.")).toBeTruthy();
    expect(card.getByText("Changes files")).toBeTruthy();
    expect(sheet.queryByText(USES_AI)).toBeNull();
  });

  it("opens the editor filled in from the template, and saves the template it came from", async () => {
    window.__sim!.host.talk.put({ ...window.__sim!.host.talk.queue(ids.pHome), paused: true });
    const sheet = await chooser();
    fireEvent.click(sheet.getByRole("button", { name: "Set up Health check" })); await ready();
    expect(current()).toMatchObject({ screen: "schedule_editor", templateId: "health-check" });
    expect(screen.getByRole("heading", { name: "Set up Health check" })).toBeTruthy();
    expect(screen.getByText(/From a template that comes with/)).toBeTruthy();
    expect(screen.getByText(/never file names or contents/)).toBeTruthy();
    expect(screen.getByText("Runs on the whole computer: each run is a task in Home.")).toBeTruthy();
    // Its runs follow Home's Next up, paused here.
    expect(app.session.state.get().queues[ids.pHome]?.paused).toBe(true);
    expect(screen.getByText(/is paused, so this schedule’s times are skipped/).textContent).toContain("Home");
    // The editor's own Resume Next up, at once.
    fireEvent.click(screen.getByRole("button", { name: "Resume Next up" }));
    expect(screen.queryByText(/is paused, so this schedule’s times are skipped/)).toBeNull();
    const send = vi.spyOn(app.session, "command");
    const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });
    for (let i = 0; i < 4 && save.disabled; i++) await ready();
    fireEvent.click(save); await ready();
    const saved = send.mock.calls.map(([c]) => c).find((c) => c.command === "schedule");
    expect(saved).toMatchObject({ action: { action: "save", schedule: {
      target: { kind: "computer" }, template: { template_id: "health-check", version: 1 }, work: { facts: "health_check", mode: "ask" },
    } } });
  });

  it("explains local commits and saves version 2 of Dependency updates", async () => {
    const sheet = await chooser();
    fireEvent.click(sheet.getByRole("button", { name: "Set up Dependency updates" })); await ready();
    expect(screen.getByRole("heading", { name: "Set up Dependency updates" })).toBeTruthy();
    const note = "Each run saves its commits on a new branch on this computer, and Øphio uploads nothing for it. With GitHub turned on for the project, the run suggests a follow-up that opens a draft pull request from them, which you merge.";
    expect(screen.getByText(note)).toBeTruthy();
    fireEvent.click(screen.getByRole("radio", { name: "Ask" }));
    expect(screen.queryByText(note)).toBeNull();
    fireEvent.click(screen.getByRole("radio", { name: "Work" }));
    expect(screen.getByText(note)).toBeTruthy();
    const send = vi.spyOn(app.session, "command");
    const save = screen.getByRole<HTMLButtonElement>("button", { name: "Save schedule" });
    for (let i = 0; i < 4 && save.disabled; i++) await ready();
    fireEvent.click(save); await ready();
    expect(send.mock.calls.map(([c]) => c).find((c) => c.command === "schedule")).toMatchObject({ action: { action: "save", schedule: {
      target: { kind: "project", project_id: ids.pTide }, template: { template_id: "dependency-updates", version: 2 },
      work: { mode: "work", pull_request: true },
    } } });
  });

  it("goes straight to a blank editor on a computer without templates", async () => {
    act(() => app.session.state.set((s) => ({ ...s, capabilities: s.capabilities && {
      ...s.capabilities, features: s.capabilities.features.filter((f) => f !== SCHEDULE_TEMPLATES_FEATURE),
    } })));
    const ask = vi.spyOn(app.session, "query");
    await scheduled();
    fireEvent.click(screen.getByRole("button", { name: "New schedule" })); await ready();
    expect(current()).toMatchObject({ screen: "schedule_editor" });
    expect(screen.queryByRole("dialog", { name: /New schedule/ })).toBeNull();
    expect(ask.mock.calls.some(([q]) => q.kind === "schedule_templates")).toBe(false);
  });

  async function library() {
    app.ui.selectTab("library");
    render(<AppProvider app={app}><Shell /></AppProvider>);
    await ready();
    fireEvent.click(screen.getByRole("radio", { name: "Templates" })); await ready();
  }

  it("lists Ophio's templates in Library and makes the person's copy at once on Customize", async () => {
    await library();
    expect(screen.getByRole("heading", { name: /Comes with/ })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Health check" })); await ready();
    const sheet = within(screen.getByRole("dialog", { name: /Health check/ }));
    expect(sheet.getByText(/Comes with .*, and updates with it/)).toBeTruthy();
    expect(sheet.getByText(/never file names or contents/)).toBeTruthy();
    expect(sheet.getByLabelText("What each run is asked").textContent).toContain("## Report");
    let release!: () => void;
    const held = new Promise<void>((r) => { release = r; });
    const command = app.session.command.bind(app.session);
    vi.spyOn(app.session, "command").mockImplementation(async (...args) => { await held; return command(...args); });
    fireEvent.click(sheet.getByRole("button", { name: "Customize" }));
    await act(async () => { await Promise.resolve(); });
    // Shown as the person's, being made, before the computer answers.
    expect(screen.getAllByText("Making…").length).toBeGreaterThan(0);
    release(); await ready(); await ready();
    expect(current()).toMatchObject({ screen: "file", edit: true });
  });

  it("takes a refused Customize back and says why", async () => {
    await library();
    fireEvent.click(screen.getByRole("button", { name: "Clean-up" })); await ready();
    vi.spyOn(app.session, "command").mockRejectedValue(new Error("The templates folder is full."));
    fireEvent.click(within(screen.getByRole("dialog", { name: /Clean-up/ })).getByRole("button", { name: "Customize" })); await ready();
    expect(screen.queryByText("Making…")).toBeNull();
    expect(document.querySelector(".toast--stop")?.textContent).toContain("The templates folder is full.");
  });

  it("saves a task as the person's own template, named after the task, and opens its file", async () => {
    app.ui.selectTab("library");
    app.ui.push({ screen: "reusable", taskId: ids.tFlaky }, "library");
    render(<AppProvider app={app}><Shell /></AppProvider>);
    await ready();
    const title = app.session.state.get().tasks[ids.tFlaky]!.title;
    fireEvent.click(screen.getByRole("button", { name: /Save as a scheduled-task template/ })); await ready();
    const sheet = within(screen.getByRole("dialog", { name: /Save as a template/ }));
    expect(sheet.getByLabelText<HTMLInputElement>("Name").value).toBe(title);
    const send = vi.spyOn(app.session, "command");
    fireEvent.click(sheet.getByRole("button", { name: "Save and open it" })); await ready();
    expect(send.mock.calls.map(([c]) => c)).toContainEqual({ command: "schedule_template", action: { action: "create", name: title, from_task: ids.tFlaky } });
    expect(current()).toMatchObject({ screen: "file", edit: true });
  });

  it("says which instructions a saved template keeps, as Repeat this does", async () => {
    const mark = (theirs: boolean | undefined) => act(() => app.session.state.set((s) => ({ ...s,
      tasks: { ...s.tasks, [ids.tFlaky]: { ...s.tasks[ids.tFlaky]!, instructions_from_person: theirs } } })));
    app.ui.selectTab("library");
    app.ui.push({ screen: "reusable", taskId: ids.tFlaky }, "library");
    render(<AppProvider app={app}><Shell /></AppProvider>);
    await ready();
    mark(true);
    fireEvent.click(screen.getByRole("button", { name: /Save as a scheduled-task template/ })); await ready();
    const sheet = () => within(screen.getByRole("dialog", { name: /Save as a template/ }));
    expect(sheet().getByText(/The template asks what you asked in this task/)).toBeTruthy();
    mark(undefined);
    expect(sheet().getByText(/so the template starts without them/)).toBeTruthy();
    expect(sheet().queryByText(/asks what you asked/)).toBeNull();
  });

  it("hides Templates in Library on a computer without them", async () => {
    act(() => app.session.state.set((s) => ({ ...s, capabilities: s.capabilities && {
      ...s.capabilities, features: s.capabilities.features.filter((f) => f !== SCHEDULE_TEMPLATES_FEATURE),
    } })));
    app.ui.selectTab("library");
    render(<AppProvider app={app}><Shell /></AppProvider>);
    await ready();
    expect(screen.queryByRole("radio", { name: "Templates" })).toBeNull();
  });
});
