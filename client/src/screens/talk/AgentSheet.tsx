// SPDX-License-Identifier: Apache-2.0
//
// Pick a model before choosing among the tools that can run it.

import { defaultLaunchPolicy, launchChoices, launchRisk, launchSummary, LAUNCH_POLICY_FEATURE, LAUNCH_POLICY_UPDATE } from "../../app/launchPolicy";
import { LaunchLine } from "./LaunchLine";
import { conversationMemory, keepEffort, readEffortMemory, saveEffortMemory, switchEffort } from "./effortMemory";
import { Bot } from "lucide-react";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { useApp, useCommand, useHost, useLink, useUi } from "../../app/context";
import type { AgentChoice } from "../../app/ui";
import { Button } from "../../design/Button";
import { Chip } from "../../design/Chip";
import { ListRow, Section } from "../../design/ListRow";
import { availabilityText } from "../../design/Notice";
import { Sheet } from "../../design/Sheet";
import type { HarnessInfo, Project, Task } from "../../protocol/types";
import { agentChoiceBlocker, canStart, modeSupport } from "./intent";

import { Age } from "../../design/Age";
import { Notice } from "../../design/Notice";
import { modelChoiceValid, modelEfforts, reportedDefaultModelId } from "./catalog";
import { compareExtraModels, isFixedModel, pickerModelLabel, shortlistModels } from "./modelPicker";
import { exactModelRouteKey, keepModelRoute, modelRouteGroups, preferredModelRoute, readModelRouteMemory, rememberModelRoute, type ModelRoute, type ModelRouteGroup, type ModelRouteMemory } from "./modelRoutes";
import { showsModelRoute } from "../../app/modelTools";
import { agentUnavailable } from "../control/computerReview";
import { HARNESS_ACCOUNT, useSignInOn } from "../settings/signIn";
import { SignInAgainButton } from "../settings/SignInAgain";
import { AgentModelUpdate } from "../settings/AgentModelUpdate";
import "./agentSheet.css";

function whyNot(h: HarnessInfo): string {
  if (h.installed.state !== "available") return availabilityText(h.installed).detail ?? availabilityText(h.installed).label;
  if (h.integration === "terminal_only") return "Runs in a terminal only. Open it from Control › Terminal.";
  if (h.integration === "not_integrated") return "This version can’t manage it yet.";
  return availabilityText(h.capabilities.start_run).detail ?? "Can’t start work right now.";
}

function account(h: HarnessInfo, signInOn: string | null): string {
  switch (h.account.state) {
    case "signed_in":
      return ["Signed in", h.account.account_label, h.account.plan].filter(Boolean).join(" · ");
    case "signed_out":
      return signInOn && HARNESS_ACCOUNT[h.kind] ? `Not signed in on ${signInOn}` : `Not signed in. ${h.account.remedy}`;
    default:
      return `Sign-in unknown. ${h.account.reason}`;
  }
}

