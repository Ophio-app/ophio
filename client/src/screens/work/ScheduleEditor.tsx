// SPDX-License-Identifier: Apache-2.0
import { PRODUCT_NAME } from "../../brand";
import { useEffect, useId, useMemo, useRef, useState, type ReactNode } from "react";
import { describeError, useApp, useHost } from "../../app/context";
import { OWN_TEMPLATE_NEEDS_LIBRARY, sameSuggestion, scratchDraft, suggestedTemplate, suggestedTemplateDraft, suggestionAt } from "../../app/chatSchedules";
import { buildScheduleDraft } from "../../app/scheduleDraft";
import { SCHEDULE_UPDATE, scheduleTime, useSchedule, useSchedules } from "../../app/schedules";
import { factsNeedManage, factsNeedProject, factsWords, PROJECT_BRIEFING_NEEDS_PROJECT, setupTemplate, TEMPLATES_UPDATE, templateDraft, USES_AI, useScheduleTemplates, type ShownTemplate } from "../../app/scheduleTemplates";
import { Button } from "../../design/Button";
import { TextArea, TextField } from "../../design/Field";
import { Notice } from "../../design/Notice";
import { NextUpPausedNotice } from "./NextUpPausedNotice";
import { useQueue } from "./useQueue";
import type { CronPreview, HarnessKind, ScheduleDraft, ScheduleTarget } from "../../protocol/types";
import { Screen } from "../../shell/Screen";
import { effortForModel, modelEfforts } from "../talk/catalog";
import { modeSupport } from "../talk/intent";
import { ModePicker } from "../talk/ModePicker";
import { selectableModelRoute } from "../talk/modelRoutes";
import type { RouteProps } from "../types";
import { useRepeatSchedule } from "./RepeatSchedule";
import "./work.css";
import "./scheduleEditor.css";

type ChatSource = { title: string | null; template: boolean; instructionsFromPerson: boolean };

const PRESETS = {
  daily: { label: "Every day at 8:00", cron: "0 8 * * *" },
  weekdays: { label: "Weekdays at 9:00", cron: "0 9 * * 1-5" },
  monday: { label: "Every Monday at 9:00", cron: "0 9 * * 1" },
  sixHours: { label: "Every 6 hours", cron: "0 */6 * * *" },
} as const;

type Preset = keyof typeof PRESETS;
type Timing = { preset: Preset | "custom"; custom: string };
export function readScheduleTiming(cron: string): Timing {
  const standard = cron.trim().replace(/\s+/g, " ");
  const preset = (Object.keys(PRESETS) as Preset[]).find((key) => PRESETS[key].cron === standard);
  return { preset: preset ?? "custom", custom: preset ? "" : cron };
}

export function scheduleCron({ preset, custom }: Timing): string {
  return preset === "custom" ? custom.trim() : PRESETS[preset].cron;
}

function usePreview(cron: string, custom: boolean, enabled: boolean, attempt: number, zone: string | undefined) {
  const { session, profile } = useApp();
  const request = useMemo(() => ({ cron, custom, enabled, attempt, zone, session, name: profile.name }),
    [cron, custom, enabled, attempt, zone, session, profile.name]);
  const [answer, setAnswer] = useState<{ request: typeof request; preview?: CronPreview; error?: string }>();
  useEffect(() => {
    if (!request.enabled || !request.cron) return;
    let live = true;
    const query = () => {
      void request.session.query({ kind: "schedule_preview", cron: request.cron }).then(
        ({ preview }) => { if (live) setAnswer({ request, preview }); },
        (error: unknown) => { if (live) setAnswer({ request, error: describeError(error, request.name) }); },
      );
    };
    const timer = request.custom ? setTimeout(query, 300) : undefined;
    if (timer === undefined) query();
    return () => { live = false; clearTimeout(timer); };
  }, [request]);
  return answer?.request === request ? answer : undefined;
}

export default function ScheduleEditor({ route }: RouteProps<"schedule_editor">) {
  const { profile } = useApp();
  return <Editor key={JSON.stringify([profile.profileId, route.scheduleId, route.fromTaskId, route.projectId, route.templateId, route.suggestion])} route={route} />;
}

