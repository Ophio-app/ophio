// SPDX-License-Identifier: Apache-2.0
import { useEffect, useId, useRef, useState } from "react";
import { SlidersHorizontal } from "lucide-react";
import { useCommandControl } from "../../app/commandControl";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { canManageModelTools, MAX_ALLOWED_HELPERS, showsModelRoute, supportsModelTools } from "../../app/modelTools";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { Empty, ListRow, Section } from "../../design/ListRow";
import { availabilityText, Notice } from "../../design/Notice";
import { Changing } from "../../design/StateLine";
import { StatusMark } from "../../design/StatusMark";
import { commandResult } from "../../host/commandResult";
import type { HarnessInfo, HelperChoice, ModelOption, ModelToolRule, ModelToolRules } from "../../protocol/types";
import { NotAllowed } from "../../shell/NotAllowed";
import { Screen, useOnScreen } from "../../shell/Screen";
import type { RouteProps } from "../types";
import { modelName } from "../talk/catalog";
import { pickerModelLabel } from "../talk/modelPicker";
import { Checking } from "./Disabled";
import { LoadError } from "./shared";
import "./library.css";

export default function ModelTools({ route }: RouteProps<"model_tools">) {
  const supported = useHost(supportsModelTools);
  const allowed = useHost(canManageModelTools);
  const online = useLink().state === "online";
  const harnesses = useHost((s) => s.harnesses);
  const harness = harnesses.find((h) => h.kind === route.model?.harness && h.integration === "managed");
  const model = harness?.models.find((m) => m.id === route.model?.id);
  return (
    <Screen className="library-screen" title={allowed ? model?.label ?? "Models and helpers" : "Models and helpers"}>
      <div className="lib-stack">
        {!online && <Notice>Connect to this computer to read or change its settings.</Notice>}
        {!supported && online && <Notice>This computer doesn’t support model and helper settings yet.</Notice>}
        {supported && !allowed && <NotAllowed what="manage models and helpers" permission="manage" computerOnly />}
        {allowed && (route.model ? (
          harness && model ? <EditRoute key={`${harness.kind}:${model.id}`} harness={harness} model={model} harnesses={harnesses} /> : (
            <Empty icon={SlidersHorizontal} title="Model no longer listed">This tool isn’t offering that model on this computer right now.</Empty>
          )
        ) : <RouteList harnesses={harnesses} />)}
      </div>
    </Screen>
  );
}

function RouteList({ harnesses }: { harnesses: HarnessInfo[] }) {
  const { ui } = useApp();
  const [search, setSearch] = useState("");
  const tools = harnesses.filter((h) => h.integration === "managed" && h.models.length > 0);
  const needle = search.trim().toLowerCase();
  const groups = tools.map((h) => ({ h, models: h.models.filter((m) => `${m.label} ${m.id} ${h.display_name}`.toLowerCase().includes(needle)) }));
  const searchable = tools.reduce((n, tool) => n + tool.models.length, 0) > 8;
  return <>
    <p className="lib-meta">Choose which models the picker shows and whether each tool can start its own helpers. Changes apply across projects on this computer.</p>
    {(searchable || search) && <TextField type="search" label="Find a model" value={search} onChange={setSearch} />}
    {groups.map(({ h, models }) => models.length > 0 && (
      <Section key={h.kind} title={h.display_name} id={`model-tools-${h.kind}`}>
        <div className="group">
          {models.map((m) => {
            const shown = showsModelRoute(h, m.id);
            return <ListRow key={m.id} title={m.label} className="model-tools__route"
              subtitle={shown
                ? <StatusMark kind="visible" label="Shown in the model picker" />
                : <StatusMark kind="hidden" label="Hidden in the model picker" />}
              ariaLabel={`${m.label} on ${h.display_name}`} chevron
              onClick={() => ui.push({ screen: "model_tools", model: { harness: h.kind, id: m.id } })} />;
          })}
        </div>
      </Section>
    ))}
    {groups.every(({ models }) => models.length === 0) && (
      <Empty icon={SlidersHorizontal} title={needle ? "No matching models" : "No models to manage"}>
        {needle ? "Try another model or tool name." : "Models will appear here when a supported tool reports them."}
      </Empty>
    )}
  </>;
}

