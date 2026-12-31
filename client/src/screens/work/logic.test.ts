// SPDX-License-Identifier: Apache-2.0
import { describe, expect, it } from "vitest";
import { buildBrief, digestSentences } from "./brief";
import {
  modelLabel,
  dependencyError,
  hostPathError,
  latestRun,
  markEvidence,
  receiptHeadline,
  runDoubts,
  verificationLine,
  followUpLine,
} from "./logic";
import { queueMoveError, queueOrder } from "./useQueue";
import { tasks, runs, queue } from "../../dev/sim/scenario";
import type {
  AnnotationBundle,
  ArtifactMeta,
  QueueItem,
  Run,
} from "../../protocol/types";
const now = 100_000_000;
const task = { ...tasks(now)[1]!, current_run: null };
const run = {
  ...runs(now)[1]!,
  children: [
    {
      child_id: "helper",
      label: "Review",
      state: "active" as const,
      native_ref: null,
      started_at: now - 60000,
      ended_at: null,
      provenance: "native" as const,
    },
  ],
};
const bundle: AnnotationBundle = {
  bundle_id: "bundle",
  revision: 1,
  sources: [
    {
      key: "S1",
      artifact_id: "before",
      sha256: "hash",
      media_type: "image/png",
      width: 390,
      height: 200,
      origin: { kind: "phone_import", original_name: "before.png" },
      captured_at: 1,
      derived_from: null,
      derivation: null,
    },
  ],
  marks: ["A", "B", "C"].map((label) => ({
    mark_id: label,
    label,
    source_key: "S1",
    shape: { kind: "pin", at: { x: 0.5, y: 0.5, t: null } },
    color: 0,
    created_at: 2,
    deleted: false,
  })),
  comments: [
    {
      comment_id: "comment",
      text: "Keep the color",
      mark_ids: ["B"],
      origin: { kind: "typed" },
      link_origins: ["manual"],
    },
  ],
  steps: [],
  general_note: null,
  speech: null,
};
const artifact = (
  label: string,
  patch: Partial<ArtifactMeta> = {},
): ArtifactMeta => ({
  artifact_id: label,
  media_type: "image/png",
  size: 10,
  sha256: "hash",
  created_at: now,
  task_id: task.task_id,
  label,
  ...patch,
});
describe("return brief", () => {
  it("looks up results and queued tasks without scanning the history for every task", () => {
    const count = 160;
    let reads = 0;
    const work = Array.from({ length: count }, (_, i) => ({ ...task, get task_id() { reads++; return String(i); }, state: "accepted" as const }));
    const history = work.slice(0, count / 2).map((_, i) => ({ ...run, task_id: String(i), run_id: String(i) }));
    const view = queue(now);
    view.items = work.map((_, i) => ({ ...view.items[0]!, task_id: String(i), position: i, state: { state: "waiting" as const } }));
    const brief = buildBrief(task.project_id, 0, work, history, view);
    expect(brief.finished).toHaveLength(count / 2);
    expect(brief.queued).toHaveLength(count / 2);
    expect(brief.remaining).toEqual([]);
    expect(reads).toBeLessThan(count * 8);
  });
  it("counts only what ended since the person last looked, in this project", () => {
    const result = buildBrief(task.project_id, 0, [task], [run]);
    expect(result).toEqual(buildBrief(task.project_id, 0, [task], [run]));
    expect(result).toMatchObject({ finished: [task.task_id], helpers: [task.task_id], changedFiles: 3 });
    expect(buildBrief(task.project_id, run.ended_at ?? now, [task], [run]).finished).toEqual([]);
    expect(buildBrief("another-project", 0, [task], [run]).changedFiles).toBe(0);
  });
  it("says each ended task once, most pressing first, and leaves the evidence to the task", () => {
    const said = (patch: Partial<Run>) => {
      const { lead, details } = digestSentences(buildBrief(task.project_id, 0, [task], [{ ...run, children: [], ...patch }]));
      return [lead, ...details];
    };
    const outcome = run.outcome!;
    // Checks and doubts are read in the task, not counted here.
    expect(said({})).toEqual([`“${task.title}” finished.`, "3 files changed."]);
    expect(said({ children: run.children })).toContain(`“${task.title}” still has a helper working.`);
    expect(said({ state: "failed", outcome: null })).toEqual([`“${task.title}” didn’t finish.`]);
    expect(said({ state: "interrupted", outcome: null })).toEqual([`“${task.title}” was stopped.`]);
    // Silence is never read as a finish.
    expect(said({ state: "reconciliation_required", outcome: null })).toEqual([`“${task.title}” stopped without saying whether it finished.`]);
    const check = { name: "Tests", command: null, status: "failed" as const, detail: null, provenance: "native" as const };
    expect(said({ outcome: { ...outcome, changed_files: [], checks: [check] } })).toEqual([`“${task.title}” finished with a failing check.`]);
    // A guess about a check is not a failure to report.
    expect(said({ outcome: { ...outcome, changed_files: [], checks: [{ ...check, provenance: "inferred" }] } })).toEqual([`“${task.title}” finished.`]);
    expect(said({ outcome: { ...outcome, changed_files: [], checks: [], report: { status: "unfinished", questions: [], remaining: ["The rest"], new_work: [] } } }))
      .toEqual([`“${task.title}” has more left to do.`]);
    // One that a later run of the same check passed is settled.
    const rerun = { ...outcome, changed_files: [], checks: [check, { ...check, status: "passed" as const }], verification: { failed: 0, failed_not_rerun: 0 } as unknown as NonNullable<typeof outcome.verification> };
    expect(said({ outcome: rerun })).toEqual([`“${task.title}” finished.`]);
  });
  it("says what a task asks before what it finished, and an answer on its way as waiting", () => {
    const asked = { ...task, state: "completed" as const, current_run: run.run_id };
    const asks = { ...run, children: [], state: "completed" as const, human_resolution: undefined, outcome: { ...run.outcome!, changed_files: [], checks: [], report: { status: "needs_you" as const, questions: ["Shall I publish it?"], remaining: [], new_work: [] } } } as Run;
    expect(digestSentences(buildBrief(task.project_id, 0, [asked], [asks])).lead).toBe(`“${task.title}” needs your answer.`);
    const view = queue(now);
    view.items = [{ ...view.items[0]!, task_id: task.task_id, state: { state: "waiting" as const } }];
    expect(digestSentences(buildBrief(task.project_id, 0, [asked], [asks], view)).lead).toBe(`“${task.title}” is waiting in Next up.`);
  });
  it("says a task that was started again is going, not how it ended before", () => {
    const again = { ...run, run_id: "again", state: "working" as const, admitted_at: run.admitted_at + 1, ended_at: null, outcome: null, children: [] };
    const brief = buildBrief(task.project_id, 0, [{ ...task, state: "working", current_run: "again" }], [{ ...run, state: "failed", outcome: null }, again]);
    expect(digestSentences(brief)).toEqual({ lead: `“${task.title}” is still going.`, details: [] });
  });
});
describe("receipt truth", () => {
  it("never calls a parent all done while children or unknowns remain", () => {
    expect(receiptHeadline(task, run)).toContain("1 helper is still running");
    expect(receiptHeadline(task, run)).toContain("something it did couldn’t be confirmed");
    expect(receiptHeadline(task, run)).not.toContain("Done");
    expect(
      receiptHeadline(task, {
        ...run,
        children: [{ ...run.children[0]!, state: "unknown" }],
        outcome: null,
      }),
    ).toContain("something it did couldn’t be confirmed");
    expect(receiptHeadline(task)).toContain("not reported");
  });
  it("finds a completed run when current_run is null", () =>
    expect(latestRun(task, { [run.run_id]: run })).toBe(run));
  it("preserves A/B/C evidence and ignores labels and other annotation revisions", () => {
    const result = markEvidence(
      bundle,
      {
        ...run,
        outcome: {
          ...run.outcome!,
          checks: [
            {
              name: "B: Color contrast",
              command: null,
              status: "unknown",
              detail: null,
              provenance: "native",
            },
          ],
        },
      },
      [
        artifact("Unrelated label", { links: [{ task_id: run.task_id, run_id: run.run_id, role: "after", annotation: { bundle_id: bundle.bundle_id, revision: bundle.revision, mark_ids: ["A", "B"] } }] }),
        artifact("A — label only"),
        artifact("C — wrong revision", { links: [{ task_id: run.task_id, run_id: run.run_id, role: "after", annotation: { bundle_id: bundle.bundle_id, revision: 2, mark_ids: ["C"] } }] }),
        artifact("C — other task", { task_id: "another" }),
      ],
    );
    expect(result.map((r) => r.status)).toEqual([
      "Evidence found",
      "Evidence found",
      "No after picture",
    ]);
    expect(result[1]?.comments[0]?.text).toBe("Keep the color");
    expect(result[2]?.reason).toBe("No after picture linked to this drawing");
    expect(result[0]?.reason).toContain("Inspect");
  });
});
describe("queue edits", () => {
  const base = queue(now).items[0]!;
  const items: QueueItem[] = [
    { ...base, item_id: "a", position: 0 },
    { ...base, item_id: "b", position: 1, depends_on: ["a"] },
    { ...base, item_id: "c", position: 2, depends_on: ["b"] },
  ];
  it("refuses transitive cycles, self-links and disappeared items", () => {
    expect(dependencyError(items, "a", ["c"])).toContain("cycle");
    expect(dependencyError(items, "a", ["a"])).toContain("itself");
    expect(dependencyError(items, "a", ["missing"])).toContain("left");
    expect(dependencyError(items, "c", ["a"])).toBeNull();
  });
  it("checks both buttons in a long chain with one index of the queue", () => {
    const count = 160;
    let reads = 0;
    const chain = Array.from({ length: count }, (_, i) => ({
      ...base, get item_id() { reads++; return String(i); }, position: i,
      state: { state: "waiting" as const }, depends_on: i ? [String(i - 1)] : [],
    }));
    const { moveError } = queueOrder(chain);
    for (const item of chain) {
      expect(moveError(item.item_id, item.position - 1)).not.toBeNull();
      expect(moveError(item.item_id, item.position + 1)).not.toBeNull();
    }
    expect(reads).toBeLessThan(count * 8);
  });
  it("matches checking the final order for every move, including existing broken links", () => {
    // All 512 possible sets of links among three items, plus a foreign link.
    for (let bits = 0; bits < 512; bits++) {
      const linked = items.map((item, i) => ({
        ...item, depends_on: ["foreign", ...items.filter((_, j) => bits & (1 << (3 * i + j))).map((t) => t.item_id)],
      }));
      const { moveError } = queueOrder(linked);
      for (const item of linked) for (const target of linked) {
        const result = linked.filter((i) => i !== item);
        result.splice(target.position, 0, item);
        const valid = result.every((i, at) => i.depends_on.every((id) => result.findIndex((other) => other.item_id === id) < at));
        expect(moveError(item.item_id, target.position) === null).toBe(valid);
      }
    }
  });
  it("bounds moves, protects started positions and keeps dependencies in order", () => {
    const view = { ...queue(now), items };
    expect(queueMoveError({ ...view, items: items.map((i) => ({ ...i, depends_on: [] })) }, "c", 0)).toBeNull();
    expect(queueMoveError(view, "b", -1)).not.toBeNull();
    expect(queueMoveError(view, "b", 3)).not.toBeNull();
    expect(queueMoveError(view, "b", 0)).toContain("after the tasks it waits for");
    expect(queueMoveError({ ...view, items: [{ ...items[0]!, state: { state: "started", run_id: "run" } }, ...items.slice(1)] }, "c", 0))
      .toBe("Choose a waiting position.");
  });
});
describe("host paths", () => {
  it.each(["/home/sam/Projects/app", "/srv/apps", "/"])(
    "accepts POSIX %s",
    (p) => expect(hostPathError(p, "Linux")).toBeNull(),
  );
  it.each(["C:\\Projects\\app", "D:/Work/app", "\\\\server\\share\\app"])(
    "accepts Windows %s",
    (p) => expect(hostPathError(p, "Windows 11")).toBeNull(),
  );
  it.each(["work/app", "~/app", "/home/sam/../secret", "\u0000bad"])(
    "refuses POSIX %s",
    (p) => expect(hostPathError(p, "Linux")).not.toBeNull(),
  );
  it.each([
    "C:relative",
    "\\rooted",
    "C:\\app\\..\\secret",
    "C:\\app*",
    "\\\\?\\C:\\app",
  ])("refuses Windows %s", (p) =>
    expect(hostPathError(p, "Windows")).not.toBeNull(),
  );
  it("does not guess an unknown OS", () =>
    expect(hostPathError("/app", null)).not.toBeNull());
});

