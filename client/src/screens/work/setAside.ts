// SPDX-License-Identifier: Apache-2.0
//
// Questions the person chose not to answer, by the run that asked (`askKey`).
// Setting one aside only takes it off Needs you on this device: the question
// stays in its chat, where it can still be answered, and a new question from
// the same agent has a key of its own, so it shows again.

import { Store } from "../../state/store";
import { readLocal, writeLocal } from "./local";

const KEY = "setAside";
/** More than anyone has open; the oldest are forgotten first. */
const KEPT = 400;

type SetAside = Record<string, number>;

const load = (): SetAside => {
  const kept = readLocal<unknown>(KEY, {});
  if (!kept || typeof kept !== "object" || Array.isArray(kept)) return {};
  return Object.fromEntries(Object.entries(kept as SetAside).filter(([, at]) => typeof at === "number"));
};

let store: Store<SetAside> | null = null;
export const setAsideStore = (): Store<SetAside> => store ??= new Store(load());

/** Reads the phone's storage again, for tests. */
export function resetSetAside(): void { store = null; }

function save(next: SetAside): void {
  const kept = Object.entries(next).sort((a, b) => b[1] - a[1]).slice(0, KEPT);
  setAsideStore().set(() => Object.fromEntries(kept));
  writeLocal(KEY, setAsideStore().get());
}

export function setAside(runIds: readonly string[]): void {
  const at = Date.now();
  save({ ...setAsideStore().get(), ...Object.fromEntries(runIds.map((id) => [id, at])) });
}

export function bringBack(runIds: readonly string[]): void {
  const gone = new Set(runIds);
  save(Object.fromEntries(Object.entries(setAsideStore().get()).filter(([id]) => !gone.has(id))));
}
