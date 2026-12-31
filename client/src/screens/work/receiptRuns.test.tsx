// SPDX-License-Identifier: Apache-2.0
import { showFull } from "../../dev/sim/showFull";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AppProvider, type App } from "../../app/context";
import { UiStore, type Route } from "../../app/ui";
import { createSimPlatform } from "../../dev/sim/platform";
import { workIds } from "../../dev/sim/work";
import { ids } from "../../dev/sim/scenario";
import { HostSession } from "../../host/session";
import { RouteProvider } from "../../shell/Screen";
import { unresolvedAttention as openAttention } from "../../state/projection";
import Receipt from "./Receipt";
import { taskMatches } from "./logic";
import * as pictures from "./pictures";
import * as history from "./receiptRequests";
import type { AnnotationBundle, TimelineItem } from "../../protocol/types";

let app: App;
beforeEach(async () => {
  localStorage.clear(); vi.useFakeTimers();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const platform = createSimPlatform();
  const profile = (await platform.profiles())[0]!;
  const session = new HostSession(profile.profileId, platform.control(profile.profileId));
  app = { platform, profile, session, profiles: [profile], ui: new UiStore(profile.profileId), switchTo() {}, pairAnother() {}, async rename() {}, async forget() {} };
  session.start(); await vi.advanceTimersByTimeAsync(900);
});
afterEach(() => { cleanup(); app.session.stop(); window.__sim?.host.dispose(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); });
const tick = async (ms = 250) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };
function view(child: React.ReactNode, route: Route = { screen: "talk" }) {
  return render(<AppProvider app={app}><RouteProvider value={{ tab: "talk", depth: 1, active: true, route }}>{child}</RouteProvider></AppProvider>);
}
it("opens with the result and files instead of requests, logs and run details", async () => {
  const host = window.__sim!.host;
  host.emit({ type: "timeline_appended", task_id: workIds.receipt, item: { seq: host.seq + 1, at: Date.now(), run_id: workIds.run,
    item: { kind: "user_message", text: "Please adjust checkout.", bundle: null, delivery: "native_delivered" } } });
  const route = { screen: "receipt", taskId: workIds.receipt } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  const toggle = screen.getByRole("switch", { name: "Summary mode for tasks" });
  const result = app.session.state.get().runs[workIds.run]!.outcome!;
  const details = ["Please adjust checkout.", "Your messages in this run", "Steps", "Checks", "Run details", "9 steps failed along the way", "npm run test:keyboard"];
  expect(toggle.getAttribute("aria-checked")).toBe("true");
  expect(screen.getByText(result.summary!)).toBeTruthy();
  expect(screen.getByText("src/checkout.css")).toBeTruthy();
  expect(screen.getByText("“Keyboard navigation” failed.")).toBeTruthy();
  for (const label of details) expect(screen.queryByText(label)).toBeNull();
  showFull();
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  for (const label of details) expect(screen.getAllByText(label).length).toBeGreaterThan(0);
  fireEvent.click(toggle);
  expect(screen.queryByText("Steps")).toBeNull();
  expect(screen.getByText(result.summary!)).toBeTruthy();
});

it("shows a failed run’s unconfirmed item once while keeping separate work still running", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === workIds.run)!;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const warning = "The copy was not verified.";
  const active = "A separate check is still running.";
  host.emit({ type: "run_upserted", run: { ...run, state: "failed", outcome: { ...run.outcome!, unknowns: [warning], still_active: [active] } } });
  host.emit({ type: "task_upserted", task: { ...task, state: "failed", revision: task.revision + 1 } });
  const route = { screen: "receipt", taskId: workIds.receipt } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  const check = () => {
    expect(screen.getAllByText(warning)).toHaveLength(1);
    expect(within(screen.getByRole("region", { name: "Didn’t finish" })).getByText(warning)).toBeTruthy();
    expect(screen.getByText(active)).toBeTruthy();
  };
  check();
  showFull();
  check();
});

it("keeps the receipt history in place across clock ticks and Summary changes", async () => {
  const requests = vi.spyOn(history, "receiptRequests");
  const route = { screen: "receipt", taskId: workIds.receipt } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(requests).toHaveBeenCalled();
  requests.mockClear();
  await tick(1100);
  showFull();
  expect(screen.getByText("Elapsed time")).toBeTruthy();
  await tick(1100);
  expect(requests).not.toHaveBeenCalled();
});

