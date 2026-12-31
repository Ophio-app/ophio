// SPDX-License-Identifier: Apache-2.0
import { afterEach, describe, expect, it } from "vitest";
import { runs as fixtureRuns, tasks as fixtureTasks } from "../../dev/sim/scenario";
import { emptyHostState, type HostState } from "../../state/projection";
import type { Run, RunReport, Task } from "../../protocol/types";
import { markSettled, markStarting, resetPath, suggestionKey } from "../talk/pathState";
import { askedQuestions } from "./questions";
import { resetSetAside, setAside } from "./setAside";
import { asksYou, clipped, currentStep, doingNow, opening, ownQuestions, sameQuestion, taskStand } from "./stand";

afterEach(() => { localStorage.clear(); resetSetAside(); resetPath(); });

const now = 1_000_000;
const report = (r: Partial<RunReport>): RunReport => ({ status: "done", questions: [], remaining: [], new_work: [], ...r });
const baseTask = { ...fixtureTasks(now)[0]!, github: undefined, wake: undefined, progress: undefined };
const baseRun = fixtureRuns(now)[0]!;

const task = (over: Partial<Task> = {}): Task => ({ ...baseTask, task_id: "t", current_run: "r", state: "completed", ...over }) as Task;
const run = (summary: string, r: Partial<RunReport> = {}, over: Partial<Run> = {}): Run => ({
  ...baseRun, run_id: "r", task_id: "t", state: "completed", ended_at: now, children: [], human_resolution: undefined, reported: undefined,
  outcome: { summary, changed_files: [], checks: [], still_active: [], unknowns: [], usage: null, report: report(r) }, ...over,
}) as unknown as Run;
const host = (tasks: Task[], runs: Run[]): HostState => ({
  ...emptyHostState,
  tasks: Object.fromEntries(tasks.map((t) => [t.task_id, t])),
  runs: Object.fromEntries(runs.map((r) => [r.run_id, r])),
});
const q = (text: string) => askedQuestions(report({ questions: [text] }))[0]!;

describe("opening", () => {
  it("is the first sentence of prose, without Markdown", () => {
    expect(opening("## Result\n\nThe **menu** now opens at once. It was slow before.")).toBe("The menu now opens at once.");
    expect(opening("Done. The menu opens at once. It was slow.")).toBe("Done. The menu opens at once.");
    expect(opening("```\nnpm test\n```\nSee [the page](https://example.com/a) for `more`.")).toBe("See the page for more.");
    expect(opening("Three things changed:\n- The menu\n- The title")).toBe("Three things changed");
    expect(opening("## Only a heading")).toBe("Only a heading");
    expect(opening("")).toBeNull();
  });

  it("cuts a long line at a word", () => {
    expect(clipped("one two three four", 12)).toBe("one two…");
    expect(clipped("short")).toBe("short");
  });
});