function EditRoute({ harness, model, harnesses }: { harness: HarnessInfo; model: ModelOption; harnesses: HarnessInfo[] }) {
  const { session, profile } = useApp();
  const online = useLink().state === "online";
  const active = useOnScreen();
  const [saved, setSaved] = useState<ModelToolRules | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const [ready, setReady] = useState(false);
  useEffect(() => {
    setReady(false);
    if (!active || !online) return;
    let cancelled = false;
    setError(null);
    void session.query({ kind: "model_tool_rules" }).then(({ rules }) => {
      if (cancelled) return;
      setSaved(rules);
      setReady(true);
    }).catch((e: unknown) => {
      if (!cancelled) setError(describeError(e, profile.name));
    });
    return () => { cancelled = true; };
  }, [active, online, profile.name, retry, session]);

  const matches = (r: ModelToolRule) => r.harness === harness.kind && r.model === model.id;
  const confirmed = saved?.rules.find(matches) ?? { harness: harness.kind, model: model.id, show_route: null, helpers: null };
  const control = useCommandControl({
    kind: "instant",
    value: confirmed,
    send: async (rule, note) => {
      // Each write carries both settings. The instant control queues the latest
      // complete choice so changing one while the other saves keeps both.
      const receipt = await session.command({ command: "set_model_tool_rule", rule }, { label: note.label });
      await commandResult(session, receipt);
      setSaved((old) => ({ rules: [...(old?.rules ?? []).filter((r) => !matches(r)), rule] }));
    },
    describe: (e) => describeError(e, profile.name),
  });
  const shown = control.value;
  const [draft, setDraft] = useState<HelperChoice[] | null>(null);
  const support = harness.helper_support;
  const canDisable = support?.disable.state === "available";
  const canList = canDisable && support?.availability.state === "available";
  const helpers = shown.helpers;
  const native = helpers === null;
  const restricted = !!helpers?.length;
  const helperTools = harnesses.filter((h) => h.integration === "managed");
  const validHelpers = helpers === null || (helpers.length ? canList && validChoices(helpers, harness, helperTools) : canDisable);
  const canChoose = canList && helperTools.some((h) => h.models.some((m) => targetReason(h, m) === null));
  const visibilityHint = useId();
  const draftId = useId();
  const draftButton = useRef<HTMLButtonElement>(null);
  const closeDraft = () => { setDraft(null); draftButton.current?.focus(); };
  const readOnly = !online || !ready;
  const defaultShown = !harness.model_identities?.[model.id]?.hidden_by_default;
  const visibility = shown.show_route === null ? "default" : shown.show_route ? "show" : "hide";
  const updateHelpers = (helpers: HelperChoice[] | null) => control.set({ ...shown, helpers }, {
    label: `Change native helpers for ${model.label} on ${harness.display_name}`,
    what: "native helper settings",
    said: "Native helper settings saved.",
  });

  return <>
    <p className="lib-meta">{harness.display_name}{harness.native_version ? ` · ${harness.native_version}` : ""}</p>
    {error && <LoadError error={error} retry={() => setRetry((r) => r + 1)} />}
    {!ready && online && !error && <Checking what="saved model and helper settings" />}
    {saved && <>
      <Section title="Model picker" id="model-tools-picker">
        <label className="field">
          <span className="field__label">Show in the model picker</span>
          <select className="field__input" value={visibility} aria-describedby={visibilityHint} disabled={readOnly} onChange={(e) => {
            const value = e.target.value;
            void control.set({ ...shown, show_route: value === "default" ? null : value === "show" }, {
              label: `Change model picker visibility for ${model.label} on ${harness.display_name}`,
              what: "model picker visibility",
              said: "Model picker visibility saved.",
            });
          }}>
            <option value="default">Use the computer’s default ({defaultShown ? "shown" : "hidden"})</option>
            <option value="show">Show</option>
            <option value="hide">Hide</option>
          </select>
        </label>
        <p id={visibilityHint} className="field__hint">Hiding this option removes it from the picker and stops new runs from using this model with this tool. A run that already started keeps going.</p>
      </Section>
      <Section title="Helpers" id="model-tools-helpers" className="model-tools__helpers">
        <p className="lib-meta">These settings apply to new runs of {model.label} with {harness.display_name}. They don’t change a run already in progress or the helpers used for Computer Use.</p>
        {!canList && <Notice title="A list of allowed helper models isn’t available">
          {support && availabilityText(support.availability).detail || `${harness.display_name} can’t enforce a list of allowed helper models on this computer.`}
          {canDisable && " You can leave its native helper settings alone or turn native helpers off."}
        </Notice>}
        {!canDisable && <p className="lib-meta">Turning native helpers off isn’t available.{support && ` ${availabilityText(support.disable).detail ?? ""}`}</p>}
        {!validHelpers && <Notice tone="warn" report={false} title="The saved helper setting can’t be applied as written">
          New runs need a supported helper setting. Edit the list, turn helpers off, or use native settings.
        </Notice>}
        {canDisable && <HelperSwitch native={native} restricted={restricted} disabled={readOnly} tool={harness.display_name} onChange={(on) => {
          setDraft(null);
          void updateHelpers(on ? null : []);
        }} />}
        {canDisable && harness.kind === "claude_code" && <p className="lib-meta">{canList
          ? "Turning off native helpers or saving an allowed list also turns off Claude Code’s slash commands and skills for those runs."
          : "Turning off native helpers also turns off Claude Code’s slash commands and skills for those runs."}</p>}
        {restricted && !canDisable && <Button variant="quiet" disabled={readOnly} onClick={() => { setDraft(null); void updateHelpers(null); }}>Use native settings</Button>}
        {!native && !restricted && !canDisable && <Button variant="secondary" disabled={readOnly} onClick={() => void updateHelpers(null)}>Use native settings</Button>}
        {canList && <div className="lib-stack model-tools__choices">
          <p className="lib-meta">With an allowed list, Øphio runs only the helpers you choose. A helper can edit only its project, and only when the main run can edit without asking. Otherwise the helper is read-only. Helpers never ask you to approve actions.</p>
          <p className="lib-meta">Runs with restricted access to files or the network can’t use helpers from another tool.</p>
          {helperTools.some((h) => h.kind === "antigravity" && h.helper_support?.managed_target?.state === "available") && <p className="lib-meta">An Antigravity helper only reads, even when the main run can edit.</p>}
          {restricted && <p className="lib-meta">Saved helper models: {helpers?.map((helper) => {
            const tool = helperTools.find((h) => h.kind === helper.harness);
            return `${modelName(helper.model, tool)} (${tool?.display_name ?? helper.harness})`;
          }).join(", ")}.</p>}
          <Button ref={draftButton} variant="secondary" disabled={readOnly} aria-expanded={draft !== null} aria-controls={draftId}
            onClick={() => setDraft(draft === null ? helpers ?? [] : null)}>
            {canChoose ? (restricted ? "Edit allowed helper models" : "Choose allowed helper models") : "See why helper models are unavailable"}
          </Button>
          <div id={draftId} hidden={draft === null}>
            {draft !== null && <HelperDraft parent={harness} targets={helperTools} choices={draft} disabled={readOnly} onChange={setDraft}
              onCancel={closeDraft} onSave={async () => { if (await updateHelpers(draft)) closeDraft(); }} />}
          </div>
        </div>}
        {restricted && canDisable && <div><Button variant="quiet" disabled={readOnly} onClick={() => { setDraft(null); void updateHelpers([]); }}>Turn all helpers off</Button></div>}
      </Section>
      {control.waiting && <Changing to="saving these settings on the computer" />}
    </>}
  </>;
}