it("allows a manual retry after automatic history loading fails, not a duplicate read while it is busy", async () => {
  const taskId = workIds.receipt;
  const load = app.session.loadTimeline.bind(app.session);
  let olderReads = 0;
  vi.spyOn(app.session, "loadTimeline").mockImplementation(async (id, older) => {
    if (id !== taskId) return load(id, older);
    if (older) {
      olderReads++;
      await new Promise(resolve => setTimeout(resolve, 1200));
      if (olderReads === 1) throw new Error("Earlier messages unavailable");
    } else await load(id);
    app.session.state.set(s => ({ ...s, timelines: { ...s.timelines, [id]: { ...s.timelines[id]!, hasMore: !older } } }));
  });
  const route = { screen: "receipt", taskId } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  const pending = () => screen.getByRole<HTMLButtonElement>("button", { name: "Loading earlier messages…" });
  expect(pending().disabled).toBe(true);
  fireEvent.click(pending());
  expect(olderReads).toBe(1);
  await tick(1500);
  fireEvent.click(screen.getByRole("button", { name: "Load earlier messages" }));
  expect(pending().disabled).toBe(true);
  await tick(1500);
  expect(olderReads).toBe(2);
  expect(screen.queryByRole("button", { name: /Load(ing)? earlier messages/ })).toBeNull();
});

it.each(["question", "command"] as const)("answers the pending %s from the receipt without opening the conversation", async kind => {
  const host = window.__sim!.host;
  const ask = host.approvals.find(a => a.approval_id === ids.aTest)!;
  const approval = kind === "question" ? { ...ask, kind, title: "Which tab?", detail: "Choose a tab.", detail_lines: undefined, facts: undefined, headline: undefined, questions: undefined, raw_request: null } : ask;
  host.approvals = host.approvals.map(a => a === ask ? approval : a);
  host.emit({ type: "approval_upserted", approval });
  const route = { screen: "receipt", taskId: ask.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(500);
  expect(screen.queryByText("Steps")).toBeNull();
  expect(screen.queryByText("Open the conversation")).toBeNull();
  const send = vi.spyOn(app.session, "command");
  if (kind === "question") {
    expect(screen.getByText("Which tab?")).toBeTruthy();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Account" } });
    fireEvent.click(screen.getByRole("button", { name: "Send answer" }));
  } else {
    expect(screen.getByRole("button", { name: "Allow" })).toBeTruthy();
    expect(screen.getAllByText("printf fixture").some(line => !line.closest("details:not([open])"))).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "Reject" }));
  }
  await tick(700);
  expect(send.mock.calls[0]?.[0]).toEqual({ command: "resolve_approval", approval_id: ask.approval_id,
    decision: kind === "question" ? { decision: "answer", text: "Account" } : { decision: "deny", reason: null } });
  expect(screen.queryByRole("button", { name: "Reject" })).toBeNull();
});

it("opens a reply field for the current question and expands lengthy results in place", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === workIds.run)!;
  const question = "Should I keep the new button?";
  const summary = `I fixed the heading.\n\n${"I checked all the screen sizes. ".repeat(80)}\n\n${question}`;
  const report = { status: "needs_you" as const, questions: [question], remaining: [], new_work: [] };
  host.emit({ type: "run_upserted", run: { ...run, outcome: { ...run.outcome!, summary, report } } });
  const route = { screen: "receipt", taskId: workIds.receipt } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  const ask = screen.getByText(question);
  expect(ask.compareDocumentPosition(screen.getByText("I fixed the heading.")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(screen.queryByText(/I checked all the screen sizes/)).toBeNull();
  const field = screen.getByRole("textbox");
  fireEvent.change(field, { target: { value: "Yes, keep it" } });
  fireEvent.click(screen.getByRole("button", { name: "Full reply" }));
  expect(screen.getByText(/I checked all the screen sizes/)).toBeTruthy();
  expect(screen.getByRole("textbox")).toHaveProperty("value", "Yes, keep it");
  expect(screen.queryByText("Steps")).toBeNull();
});

it("shows only the first three changed files until asked for the rest", async () => {
  const host = window.__sim!.host;
  const run = host.runs.find(r => r.run_id === workIds.run)!;
  const changed_files = Array.from({ length: 4 }, (_, i) => ({ ...run.outcome!.changed_files[0]!, path: `example-${i}.css` }));
  host.emit({ type: "run_upserted", run: { ...run, outcome: { ...run.outcome!, changed_files } } });
  const route = { screen: "receipt", taskId: workIds.receipt } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.getByText("example-2.css")).toBeTruthy();
  expect(screen.queryByText("example-3.css")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Show all 4 files" }));
  expect(screen.getByText("example-3.css")).toBeTruthy();
  expect(screen.queryByText("Steps")).toBeNull();
});

