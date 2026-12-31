// SPDX-License-Identifier: Apache-2.0
import { enumValues } from "../stateSchema";

declare global { const __PERSONAL_BUILD__: boolean; }

type ControlRef = (element: Element | null) => (() => void) | undefined;
let labelOf: WeakMap<Element, string> | undefined;
let refs: Map<string, ControlRef> | undefined;
/** Inserted only for literals proven by the personal build transform. Store
 * labels off the DOM, where a user's markup and text cannot set them. */
export function controlRef(label: string): ControlRef {
  refs ??= new Map();
  labelOf ??= new WeakMap();
  let ref = refs.get(label);
  if (!ref) {
    ref = (element) => {
      if (!element) return;
      labelOf!.set(element, label);
      return () => { labelOf!.delete(element); };
    };
    refs.set(label, ref);
  }
  return ref;
}
export const controlCopy = (element: Element) => labelOf?.get(element) ?? "";

type NoticeCopy = { text: string; code?: string };
let tags: WeakMap<object, NoticeCopy> | undefined;
let copies: Map<string, object> | undefined;
let current: NoticeCopy | undefined;
export function noticeTag(text: string, code?: string): object {
  tags ??= new WeakMap();
  copies ??= new Map();
  const key = `${code ?? ""}\n${text}`;
  let tag = copies.get(key);
  if (!tag) {
    tag = {};
    copies.set(key, tag);
    tags.set(tag, { text, code });
  }
  return tag;
}
export function withNoticeCopy<T>(tag: object | undefined, run: () => T): T {
  const previous = current;
  current = tag ? tags?.get(tag) : undefined;
  try { return run(); } finally { current = previous; }
}
export function fixedToast<Args extends unknown[], Result>(toast: (text: string, ...args: Args) => Result, text: string, ...args: Args): Result {
  return withNoticeCopy(noticeTag(text), () => toast(text, ...args));
}
export function takeNoticeCopy(): NoticeCopy | undefined {
  const copy = current;
  current = undefined;
  return copy;
}

export function safeCode(value: string, fallback: string): string {
  return (value === "toast" || value === "inline_notice" || enumValues.code?.includes(value)) ? value : fallback;
}

export function crashClass(code: string): string {
  // Class and origin only. A custom class can contain arbitrary words.
  return /^(?:js:(?:Error|TypeError|ReferenceError|SyntaxError|RangeError|URIError|EvalError|AggregateError)|exit|metric|panic)(?=[:@]|$)/.exec(code)?.[0] ?? "Error";
}
