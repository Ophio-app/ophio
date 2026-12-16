// SPDX-License-Identifier: Apache-2.0
import { useCallback, useEffect, useId, useMemo, useState } from "react";
import { PRODUCT_NAME } from "../../brand";
import { useCommandControl } from "../../app/commandControl";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { Notice } from "../../design/Notice";
import { CHAT_REPORTS_FEATURE } from "../../host/requestPolicy";
import type { HostSession } from "../../host/session";
import type { AgentPreferences as Preferences, Command } from "../../protocol/types";

/** The computer's word that agents can be told not to ask questions. */
export const AGENT_PREFERENCES_FEATURE = "agent_preferences_v1";
export const REPEAT_OFFERS_FEATURE = "repeat_offers_v1";
type PreferenceCommand = Extract<Command, { command: "set_agent_preferences" | "set_repeat_offers" | "set_chat_reports" }>;
const cache = new WeakMap<HostSession, Preferences>();

function usePreferences() {
  const { session, profile } = useApp();
  const link = useLink();
  const supported = useHost((s) => s.capabilities?.features.includes(AGENT_PREFERENCES_FEATURE) ?? false);
  const [view, setView] = useState<Preferences | null>(cache.get(session) ?? null);
  const [error, setError] = useState<string | null>(null);
  const [revision, refresh] = useState(0);
  const reload = useCallback(() => refresh((n) => n + 1), []);
  useEffect(() => {
    let cancelled = false;
    setView(cache.get(session) ?? null);
    if (!supported || link.state !== "online") return;
    void session.query({ kind: "agent_preferences" }).then(({ view }) => {
      if (cancelled) return;
      cache.set(session, view); setView(view); setError(null);
    }).catch((e: unknown) => { if (!cancelled) setError(describeError(e, profile.name)); });
    return () => { cancelled = true; };
  }, [session, profile.name, link.state, supported, revision]);
  return { view, error, supported, reload };
}

/** Whether agents stop to ask, or make their best choice and say so. */
export function AgentPreferences() {
  const { session, profile } = useApp();
  const link = useLink();
  const admin = useHost((s) => s.grants?.admin ?? false);
  const { view, error, supported, reload } = usePreferences();
  const supportsRepeat = useHost((s) => s.capabilities?.features.includes(REPEAT_OFFERS_FEATURE) ?? false);
  const supportsChatReports = useHost((s) => s.capabilities?.features.includes(CHAT_REPORTS_FEATURE) ?? false);
  // These switches write the same record. Send one change at a time, using
  // the last saved revision when the refreshed view hasn't caught up yet.
  const writes = useMemo(() => ({ saved: 0, tail: null as Promise<void> | null }), [session]);
  const send = (command: PreferenceCommand, label: string) => {
    const write = async () => {
      const revision = Math.max(cache.get(session)?.revision ?? 0, writes.saved);
      try {
        await session.command(command, { label, expectedRevision: revision });
        writes.saved = revision + 1;
      } finally { reload(); }
    };
    const next = writes.tail ? writes.tail.then(write, write) : write();
    writes.tail = next;
    const clear = () => { if (writes.tail === next) writes.tail = null; };
    void next.then(clear, clear);
    return next;
  };
  const questions = useCommandControl({
    kind: "instant",
    value: view?.questions ?? true,
    describe: (e) => describeError(e, profile.name),
    send: (next, note) => send({ command: "set_agent_preferences", questions: next }, note.label),
  });
  const repeat = useCommandControl({
    kind: "instant",
    value: view?.repeat_offers ?? true,
    describe: (e) => describeError(e, profile.name),
    send: (next, note) => send({ command: "set_repeat_offers", on: next }, note.label),
  });
  const chatReports = useCommandControl({
    kind: "instant",
    value: view?.chat_reports ?? true,
    describe: (e) => describeError(e, profile.name),
    send: (next, note) => send({ command: "set_chat_reports", on: next }, note.label),
  });
  const hint = useId();
  const repeatHint = useId();
  const chatReportsHint = useId();
  if (!supported) return null;
  const online = link.state === "online";
  const change = (next: boolean) => questions.set(next, {
    label: next ? "Let agents ask questions" : "Ask agents not to ask questions",
    what: "whether agents ask you questions",
    said: next ? "Agents ask when something is unclear." : "Agents make their best choice and say what they chose.",
  });
  const changeRepeat = (next: boolean) => repeat.set(next, {
    label: next ? "Offer schedules for regular requests" : "Stop offering schedules for regular requests",
    what: "whether chats offer schedules for regular requests",
    said: next ? "Chats can offer a schedule for regular requests." : "Chats won’t offer a schedule for regular requests.",
  });
  const changeChatReports = (next: boolean) => chatReports.set(next, {
    label: next ? "Turn on reports in Chat" : "Turn off reports in Chat",
    what: "whether chats report on finished work",
    said: next ? "Chats will report on work they started when it finishes." : "Chats will show only a short update for each task.",
  });
  return <article className="settings-card settings-stack">
    <label className="settings-check"><input type="checkbox" checked={questions.value} aria-describedby={hint}
      disabled={!view || !admin || !online}
      onChange={(e) => change(e.target.checked)} />Agents can ask me questions</label>
    <p id={hint} className="settings-meta">{!questions.value
      ? "Agents make the best choice they can and say what they chose and why, so you can change it. They still stop to ask when a choice can’t be undone or only you can know the answer."
      : "Agents ask when something is unclear, on your phone and in a notification, and wait for your answer."}</p>
    {supportsRepeat && <>
      <label className="settings-check"><input type="checkbox" checked={repeat.value} aria-describedby={repeatHint}
        disabled={!view || !admin || !online}
        onChange={(e) => changeRepeat(e.target.checked)} />Offer to schedule what I ask for regularly</label>
      <p id={repeatHint} className="settings-meta">{repeat.value
        ? `When you ask for the same kind of thing on several Mondays, or most days, a chat can offer once to put it on a schedule. ${PRODUCT_NAME} compares only your own messages, on this computer.`
        : "Chats won’t offer to schedule what you ask for regularly. You can still ask a chat for a schedule yourself."}</p>
    </>}
    {supportsChatReports && <>
      <label className="settings-check"><input type="checkbox" checked={chatReports.value} aria-describedby={chatReportsHint}
        disabled={!view || !admin || !online}
        onChange={(e) => changeChatReports(e.target.checked)} />Report back in Chat when work finishes</label>
      <p id={chatReportsHint} className="settings-meta">{chatReports.value
        ? "When a task started from Chat shares pictures, videos or previews, they appear in that chat right away. Then the chat reports what happened and what needs your attention."
        : "Chats show only a short update for each task they start."}</p>
    </>}
    {!admin && <p className="settings-meta">This device needs the Manage access permission to change this.</p>}
    {!online && <Notice tone="unknown">Offline. Connect to change this.</Notice>}
    {error && <Notice tone="unknown">{error}</Notice>}
  </article>;
}