it("does not offer a pending decision without the approvals permission", async () => {
  window.__sim!.permissions({ approvals: false, admin: false });
  await tick(2500);
  const route = { screen: "receipt", taskId: ids.tFlaky } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.queryByRole("button", { name: "Allow" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Reject" })).toBeNull();
  expect(screen.getByRole("button", { name: "Open the conversation" })).toBeTruthy();
});

it("never substitutes the latest run’s approval or file list when a link is unavailable", async () => {
  const route = { screen: "receipt", taskId: ids.tFlaky, runId: "missing", section: "changes" } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.getByText("This run isn’t in the computer’s available records.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Allow" })).toBeNull();
  expect(screen.queryByText("Changed files")).toBeNull();
  expect(screen.queryByText("Continue this task")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /^Choose a run:/ }));
  fireEvent.click(screen.getByRole("button", { name: /, latest$/ }));
  expect(screen.getByRole("button", { name: "Allow" })).toBeTruthy();
});

it("shows only the requested run’s files and media on a link to earlier changes, never the latest decision", async () => {
  const host = window.__sim!.host;
  const live = host.runs.find(r => r.run_id === ids.rFlaky)!;
  const old = host.runs.find(r => r.run_id === workIds.run)!;
  const earlier = { ...old, run_id: "past", task_id: live.task_id, admitted_at: live.admitted_at - 120_000, ended_at: live.admitted_at - 60_000 };
  host.runs.push(earlier);
  host.emit({ type: "run_upserted", run: earlier });
  const addVideo = (runId: string, path: string) => host.emit({ type: "timeline_appended", task_id: live.task_id, item: {
    seq: host.seq + 1, at: Date.now(), run_id: runId, item: { kind: "shown", shown: { what: "media", artifact_id: path, media_type: "video/mp4", path, caption: null, invite: null } },
  } });
  addVideo(earlier.run_id, "earlier.mp4");
  addVideo(live.run_id, "latest.mp4");
  const route = { screen: "receipt", taskId: live.task_id, runId: earlier.run_id, section: "changes" } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.getByText(/Earlier run/)).toBeTruthy();
  expect(screen.getByText("src/checkout.css")).toBeTruthy();
  expect(screen.getByRole("button", { name: /Watch .*earlier\.mp4/ })).toBeTruthy();
  expect(screen.queryByText(/latest\.mp4/)).toBeNull();
  expect(screen.queryByRole("button", { name: "Allow" })).toBeNull();
  expect(screen.queryByText("Steps")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /^Choose a run:/ }));
  fireEvent.click(screen.getByRole("button", { name: /, latest$/ }));
  expect(screen.getByRole("button", { name: "Allow" })).toBeTruthy();
  expect(screen.queryByText("src/checkout.css")).toBeNull();
  expect(screen.queryByText(/earlier\.mp4/)).toBeNull();
});

it("keeps earlier receipts reachable and settles every completion for the task on open", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const first = host.runs.find(r => r.task_id === task.task_id)!;
  const second = { ...first, run_id: "second-run", admitted_at: first.admitted_at + 60_000, state: "failed" as const,
    outcome: { ...first.outcome!, summary: "Second run result" } };
  host.runs.push(second);
  host.emit({ type: "run_upserted", run: second });
  host.emit({ type: "task_upserted", task: { ...task, current_run: second.run_id, state: "failed" } });
  for (let i = 0; i < 12; i++) {
    const item = { attention_id: `finish-${i}`, task_id: task.task_id, run_id: first.run_id, kind: "completed" as const, title: "Task finished", body: null, priority: 1, created_at: Date.now() + i, resolved_at: null, approval_id: null };
    host.attention.push(item); host.emit({ type: "attention_upserted", item });
  }
  expect(openAttention(app.session.state.get()).filter(a => a.task_id === task.task_id && a.kind === "completed")).toHaveLength(1);
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  expect(screen.getByText("Second run result")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Choose a run: showing Run 2,/ }));
  expect(screen.getAllByRole("button", { name: /^Run 2, .*, latest$/ })).toHaveLength(1);
  expect(screen.queryByRole("button", { name: /^Latest run ·/ })).toBeNull();
  // Run 1 was recorded without its mode and is no longer current, so no mode is claimed for it.
  fireEvent.click(screen.getByRole("button", { name: /^Run 1, Finished, started / }));
  expect(screen.queryByText("Second run result")).toBeNull();
  expect(screen.getByText(first.outcome!.summary!)).toBeTruthy();
  expect(document.querySelector(".work-receipt-state")?.textContent).toContain("Finished");
  await tick(900);
  expect(openAttention(app.session.state.get()).filter(a => a.task_id === task.task_id && a.kind === "completed")).toHaveLength(0);
});