it("describes queued model requests without implying missing run reporting", () => {
  const queued = { ...task, state: "accepted" as const, model: "claude-sonnet-5", effort: "medium" };
  expect(modelLabel(undefined, [], queued)).toBe("Requested Claude Sonnet 5 · Medium");
  expect(modelLabel(undefined, [], { ...queued, model: null })).toBe("Model chosen at start");
  expect(modelLabel(undefined, [], { ...queued, state: "completed" })).toBe("Model not reported");
});

it("finds each task's latest run with one pass over the runs, however many tasks ask", () => {
  const base = runs(1000)[0]!;
  const older = { ...base, run_id: "a-older", admitted_at: 100 };
  const tiedLow = { ...base, run_id: "b-tied", admitted_at: 200 };
  const tiedHigh = { ...base, run_id: "c-tied", admitted_at: 200 };
  const elsewhere = { ...base, run_id: "d-elsewhere", task_id: "another task", admitted_at: 900 };
  let reads = 0;
  const records = new Proxy(Object.fromEntries([tiedHigh, older, elsewhere, tiedLow].map((r) => [r.run_id, r])), {
    ownKeys: (target) => { reads++; return Reflect.ownKeys(target); },
  });
  const owner = { ...task, task_id: base.task_id, current_run: null };
  for (let i = 0; i < 5; i++) expect(latestRun(owner, records)).toBe(tiedHigh);
  expect(latestRun({ ...owner, task_id: "another task" }, records)).toBe(elsewhere);
  expect(latestRun({ ...owner, current_run: "not arrived" }, records)).toBeUndefined();
  expect(latestRun({ ...owner, task_id: "no runs" }, records)).toBeUndefined();
  expect(reads).toBe(1);
});

