// SPDX-License-Identifier: Apache-2.0
//
// Scheduled-task templates (docs/scheduled-tasks.md): Ophio's ready-made
// schedules and the person's own, read once per computer and shared by the
// Scheduled gallery, Library's Templates and the schedule editor. A tap that
// makes or changes a template shows at once and is put back, with a stop
// toast, if the computer refuses.
import { useCallback, useEffect, useSyncExternalStore } from "react";
import { PRODUCT_NAME } from "../brand";
import { commandResult } from "../host/commandResult";
import type { HostSession } from "../host/session";
import type { CommandResult, HarnessInfo, Project, RunFacts, ScheduleDraft, ScheduleTemplate, ScheduleTemplatesView, TemplateAction } from "../protocol/types";
import { resolveAgent } from "../screens/talk/intent";
import { describeError, useApp, useHost, useLink } from "./context";

export const SCHEDULE_TEMPLATES_FEATURE = "schedule_templates_v1";
/** Runs kept off the internet need the computer to enforce chosen access. */
const ACCESS_FEATURE = "conversation_access_v1";
export const TEMPLATES_UPDATE = `Update ${PRODUCT_NAME} on this computer to use scheduled-task templates.`;

/** A template as shown: `saving` while the computer is making it. */
export type ShownTemplate = ScheduleTemplate & { saving?: true };
export type ShownTemplates = Omit<ScheduleTemplatesView, "templates"> & { templates: ShownTemplate[] };

export function useTemplatesSupported() {
  return useHost((s) => !!s.capabilities?.features.includes(SCHEDULE_TEMPLATES_FEATURE));
}

type Cache = {
  value?: ScheduleTemplatesView;
  error: string | null;
  key?: string;
  serial: number;
  /** Taps the computer hasn't confirmed yet, by template id. */
  pending: Map<string, TemplateAction>;
  /** Confirmed taps a read begun before them can't show yet. */
  accepted: Map<string, TemplateAction>;
  version: number;
  listeners: Set<() => void>;
};
const caches = new WeakMap<HostSession, Cache>();

function cacheFor(session: HostSession): Cache {
  let cache = caches.get(session);
  if (!cache) caches.set(session, cache = { error: null, serial: 0, pending: new Map(), accepted: new Map(), version: 0, listeners: new Set() });
  return cache;
}

function changed(cache: Cache) {
  cache.version++;
  for (const listener of cache.listeners) listener();
}

function refresh(session: HostSession, cache: Cache, key: string, name: string, force: boolean) {
  if (!force && cache.key === key) return;
  cache.key = key;
  const serial = ++cache.serial;
  const settling = new Map(cache.accepted);
  void session.query({ kind: "schedule_templates" }).then(({ view }) => {
    if (serial !== cache.serial) return;
    cache.value = view;
    cache.error = null;
    for (const [id, action] of settling) if (cache.accepted.get(id) === action) cache.accepted.delete(id);
    changed(cache);
  }, (error: unknown) => {
    if (serial !== cache.serial) return;
    cache.key = undefined;
    cache.error = describeError(error, name);
    changed(cache);
  });
}

/** The same rule as the computer's `template_id`: lowercase ASCII letters
 * and digits, anything else becoming one hyphen between them. */
export function templateId(name: string): string {
  return name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}

/** The view with taps not yet shown by the computer laid over it. */
export function withTaps(view: ScheduleTemplatesView, taps: Iterable<TemplateAction>): ShownTemplates {
  let templates: ShownTemplate[] = [...view.templates];
  for (const tap of taps) {
    switch (tap.action) {
      case "customize": {
        const built = templates.find((t) => t.source === "built_in" && t.template_id === tap.template_id);
        if (!built || templates.some((t) => t.source === "own" && t.template_id === tap.template_id)) break;
        templates = templates.map((t) => t === built ? { ...t, customized: true } : t);
        templates.push({ ...built, source: "own", customized: undefined, file: undefined, saving: true });
        break;
      }
      case "create": {
        const id = templateId(tap.name);
        if (!id || templates.some((t) => t.template_id === id)) break;
        templates.push({ template_id: id, source: "own", name: tap.name.trim(), line: "Being made on the computer…",
          timing: "0 9 * * 1", scope: "project", mode: "ask", internet: true, uses_ai: true, version: 1, prompt: "", saving: true });
        break;
      }
      case "choose_version":
        templates = templates.map((t) => t.source === "own" && t.template_id === tap.template_id ? { ...t, newer_version: undefined } : t);
        break;
    }
  }
  const built = templates.filter((t) => t.source === "built_in");
  const own = templates.filter((t) => t.source === "own").sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
  return { ...view, templates: [...built, ...own] };
}