it("finds removed queue work in Archived with its original request and attachment", async () => {
  await tick(900);
  const host = window.__sim!.host;
  const bundle: AnnotationBundle = { bundle_id: "queued-attachment", revision: 1, marks: [], comments: [], steps: [], general_note: null, speech: null,
    sources: [{ key: "S1", artifact_id: "original-picture", sha256: "0".repeat(64), media_type: "image/png", width: 390, height: 200,
      origin: { kind: "phone_import", original_name: "empty-states.png" }, captured_at: Date.now(), derived_from: null, derivation: null }] };
  const original = { taskId: workIds.waiting, bundle };
  host.emit({ type: "timeline_appended", task_id: original.taskId, item: { seq: host.seq + 1, at: Date.now(), run_id: null,
    item: { kind: "user_message", text: "Polish the empty states shown in this screenshot.", bundle, delivery: "host_accepted" } } });
  const removing = app.session.command({ command: "queue_remove", item_id: workIds.qWaiting }, { label: "Remove", expectedRevision: host.queue.revision });
  await tick(); await removing;
  const removed = app.session.state.get().tasks[original.taskId]!;
  expect(removed.state).toBe("archived");
  expect(taskMatches(removed, "Polish empty states")).toBe(true);
  const route = { screen: "receipt", taskId: original.taskId } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  expect(screen.getByText("Polish the empty states shown in this screenshot.")).toBeTruthy();
  const request = app.session.state.get().timelines[original.taskId]?.items.find(i => i.item.kind === "user_message" && i.item.bundle?.bundle_id === bundle.bundle_id);
  expect(request?.item.kind === "user_message" && request.item.bundle).toEqual(original.bundle);
  expect(screen.getByRole("button", { name: "Open conversation and attachments" })).toBeTruthy();
});

it("shows the computer's Stop receipt on the run it interrupted, not on earlier runs", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const first = host.runs.find(r => r.task_id === task.task_id)!;
  const second = { ...first, run_id: "stopped-run", admitted_at: first.admitted_at + 60_000, state: "interrupted" as const,
    outcome: { ...first.outcome!, summary: "Stopped run result" } };
  host.runs.push(second);
  host.emit({ type: "run_upserted", run: second });
  host.emit({ type: "task_upserted", task: { ...task, current_run: second.run_id, state: "interrupted" } });
  // The companion records task Stop in the run timeline.
  host.emit({ type: "timeline_appended", task_id: task.task_id, item: { seq: host.seq + 1, at: second.admitted_at + 5_000, run_id: second.run_id, item: { kind: "receipt", receipt: { kind: "stop_task", requested_at: second.admitted_at + 5_000,
    summary: "The agent confirmed Stop.", facts: [{ label: "Helpers", status: "unknown", detail: null }] } } } });
  await tick();
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  expect(screen.getByText("Stop receipt")).toBeTruthy();
  expect(screen.getByText("The agent confirmed Stop.")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: /^Choose a run: showing Run 2,/ }));
  fireEvent.click(screen.getByRole("button", { name: /^Run 1, / }));
  expect(screen.queryByText("Stop receipt")).toBeNull();
});

it("the Stop receipt says how far the run had got before Stop", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const first = host.runs.find(r => r.task_id === task.task_id)!;
  const second = { ...first, run_id: "stopped-run", admitted_at: first.admitted_at + 60_000, state: "interrupted" as const,
    outcome: { ...first.outcome!, summary: "Stopped run result" } };
  host.runs.push(second);
  host.emit({ type: "run_upserted", run: second });
  host.emit({ type: "task_upserted", task: { ...task, current_run: second.run_id, state: "interrupted" } });
  const append = (offset: number, item: TimelineItem["item"]) =>
    host.emit({ type: "timeline_appended", task_id: task.task_id, item: { seq: ++host.seq, at: second.admitted_at + offset, run_id: second.run_id, item } });
  append(1_000, { kind: "activity", key: "read-1", tool: "Read", summary: "Read", status: "running", detail: JSON.stringify({ file_path: "src/clock.rs" }) });
  append(1_500, { kind: "activity", key: "read-1", tool: "Read", summary: "Read finished", status: "succeeded", detail: "…" });
  append(2_000, { kind: "agent_message", text: "3 of 7 files read; checking src/retry.rs next.", partial: false });
  append(3_000, { kind: "activity", key: "read-2", tool: "Read", summary: "Read", status: "running", detail: JSON.stringify({ file_path: "src/retry.rs" }) });
  append(5_000, { kind: "receipt", receipt: { kind: "stop_task", requested_at: second.admitted_at + 5_000,
    summary: "The agent confirmed Stop.", facts: [{ label: "Helpers", status: "unknown", detail: null }] } });
  await tick();
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  const summary = screen.getByText("The agent confirmed Stop.").closest(".agent-stop-summary") as HTMLElement;
  expect(within(summary).getByText("The agent’s last message before Stop: “3 of 7 files read; checking src/retry.rs next.”")).toBeTruthy();
  expect(summary.textContent).toContain("1 step finished before Stop. Last step: Read src/retry.rs · did not finish");
});

