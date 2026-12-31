// SPDX-License-Identifier: Apache-2.0
import { Orbit } from "lucide-react";
import { useApp, useHost } from "../../app/context";
import { Button } from "../../design/Button";
import { Section } from "../../design/ListRow";
import { Notice, availabilityText } from "../../design/Notice";
import { StatusMark } from "../../design/StatusMark";
import type { HarnessCapabilities } from "../../protocol/types";
import { Age } from "../../design/Age";
import { AgentPreferences } from "./AgentPreferences";
import { AgentUpdateLine, AgentUpdates, useAgentUpdateControl, type AgentUpdateControl } from "./AgentUpdates";
import { AGENT_UPDATE_POLICY_FEATURE } from "./useAgentUpdates";
import { SignedOut } from "./SignInAgain";
const CAPABILITY: Record<keyof HarnessCapabilities, string> = {
  start_run: "Start tasks",
  steer_running: "Take messages while it works",
  interrupt: "Stop partway through",
  native_approvals: "Ask you before acting",
  resume_session: "Continue an earlier task",
  child_agents: "Show its helper agents",
  computer_use_delegation: "Use the computer’s screen",
  model_selection: "Choose a model",
  effort_selection: "Choose effort",
  cancel_queued_message: "Take back a message not yet sent",
};
export function AgentsAndAccounts() {
  const policy = useHost((s) => s.capabilities?.features.includes(AGENT_UPDATE_POLICY_FEATURE) ?? false);
  return policy ? <WithUpdates /> : <Agents control={null} />;
}

/** Each agent's update line goes in its own card, sharing one state with
 * the update setting above them. */
function WithUpdates() {
  return <Agents control={useAgentUpdateControl()} />;
}

function Agents({ control }: { control: AgentUpdateControl | null }) {
  const { ui } = useApp();
  const harnesses = useHost((s) => s.harnesses);
  const accounts = () => ui.push({ screen: "accounts" });
  return (
    <>
    <Section title="Agent apps" id="settings-agents">
      <div className="settings-stack">
        <AgentPreferences />
        {control ? <AgentUpdates control={control} inCards={harnesses.filter((h) => h.integration !== "not_integrated").map((h) => h.kind)} /> : <AgentUpdates />}
        {!harnesses.length && (
          <Notice tone="unknown">
            The computer hasn’t reported its agents yet.
          </Notice>
        )}
        {harnesses.map((h) => {
          const installed = availabilityText(h.installed);
          const integrated = h.integration !== "not_integrated";
          const identity = h.account.state === "signed_in" ? [h.account.account_label, h.account.plan].filter(Boolean).join(" · ") : "";
          return (
            <article className="settings-card" key={h.kind}>
              <div className="settings-agent-heading">
                <h3>{h.kind === "antigravity" && <Orbit className="settings-agent-mark" aria-hidden="true" />}{h.display_name}</h3>
                {integrated && installed.ok && <StatusMark kind="done" label="Installed" />}
                {integrated && h.account.state === "signed_in" && <StatusMark kind="signedIn" label="Signed in" />}
              </div>
              <p className="settings-meta">
                {/* One the app can't use yet says so once, in the line below. */}
                {[
                  h.native_version ? `Version ${h.native_version}` : "Version unknown",
                  h.integration === "managed" ? "Full control" : h.integration === "terminal_only" ? "Terminal only" : null,
                ].filter(Boolean).join(" · ")}
              </p>
              {integrated && !installed.ok && <p>{installed.label} · {installed.detail}</p>}
              {h.integration === "terminal_only" && (
                <p className="settings-meta">
                  Use this agent in a terminal. Task controls, approvals and
                  progress aren’t connected to the app.
                </p>
              )}
              {h.integration === "not_integrated" && (
                <p className="settings-meta">
                  {h.installed.state === "available" ? "Installed, not supported by this version of the app yet." : "Not found on this computer."}
                </p>
              )}
              {!integrated ? null : h.account.state === "signed_in" ? (
                identity && <p>{identity}</p>
              ) : h.account.state === "signed_out" ? (
                <SignedOut harness={h.kind} fallback={
                  <Notice tone="warn" action={<Button size="sm" onClick={accounts}>Open Accounts</Button>} title="Signed out">
                    {h.account.remedy}
                  </Notice>
                } />
              ) : (
                <Notice tone="unknown" action={<Button size="sm" onClick={accounts}>Open Accounts</Button>} title="Account state unknown">
                  {h.account.reason}
                </Notice>
              )}
              {control && h.integration !== "not_integrated" && <AgentUpdateLine control={control} harness={h.kind} shownVersion={h.native_version} />}
              {h.catalog && <p className="settings-meta">{"Model list checked "}<Age at={h.catalog.checked_at} suffix=" ago" /></p>}
              {h.integration !== "not_integrated" && <details>
                <summary>Models, and what works from the phone<span className="visually-hidden"> for {h.display_name}</span></summary>
                {h.models.length ? <ul className="model-catalog">{h.models.map((m) => <li key={m.id}>
                  <strong>{m.label}</strong>{m.is_default ? " · Default" : ""}
                  <p>{m.details?.efforts.length ? `Effort: ${m.details.efforts.map((e) => e.label).join(" · ")}` : "No effort choices"}</p>
                </li>)}</ul> : <p className="settings-meta">The computer hasn’t listed this agent’s models.</p>}
                <ul className="settings-capabilities">
                  {(
                    Object.keys(CAPABILITY) as (keyof HarnessCapabilities)[]
                  ).map((key) => {
                    const a = availabilityText(h.capabilities[key] ?? { state: "unsupported", reason: "Not reported by this computer" });
                    return (
                      <li key={key}>
                        <strong>{CAPABILITY[key]}{a.ok && <> <StatusMark kind="done" label={a.label} /></>}</strong>
                        {!a.ok && <span>
                          {a.label}
                          {a.detail ? ` · ${a.detail}` : ""}
                        </span>}
                      </li>
                    );
                  })}
                </ul>
              </details>}
            </article>
          );
        })}
      </div>
    </Section>
    </>
  );
}