describe("run verification and follow-up", () => {
  const base = { ...run, children: [], outcome: { ...run.outcome!, changed_files: [{ path: "a" }], checks: [], unknowns: [], still_active: [] } } as unknown as typeof run;
  const verified = (status: "verified" | "failed" | "unknown" | "not_checked", passed = 0, failed = 0, unknown = 0) => ({
    ...base, outcome: { ...base.outcome!, verification: { status, passed, failed, unknown } },
  });
  it("counts only final failed checks, retaining the old-record fallback", () => {
    const oldFailure = { name: "test", command: "npm test", status: "failed" as const, detail: null, provenance: "native" as const };
    const recovered = { ...verified("verified", 1), outcome: { ...verified("verified", 1).outcome!, checks: [oldFailure, { ...oldFailure, status: "passed" as const }] } };
    expect(runDoubts(recovered)).toEqual([]);
    expect(runDoubts({ ...recovered, outcome: { ...recovered.outcome!, verification: undefined } })).toEqual(["1 check failed"]);
    // Failed, changed, never run again: still a doubt.
    const unrun = { ...recovered, outcome: { ...recovered.outcome!, checks: [oldFailure], verification: { status: "not_checked" as const, passed: 0, failed: 0, unknown: 0, failed_not_rerun: 1 } } };
    expect(runDoubts(unrun)).toEqual(["1 check failed and wasn’t run again"]);
  });
  it("words every verification status and omits empty turns and old records", () => {
    expect(verificationLine(verified("verified", 1))).toBe("Checked: the check after its last change passed.");
    expect(verificationLine(verified("verified", 2))).toBe("Checked: all 2 checks after its last change passed.");
    expect(verificationLine(verified("failed", 0, 2))).toBe("2 checks failed after its last change.");
    expect(verificationLine(verified("unknown", 0, 0, 1))).toBe("Not verified: 1 check after its last change has no result of its own.");
    expect(verificationLine(verified("unknown", 0, 0, 2))).toBe("Not verified: 2 checks after its last change have no results of their own.");
    expect(verificationLine(verified("not_checked"))).toBe("Not verified: no check ran after its last change.");
    expect(verificationLine({ ...base, outcome: { ...base.outcome!, verification: { status: "unknown", passed: 1, failed: 0, unknown: 0, failed_not_rerun: 1 } } }))
      .toBe("Not verified: a check that failed earlier wasn’t run again.");
    expect(verificationLine({ ...base, outcome: { ...base.outcome!, verification: { status: "unknown", passed: 1, failed: 0, unknown: 0, incomplete: "A command that may change files went on in the background." } } }))
      .toBe("Not verified. A command that may change files went on in the background.");
    expect(verificationLine({ ...verified("not_checked"), outcome: { ...base.outcome!, changed_files: [], checks: [], verification: { status: "not_checked", passed: 0, failed: 0, unknown: 0 } } })).toBeNull();
    expect(verificationLine(base)).toBeNull();
  });
  it("words both reasons a later run was needed", () => {
    expect(followUpLine(base)).toBeNull();
    expect(followUpLine({ ...base, follow_up: { run_id: "next", at: now, reason: "changed_files" } })).toBe("Needed a follow-up: a later run changed files after this one finished.");
    expect(followUpLine({ ...base, follow_up: { run_id: "next", at: now, reason: "check_failed" } })).toBe("Needed a follow-up: a check failed at the start of the next run.");
  });
});
