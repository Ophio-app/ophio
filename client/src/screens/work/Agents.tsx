// SPDX-License-Identifier: Apache-2.0
import { taskActivity, taskStatus } from "./taskActivity";
import { Bot } from "lucide-react";
import { shallowEqual, useHost, useUi, useLink } from "../../app/context";
import { ExternalMarkdown } from "../../app/Markdown";
import { StatusBadge, StatusMark } from "../../design/StatusMark";
import { Age } from "../../design/Age";
import { Empty, Section } from "../../design/ListRow";
import { CapabilityNote, Notice } from "../../design/Notice";
import { Button } from "../../design/Button";
import { Screen } from "../../shell/Screen";
import { isActiveTask, isTaskRunning, projectTasks } from "../../state/projection";
import type { Task } from "../../protocol/types";
import type { RouteProps } from "../types";
import {
  harnessLabel,
  latestRun,
  modelLabel,
  receiptHeadline,
  recentAgentTasks,
} from "./logic";
import {
  AttentionList,
  ConnectionNote,
  TaskPermissionNote,
  useOpenTask,
} from "./shared";
import { needsCount, needsYouIn, useNeeds } from "./needsYou";
import { QuestionsForYou } from "./QuestionsForYou";
import { StopTask } from "../control/StopTask";
import { AgentChildren, liveChild } from "./AgentChildren";
import { HelpersMark } from "./HelpersMark";
import { OutsideAgents } from "./OutsideAgents";
import { ReadinessCheck } from "./ReadinessCheck";
import "./work.css";
import "./agents.css";

