// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { checkSaid, checkTitle } from "./checkNames";

const check = (command: string | null, name = "Check command") => ({ name, command, status: "failed" as const, detail: null, provenance: "native" as const });

it.each([
  ["cd /home/sam/tests && cargo test -p api 2>&1 | tail -20", "Tests", "the tests"],
  ["npm --prefix client run test:unit", "Tests", "the tests"],
  ["npx tsc --noEmit -p .", "Type check", "the type check"],
  ["cargo +nightly clippy --all-targets -- -D warnings", "Lint", "the lint check"],
  ["cargo fmt --all -- --check", "Formatting", "the formatting check"],
  ["cd client; npm run build", "Build", "the build"],
  ["./gradlew :app:lint", "Lint", "the lint check"],
  ["python3 -m pytest -q", "Tests", "the tests"],
])("names %s", (command, title, said) => {
  expect(checkTitle(check(command))).toBe(title);
  expect(checkSaid(check(command))).toBe(said);
});

it("doesn't guess which part of a line failed, or what an unknown command checks", () => {
  const several = check("cargo fmt --check && cargo clippy && cargo test");
  expect(checkTitle(several)).toBe("Formatting, lint and tests");
  expect(checkSaid(several)).toBeNull();
  expect(checkTitle(check("./verify.sh"))).toBe("Check command");
  expect(checkSaid(check("./verify.sh"))).toBeNull();
});

it("keeps a name the check came with", () => {
  expect(checkTitle(check("npm test", "Keyboard navigation"))).toBe("Keyboard navigation");
  expect(checkSaid(check("npm test", "Keyboard navigation"))).toBe("“Keyboard navigation”");
});