describe("sameQuestion", () => {
  it("finds a question passed on in slightly other words", () => {
    const same = (a: string, b: string) => { expect(sameQuestion(q(a), q(b))).toBe(true); expect(sameQuestion(q(b), q(a))).toBe(true); };
    same("Shall I publish the summer menu page?", "Shall I publish the summer menu page tonight for the launch party?");
    same("Shall I rerun the failed CI check on the menu page?", "Shall I rerun the failed CI checks on the menu page?");
    expect(sameQuestion(q("Is the background music too quiet?"), q("Is the background music too faint?"))).toBe(false);
  });

  it("keeps questions apart that only share a subject", () => {
    expect(sameQuestion(q("Can you fix the payment problem under Billing?"), q("Does the failed check mention billing or a spending limit?"))).toBe(false);
    expect(sameQuestion(q("Merge it?"), q("Merge it now?"))).toBe(false);
  });

  it("keeps questions apart that differ in what would be done, whether, how many or to whom", () => {
    const apart = (a: string, b: string) => { expect(sameQuestion(q(a), q(b))).toBe(false); expect(sameQuestion(q(b), q(a))).toBe(false); };
    apart("Shall I publish the summer menu page?", "Shall I delete the summer menu page?");
    apart("Shall I publish the summer menu page before the launch party?", "Shall I publish the summer menu page after the launch party?");
    apart("Shall I publish the summer menu page?", "Shall I not publish the summer menu page?");
    apart("Shall I order 5 bags of tomato seed for spring?", "Shall I order 50 bags of tomato seed for spring?");
    apart("Shall I install version 2.1 on the garden tablet?", "Shall I install version 1.2 on the garden tablet?");
    apart("Shall I send the harvest invoice to Priya today?", "Shall I send the harvest invoice to Marcus today?");
    // One word of many is enough: each would be answered for the other.
    apart("Shall I deploy the summer menu page and the new checkout to staging?", "Shall I deploy the summer menu page and the new checkout to production?");
    apart("Shall we keep the art task’s colors and close the other draft?", "Shall we keep the art task’s version and close my draft?");
    // A short name both share is no difference.
    expect(sameQuestion(q("Shall I rerun the failed CI checks on the menu page?"), q("Shall I rerun the failed CI checks on the menu page now?"))).toBe(true);
  });
});

describe("ownQuestions", () => {
  it("leaves out what a reported task asks itself", () => {
    const asked = run("", { status: "needs_you", questions: ["Shall I publish the summer menu page tonight?"] }, { run_id: "r2", task_id: "t2" });
    const chat = run("", { status: "needs_you", questions: ["Shall I publish the summer menu page?", "What should the next page be about?"] },
      { reported: [{ task_id: "t2", run_id: "r2", followed: false }] } as Partial<Run>);
    const s = host([task(), task({ task_id: "t2", current_run: "r2" })], [chat, asked]);
    expect(ownQuestions(s, chat).map((x) => x.ask)).toEqual(["What should the next page be about?"]);
    expect(ownQuestions(host([task()], [chat]), chat)).toHaveLength(2);
  });
});