function HelperSwitch({ native, restricted, disabled, tool, onChange }: {
  native: boolean; restricted: boolean; disabled: boolean; tool: string; onChange: (next: boolean) => void;
}) {
  const hint = useId();
  return <div className="model-tools__toggle">
    <label className="model-tools__check">
      <input type="checkbox" role="switch" checked={native} disabled={disabled} aria-describedby={hint} onChange={(e) => onChange(e.target.checked)} />
      <span>Allow native helpers</span>
    </label>
    <p id={hint} className="lib-meta">{native
      ? `${tool} uses its existing helper settings.`
      : restricted
        ? `Only the saved Øphio helpers are allowed. Turning native helpers on replaces that list with ${tool}’s settings.`
        : "No helpers will start with this model and tool."}</p>
  </div>;
}

const modelEfforts = (model: ModelOption) => model.details?.efforts ?? [];

function targetReason(tool: HarnessInfo, model?: ModelOption): string | null {
  const capability = tool.helper_support?.managed_target;
  if (capability?.state !== "available") return (capability && availabilityText(capability).detail) ?? "This tool can’t run Øphio helpers on this computer.";
  if (model && (!model.details || model.details.alias)) return "Choose a fixed model, not a tool alias that can change.";
  if (model && !showsModelRoute(tool, model.id)) return "This model is hidden in the picker. Show it before choosing it as a helper.";
  return null;
}