/** One card per template for the gallery: the person's version of one of
 * Ophio's in its place, then the rest of theirs. */
export function galleryTemplates(view: ShownTemplates): ShownTemplate[] {
  const own = view.templates.filter((t) => t.source === "own");
  const built = view.templates.filter((t) => t.source === "built_in")
    .map((b) => own.find((t) => t.template_id === b.template_id) ?? b);
  return [...built, ...own.filter((t) => !built.includes(t))];
}

/** The template "Set up" uses: the person's own version when they have one. */
export function setupTemplate(view: ShownTemplates | undefined, id: string): ShownTemplate | undefined {
  const matching = view?.templates.filter((t) => t.template_id === id) ?? [];
  return matching.find((t) => t.source === "own") ?? matching[0];
}

/** Unknown facts still need Manage, just like other computer-wide facts. */
export function factsNeedManage(facts?: string): boolean {
  return !!facts && facts !== "project_activity";
}

/** Project activity is scoped to one real project, not Home or the computer. */
export function factsNeedProject(facts?: string): boolean {
  return facts === "project_activity";
}

export const PROJECT_BRIEFING_NEEDS_PROJECT = "Project briefing needs one project; Home isn't one.";

/** Why this phone can't set a template up, in a sentence, or null. */
export function setupBlocker(t: ShownTemplate, can: { manage: boolean; features: readonly string[] }): string | null {
  if (t.saving) return "Being made on the computer…";
  if (t.problem) return t.problem;
  if (factsNeedManage(t.facts) && !can.manage) return "Setting this up needs Manage permission on this phone, because each run checks this computer.";
  if (!t.internet && !can.features.includes(ACCESS_FEATURE)) return `Keeping runs off the internet needs an update to ${PRODUCT_NAME} on this computer.`;
  return null;
}

/** The schedule a template sets up, filled in so the person only confirms:
 * its timing, where it runs, its mode, its facts, and the agent new work
 * starts with there. It records the template and version it came from. */
export function templateDraft(t: ScheduleTemplate, place: { project?: Project; home?: Project; harnesses: HarnessInfo[] }): ScheduleDraft {
  const project = t.scope === "computer" ? place.home : place.project;
  const agent = resolveAgent(project, place.harnesses);
  return {
    name: t.name,
    target: t.scope === "computer" ? { kind: "computer" } : { kind: "project", project_id: place.project?.project_id ?? "" },
    cron: t.timing,
    work: {
      title: t.name, prompt: t.prompt, harness: agent?.harness ?? "claude_code", mode: t.mode,
      ...(agent?.model ? { model: agent.model } : {}), ...(agent?.effort ? { effort: agent.effort } : {}),
      ...(t.internet ? {} : { access: { read: [], write: [], whole_read: false, whole_write: false, internet: false, local_network: false } }),
      ...(t.facts ? { facts: t.facts } : {}),
      ...(t.pull_request ? { pull_request: true } : {}),
    },
    template: { template_id: t.template_id, version: t.version },
  };
}

/** What a template does, in words for a card or a sheet. */
export function templateWhere(t: ScheduleTemplate) {
  return t.scope === "computer" ? "Whole computer" : "One project";
}

