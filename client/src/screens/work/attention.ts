// SPDX-License-Identifier: Apache-2.0
import type { HostState } from "../../state/projection";
import type { AttentionItem } from "../../protocol/types";
import { RUN_END } from "../talk/timeline";
import { latestRun, runMode } from "./logic";
import { needsYou } from "./needsYou";

/** A pull request the computer can't take further without the person. */
export const isPrNeed = (item: AttentionItem): boolean =>
  !!item.task_id && item.kind === "waiting_for_you" && item.topic === "pr_needs_you";
/** Why a task's pull request still waits for the person, if it does. Opening
 * the task puts its notice away; the pull request waits all the same. */
export const prNeed = (s: HostState, taskId: string): string | null => {
  const github = s.tasks[taskId]?.github;
  if (github?.stage !== "capped") return null;
  const last = Object.values(s.attention).filter((a) => a.task_id === taskId && isPrNeed(a)).sort((a, b) => b.created_at - a.created_at)[0];
  return last?.body ?? `Pull request${github.pr ? ` #${github.pr.number}` : ""} waits for you.`;
};
export const prsNeedYou = (n: number): string => `${n} pull ${n === 1 ? "request needs" : "requests need"} you`;

/** Group repeated task updates while retaining every distinct decision, and
 * one project's pull requests that need the person. */
export function attentionGroups(items: AttentionItem[], tasks: HostState["tasks"] = {}): AttentionItem[][] {
  const groups = new Map<string, AttentionItem[]>();
  for (const item of items) {
    const project = isPrNeed(item) ? tasks[item.task_id!]?.project_id : undefined;
    const key = project ? `pr/${project}` : item.task_id ? `${item.task_id}/${item.child_id ?? ""}/${item.kind}` : item.attention_id;
    const group = groups.get(key) ?? [];
    group.push(item);
    groups.set(key, group);
  }
  return [...groups.values()].map(group => group.sort((a, b) => b.created_at - a.created_at));
}

/** A result the task has since run past names both runs, so "Finished"
 * never stands beside a later run's different outcome. A Plan-mode run's
 * result is the plan it proposed. */
export function resultLabel(state: HostState, item: AttentionItem): string {
  const task = item.task_id ? state.tasks[item.task_id] : undefined;
  const plan = item.kind === "completed" && !!task && runMode(task, item.run_id ? state.runs[item.run_id] : undefined) === "plan";
  const outcome = item.kind === "completed" ? plan ? "Plan proposed" : "Finished" : "Failed";
  const latest = task && latestRun(task, state.runs);
  if (!task || !latest || !item.run_id || latest.run_id === item.run_id) return outcome;
  const runs = Object.values(state.runs).filter(r => r.task_id === task.task_id).sort((a, b) => a.admitted_at - b.admitted_at || a.run_id.localeCompare(b.run_id));
  const number = runs.findIndex(r => r.run_id === item.run_id) + 1;
  return `${number ? `Run ${number}` : "An earlier run"} ${plan ? "proposed a plan" : outcome.toLowerCase()} · run ${runs.length} ${RUN_END[latest.state].toLowerCase()}`;
}

type Waiting = "approval" | "question" | "check" | "other";

/** What the tab bar counts, by project, and what each comes to. */
export function projectAttention(state: HostState) {
  const byProject = new Map<string, Record<Waiting, number>>();
  const add = (id: string | undefined, what: Waiting) => {
    if (!id) return;
    const group = byProject.get(id) ?? { approval: 0, question: 0, check: 0, other: 0 };
    group[what]++;
    byProject.set(id, group);
  };
  const needs = needsYou(state);
  for (const a of needs.requests) add(state.tasks[a.task_id!]?.project_id, a.kind === "approval" || a.kind === "question" ? a.kind : a.kind === "reconciliation_required" ? "check" : "other");
  for (const a of needs.asks) add(a.task.project_id, "question");
  return Object.values(state.projects).flatMap((project) => {
    const group = byProject.get(project.project_id);
    if (!group) return [];
    const words = (n: number, one: string, more: string) => n ? [`${n} ${n === 1 ? one : more}`] : [];
    return [{
      project, count: group.approval + group.question + group.check + group.other,
      reason: [
        ...words(group.approval, "approval", "approvals"),
        ...words(group.question, "question", "questions"),
        ...words(group.check, "task to check", "tasks to check"),
        ...words(group.other, "waiting for you", "waiting for you"),
      ].join(" · "),
    }];
  });
}
