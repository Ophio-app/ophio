// SPDX-License-Identifier: Apache-2.0

/** The old private companion rejects new event kinds or fields. Use an info
 * notice with a reserved code and a stable numeric payload instead; it is
 * never shown in the app, and the review can recognize it independently. */
export const BACKGROUND_CODE = "connection_background";
export const BACKGROUND_WINDOW_MS = 5 * 60_000;
const fields = ["direct", "relay", "reconnecting", "offline", "unpaired", "max_ms"] as const;
export type ConnectionState = Exclude<(typeof fields)[number], "max_ms">;
let format: RegExp | undefined;
function parse(text: string): RegExpExecArray | null {
  // No initialization in a standard build, so this module can disappear.
  format ??= new RegExp(`^${fields.map(field => `${field}=(0|[1-9]\\d*)`).join(" ")}$`);
  return format.exec(text);
}

export function backgroundSummary(previous: string, state: ConnectionState, ms: number): string {
  const counts = parse(previous)?.slice(1).map(Number) ?? fields.map(() => 0);
  const i = fields.indexOf(state);
  counts[i] = Math.min(Number.MAX_SAFE_INTEGER, counts[i]! + 1);
  const last = fields.length - 1;
  counts[last] = Math.max(counts[last]!, ms);
  return fields.map((field, index) => `${field}=${counts[index]}`).join(" ");
}
export function validBackground(text: string): boolean {
  return !!parse(text)?.slice(1).every(value => Number.isSafeInteger(Number(value)));
}

export function backgroundWeight(text: string): number {
  const match = parse(text);
  if (!match) return 1;
  return Math.max(1, Math.min(Number.MAX_SAFE_INTEGER, match.slice(1, -1).reduce((sum, count) => sum + Number(count), 0)));
}