function Editor({ route }: RouteProps<"schedule_editor">) {
  const schedules = useSchedules();
  const { detail, error, reload } = useSchedule(route.scheduleId);
  const repeat = useRepeatSchedule(route.scheduleId ? undefined : route.fromTaskId);
  // Once prefilled, keep the local edits even if the link drops.
  const [repeatSource, setRepeatSource] = useState<ScheduleDraft>();
  const [repeatNote, setRepeatNote] = useState<string>();
  if (!repeatSource && repeat.draft) { setRepeatSource(repeat.draft); setRepeatNote(repeat.note); }
  // A new schedule a chat suggested: its instructions, filled in once.
  const at = route.scheduleId || route.fromTaskId ? undefined : route.suggestion;
  const said = useHost((s) => at ? suggestionAt(s.runs[at.run], at.index) : undefined);
  const asked = said?.action === "new" ? said : undefined;
  const chatTitle = useHost((s) => at ? s.tasks[at.chat]?.title : undefined);
  // Set up from a template: filled in once, from the person's own version
  // when they have one, so the only decision left is to save it.
  const templates = useScheduleTemplates();
  const templateId = route.scheduleId || route.fromTaskId ? undefined : at ? asked?.template?.template_id : route.templateId;
  const projects = useHost((s) => s.projects);
  const harnesses = useHost((s) => s.harnesses);
  const [fromTemplate, setFromTemplate] = useState<{ draft: ScheduleDraft; template: ShownTemplate }>();
  const [fromChat, setFromChat] = useState<ScheduleDraft>();
  // A chat's template is the kind it named: Ophio's and the person's own share ids.
  const chosen = !templateId ? undefined : asked ? suggestedTemplate(templates.view, asked) : setupTemplate(templates.view, templateId);
  const library = useHost((h) => h.grants?.library_read === true);
  const home = Object.values(projects).find((p) => p.home);
  if (templateId && !fromTemplate && chosen && !chosen.saving && !chosen.problem) {
    const project = route.projectId ? projects[route.projectId] : undefined;
    const draft = templateDraft(chosen, { project: project?.home ? undefined : project, home, harnesses });
    setFromTemplate({ template: chosen, draft: asked && at ? suggestedTemplateDraft(draft, asked, at) : draft });
  }
  if (at && asked && !asked.template && !fromChat) {
    const project = asked.target.kind === "project" ? projects[asked.target.project_id] : undefined;
    setFromChat(scratchDraft(asked, at, { project, home, harnesses }));
  }
  const schedule = detail?.schedule;
  const title = route.scheduleId ? "Edit schedule" : asked ? "Set up a suggested schedule"
    : fromTemplate ? `Set up ${fromTemplate.template.name}` : "New schedule";
  const capabilitiesKnown = useHost((s) => s.capabilities !== null);
  let message: ReactNode;
  if (!capabilitiesKnown && !schedules.supported) message = <p role="status">Connecting to read schedules…</p>;
  else if (!schedules.supported) message = <Notice report={false}>{SCHEDULE_UPDATE}</Notice>;
  else if (!schedules.allowed) message = <Notice report={false}>This device isn’t allowed to read schedules on this computer.</Notice>;
  else if (route.scheduleId && !schedule) message = error
    ? <Notice tone="stop" report={false} action={<Button onClick={reload}>Try again</Button>}>{error}</Notice>
    : detail === null ? <Notice report={false}>This schedule is no longer on the computer.</Notice>
      : <p role="status">{schedules.online ? "Loading schedule…" : "Reconnect to load the schedule."}</p>;
  else if (!route.scheduleId && route.fromTaskId && !repeatSource) message = repeat.error
    ? <Notice tone="stop" report={false}>{repeat.error}</Notice>
    : <p role="status">{schedules.online ? "Loading task settings…" : "Reconnect to load the task settings."}</p>;
  else if (at && !asked) message = <Notice report={false}>This chat’s suggestion isn’t on this phone any more. Open the chat and tap its card again.</Notice>;
  else if (templateId && !fromTemplate) message = !templates.supported
    ? <Notice report={false}>{TEMPLATES_UPDATE}</Notice>
    : templates.error ? <Notice tone="stop" report={false} action={<Button onClick={templates.reload}>Try again</Button>}>{templates.error}</Notice>
      : chosen?.problem ? <Notice tone="warn" report={false}>{chosen.problem}</Notice>
        : asked?.template_source === "own" && !library ? <Notice report={false}>{OWN_TEMPLATE_NEEDS_LIBRARY}</Notice>
        : templates.view && !chosen ? <Notice report={false}>That template is no longer on this computer.</Notice>
          : <p role="status">{schedules.online ? "Reading the template…" : "Reconnect to read the template."}</p>;
  else return <EditorForm route={route} title={title} source={schedule ?? repeatSource ?? fromChat ?? fromTemplate?.draft} revision={schedule?.revision}
    chat={asked ? { title: chatTitle ?? null, template: !!asked.template, instructionsFromPerson: asked.instructions_from_person === true } : undefined}
    promptNote={schedule ? undefined : repeatNote}
    detailError={error} reloadDetail={reload} schedules={schedules} origin={fromTemplate?.template} templatesSupported={templates.supported} />;
  return <Screen title={title} className="work-screen">{message}</Screen>;
}

