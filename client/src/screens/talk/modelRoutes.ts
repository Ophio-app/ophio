// SPDX-License-Identifier: Apache-2.0
import { showsModelRoute } from "../../app/modelTools";
import type { HarnessInfo, HarnessKind, ModelOption } from "../../protocol/types";
import { reportedDefaultModelId } from "./catalog";
import { pickerModelLabel } from "./modelPicker";

export interface ModelRoute { harness: HarnessInfo; model: ModelOption | null }
export interface ModelRouteGroup {
  key: string;
  label: string;
  routes: ModelRoute[];
  current?: ModelRoute;
  /** A saved, now hidden choice may be displayed but must never seed a new choice. */
  currentOnly?: boolean;
}

type Selection = { harness: HarnessKind; model: string | null };
export type ModelRouteMemory = Readonly<Record<string, Selection>>;
export const exactModelRouteKey = ({ harness, model }: Selection): string => JSON.stringify([harness, model]);
const modelId = (route: ModelRoute) => route.model?.id ?? null;
const matches = (route: ModelRoute, selection: Selection | null) => selection?.harness === route.harness.kind && selection.model === modelId(route);
const identity = (route: ModelRoute) => route.model ? route.harness.model_identities?.[route.model.id] : undefined;
const keyFor = (route: ModelRoute): string => {
  const advertised = identity(route)?.key;
  return JSON.stringify(advertised ? ["model", advertised] : ["tool", route.harness.kind, modelId(route)]);
};

export const MODEL_ROUTE_HIDDEN = "This model route is turned off in Library. Choose another model or tool, or turn the route back on.";

/** Mirror the host's resolution of a native default before applying visibility. */
export function selectableModelRoute(harness: HarnessInfo, model: string | null): boolean {
  const id = model ?? reportedDefaultModelId(harness);
  return !id || showsModelRoute(harness, id);
}

/** Callers supply tools allowed for this action. Only the host may declare two
 * IDs equivalent. Native defaults are independent even if they resolve to the
 * same explicit model today, since either tool can change its default later. */
export function modelRouteGroups(harnesses: HarnessInfo[], current: Selection | null): ModelRouteGroup[] {
  const groups = new Map<string, ModelRouteGroup>();
  const add = (route: ModelRoute, currentOnly = false) => {
    const key = currentOnly ? JSON.stringify(["current", route.harness.kind, modelId(route)]) : keyFor(route);
    let group = groups.get(key);
    if (!group) {
      group = { key, label: "", routes: [], ...(currentOnly ? { currentOnly } : {}) };
      groups.set(key, group);
    }
    const selected = matches(route, current);
    if (selected) group.current = route;
    const sameTool = group.routes.findIndex(r => r.harness.kind === route.harness.kind);
    if (sameTool < 0) group.routes.push(route);
    else if (selected) group.routes[sameTool] = route;
  };
  for (const harness of harnesses) {
    const nativeDefault = { harness, model: null };
    if (selectableModelRoute(harness, null)) add(nativeDefault);
    else if (matches(nativeDefault, current)) add(nativeDefault, true);
    if (harness.capabilities.model_selection.state !== "available") continue;
    for (const model of harness.models) {
      const route = { harness, model };
      if (showsModelRoute(harness, model.id)) add(route);
      else if (matches(route, current)) add(route, true);
    }
  }
  const counts = new Map<string, number>();
  for (const group of groups.values()) {
    const route = preferredModelRoute(group, {});
    group.label = route.model ? pickerModelLabel(route.model, undefined, route.harness.kind) : `Default model · ${route.harness.display_name}`;
    if (group.currentOnly) group.label += " · current choice";
    counts.set(group.label, (counts.get(group.label) ?? 0) + 1);
  }
  const labelled = [...groups.values()].map(group => {
    if (counts.get(group.label) === 1) return group;
    return { ...group, label: `${group.label} · ${preferredModelRoute(group, {}).harness.display_name}` };
  });
  const toolCounts = new Map<string, number>();
  for (const { label } of labelled) toolCounts.set(label, (toolCounts.get(label) ?? 0) + 1);
  return labelled.map(group => toolCounts.get(group.label) === 1 ? group :
    { ...group, label: `${group.label} · ${modelId(preferredModelRoute(group, {})) ?? preferredModelRoute(group, {}).harness.kind}` });
}

export function preferredModelRoute(group: ModelRouteGroup, memory: ModelRouteMemory): ModelRoute {
  const saved = Object.hasOwn(memory, group.key) ? memory[group.key] : undefined;
  const remembered = saved && (group.routes.find(r => matches(r, saved)) ?? group.routes.find(r => r.harness.kind === saved.harness));
  const maker = group.routes.find(route => group.routes.some(r => identity(r)?.maker_tool === route.harness.kind));
  return remembered || maker || group.routes[0]!;
}

const storageKey = (profileId: string) => `talk.model-routes.${profileId}`;
export function readModelRouteMemory(profileId: string): ModelRouteMemory {
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(storageKey(profileId)) ?? "null");
    if (raw && typeof raw === "object" && !Array.isArray(raw)) return raw as ModelRouteMemory;
  } catch { /* Choosing a route still works without storage. */ }
  return {};
}
export function keepModelRoute(memory: ModelRouteMemory, group: ModelRouteGroup, route: ModelRoute): ModelRouteMemory {
  // A sole route is not a deliberate tool choice. Do not erase a preference
  // just because the other tool is temporarily unavailable.
  if (group.routes.length < 2 || !route.model) return memory;
  return { ...memory, [group.key]: { harness: route.harness.kind, model: route.model.id } };
}
export function rememberModelRoute(profileId: string, group: ModelRouteGroup, route: ModelRoute): void {
  try {
    const memory = readModelRouteMemory(profileId);
    const updated = keepModelRoute(memory, group, route);
    if (updated !== memory) localStorage.setItem(storageKey(profileId), JSON.stringify(updated));
  } catch { /* Choosing a route still works without storage. */ }
}