const sameHelper = (a: HelperChoice, b: Pick<HelperChoice, "harness" | "model">) => a.harness === b.harness && a.model === b.model;

function validChoices(choices: HelperChoice[], parent: HarnessInfo, targets: HarnessInfo[]): boolean {
  return choices.length > 0 && choices.length <= MAX_ALLOWED_HELPERS && choices.every((helper) => {
    const tool = targets.find((h) => h.kind === helper.harness);
    const model = tool?.models.find((m) => m.id === helper.model);
    return !!tool && !!model && targetReason(tool, model) === null && (helper.effort === null ||
      (parent.helper_support?.per_helper_effort === true && modelEfforts(model).some((e) => e.id === helper.effort)));
  });
}

function helperPickerModels(tool: HarnessInfo, choices: HelperChoice[]): ModelOption[] {
  if (tool.kind !== "claude_code") return tool.models;
  const fixed = tool.models.filter((model) => model.details?.alias === false);
  const ordered = new Map<string, ModelOption>();
  for (const model of tool.models) {
    if (model.details?.alias) {
      // Keep a stale saved alias removable, but never offer it as a new choice.
      if (choices.some((choice) => sameHelper(choice, { harness: tool.kind, model: model.id }))) ordered.set(model.id, model);
      // Move only an unambiguous match. Unmatched fixed models keep their catalog order.
      const pins = fixed.filter((pin) => modelName(pin.id) === model.label);
      if (pins.length === 1) ordered.set(pins[0]!.id, pins[0]!);
    } else {
      ordered.set(model.id, model);
    }
  }
  return [...ordered.values()];
}