export const USES_AI = "Uses AI: each run is a task for a coding tool, and counts toward its usage.";
const FACTS_WORDS = {
  health_check: `Before each run, ${PRODUCT_NAME} checks this computer itself and gives the run what it finds: counts and categories, never file names or contents.`,
  clean_up: `Before each run, ${PRODUCT_NAME} looks for leftovers itself and gives the run what it finds: counts and categories, never file names or contents. Nothing is deleted.`,
  run_failures: `Before each run, ${PRODUCT_NAME} counts the past two weeks’ failed and struggling runs by project and tool, and gives the run the counts, never what the runs said.`,
  schedules: `Before each run, ${PRODUCT_NAME} gives the run each schedule’s name, timing and outcomes, never its instructions or what its runs said.`,
  devices: `Before each run, ${PRODUCT_NAME} gives the run the kind, age and permissions of paired phones, computers and chats, never their names.`,
  overnight: `Before each run, ${PRODUCT_NAME} counts what its runs, questions and pull requests did since the last briefing, by project, never what they said.`,
  project_activity: `Before each run, ${PRODUCT_NAME} gathers what finished, failed, or is coming up in this project. It includes short, screened titles and receipt lines, never task instructions.`,
} satisfies Record<RunFacts, string>;

/** A newer computer may send a kind of facts this phone doesn't know yet. */
export function factsWords(facts: string): string {
  return Object.hasOwn(FACTS_WORDS, facts) ? FACTS_WORDS[facts as RunFacts]
    : `Before each run, ${PRODUCT_NAME} gathers information for it. This phone doesn’t know what information this template uses yet.`;
}

export function useScheduleTemplates() {
  const { session, profile } = useApp();
  const supported = useTemplatesSupported();
  const online = useLink().state === "online";
  const canRead = useHost((s) => s.grants?.tasks === true);
  const canWrite = useHost((s) => s.grants?.library_write === true);
  const boot = useHost((s) => s.bootEpoch);
  // A person's own template is a file: read again when one in Templates changes.
  const files = useHost((s) => Object.entries(s.libraryRevisions)
    .filter(([key]) => key.includes("Templates/")).map(([key, rev]) => `${key}=${rev}`).sort().join("|"));
  const cache = cacheFor(session);
  const name = profile.name;
  const subscribe = useCallback((f: () => void) => {
    cache.listeners.add(f);
    return () => { cache.listeners.delete(f); };
  }, [cache]);
  useSyncExternalStore(subscribe, () => cache.version);
  const key = `${boot}/${files}`;
  const readable = supported && online && canRead;
  useEffect(() => {
    if (!online) cache.key = undefined;
  }, [cache, online]);
  useEffect(() => {
    if (readable) refresh(session, cache, key, name, false);
  }, [readable, session, cache, key, name]);
  const base = supported && canRead ? cache.value : undefined;
  const view = base && withTaps(base, [...cache.accepted.values(), ...cache.pending.values()]);
  const reload = () => { if (readable) refresh(session, cache, key, name, true); };
  const canChange = supported && online && canWrite;

  /** Sends a template change; resolves to what the computer made, or throws
   * its refusal in words. Shown at once, and taken back if refused. */
  const send = async (action: TemplateAction, label: string): Promise<Extract<CommandResult, { kind: "template_file_made" }>> => {
    if (!canChange) throw new Error(`This phone can’t change templates on ${name} right now.`);
    const id = action.action === "create" ? templateId(action.name) : action.template_id;
    if (cache.pending.has(id)) throw new Error("Wait for the computer to finish the last change to this template.");
    cache.pending.set(id, action);
    changed(cache);
    let result: CommandResult | null;
    try {
      const receipt = await session.command({ command: "schedule_template", action }, { label });
      result = await commandResult(session, receipt);
    } catch (error) {
      cache.pending.delete(id);
      changed(cache);
      throw new Error(describeError(error, name));
    }
    cache.pending.delete(id);
    cache.accepted.set(id, action);
    changed(cache);
    const latest = session.state.base();
    refresh(session, cache, `${latest.bootEpoch}/${files}`, name, true);
    if (result?.kind !== "template_file_made") throw new Error(`${name} hasn’t said what it made. Check Library before trying again.`);
    return result;
  };
  const busy = (id: string) => cache.pending.has(id);

  return { view, error: supported && canRead ? cache.error : null, reload, supported, online, canRead, canWrite, canChange, send, busy };
}
