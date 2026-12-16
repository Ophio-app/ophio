// SPDX-License-Identifier: Apache-2.0

// Every result is one log line; a multiline page error must not conceal a
// second error or a step failure on the following line.
export function pageErrorNote(errors, allowErrors = []) {
  const allowed = allowErrors.map((s) => new RegExp(s));
  const unexpected = errors.filter((e) => !allowed.some((r) => r.test(e)));
  return unexpected.length ? `errors: ${unexpected.map((e) => e.replace(/[\r\n\u2028\u2029]+/g, " ")).join(" | ")}` : "";
}

export function thrownShotReason(error, errors, allowErrors) {
  return [String(error).split(/[\r\n\u2028\u2029]/u)[0], pageErrorNote(errors, allowErrors)].filter(Boolean).join("; ");
}

// Compare by name, not by the number of lines the child printed: a browser
// can die without reporting the scenario it was in, or any of those after it.
export function assess(shots, { status, log }, canaries = false) {
  const expected = new Map(shots.map((s) => [s.name, s]));
  const results = new Map();
  const problems = [];
  if (!expected.size || expected.size !== shots.length) problems.push("An empty plan or duplicate scenario name");
  for (const line of log.split(/\r?\n/)) {
    const match = /^(ok|WARN|FAIL) +([^ ]+)(?: — (.*))?$/.exec(line);
    if (!match) continue;
    const [, outcome, name, reason = ""] = match;
    if (!expected.has(name) || results.has(name)) {
      problems.push(`Unexpected or repeated result for ${name}`);
      continue;
    }
    const shot = expected.get(name);
    if (canaries) {
      // A timeout on the wrong step is not proof that the intended check
      // worked. Bind step failures to the step that injected the fault.
      const prefix = `Error: step ${JSON.stringify(shot.steps.at(-1))}: `;
      const detail = reason.startsWith(prefix) ? reason.slice(prefix.length) : reason;
      const rightStep = !reason.startsWith("Error: step ") || reason.startsWith(prefix);
      const ok = outcome === "FAIL" && rightStep && !!shot.expectFailure &&
        new RegExp(`^(?:${shot.expectFailure})$`, "u").test(detail);
      if (!ok) problems.push(`${name}: expected its deliberate failure, got ${outcome}${reason ? ` — ${reason}` : ""}`);
      results.set(name, ok);
    } else {
      // In strict mode, WARN is reserved for explicitly permitted overflow.
      results.set(name, outcome !== "FAIL");
    }
  }
  const missing = [...expected.keys()].filter((name) => !results.has(name));
  const failed = [...results.values()].filter((ok) => !ok).length;
  if (status !== (canaries ? 1 : 0)) problems.push(`Runner exited with ${status}`);
  return { passed: results.size - failed, failed, missing, problems,
    ok: !missing.length && !failed && !problems.length };
}