function HelperDraft({ parent, targets, choices, disabled, onChange, onCancel, onSave }: {
  parent: HarnessInfo; targets: HarnessInfo[]; choices: HelperChoice[]; disabled: boolean;
  onChange: (next: HelperChoice[]) => void; onCancel: () => void; onSave: () => Promise<void>;
}) {
  const [writing, setWriting] = useState(false);
  const locked = disabled || writing;
  const missing = choices.filter((choice) => !targets.some((h) => h.kind === choice.harness && h.models.some((m) => m.id === choice.model)));
  return <fieldset className="model-tools__draft" disabled={locked}>
    <legend className="field__label">Allowed helper models</legend>
    <p className="lib-meta">Choose up to {MAX_ALLOWED_HELPERS} models. Saving this list turns off the tool’s own helpers for the next run, so only the Øphio helpers you pick are allowed.</p>
    <p className="lib-meta" aria-live="polite">{choices.length} of {MAX_ALLOWED_HELPERS} selected</p>
    {targets.map((tool) => {
      const models = helperPickerModels(tool, choices);
      const unavailable = targetReason(tool);
      return <div key={tool.kind} className="lib-stack">
        <h3 className="field__label">{tool.display_name}</h3>
        {(unavailable || !models.length) && <p className="lib-meta">{unavailable ?? (tool.models.length
          ? "This tool hasn’t reported any fixed models." : "This tool hasn’t reported any models.")}</p>}
        {models.length > 0 && <div className="group">
          {models.map((model) => {
            const target = { harness: tool.kind, model: model.id };
            const selected = choices.find((h) => sameHelper(h, target));
            const reason = targetReason(tool, model) ?? (!selected && choices.length >= MAX_ALLOWED_HELPERS ? "Remove a model to add another." : null);
            const efforts = parent.helper_support?.per_helper_effort ? modelEfforts(model) : [];
            const invalidEffort = selected?.effort != null && !efforts.some((e) => e.id === selected.effort);
            return <HelperOption key={model.id} tool={tool.display_name} model={pickerModelLabel(model, tool.display_name, tool.kind)}
              reason={reason} selected={selected} efforts={efforts} invalidEffort={invalidEffort} onToggle={(checked) => onChange(checked
                ? [...choices, { ...target, effort: null }]
                : choices.filter((h) => !sameHelper(h, target)))} onEffort={(effort) => onChange(choices.map((h) => h === selected ? { ...h, effort } : h))} />;
          })}
        </div>}
      </div>;
    })}
    {missing.length > 0 && <div className="group">
      {missing.map((h) => <HelperOption key={`${h.harness}:${h.model}`} model={h.model} tool={h.harness} selected={h}
        reason="This model is no longer in this tool’s catalog." efforts={[]} invalidEffort={false}
        onToggle={() => onChange(choices.filter((choice) => !sameHelper(h, choice)))} />)}
    </div>}
    <div className="model-tools__actions">
      <Button pending={writing} disabled={locked || !validChoices(choices, parent, targets)} onClick={() => { setWriting(true); void onSave().finally(() => setWriting(false)); }}>{writing ? "Saving allowed models…" : "Save allowed models"}</Button>
      <Button variant="quiet" disabled={writing} onClick={onCancel}>Cancel</Button>
    </div>
  </fieldset>;
}

function HelperOption({ tool, model, selected, reason, efforts, invalidEffort, onToggle, onEffort }: {
  tool: string; model: string; selected?: HelperChoice; reason: string | null; efforts: { id: string; label: string }[];
  invalidEffort: boolean; onToggle: (checked: boolean) => void; onEffort?: (effort: string | null) => void;
}) {
  const hint = useId();
  return <div className="model-tools__option">
    <label className="model-tools__check">
      <input type="checkbox" aria-label={`${model} on ${tool}`} aria-describedby={reason ? hint : undefined}
        disabled={!!reason && !selected} checked={!!selected} onChange={(e) => onToggle(e.target.checked)} />
      <span>{model}</span>
    </label>
    {reason && <p id={hint} className="lib-meta">{reason}{selected && " Uncheck it to remove it from the list."}</p>}
    {selected && !reason && (efforts.length > 0 || invalidEffort) && <label className="field">
      <span className="field__label">Effort for {model}</span>
      <select className="field__input" value={selected.effort ?? ""} onChange={(e) => onEffort?.(e.target.value || null)}>
        {invalidEffort && <option value={selected.effort!} disabled>Saved effort isn’t available</option>}
        <option value="">Tool default</option>
        {efforts.map((e) => <option key={e.id} value={e.id}>{e.label}</option>)}
      </select>
    </label>}
  </div>;
}