it("stopping a retained helper from an earlier run does not attach its receipt to the latest run", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const first = host.runs.find(r => r.task_id === task.task_id)!;
  const second = { ...first, run_id: "newer-run", admitted_at: first.admitted_at + 60_000,
    outcome: { ...first.outcome!, summary: "Newer run result" } };
  host.runs.push(second);
  host.emit({ type: "run_upserted", run: second });
  host.emit({ type: "task_upserted", task: { ...task, current_run: second.run_id } });
  // Exact event-only shape emitted by services::children::stop_child for a
  // helper retained by `first`; the wire event has no run_id or child_id.
  host.emit({ type: "intervention_recorded", task_id: task.task_id, target_id: null,
    receipt: { kind: "stop_task", requested_at: second.admitted_at + 5_000,
      summary: "The helper has ended", facts: [{ label: "Child: earlier-run helper", status: "done", detail: "Stopped" }] } });
  await tick();
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900); // Let timeline hydration finish: this event never has a timeline row.
  expect(screen.getByText("Newer run result")).toBeTruthy();
  expect(screen.queryByText("earlier-run helper")).toBeNull();
});

it("reviewing a failure resolves its alert without changing the outcome", async () => {
  const host = window.__sim!.host;
  const item = host.attention.find(a => a.kind === "failure")!;
  const task = host.tasks.find(t => t.task_id === item.task_id)!;
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(host.attention.find(a => a.attention_id === item.attention_id)?.resolved_at).not.toBeNull();
  expect(host.tasks.find(t => t.task_id === task.task_id)?.state).toBe("failed");
});

it("keeps a human decision on its run after simulator reload", async () => {
  const task = window.__sim!.host.tasks.find(t => t.state === "reconciliation_required")!;
  const request = app.session.command({ command: "reconcile_task", task_id: task.task_id, resolution: "mark_completed" }, { label: "Mark completed", expectedRevision: task.revision });
  await tick(400); await request;
  window.__sim!.restart();
  await tick(1500);
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  expect(screen.getByText(/Marked completed by you ·.*not verified by the computer/)).toBeTruthy();
});

