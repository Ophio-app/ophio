// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { harnesses } from "../../dev/sim/scenario";
import type { HarnessInfo } from "../../protocol/types";
import { keepModelRoute, modelRouteGroups, preferredModelRoute, selectableModelRoute } from "./modelRoutes";

const native = harnesses.find(h => h.kind === "codex")!;
const model = native.models[0]!;
const other: HarnessInfo = { ...native, kind: "pi", display_name: "Gateway" };
const identity = { key: "verified/model", maker_tool: native.kind, hidden_by_default: false, show_route: null };
const verified: HarnessInfo = { ...native, model_identities: { [model.id]: identity } };
const remoteModel = { ...model, id: "remote/model" };
const remote = (visibility: boolean | null, hidden = false): HarnessInfo => ({
  ...other,
  models: [remoteModel],
  model_identities: { [remoteModel.id]: { ...identity, hidden_by_default: hidden, show_route: visibility } },
});
const shared = (tools: HarnessInfo[]) => modelRouteGroups(tools, null).find(g => g.routes.some(r => r.harness.kind === native.kind && r.model?.id === model.id))!;

it("does not merge equal IDs or labels without reported identities", () => {
  const groups = modelRouteGroups([native, other], null).filter(g => g.routes[0]?.model?.id === model.id);
  expect(groups.map(g => g.routes.length)).toEqual([1, 1]);
  expect(new Set(groups.map(g => g.key)).size).toBe(2);
  expect(new Set(groups.map(g => g.label)).size).toBe(2);
});

it("uses the maker when no eligible remembered route exists", () => {
  const gateway = remote(null);
  const group = shared([gateway, verified]);
  expect(preferredModelRoute(group, {}).harness.kind).toBe(native.kind);
  const remembered = keepModelRoute({}, group, group.routes[0]!);
  expect(preferredModelRoute(group, remembered)).toMatchObject({ harness: { kind: gateway.kind }, model: { id: remoteModel.id } });
  const ownerTurnedItOff = shared([remote(false), verified]);
  expect(preferredModelRoute(ownerTurnedItOff, remembered).harness.kind).toBe(native.kind);
  const sole = shared([verified]);
  expect(preferredModelRoute(sole, remembered).harness.kind).toBe(native.kind);
  expect(keepModelRoute(remembered, sole, sole.routes[0]!)).toBe(remembered);
});

it("keeps a native default distinct, and doesn't let it bypass a hidden model", () => {
  const gateway = remote(null, true);
  expect(selectableModelRoute(gateway, null)).toBe(false);
  const groups = modelRouteGroups([verified, gateway], { harness: gateway.kind, model: null });
  const existing = groups.find(g => g.current)!;
  expect(existing.currentOnly).toBe(true);
  expect(existing.current).toMatchObject({ harness: { kind: gateway.kind }, model: null });
  expect(modelRouteGroups([gateway], null)).toEqual([]);
  const enabled = modelRouteGroups([verified, remote(true, true)], null);
  expect(enabled.filter(g => g.routes[0]?.model === null)).toHaveLength(2);
});

it("preserves an exact saved ID when a tool reports several IDs for the same model", () => {
  const alias = { ...model, id: "second-id" };
  const tools = [{ ...verified, models: [...verified.models, alias], model_identities: { ...verified.model_identities, [alias.id]: identity } }];
  const groups = modelRouteGroups(tools, { harness: native.kind, model: alias.id });
  expect(groups.find(g => g.current)?.routes.map(r => r.model?.id)).toEqual([alias.id]);
});