function Select({ label, value, onChange, children, disabled }: {
  label: string; value: string; onChange: (value: string) => void; children: ReactNode; disabled?: boolean;
}) {
  const id = useId();
  return <div className="field">
    <label className="field__label" htmlFor={id}>{label}</label>
    <select id={id} className="field__input" value={value} onChange={(e) => onChange(e.target.value)} disabled={disabled}>{children}</select>
  </div>;
}

function EditorForm({ route, title, source, revision, promptNote, detailError, reloadDetail, schedules, origin, templatesSupported, chat }: RouteProps<"schedule_editor"> & {
  title: string; source?: ScheduleDraft; revision?: number; promptNote?: string; detailError: string | null; reloadDetail: () => void;
  schedules: ReturnType<typeof useSchedules>; origin?: ShownTemplate; templatesSupported: boolean;
  chat?: ChatSource;
}) {
  const { ui, profile } = useApp();
  const formId = useId();
  const projects = useHost((s) => s.projects);
  const harnesses = useHost((s) => s.harnesses);
  const homeId = useHost((s) => Object.values(s.projects).find((p) => p.home)?.project_id);
  const hasHome = !!homeId;
  const manage = useHost((s) => s.grants?.admin === true);
  const makeFields = () => ({
    name: source?.name ?? "", prompt: source?.work.prompt ?? "",
    projectId: source?.target.kind === "project" ? source.target.project_id : route.projectId ?? "",
    tool: source?.work.harness ?? "" as HarnessKind | "", mode: source?.work.mode ?? "work" as const,
    model: source?.work.model ?? "", effort: source?.work.effort ?? "",
  });
  const [base, setBase] = useState({ source, revision });
  const [fields, setFields] = useState(makeFields);
  const [timing, setTiming] = useState(() => readScheduleTiming(source?.cron ?? PRESETS.daily.cron));
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const sending = useRef(false);
  const patch = (changes: Partial<typeof fields>) => { setFields((current) => ({ ...current, ...changes })); setSaveError(null); };
  const timePatch = (changes: Partial<Timing>) => { setTiming((current) => ({ ...current, ...changes })); setAttempt((n) => n + 1); setSaveError(null); };
  const { view, online, canChange, error } = schedules;
  const computer = view?.computer ?? profile.name;
  const refused = view?.refused_tools ?? [];
  const available = view ? harnesses.filter((h) => h.capabilities.start_run.state === "available"
    && !refused.some((r) => r.harness === h.kind)) : [];
  const harness = available.find((h) => h.kind === fields.tool);
  const refusal = refused.find((r) => r.harness === fields.tool);
  const models = harness?.models.filter((m) => selectableModelRoute(harness, m.id)) ?? [];
  const efforts = modelEfforts(harness, fields.model || null);
  const stale = base.revision !== revision;
  const facts = base.source?.work.facts;
  const needsProject = factsNeedProject(facts);
  // Clear a prefilled or previously selected Home rather than letting the
  // select display another option while the draft still points to Home.
  const selectedHome = needsProject && projects[fields.projectId]?.home === true;
  const projectId = selectedHome ? "" : fields.projectId;
  if (selectedHome) setFields({ ...fields, projectId });
  const target: ScheduleTarget = base.source?.target.kind === "projects" || base.source?.target.kind === "computer"
    ? base.source.target : { kind: "project", project_id: projectId };
  const cron = scheduleCron(timing);
  const answer = usePreview(cron, timing.preset === "custom", online, attempt, view?.time_zone);
  const preview = answer?.preview;
  const toolReady = !!harness && harness.account.state !== "signed_out"
    && modeSupport(harness, fields.mode).availability.state === "available"
    && selectableModelRoute(harness, fields.model || null)
    && (!fields.model || models.some((m) => m.id === fields.model))
    && (!fields.effort || efforts.some((e) => e.id === fields.effort));
  const access = base.source?.work.access;
  const invalidAccess = access && (access.whole_write || access.write.length > 0 || access.read.some((id) => !projects[id]));
  const accessNeedsAsk = !!access && fields.mode !== "ask";
  // A schedule for the whole computer runs in Home, on computers that can.
  const wholeComputer = !needsProject && target.kind === "computer" && templatesSupported && hasHome;
  // Its runs follow Home's Next up, which may not be loaded yet.
  useQueue(wholeComputer ? homeId ?? null : null);
  const targetReady = target.kind === "project" ? !!projects[target.project_id] : wholeComputer;
  const opensPullRequest = base.source?.work.pull_request === true && fields.mode === "work" && target.kind === "project";
  const factsBlocked = factsNeedManage(facts) && !manage;
  // Each chat card sets up one schedule; this one may already be set up.
  const made = base.source?.suggested && view?.schedules.find((x) => sameSuggestion(x.suggested, base.source?.suggested));
  const ready = online && canChange && !!view && !error && !detailError && !stale && !saving && toolReady && !invalidAccess && !accessNeedsAsk && !made
    && targetReady && !factsBlocked
    && !!fields.name.trim() && fields.name.trim().length <= 120
    && !!fields.prompt.trim() && fields.prompt.length <= 20_000
    && !!preview?.when && !preview.problem && preview.next.length > 0;

  async function save() {
    if (!ready || !harness || sending.current) return;
    sending.current = true;
    setSaving(true);
    setSaveError(null);
    try {
      const draft = buildScheduleDraft({ name: fields.name, target, cron, work: {
        title: base.source?.work.title || fields.name, prompt: fields.prompt, harness: harness.kind, mode: fields.mode,
        model: fields.model || undefined, effort: fields.effort || undefined,
      } }, base.source);
      const result = await schedules.send({ action: "save", schedule: draft }, "Save schedule", base.revision);
      if (result?.kind === "schedule_saved") {
        if (ui.route() !== route) return;
        if (route.scheduleId) ui.back();
        else ui.swap({ screen: "schedule_detail", scheduleId: result.schedule_id });
      } else setSaveError("The computer hasn’t confirmed the save.");
    } catch (e) {
      setSaveError(describeError(e, computer));
      if (route.scheduleId) reloadDetail();
      if (base.source?.suggested) schedules.reload();
    } finally {
      sending.current = false;
      setSaving(false);
    }
  }

  const selectedTool = harnesses.find((h) => h.kind === fields.tool);
  return <Screen title={title} subtitle={computer} className="work-screen" footerFlows
    footer={<div className="schedule-editor__footer">{saveError && <Notice tone="warn" report={false}>{saveError}</Notice>}
      <Button form={formId} type="submit" variant="primary" block disabled={!ready} pending={saving}>{saving ? "Saving…" : "Save schedule"}</Button>
    </div>}>
    <form id={formId} className="work-stack" onSubmit={(event) => { event.preventDefault(); void save(); }}>
      {!online && <Notice report={false}>Reconnect to preview timing and save changes.</Notice>}
      {online && !canChange && <Notice report={false}>This device isn’t allowed to change schedules on this computer.</Notice>}
      {online && !view && !error && <p role="status">Reading schedule settings from {computer}…</p>}
      {error && <Notice tone="stop" report={false} action={<Button onClick={schedules.reload}>Try again</Button>}>{error}</Notice>}
      {detailError && <Notice tone="stop" report={false} action={<Button onClick={reloadDetail}>Try again</Button>}>{detailError}</Notice>}
      {stale && <Notice tone="warn" report={false} action={<Button disabled={saving} onClick={() => {
        setBase({ source, revision }); patch(makeFields()); setTiming(readScheduleTiming(source?.cron ?? PRESETS.daily.cron)); setAttempt((n) => n + 1);
      }}>Load current schedule</Button>}>This schedule changed on the computer. Loading the current schedule replaces your unsaved changes.</Notice>}
      {chat && <ChatOrigin chat={chat} computer={computer} />}
      {made && <Notice report={false} action={<Button onClick={() => ui.swap({ screen: "schedule_detail", scheduleId: made.schedule_id })}>Open schedule</Button>}>This suggestion is already set up as “{made.name}”.</Notice>}
      {origin && <TemplateOrigin template={origin} opensPullRequest={opensPullRequest} />}
      {!origin && base.source?.template && <p className="work-muted">Set up from a template. Changing that template doesn’t change this schedule.</p>}
      {!origin && opensPullRequest && <PullRequestNote />}
      {factsBlocked && <Notice tone="warn" report={false}>Saving this needs Manage permission on this phone, because each run checks this computer.</Notice>}
      <fieldset className="work-stack schedule-editor__fields" disabled={saving}>
        <legend className="work-caption">When to run</legend>
        <Select label="Repeat" value={timing.preset} onChange={(preset) => timePatch({ preset: preset as Timing["preset"],
          ...(preset === "custom" && !timing.custom ? { custom: cron } : {}),
        })}>
          {Object.entries(PRESETS).map(([key, { label }]) => <option key={key} value={key}>{label}</option>)}
          <option value="custom">Custom</option>
        </Select>
        {timing.preset === "custom" && <TextField label="Cron line" value={timing.custom} onChange={(custom) => timePatch({ custom })}
          autoCapitalize="none" autoCorrect="off" spellCheck={false} hint="Five fields: minute, hour, day of month, month, day of week." />}
        <p className="work-muted">Runs on {computer} while it’s awake{view?.time_zone ? `, in ${view.time_zone}` : ""}.</p>
        <div className="schedule-editor__preview" role="status">
          {online && cron && !answer && <p className="work-muted">Checking timing…</p>}
          {preview?.problem && <p className="field__error">{preview.problem}</p>}
          {preview?.when && timing.preset === "custom" && <p><strong>{preview.when}</strong></p>}
          {!!preview?.next.length && view && <ul aria-label="Next runs" role="list">{preview.next.map((at, i) => <li key={at}>
            {i === 0 && <strong>Next run </strong>}{scheduleTime(at, view.time_zone)}
          </li>)}</ul>}
        </div>
        {answer?.error && <Notice tone="stop" report={false} action={<Button onClick={() => setAttempt((n) => n + 1)}>Try timing again</Button>}>{answer.error}</Notice>}
      </fieldset>
      <fieldset className="work-stack schedule-editor__fields" disabled={saving}>
        <legend className="work-caption">What to run</legend>
        <TextField label="Schedule name" value={fields.name} onChange={(name) => patch({ name })} maxLength={120}
          error={fields.name.trim().length > 120 ? "Shorten the schedule name to 120 characters." : undefined} />
        {needsProject && !targetReady && <Notice tone="warn" report={false}>{PROJECT_BRIEFING_NEEDS_PROJECT}</Notice>}
        {target.kind === "project" ? <Select label="Project" value={projectId} onChange={(projectId) => patch({ projectId })} disabled={!!base.source?.work.access?.read.length}>
          <option value="" disabled>Choose a project</option>
          {projectId && !projects[projectId] && <option value={projectId} disabled>Project no longer available</option>}
          {Object.values(projects).filter((p) => !needsProject || !p.home).map((p) => <option key={p.project_id} value={p.project_id}>{p.name}</option>)}
        </Select> : needsProject ? null : wholeComputer ? <p className="work-muted">Runs on the whole computer: each run is a task in Home.</p>
          : target.kind === "computer" && templatesSupported ? <Notice report={false}>This computer has no Home to run whole-computer schedules in.</Notice>
            : <Notice report={false}>This computer only supports editing single-project schedules.</Notice>}
        {target.kind === "project" && <NextUpPausedNotice projectId={projectId || undefined} />}
        {wholeComputer && <NextUpPausedNotice projectId={homeId} />}
        {promptNote && !fields.prompt.trim() && <Notice report={false}>{promptNote}</Notice>}
        <TextArea label="Instructions for each run" value={fields.prompt} onChange={(prompt) => patch({ prompt })} rows={3} maxLength={20_000}
          hint={chat && !chat.template ? `${chat.instructionsFromPerson ? "Your own words from the chat" : "Written by the chat’s agent"}${fields.prompt === base.source?.work.prompt ? "." : ", with your changes."}` : undefined} />
        <Select label="Coding tool" value={harness?.kind ?? ""} onChange={(tool) => patch({ tool: tool as HarnessKind, model: "", effort: "" })}>
          <option value="" disabled>Choose a coding tool</option>
          {available.map((h) => <option key={h.kind} value={h.kind}>{h.display_name}</option>)}
        </Select>
        {refusal && <Notice report={false} tone="warn">{refusal.reason}</Notice>}
        {refusal && <p className="work-muted">Choose a different coding tool to save. The original tool hasn’t been replaced.</p>}
        {view && !refusal && fields.tool && !harness && <Notice report={false}>{selectedTool?.display_name ?? "The original coding tool"} can’t start tasks on this computer. Choose a different tool.</Notice>}
        {view && available.length === 0 && <Notice report={false}>No coding tool can start scheduled tasks on this computer right now.</Notice>}
        {harness && <>
          {harness.account.state === "signed_out" && <Notice report={false}>Sign in to {harness.display_name} on the computer before saving.</Notice>}
          {!selectableModelRoute(harness, fields.model || null) && <Notice report={false}>This model is turned off in Library. Choose another model or coding tool.</Notice>}
          {(models.length > 0 || fields.model) && <Select label="Model" value={fields.model} onChange={(model) => patch({ model, effort: effortForModel(harness, model || null, fields.effort || null) ?? "" })}>
            <option value="" disabled={!selectableModelRoute(harness, null)}>Tool default</option>
            {fields.model && !models.some((m) => m.id === fields.model) && <option value={fields.model} disabled>{fields.model} (not available)</option>}
            {models.map((m) => <option key={m.id} value={m.id}>{m.label}</option>)}
          </Select>}
          {(efforts.length > 0 || fields.effort) && <Select label="Effort" value={fields.effort} onChange={(effort) => patch({ effort })}>
            <option value="">Tool default</option>
            {fields.effort && !efforts.some((e) => e.id === fields.effort) && <option value={fields.effort} disabled>{fields.effort} (not available)</option>}
            {efforts.map((e) => <option key={e.id} value={e.id}>{e.label}</option>)}
          </Select>}
          <ModePicker harness={harness} value={fields.mode} onChange={(mode) => patch({ mode })} />
          {invalidAccess ? <Notice tone="warn" report={false}>This schedule can’t keep the original access. It includes write access or a folder that is no longer available. To use default access, make a new schedule from Scheduled.</Notice>
            : accessNeedsAsk ? <Notice tone="warn" report={false}>Only Ask can keep the original folder and network access. Choose Ask, or make a new schedule from Scheduled to use default access.</Notice>
              : access && <p className="work-muted">Keeps the original Ask access and project.</p>}
          {base.source?.work.launch_policy && fields.tool !== base.source.work.harness && <p className="work-muted">The new tool uses its own default launch permissions.</p>}
        </>}
      </fieldset>
    </form>
  </Screen>;
}