it("offers what to do next only once the run has ended", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const completed = host.runs.find(r => r.task_id === task.task_id)!;
  const run = { ...completed, run_id: "working-receipt-run", state: "working" as const, admitted_at: Date.now() - 60_000, ended_at: null, outcome: null };
  host.runs.push(run);
  host.emit({ type: "run_upserted", run });
  host.emit({ type: "task_upserted", task: { ...task, current_run: run.run_id, state: "working" } });

  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(1000);
  expect(document.querySelector(".receipt-outcome")).toBeNull();
  expect(screen.getByText(/This run is still working/)).toBeTruthy();
  showFull();
  expect(screen.getByText("Running · 1 min so far")).toBeTruthy();
  act(() => {
    host.emit({ type: "run_upserted", run: { ...run, state: "completed", ended_at: Date.now(), outcome: completed.outcome } });
    host.emit({ type: "task_upserted", task: { ...task, current_run: run.run_id } });
  });
  // The sim's finished run left a failed check, a helper running and an
  // unknown, so it is finished, not done, and Archive is not the lead.
  const outcome = screen.getByRole("region", { name: "Finished, needs a look" });
  expect(outcome.className).toContain("receipt-outcome--doubt");
  // Each is named, not counted.
  for (const said of [/^“Keyboard navigation” failed\.$/, /^Its helper “.*” is still working\.$/, /^Still running: Small-screen layout review\.$/, /^Not confirmed: Coupon field focus order/])
    expect(within(outcome).getByText(said)).toBeTruthy();
  expect(within(outcome).getByRole("button", { name: "Archive" }).className).not.toContain("btn--primary");
  for (const name of ["Archive", "Archive and start new"]) expect(within(outcome).getByRole("button", { name })).toBeTruthy();
  // Continuing is the button under the receipt, not a second one in the card.
  expect(within(outcome).queryByRole("button", { name: "Continue" })).toBeNull();
  expect(screen.getByRole("button", { name: "Continue this task" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Looks right" })).toBeNull();
});

it.each(["start_now", "queue", "continue"] as const)("keeps the annotated request for %s in its own run receipt", async path => {
  const { ids } = await import("../../dev/sim/scenario");
  const host = window.__sim!.host;
  const bundle: AnnotationBundle = { bundle_id: `request-${path}`, revision: 1, marks: [], sources: [],
    comments: [{ comment_id: "general", text: "Keep this general comment", mark_ids: [], origin: { kind: "typed" }, link_origins: [] }], steps: [],
    general_note: `Annotated ${path} request`, speech: null };
  const created = await host.command({ command_id: `create-${path}`, issued_at: Date.now(), expires_at: null, expected_revision: null,
    body: { command: "create_task", project_id: ids.pNotes, kind: "coding", mode: "ask", title: `Receipt ${path}`,
      prompt: "Original request", bundle: path === "continue" ? null : bundle, harness: "claude_code", model: null, effort: null, mission: null, target_id: null,
      placement: path === "queue" ? { mode: "queue", position: null, authorization: "ask_before_start" } : { mode: "start_now" } } });
  if (created.result?.kind !== "task_created") throw Error(JSON.stringify(created));
  const taskId = created.result.task_id;
  let previousRun: string | null = null;
  if (path === "queue") {
    const queue = host.talk.queue(ids.pNotes);
    queue.paused = false; host.talk.put(queue);
    const task = host.tasks.find(t => t.task_id === taskId)!;
    const result = await host.command({ command_id: "start-queued", issued_at: Date.now(), expires_at: null, expected_revision: queue.revision,
      body: { command: "queue_start", item_id: created.result.queue_item_id!, task_revision: task.revision } });
    expect(result.status).toBe("accepted");
  } else if (path === "continue") {
    await tick(30_000);
    const task = host.tasks.find(t => t.task_id === taskId)!;
    previousRun = task.current_run;
    const result = await host.command({ command_id: "continue-annotated", issued_at: Date.now(), expires_at: null, expected_revision: task.revision,
      body: { command: "resume_task", task_id: taskId, text: "Continuation request", bundle } });
    expect(result.status).toBe("accepted");
  }
  await tick(30_000);
  const route = { screen: "receipt", taskId } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  expect(screen.getByText(`Annotated ${path} request`)).toBeTruthy();
  expect(screen.getByText("Keep this general comment")).toBeTruthy();
  expect(screen.getByText(path === "continue" ? "Continuation request" : "Original request")).toBeTruthy();
  if (previousRun) {
    fireEvent.click(screen.getByRole("button", { name: /^Choose a run: showing / }));
    fireEvent.click(screen.getByRole("button", { name: /^Run 1, / }));
    expect(screen.queryByText(`Annotated ${path} request`)).toBeNull();
    expect(screen.getByText("Original request")).toBeTruthy();
  }
});

it("keeps non-delivery and preview origin, and restores the exact picture to a reviewed retry", async () => {
  const { annotationStore } = await import("../../state/annotations");
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const run = host.runs.find(r => r.run_id === task.current_run)!;
  const bundle: AnnotationBundle = { bundle_id: "undelivered-markup", revision: 3, marks: [{ mark_id: "mark", color: 0, created_at: 1000, source_key: "S1", label: "A", shape: { kind: "rect", rect: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 } }, deleted: false }],
    sources: [{ key: "S1", artifact_id: "original", sha256: "0".repeat(64), media_type: "image/png", width: 390, height: 200, captured_at: 1000, derived_from: null, derivation: null,
      origin: { kind: "preview_capture", capture_id: "capture", host_id: app.profile.hostId, computer_name: "studio", preview_id: "notes", preview_label: "Notes", captured_at: 1000 } }],
    comments: [], steps: [], general_note: null, speech: null };
  // Isolate this run from earlier fixture markup and its after pictures.
  host.journal.splice(0, host.journal.length, ...host.journal.filter(e => !(e.event.type === "timeline_appended" && e.event.task_id === task.task_id)));
  app.session.state.set(s => ({ ...s, timelines: { ...s.timelines, [task.task_id]: { loaded: false, hasMore: false, items: [] } } }));
  host.emit({ type: "run_upserted", run: { ...run, state: "interrupted" } });
  host.emit({ type: "timeline_appended", task_id: task.task_id, item: { seq: host.seq + 1, at: 1000, run_id: run.run_id,
    item: { kind: "user_message", text: "Check this exact picture", bundle, delivery: "failed" } } });
  const route = { screen: "receipt", taskId: task.task_id } as const;
  app.ui.selectTask(task.project_id, task.task_id); app.ui.push(route, "talk");
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.getByText("Not delivered · task stopped")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Put back in composer" })).toBeTruthy();
  expect(screen.queryByText(/Taken from the Notes preview/)).toBeNull();
  showFull();
  expect(screen.getByText(/Taken from the Notes preview on studio/).textContent).toContain(new Date(1000).toLocaleString());
  expect(document.querySelector(".receipt-request")?.textContent).not.toContain("No after picture");
  expect(screen.queryByRole("button", { name: "Not quite — A" })).toBeNull();
  const before = host.journal.length;
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Put back in composer" })));
  expect(host.journal).toHaveLength(before);
  expect(app.ui.route()).toEqual({ screen: "talk" });
  const draft = app.ui.draft(task.project_id, task.task_id)!;
  expect(draft.text).toBe("Check this exact picture");
  const markup = annotationStore(app.profile.profileId).get()[draft.annotationId!]!;
  expect(markup.sources[0]?.origin).toEqual(bundle.sources[0]!.origin);
  expect(markup.marks).toEqual(bundle.marks);
});

it("opens either side of a receipt's picture comparison in zoom", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const run = host.runs.find(r => r.run_id === task.current_run)!;
  const blob = new Blob([], { type: "image/png" });
  const sha256 = "0".repeat(64);
  const source = host.addArtifact(new Uint8Array(), "image/png", sha256, "Original", task.task_id);
  const bundle: AnnotationBundle = {
    bundle_id: "zoom-comparison", revision: 1,
    marks: [{ mark_id: "zoom-mark", color: 0, created_at: 1000, source_key: "S1", label: "Z",
      shape: { kind: "rect", rect: { x: 0.1, y: 0.1, w: 0.5, h: 0.5 } }, deleted: false }],
    sources: [{ key: "S1", artifact_id: source.artifact_id, sha256, media_type: "image/png", width: 390, height: 200,
      captured_at: 1000, derived_from: null, derivation: null, origin: { kind: "phone_import", original_name: "before.png" } }],
    comments: [], steps: [], general_note: null, speech: null,
  };
  const after = host.addArtifact(new Uint8Array(), "image/png", sha256, "Returned", task.task_id, undefined, [{
    task_id: task.task_id, run_id: run.run_id, role: "after",
    annotation: { bundle_id: bundle.bundle_id, revision: bundle.revision, mark_ids: ["zoom-mark"] },
  }]);
  vi.spyOn(pictures, "usePicture").mockImplementation(id => ({
    picture: id ? { url: `blob:${id}`, blob, sha256, width: 390, height: 200 } : undefined, retry() {},
  }));
  host.emit({ type: "timeline_appended", task_id: task.task_id, item: { seq: host.seq + 1, at: Date.now(), run_id: run.run_id,
    item: { kind: "user_message", text: "Compare this picture", bundle, delivery: "native_delivered" } } });
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);

  const openZoom = async (label: string, id: string) => {
    fireEvent.click(screen.getByRole("button", { name: `View picture: ${label}` }));
    const viewer = screen.getByRole("dialog", { name: label });
    expect(within(viewer).getByRole("img", { name: label }).getAttribute("src")).toBe(`blob:${id}`);
    fireEvent.click(within(viewer).getByRole("button", { name: `Download picture: ${label}.png` }));
    await tick();
    expect(within(viewer).getByText(`Saved to Downloads/${label}.png`)).toBeTruthy();
    fireEvent.click(within(viewer).getByRole("button", { name: /^close/i }));
    expect(screen.queryByRole("dialog", { name: label })).toBeNull();
  };
  expect(screen.getByRole("button", { name: "Not quite — Z" })).toBeTruthy();
  expect(screen.queryByText("Your messages in this run")).toBeNull();
  await openZoom("Returned picture for mark Z", after.artifact_id);
  const sides = screen.getByRole("radiogroup", { name: "Picture for Z" });
  fireEvent.click(within(sides).getByRole("radio", { name: "Before" }));
  await openZoom("Original picture for mark Z", source.artifact_id);
  expect(screen.getByRole("button", { name: "Not quite — Z" })).toBeTruthy();
});

