// SPDX-License-Identifier: Apache-2.0
import { expect, it } from "vitest";
import { runs } from "../../dev/sim/scenario";
import type { TimelineItem } from "../../protocol/types";
import { recordedDuration, runningDuration } from "./runDuration";
it("a late decision cannot extend the agent’s duration", () => {
  const run = { ...runs(1_000_000)[0]!, admitted_at: 0, ended_at: 507_000 };
  const items: TimelineItem[] = [{ seq: 1, run_id: run.run_id, at: 507_000, item: { kind: "run_ended", run_id: run.run_id, state: "interrupted" } }];
  expect(recordedDuration(run, items)).toBe("8 min 27 s");
  expect(recordedDuration({ ...run, state: "completed", ended_at: 7_747_000 }, items)).toBe("8 min 27 s");
  items[0]!.item = { kind: "run_ended", run_id: run.run_id, state: "reconciliation_required" };
  expect(recordedDuration({ ...run, acknowledged_at: 1000, ended_at: 7_747_000 }, items)).toBe("At least 8 min 27 s");
});
it("measures a working run to now without changing reconciliation evidence", () => {
  const run = { ...runs(100_000)[0]!, state: "working" as const, admitted_at: 0, acknowledged_at: 1000, ended_at: null };
  expect(recordedDuration(run, [])).toBeNull();
  expect(runningDuration(run.admitted_at, 60_000)).toBe("Running · 1 min so far");
  expect(runningDuration(run.admitted_at, 125_000)).toBe("Running · 2 min so far");
  expect(recordedDuration({ ...run, state: "reconciliation_required" }, [])).toBe("At least 1 s");
});
it("measures a run that went on after an end to its last end", () => {
  const run = { ...runs(100_000)[0]!, state: "completed" as const, admitted_at: 0, ended_at: 90_000 };
  const end = (seq: number, at: number): TimelineItem => ({ seq, run_id: run.run_id, at, item: { kind: "run_ended", run_id: run.run_id, state: "completed" } });
  expect(recordedDuration({ ...run, state: "working", ended_at: null }, [end(1, 30_000)])).toBeNull();
  expect(recordedDuration(run, [end(1, 30_000), end(2, 90_000)])).toBe(recordedDuration(run, [end(2, 90_000)]));
});
