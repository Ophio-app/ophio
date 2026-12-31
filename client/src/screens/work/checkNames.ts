// SPDX-License-Identifier: Apache-2.0
//
// What a check was, in a word a person knows. The computer names every
// command it recognizes as a check "Check command" and keeps the command
// itself, often a long shell line that says nothing at a glance.

import type { CheckResult } from "../../protocol/types";

type Kind = "tests" | "build" | "types" | "lint" | "format";

const TITLE: Record<Kind, string> = { tests: "Tests", build: "Build", types: "Type check", lint: "Lint", format: "Formatting" };
const SAID: Record<Kind, string> = { tests: "the tests", build: "the build", types: "the type check", lint: "the lint check", format: "the formatting check" };

/** The words after which a command says what it checks, as the computer
 * reads them (`is_check` in `ports`): a folder called `tests` is no test. */
const RUNS = /\bcargo\s+(?:[+-]\S+\s+)*(?<cargo>\w+)|\b(?:npm|pnpm|yarn|bun)\s+(?:(?:--prefix|-C|--dir|--cwd|--filter|-F|--workspace)\s+\S+\s+|-\S+\s+)*(?:run(?:-script)?\s+|exec\s+|x\s+|dlx\s+)?(?<script>[\w-]+)|\b(?:go|dotnet)\s+(?<go>\w+)|\bgradlew?\s+(?:-\S+\s+)*(?:\S*:)?(?<gradle>\w+)|\b(?:make|just)\s+(?<make>[\w-]+)|\b(?<tool>pytest|unittest|vitest|jest|mocha|playwright|ctest|tsc|mypy|eslint|ruff|biome|prettier)\b|\bnode\s+(?<node>--test)\b/gu;
const KINDS: [Kind, RegExp][] = [
  ["tests", /^(?:t|test|tests|e2e|nextest|pytest|unittest|vitest|jest|mocha|playwright|ctest|--test)$/u],
  ["build", /^(?:build|compile)$/u],
  ["types", /^(?:check|tsc|mypy|typecheck|type-check|types)$/u],
  ["lint", /^(?:lint|clippy|eslint|ruff|biome|vet)$/u],
  ["format", /^(?:fmt|format|prettier)$/u],
];

function kinds(check: CheckResult): Kind[] {
  const found = new Set<Kind>();
  for (const { groups } of (check.command ?? "").matchAll(RUNS)) {
    const word = Object.values(groups!).find(Boolean) ?? "";
    const kind = KINDS.find(([, is]) => is.test(word))?.[0];
    if (kind) found.add(kind);
  }
  return [...found];
}

const named = (check: CheckResult) => check.name && check.name !== "Check command" ? check.name : null;

/** The check as a heading: "Tests", or "Formatting, lint and tests". */
export function checkTitle(check: CheckResult): string {
  const all = kinds(check).map((kind) => TITLE[kind]);
  return named(check) ?? (all.length ? all.map((title, i) => i ? title.toLowerCase() : title).join(", ").replace(/, ([^,]*)$/u, " and $1") : check.name);
}

/** The check in a sentence, "the tests"; null where it isn't one known kind,
 * as when one line runs several and any of them may have failed. */
export function checkSaid(check: CheckResult): string | null {
  const name = named(check);
  if (name) return `“${name}”`;
  const all = kinds(check);
  return all.length === 1 ? SAID[all[0]!] : null;
}