it("a receipt says so when a run reported no steps, files or checks, and draws no empty group", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.failed)!;
  const run = host.runs.find(r => r.run_id === task.current_run)!;
  const bare = { ...run, outcome: { ...run.outcome!, changed_files: [], checks: [] } };
  host.runs.splice(host.runs.indexOf(run), 1, bare);
  host.emit({ type: "run_upserted", run: bare });
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  const section = (title: string) => screen.getByRole("heading", { name: title }).closest("section")!;
  expect(section("Steps").textContent).toContain("No steps reported.");
  expect(section("Changed files").textContent).toContain("No changed files reported.");
  expect(section("Checks").textContent).toContain("No checks reported.");
  for (const group of document.querySelectorAll(".work-screen .group")) expect(group.children.length).toBeGreaterThan(0);
});

it("a receipt shows a denied check as not run, with the reason, apart from one that failed", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.failed)!;
  const run = host.runs.find(r => r.run_id === task.current_run)!;
  const checks = [
    { name: "Check command", command: "npm test", status: "not_run" as const, detail: "Denied before it ran: Not on the shared runner", provenance: "native" as const },
    { name: "Check command", command: "npm run build", status: "failed" as const, detail: "Exit status 2", provenance: "native" as const, exit_code: 2 },
  ];
  const denied = { ...run, outcome: { ...run.outcome!, checks } };
  host.runs.splice(host.runs.indexOf(run), 1, denied);
  host.emit({ type: "run_upserted", run: denied });
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  const [notRun, failed] = [...document.querySelectorAll(".work-check-result")].map(c => c.textContent);
  expect(notRun).toContain("npm test");
  expect(notRun).toContain("Not run");
  expect(notRun).toContain("Denied before it ran: Not on the shared runner");
  expect(failed).toContain("Failed");
  expect(failed).toContain("Exit status 2");
});