export function AgentSheet({
  open,
  onClose,
  project,
  value,
  onChange,
  mode: selectedMode,
  launchFlags = true,
  computerUse = false,
  fixedAgent = false,
  nextMessage = false,
  conversationTask,
  title = "Agent for this task",
  doneLabel = "Use this agent",
  note,
  compact = false,
  after,
}: {
  open: boolean;
  onClose: () => void;
  project: Project;
  value: AgentChoice;
  onChange: (a: AgentChoice) => void;
  mode?: import("../../protocol/types").TaskMode;
  /** Whether launch flags can be chosen here; the computer may not apply them. */
  launchFlags?: boolean;
  /**
   * For computer use: only agents ready to use the computer can be chosen,
   * Codex first, and it runs at the agent's own effort with no launch flags.
   */
  computerUse?: boolean;
  /** Only the model and effort change, as between a conversation's messages. */
  fixedAgent?: boolean;
  /** A chat's next reply never changes project defaults or saved usual choices. */
  nextMessage?: boolean;
  /** Saved history scopes provider choices to this conversation and computer. */
  conversationTask?: Task;
  title?: string;
  doneLabel?: string;
  /** Said under the title, such as when the choice takes effect. */
  note?: string;
  /**
   * The small picker over a suggestion's card: model, tool and effort only,
   * each pick shown at once, and `after` (More options) beneath them.
   */
  compact?: boolean;
  after?: ReactNode;
}) {
  const { ui, profile } = useApp();
  const harnesses = useHost((s) => s.harnesses);
  const savedRuns = useHost((s) => s.runs);
  const readChoices = () => conversationTask
    ? conversationMemory(conversationTask, savedRuns, readEffortMemory(profile.profileId, conversationTask.task_id))
    : nextMessage ? { efforts: {}, models: {} } : readEffortMemory(profile.profileId);
  // Keep last known choices even when a later snapshot cannot fit older runs.
  // This is a history cache, never a project or task-type preference.
  useEffect(() => {
    if (conversationTask) saveEffortMemory(profile.profileId, readChoices(), conversationTask.task_id);
  }, [conversationTask, savedRuns, profile.profileId]);
  // A task on its own has no project yet to keep defaults for.
  const canSetDefaults = useHost((s) => (s.grants?.admin ?? false) && !!s.projects[project.project_id]);
  const link = useLink();
  const draftMode = useUi((s) => s.drafts[`${project.project_id}/${s.taskByProject[project.project_id] ?? "new"}`]?.mode ?? "work");
  const mode = selectedMode ?? draftMode;
  const run = useCommand();
  const [pick, setPick] = useState(value);
  const [asDefault, setAsDefault] = useState(false);
  const [effortChange, setEffortChange] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const wasOpen = useRef(false);
  const [allModels, setAllModels] = useState(false);
  const moreModelsId = useId();
  const shortModelGroup = useRef<HTMLDivElement>(null);
  const focusChosenModel = useRef(false);
  const [initialChoices] = useState(readChoices);
  const preferredChoices = useRef(initialChoices);
  const choices = useRef(initialChoices);
  const routes = useRef<ModelRouteMemory>({});
  const deliberateRoutes = useRef(new Map<string, { group: ModelRouteGroup; route: ModelRoute }>());
  const launches = useRef(new Map<string, AgentChoice["launchPolicy"]>());
  const launchSupported = useHost(s => !!s.capabilities?.features.includes(LAUNCH_POLICY_FEATURE)) || !launchFlags;

  useEffect(() => {
    if (open && !wasOpen.current) {
      choices.current = readChoices();
      preferredChoices.current = readChoices();
      setAllModels(false);
      keepEffort(choices.current, value);
      routes.current = nextMessage ? {} : readModelRouteMemory(profile.profileId);
      deliberateRoutes.current.clear();
      launches.current.clear();
      setPick({ ...value, launchPolicy: value.launchPolicy === undefined ? defaultLaunchPolicy(value.harness) : value.launchPolicy });
      setAsDefault(false);
      setEffortChange(null);
    }
    wasOpen.current = open;
  }, [open, value, profile.profileId]);

  const h = harnesses.find((x) => x.kind === pick.harness);
  const efforts = modelEfforts(h, pick.model);
  const signInOn = useSignInOn();
  const signInFor = h?.account.state === "signed_out" && signInOn ? HARNESS_ACCOUNT[h.kind] : undefined;
  const modeBlocker = (x: HarnessInfo) => {
    const support = availabilityText(modeSupport(x, nextMessage ? "ask" : mode).availability);
    return support.ok ? null : support.detail ?? "Can’t start this kind of task on this computer.";
  };
  const choiceBlocker = agentChoiceBlocker(h, pick, signInOn) ?? (h ? modeBlocker(h) : null) ?? (computerUse && h ? agentUnavailable(h, signInOn) : null)
    ?? (pick.launchPolicy != null && !launchSupported ? LAUNCH_POLICY_UPDATE : null);
  const valid = !choiceBlocker && modelChoiceValid(h, pick.model, computerUse ? null : pick.effort);
  const flags = launchFlags && !computerUse ? launchChoices(pick.harness) : [];
  const chooseLaunch = (launchPolicy: AgentChoice["launchPolicy"]) => {
    launches.current.set(exactModelRouteKey(pick), launchPolicy);
    setPick({ ...pick, launchPolicy });
  };
  const defaultModelId = reportedDefaultModelId(h);
  const defaultModel = h?.models.find(m => m.id === defaultModelId);
  const suggested = h?.models.filter((m) => m.suggested_for_computer_use && showsModelRoute(h, m.id)) ?? [];
  const isProjectDefault =
    project.default_harness === pick.harness && project.default_model === pick.model && project.default_effort === pick.effort;

  const managed = harnesses.filter((x) => x.integration === "managed" && (!fixedAgent || x.kind === pick.harness));
  const usable = (x: HarnessInfo) => canStart(x) && x.installed.state === "available" && x.account.state === "signed_in" && !modeBlocker(x) && !(computerUse && agentUnavailable(x));
  const unusable = (x: HarnessInfo) => (computerUse ? agentUnavailable(x, signInOn) : null)
    ?? (!canStart(x) || x.installed.state !== "available" ? whyNot(x) : x.account.state !== "signed_in" ? account(x, signInOn) : modeBlocker(x) ?? account(x, signInOn));
  const eligible = managed.filter(usable);
  const groups = modelRouteGroups(eligible, pick);
  const selectedGroup = groups.find(g => g.current);
  // Older conversations can only express a change to a named model.
  const canChooseDefault = !(fixedAgent && conversationTask?.model && !defaultModelId);
  const defaults = groups.filter(g => !g.routes[0]?.model && (canChooseDefault || g.current));
  const explicit = groups.filter(g => g.routes[0]?.model);
  const toolShortlists = eligible.map(tool => ({ tool, models: shortlistModels({ ...tool, models: tool.models.filter(m => showsModelRoute(tool, m.id)) }, tool.kind === value.harness ? value.model : null, preferredChoices.current) }));
  // The model row stays at six chips or fewer: a third ready tool's default
  // takes one of the four places for named models.
  const room = Math.max(2, Math.min(4, 6 - defaults.length));
  const short = new Set<ModelRouteGroup>();
  if (selectedGroup?.routes[0]?.model) short.add(selectedGroup);
  if (conversationTask) {
    // On a return to a tool in this chat, the last model it used stays in reach.
    for (const tool of eligible) {
      if (short.size >= room) break;
      const previous = preferredChoices.current.models[tool.kind];
      const group = previous && explicit.find(g => g.routes.some(r => r.harness.kind === tool.kind && r.model?.id === previous));
      if (group) short.add(group);
    }
  }
  // Each ready tool gets room in the shortlist. The chosen model stays in
  // reach, including when it was picked from the full catalog.
  for (let i = 0; i < 4 && short.size < room; i++) {
    for (const { tool, models } of toolShortlists) {
      if (short.size >= room) break;
      const group = explicit.find(g => g.routes.some(r => r.harness.kind === tool.kind && r.model?.id === models[i]?.id));
      if (group) short.add(group);
    }
  }
  const extra = explicit.filter(g => !short.has(g));
  // Whether a model is a fixed version depends on the tool that runs it.
  const representative = (group: ModelRouteGroup) => preferredModelRoute(group, {});
  const fixed = (route: ModelRoute) => isFixedModel(route.model!, route.harness.kind);
  const sortedExtras = [...extra].sort((a, b) => {
    const [x, y] = [representative(a), representative(b)];
    return compareExtraModels(x.model!, y.model!, x.harness.kind, y.harness.kind);
  });
  const otherModels = sortedExtras.filter(g => !fixed(representative(g)));
  const fixedModels = sortedExtras.filter(g => fixed(representative(g)));
  const selectedFixed = selectedGroup?.current?.model && fixed(selectedGroup.current);
  const routeLabel = (route: ModelRoute, toolName?: string) => pickerModelLabel(route.model!, toolName, route.harness.kind);
  const groupLabel = (group: ModelRouteGroup) => group.routes[0]?.model
    ? eligible.length === 1 && group.label === routeLabel(representative(group)) ? routeLabel(representative(group), eligible[0]?.display_name) : group.label
    : eligible.length === 1 && !group.currentOnly ? "Agent’s default" : group.label;

  // On a card each valid pick shows at once; closing keeps it.
  useEffect(() => {
    if (!compact || !open || !valid) return;
    const out = computerUse ? { ...pick, effort: null, launchPolicy: null } : pick;
    if (out.harness === value.harness && out.model === value.model && out.effort === value.effort
      && out.launchPolicy === (computerUse ? value.launchPolicy ?? null : value.launchPolicy === undefined ? defaultLaunchPolicy(value.harness) : value.launchPolicy)) return;
    onChange(out);
  }, [compact, open, valid, pick, value, computerUse, onChange]);

  // A choice from the full list moves into the short group. Carry keyboard
  // focus with it rather than leaving focus on a button that was removed.
  useEffect(() => {
    if (!focusChosenModel.current) return;
    focusChosenModel.current = false;
    shortModelGroup.current?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')?.focus();
  }, [pick.model, pick.harness]);

  const chooseRoute = (group: ModelRouteGroup, route: ModelRoute, deliberate = false) => {
    if (group.currentOnly) return;
    if (deliberate) {
      routes.current = keepModelRoute(routes.current, group, route);
      if (!nextMessage) {
        if (compact) rememberModelRoute(profile.profileId, group, route);
        else deliberateRoutes.current.set(group.key, { group, route });
      }
    }
    const { harness } = route;
    const model = route.model?.id ?? null;
    if (harness.kind === pick.harness && model === pick.model) return;
    focusChosenModel.current = extra.includes(group);
    keepEffort(choices.current, pick);
    // History can arrive while this sheet is open; edits already made here
    // always win over the refreshed cache.
    const fresh = readChoices();
    const saved = { ...choices.current, efforts: { ...fresh.efforts, ...choices.current.efforts } };
    const { effort, notice } = switchEffort(profile.profileId, harness, model, pick, saved);
    setEffortChange(notice);
    launches.current.set(exactModelRouteKey(pick), pick.launchPolicy);
    const selection = { harness: harness.kind, model };
    const key = exactModelRouteKey(selection);
    setPick({ ...selection, effort: computerUse ? null : effort, launchPolicy: launches.current.has(key) ? launches.current.get(key) : defaultLaunchPolicy(harness.kind) });
  };
  const chooseGroup = (group: ModelRouteGroup) => {
    let memory = routes.current;
    if (conversationTask && !Object.hasOwn(memory, group.key)) {
      // Only the conversation's own saved runs can influence its next tool.
      const history = readChoices();
      const recent = [...group.routes].filter(r => history.models[r.harness.kind] === (r.model?.id ?? null) && history.applied?.[r.harness.kind])
        .sort((a, b) => (history.applied?.[b.harness.kind]?.at ?? 0) - (history.applied?.[a.harness.kind]?.at ?? 0))[0];
      if (recent) memory = keepModelRoute(memory, group, recent);
    }
    chooseRoute(group, group.current ?? preferredModelRoute(group, memory));
  };
  const modelChip = (group: ModelRouteGroup) => <Chip key={group.key} selected={selectedGroup === group} disabled={group.currentOnly} onClick={() => chooseGroup(group)}>{groupLabel(group)}</Chip>;

  const done = async () => {
    if (!valid) return;
    if (asDefault && !isProjectDefault) {
      setSaving(true);
      const receipt = await run(
        { command: "update_project_defaults", project_id: project.project_id, harness: pick.harness, model: pick.model, effort: pick.effort },
        { label: "Set project defaults", success: `New tasks in ${project.name} will use this` },
      );
      setSaving(false);
      if (!receipt) return;
    }
    keepEffort(choices.current, pick);
    if (!nextMessage) saveEffortMemory(profile.profileId, choices.current);
    for (const { group, route } of deliberateRoutes.current.values()) rememberModelRoute(profile.profileId, group, route);
    onChange(computerUse ? { ...pick, effort: null, launchPolicy: null } : pick);
    onClose();
  };

  return (
    <Sheet
      className={compact ? "agent-sheet agent-sheet--compact" : "agent-sheet"}
      open={open}
      onClose={onClose}
      title={title}
      subtitle={compact && note ? note : fixedAgent ? h?.display_name ?? project.name : project.name}
      size={compact ? "auto" : "tall"}
      footer={
        <div className="talk-agents__footer">
          <Button variant="primary" block disabled={!valid} pending={saving} onClick={() => void done()}>
            {doneLabel}
          </Button>
        </div>
      }
    >
      {note && !compact && <p className="fine agent-sheet__note">{note}</p>}
      {choiceBlocker && <Notice tone="warn" action={signInFor ? <SignInAgainButton accountId={signInFor} leave={onClose} /> : undefined}>{choiceBlocker}</Notice>}
      <Section title="Model" action={extra.length > 0 && <button type="button" className="agent-sheet__toggle" aria-expanded={allModels} aria-controls={moreModelsId} onClick={() => setAllModels(v => !v)}>{allModels ? "Fewer models" : "All models"}</button>}>
        <div ref={shortModelGroup} className="talk-agents__chips" role="group" aria-label="Model">
          {!selectedGroup && h && <Chip selected disabled>{pick.model ? pickerModelLabel(h.models.find(m => m.id === pick.model) ?? { id: pick.model, label: pick.model, is_default: false, suggested_for_computer_use: false }, undefined, h.kind) : `Default model · ${h.display_name}`}</Chip>}
          {defaults.map(modelChip)}
          {explicit.filter(g => short.has(g)).map(modelChip)}
        </div>
        <div id={moreModelsId} hidden={!allModels || extra.length === 0} className="agent-sheet__all-models" role="group" aria-label="More models">
          {otherModels.length > 0 && <div className="talk-agents__chips">{otherModels.map(modelChip)}</div>}
          {fixedModels.length > 0 && <>
            <p className="fine">Fixed versions stay on that version when a newer one comes out.</p>
            <div className="talk-agents__chips">{fixedModels.map(modelChip)}</div>
          </>}
        </div>
        {!explicit.some(group => !group.currentOnly) && eligible.length > 0 && <Notice tone="unknown">
          {eligible.some(tool => tool.capabilities.model_selection.state === "available" && tool.models.length)
            ? "No explicit model choices are enabled here. You can change which routes show in Library."
            : "The computer hasn’t reported model choices here. A tool’s default may still be available."}
        </Notice>}
        {defaultModel && !pick.model && <p className="fine">Default on the computer: {pickerModelLabel(defaultModel, h?.display_name, h?.kind)}.</p>}
        {computerUse && suggested.length > 0 && <p className="fine">Suggested for computer use: {suggested.map(m => pickerModelLabel(m, h?.display_name, h?.kind)).join(", ")}.</p>}
        {selectedGroup && selectedGroup.routes.length > 1 && <div className="agent-sheet__route talk-agents__chips" role="group" aria-label="Runs in">
          <span className="fine" aria-hidden>Runs in</span>
          {selectedGroup.routes.map(route => <Chip key={route.harness.kind} selected={route.harness.kind === pick.harness} onClick={() => chooseRoute(selectedGroup, route, true)}>{route.harness.display_name}</Chip>)}
        </div>}
        {h && !fixedAgent && (selectedGroup?.routes.length ?? 0) < 2 && (!!pick.model || eligible.length === 1) && <p className="fine">{h.display_name}</p>}
        {!fixedAgent && managed.filter(x => !usable(x)).map(x => <p key={x.kind} className="fine">{`${x.display_name}: ${unusable(x)}`}</p>)}
      </Section>
      {h && !computerUse && (
        <Section title="Effort">
          {effortChange && <Notice>{effortChange}</Notice>}
          {h.capabilities.effort_selection.state === "available" && efforts.length > 0 ? (
            <div className="talk-agents__chips" role="group" aria-label="Effort">
              <Chip selected={pick.effort === null} onClick={() => { setPick({ ...pick, effort: null }); setEffortChange(null); }}>
                Agent’s default
              </Chip>
              {efforts.map((e) => (
                <Chip key={e.id} selected={pick.effort === e.id} onClick={() => { setPick({ ...pick, effort: e.id }); setEffortChange(null); }}>
                  {e.label}
                </Chip>
              ))}
            </div>
          ) : (
            <p className="fine">No effort choices reported for this model. The agent uses its own default.</p>
          )}
        </Section>
      )}
      {selectedFixed && (!allModels || fixedModels.length === 0) && <p className="fine">Fixed versions stay on that version when a newer one comes out.</p>}
      {h && open && <AgentModelUpdate harness={h} leave={onClose} />}
      {h?.catalog && !compact && <p className="fine">Model choices · Checked <Age at={h.catalog.checked_at} suffix=" ago" />{link.state !== "online" ? " · Offline; choices may have changed" : ""}</p>}
      {flags.length > 0 && <Section title="Permission prompts">
        <div className="talk-agents__chips" role="group" aria-label="Permission prompts">
          {flags.map(f => <Chip key={f.value} selected={pick.launchPolicy === f.value} onClick={() => chooseLaunch(f.value)}>{f.label}</Chip>)}
        </div>
        {mode === "work" ? <>
          {!launchRisk(pick.harness, pick.launchPolicy, mode) && <p className="fine">{flags.find(f => f.value === pick.launchPolicy)?.detail}</p>}
          <LaunchLine className="fine" harness={pick.harness} policy={pick.launchPolicy} mode={mode} label={false} />
        </> : <p className="fine">{launchSummary(pick.harness, pick.launchPolicy, mode)}</p>}
        <p className="fine">Saved with this task, including continuations. Device permissions, Stop and private-mode boundaries still apply.</p>
        <Button variant="quiet" onClick={() => { onClose(); ui.push({ screen: "settings", section: "launch-flags" }); }}>Defaults in Settings</Button>
      </Section>}
          {canSetDefaults && !nextMessage && !compact && !computerUse && !fixedAgent && !isProjectDefault && link.state === "online" && (
            <Chip selected={asDefault} onClick={() => setAsDefault((v) => !v)}>
              Also use this agent, model and effort for new tasks in {project.name}
            </Chip>
          )}
      {after}
      {!fixedAgent && !compact && <details className="agent-sheet__more"><summary>Other agents</summary><div className="group">{harnesses.filter((h) => h.integration !== "managed").map((h) => <ListRow key={h.kind} icon={Bot} title={h.display_name} subtitle={h.installed.state === "available" ? "Installed, not supported by this version of the app yet" : "Not found on this computer"} />)}</div></details>}
    </Sheet>
  );
}