describe("taskStand", () => {
  const stand = (t: Task, ...runs: Run[]) => taskStand(host([t], runs), t);

  it("leads with the question a turn ended on, until something follows it", () => {
    const asks = run("It’s ready.", { status: "needs_you", questions: ["The page is ready. Shall I publish it?", "Who should know?"] });
    expect(stand(task(), asks)).toEqual({ kind: "asks", text: "Shall I publish it?", more: 1 });
    expect(asksYou(task(), asks)).toBe(true);
    expect(asksYou(task({ state: "working", current_run: "r2" }), asks)).toBe(false);
    expect(asksYou(task({ state: "archived" }), asks)).toBe(false);
  });

  it("counts the suggestions still open, as its chat does", () => {
    const work = ["Copy the settings", "Remove the old store", "Check the tablet", "Tell the shop"].map((title) => ({ title, brief: title, mode: "work" as const }));
    const chat = task({ conversation: true } as Partial<Task>);
    const turn = run("I looked at the settings.", { status: "needs_you", new_work: work });
    // The same state is read each time: only this phone knows the difference.
    const s = host([chat], [turn]), said = () => taskStand(s, chat);
    expect(said()).toMatchObject({ kind: "asks", text: "Suggests 4 tasks: “Copy the settings” and 3 more" });
    setAside([suggestionKey("r", 0)]);
    markSettled(suggestionKey("r", 1));
    expect(said()).toMatchObject({ kind: "asks", text: "Suggests 2 tasks: “Check the tablet” and 1 more" });
    markStarting([suggestionKey("r", 2)], true);
    expect(said()).toMatchObject({ kind: "asks", text: "Suggests a task: “Tell the shop”" });
    // With none left to choose it is what the turn came to.
    setAside([suggestionKey("r", 3)]);
    expect(said()).toMatchObject({ kind: "result", text: "I looked at the settings." });
  });

  it("says what a chat waits for once the task it reported goes on", () => {
    const ask = "Shall I publish the summer menu page?";
    const theirs = run("", { status: "needs_you", questions: [ask] }, { run_id: "r2", task_id: "t2" });
    const chat = run("The page is ready.", { status: "needs_you", questions: [ask] }, { reported: [{ task_id: "t2", run_id: "r2", followed: false }] } as Partial<Run>);
    const waiting = task({ task_id: "t2", current_run: "r2", title: "Summer menu" });
    expect(taskStand(host([task(), waiting], [chat, theirs]), task())).toMatchObject({ kind: "asks", text: ask });
    // Answered at the task, with the answer waiting for the project.
    const queues = { [waiting.project_id]: { items: [{ item_id: "q", task_id: "t2", position: 0, state: { state: "waiting" } }] } } as unknown as HostState["queues"];
    expect(taskStand({ ...host([task(), waiting], [chat, theirs]), queues }, task())).toMatchObject({ kind: "waits", text: "Your answer waits in Next up" });
    const going = { ...waiting, state: "working" as const, current_run: "r3" };
    const next = run("", {}, { run_id: "r3", task_id: "t2", state: "working", ended_at: null, outcome: null } as Partial<Run>);
    expect(taskStand(host([task(), going], [chat, theirs, next]), task())).toMatchObject({ kind: "waits", text: "Waiting for “Summer menu”" });
  });

  it("says the result, what is left, why it failed or when it goes on", () => {
    expect(stand(task(), run("The menu opens at once. It was slow."))).toEqual({ kind: "result", text: "The menu opens at once.", more: 0 });
    expect(stand(task(), run("Half done.", { status: "unfinished", remaining: ["Test it on a tablet", "Write the notes"] })))
      .toEqual({ kind: "left", text: "Left to do: Test it on a tablet", more: 1 });
    expect(stand(task({ state: "failed" }), run("", {}, { state: "failed" }))).toMatchObject({ kind: "failed", text: "It ended before it was done." });
    const wake = { at: now, reason: "CHECK-CI job 4", person_reason: "I’m waiting for the checks." };
    expect(stand(task({ wake } as Partial<Task>), run("Sent."))).toMatchObject({ kind: "waits", text: "I’m waiting for the checks." });
    // The agent's own reminder is never shown.
    expect(stand(task({ wake: { at: now, reason: "CHECK-CI job 4" } } as Partial<Task>), run("Sent."))?.text).not.toContain("CHECK-CI");
  });

  it("says what a running task does, only from the turn that is running", () => {
    const working = run("", {}, { state: "working", ended_at: null, outcome: null } as Partial<Run>);
    const at = (progress: Task["progress"]) => {
      const t = task({ state: "working", progress });
      return doingNow(host([t], [working]), t);
    };
    const steps = [{ text: "Read the code", state: "done" as const }, { text: "Fix the menu", state: "working" as const }, { text: "Test it", state: "pending" as const }];
    expect(at({ run_id: "r", at: now, saying: "I’m fixing the menu now. Then I’ll test it.", steps })).toBe("I’m fixing the menu now.");
    expect(at({ run_id: "r", at: now, steps })).toBe("Fix the menu");
    expect(at({ run_id: "older", at: now, steps })).toBeNull();
    // What the computer saw it do, only while it has said nothing itself.
    expect(at({ run_id: "r", at: now, doing: "Running the export tests", steps: [] })).toBe("Running the export tests");
    expect(at({ run_id: "r", at: now, saying: "I’m fixing the menu now.", doing: "Running the export tests", steps: [] })).toBe("I’m fixing the menu now.");
    expect(currentStep(steps)).toMatchObject({ at: 2, step: { text: "Fix the menu" }, next: { text: "Test it" } });
    expect(currentStep([steps[0]!])).toBeNull();
  });
});