function PullRequestNote() {
  return <p className="work-muted">Each run saves its commits on a new branch on this computer, and {PRODUCT_NAME} uploads nothing for it. With GitHub turned on for the project, the run suggests a follow-up that opens a draft pull request from them, which you merge.</p>;
}

/** A schedule a chat suggested: who wrote what, and that nothing is set up yet. */
function ChatOrigin({ chat, computer }: { chat: ChatSource; computer: string }) {
  return <div className="schedule-editor__origin schedule-editor__origin--chat" role="note">
    <p><strong>Suggested in {chat.title ? <>the chat “<bdi>{chat.title}</bdi>”</> : "a chat"}{chat.title && /[.?!]$/.test(chat.title.trim()) ? "" : "."}</strong> {chat.template
      ? "The chat’s agent chose this template and when it runs."
      : chat.instructionsFromPerson ? "Your own message in this chat is the instructions; the chat’s agent chose the name and when it runs."
        : "The chat’s agent wrote the name, the instructions and when it runs."}</p>
    <p className="work-muted">Read it and change anything you like. Nothing is set up on {computer} until you save.</p>
  </div>;
}

/** Where a schedule being set up comes from, and what its runs get. */
function TemplateOrigin({ template: t, opensPullRequest }: { template: ShownTemplate; opensPullRequest: boolean }) {
  return <div className="schedule-editor__origin" role="note">
    <p><strong>{t.source === "own" ? "From your version of a template." : `From a template that comes with ${PRODUCT_NAME}.`}</strong> Everything is filled in: check it, then save.</p>
    {t.uses_ai && <p className="work-muted">{USES_AI}</p>}
    {t.facts && <p className="work-muted">{factsWords(t.facts)}</p>}
    {opensPullRequest && <PullRequestNote />}
    <p className="work-muted">Changing the template later won’t change this schedule.</p>
  </div>;
}