export default function Agents(_: RouteProps<"agents">) {
  const projectId = useUi((s) => s.projectId);
  const unavailable = useHost(s => s.harnesses.filter(h => (h.integration === "managed") && h.capabilities.start_run.state !== "available"), shallowEqual);
  const hasCatalog = useHost(s => s.harnesses.some(h => h.integration === "managed"));
  const checkedAt = useHost(s => s.readiness?.checked_at);
  const recent = useHost((s) => projectId ? recentAgentTasks(projectTasks(s, projectId), s.runs) : [], shallowEqual);
  const tasks = useHost(
    (s) =>
      projectId
        ? projectTasks(s, projectId).filter(
            (t) =>
              Object.values(s.runs).some(r => r.task_id === t.task_id && r.children.some(liveChild)) ||
              (t.state !== "archived" &&
              ((t.state === "interrupted" && latestRun(t, s.runs)?.ended_at == null) || t.state === "reconciliation_required" ||
                !!latestRun(t, s.runs)?.outcome?.still_active.length ||
                (isActiveTask(t) && !!t.current_run))),
          )
        : [],
    shallowEqual,
  );
  const attentionCount = useNeeds(s => projectId ? needsCount(needsYouIn(s, projectId)) : 0);
  const finished = recent.filter(t => !tasks.some(active => active.task_id === t.task_id));
  return (
    <Screen title="Live agents" className="work-screen agents-screen">
      <ConnectionNote />
      <TaskPermissionNote />
      <Section title="Running or needs checking" action={attentionCount > 0 && <a className="agents-needs-link" href="#agents-needs">Needs you · {attentionCount}</a>}>
        {tasks.length ? (
          tasks.map((t) => <AgentTask key={t.task_id} task={t} />)
        ) : (
          <Empty icon={Bot} title="No active agents">
            Choose New task in Tasks to review and start one.
          </Empty>
        )}
      </Section>
      {projectId && attentionCount > 0 && (
        <Section title={`Needs you · ${attentionCount}`} id="agents-needs" className="agents-attention">
          <AttentionList projectId={projectId} quiet />
          <QuestionsForYou projectId={projectId} />
        </Section>
      )}
      {finished.length > 0 && <Section title="Recently finished">
        {finished.map((t) => <AgentTask key={t.task_id} task={t} recent />)}
      </Section>}
      {unavailable.length > 0 && <Section title="Agent readiness" action={<ReadinessCheck />}>
        {unavailable.map(h => <CapabilityNote key={h.kind} what={h.display_name} availability={h.capabilities.start_run} />)}
        {checkedAt != null && <p className="work-caption">Checked <Age at={checkedAt} suffix=" ago" /></p>}
      </Section>}
      {unavailable.length === 0 && <div className="agents-readiness-action">
        <ReadinessCheck label={hasCatalog ? "Check agent readiness" : "Check agent setup"} />
      </div>}
      <OutsideAgents />
    </Screen>
  );
}
function AgentTask({ task, recent = false }: { task: Task; recent?: boolean }) {
  const run = useHost((s) => latestRun(task, s.runs));
  const running = useHost((s) => isTaskRunning(s, task));
  const catalog = useHost((s) => s.harnesses);
  const status = useHost(s => taskStatus(task, run, s.control[task.target_id ?? ""]));
  const activity = useHost((s) => taskActivity(s, task));
  const open = useOpenTask();
  const online = useLink().state === "online";
  const harness = catalog.find((h) => h.kind === task.harness);
  const agent = harnessLabel(task.harness);
  const input = useHost((s) =>
    task.target_id ? s.control[task.target_id] : undefined,
  );
  const reported = activity?.at ?? task.updated_at;
  const at = recent ? run?.ended_at ?? reported : reported;
  // An agent’s activity is free text, even if it looks like a status label.
  const checking = task.state === "working" && task.checking;
  const detail = running && (activity?.text ?? (checking ? null : status));
  const active = running && !status && run?.state === "working" && task.state === "working";
  return (
    <article className="work-card work-stack">
      <h3 className="work-card-title">{task.title}</h3>
      <p className="work-muted">
        {!running ? <StatusBadge label={receiptHeadline(task, run)} />
          : checking && status ? <StatusBadge label={status} muted={!online} />
          : !detail ? <StatusMark kind="waiting" label="Waiting for a status from the agent" muted={!online} />
          : active ? <StatusMark kind="working" label="Working" muted={!online} /> : null}
        <HelpersMark task={task} run={run} muted={!online} />{" "}
        {agent} · {modelLabel(run, catalog, undefined, agent)} · {(!online && at === reported) && "last reported "}
        <Age at={at} suffix=" ago" />
        {!online && at !== reported && <> · last reported <Age at={reported} suffix=" ago" /></>}
      </p>
      {detail && <p>{detail}</p>}
      {recent && run?.outcome?.summary && <ExternalMarkdown className="work-muted" text={run.outcome.summary} />}
      {harness && harness.integration !== "managed" && (
        <Notice title="Observed only">The computer reports this agent’s activity. This connection does not manage its work or provide Stop.</Notice>
      )}
      {input?.input_state === "agent" && (
        <Notice title={online ? "Using this computer’s screen" : "Last seen using this computer’s screen"}>
          {online ? "It can move the pointer and type." : "The computer hasn’t said whether it still is."}
        </Notice>
      )}
      <AgentChildren task={task} />
      {harness && running && (
        <CapabilityNote
          what="Steering while running"
          availability={harness.capabilities.steer_running}
        />
      )}
      {harness && (
        <CapabilityNote
          what="Helper visibility"
          availability={harness.capabilities.child_agents}
        />
      )}
      <Button onClick={() => open(task)}>
        {isActiveTask(task) ? "Open in Chat" : "Open receipt"}
      </Button>
      {isActiveTask(task) &&
        (harness?.integration === "managed" &&
        harness.capabilities.interrupt.state === "available" ? (
          <StopTask task={task} />
        ) : (
          <Notice title="Stop unavailable">
            {harness
              ? "This agent is visible here, but this connection cannot stop it."
              : "The computer hasn’t reported this agent’s controls."}
          </Notice>
        ))}
    </article>
  );
}
