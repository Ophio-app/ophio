// SPDX-License-Identifier: Apache-2.0
import assert from "node:assert/strict";
import { test } from "node:test";
import { assess, thrownShotReason } from "./results.mjs";

test("a failed step reports concurrent page errors rather than masking them with its timeout", () => {
  const step = ["expect", "missing"];
  const shots = [{ name: "missing", steps: [step], expectFailure: "locator timed out" }];
  const check = (errors) => {
    const error = new Error(`step ${JSON.stringify(step)}: locator timed out`);
    const reason = thrownShotReason(error, errors, ["^permitted warning$"]);
    return assess(shots, { status: 1, log: `FAIL missing — ${reason}` }, true);
  };
  assert.equal(check([]).ok, true);
  assert.equal(check(["permitted warning"]).ok, true);
  const broken = check(["permitted warning", "page crashed\nwhile rendering"]);
  assert.equal(broken.ok, false);
  assert.match(broken.problems[0], /locator timed out; errors: page crashed while rendering/);
});

const pair = [{ name: "home" }, { name: "pair" }];
test("missing results are not passes, even on a clean exit", () => {
  const summary = assess(pair, { status: 0, log: "ok   home\n" });
  assert.deepEqual(summary, { ok: false, passed: 1, failed: 0, missing: ["pair"], problems: [] });
  const aborted = assess(pair, { status: "SIGTERM", log: "FAIL pair — error\n" });
  assert.deepEqual(aborted.missing, ["home"]);
  assert.equal(aborted.failed, 1);
  assert.equal(aborted.passed, 0);
  assert.equal(aborted.ok, false);
});
test("the expected names must run exactly once and the child must finish", () => {
  const log = "ok   pair\nok   home\n";
  assert.equal(assess(pair, { status: 0, log }).ok, true);
  for (const extra of ["ok   pair", "ok   other"]) {
    assert.equal(assess(pair, { status: 0, log: log + extra }).ok, false);
  }
  assert.equal(assess(pair, { status: 1, log }).ok, false);
});
test("a deliberate failure must match the intended check and step, without other errors", () => {
  const shots = [{ name: "title", steps: [["eval", "inject()"]], expectFailure: "2 page titles" },
    { name: "covered", steps: [["reach", "Library"]], expectFailure: "overlay covers it" }];
  const expected = 'FAIL title — 2 page titles\nFAIL covered — Error: step ["reach","Library"]: overlay covers it';
  assert.equal(assess(shots, { status: 1, log: expected }, true).ok, true);
  for (const wrong of [expected.replace("2 page titles", "broken import; 2 page titles"),
    expected.replace("overlay covers it", "locator timed out"), expected.replace("reach", "nav")]) {
    assert.equal(assess(shots, { status: 1, log: wrong }, true).ok, false);
  }
  assert.equal(assess(shots, { status: "SIGKILL", log: expected }, true).ok, false);
});