it("a second tap after Mark completed lands on a confirmation, not on a verdict", async () => {
  const task = window.__sim!.host.tasks.find(t => t.state === "reconciliation_required")!;
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  const lastAction = () => document.querySelector<HTMLButtonElement>(".work-review button:last-of-type");
  expect(lastAction()?.textContent).toBe("Mark completed");
  fireEvent.click(lastAction()!);
  for (let waited = 0; screen.queryByRole("button", { name: "Mark completed" }) && waited < 2000; waited += 50) await tick(50);
  await tick(200);
  const second = lastAction();
  if (second) fireEvent.click(second);
  await tick();
  expect(Object.keys(localStorage).some(k => k.includes(".review."))).toBe(false);
  expect(document.querySelector(".work-review")?.textContent).toContain("Marked completed");

  await tick(2000);
  expect(screen.getByRole("region", { name: "Done" })).toBeTruthy();
  expect(document.querySelectorAll(".work-review")).toHaveLength(0);
});

it("after Mark failed the receipt offers what to fix and a retry", async () => {
  const task = window.__sim!.host.tasks.find(t => t.state === "reconciliation_required")!;
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  fireEvent.click(screen.getByRole("button", { name: "Mark failed" }));
  for (let waited = 0; screen.queryByRole("button", { name: "Mark failed" }) && waited < 2000; waited += 50) await tick(50);
  await tick(2200);
  expect(document.querySelector(".work-receipt-head")?.textContent).toContain("Marked failed");
  const outcome = screen.getByRole("region", { name: "Didn’t finish" });
  expect(within(outcome).getByText(/You marked it failed/)).toBeTruthy();
  expect(within(outcome).getByRole("button", { name: "Try again" }).className).toContain("btn--primary");
  expect(within(outcome).getByRole("button", { name: "Say what to fix" })).toBeTruthy();
  expect(within(outcome).queryByRole("button", { name: "Archive and start new" })).toBeNull();
});

it("what the run came to sits under the receipt's headline, and nothing is saved by reading it", async () => {
  const task = window.__sim!.host.tasks.find(t => t.task_id === workIds.receipt)!;
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  showFull();
  const outcome = document.querySelector(".receipt-outcome")!;
  expect(document.querySelector(".work-receipt-head")?.nextElementSibling).toBe(outcome);
  expect(!!(outcome.compareDocumentPosition(screen.getByRole("heading", { name: "Result" })) & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true);
  expect(screen.queryByRole("button", { name: "Looks right" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Not quite" })).toBeNull();
  expect(Object.keys(localStorage).filter(k => k.includes(".review."))).toHaveLength(0);
});

it("shows verification, follow-up, and collapsed check output on a receipt", async () => {
  const host = window.__sim!.host;
  const task = host.tasks.find(t => t.task_id === workIds.receipt)!;
  const run = host.runs.find(r => r.run_id === task.current_run)!;
  const updated = { ...run, follow_up: { run_id: "later", at: Date.now(), reason: "changed_files" as const },
    outcome: { ...run.outcome!, checks: [{ ...run.outcome!.checks[0]!, output: "Passed 3 tests\n", after_last_change: false }],
      verification: { status: "not_checked" as const, passed: 0, failed: 0, unknown: 0 } } };
  host.emit({ type: "run_upserted", run: updated });
  const route = { screen: "receipt", taskId: task.task_id } as const;
  view(<Receipt route={route} />, route);
  await tick(900);
  expect(screen.getByText("Not verified: no check ran after its last change.")).toBeTruthy();
  showFull();
  const checks = screen.getByRole("heading", { name: "Checks" }).closest("section")!;
  expect(within(checks).getByText("Not verified: no check ran after its last change.")).toBeTruthy();
  expect(within(checks).getByText("Ran before its last change")).toBeTruthy();
  const output = within(checks).getByText("Output").closest("details")!;
  expect(output.hasAttribute("open")).toBe(false);
  expect(output.querySelector("pre")?.textContent).toBe("Passed 3 tests\n");
  expect(document.querySelector(".work-receipt-head")?.textContent).toContain("Needed a follow-up: a later run changed files after this one finished.");
});
