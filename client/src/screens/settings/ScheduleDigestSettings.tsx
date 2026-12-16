// SPDX-License-Identifier: Apache-2.0
import { useEffect, useState } from "react";
import { describeError, useApp, useHost, useLink } from "../../app/context";
import { useScheduleDigestSupported } from "../../app/scheduleDigest";
import { useSchedules } from "../../app/schedules";
import { Button } from "../../design/Button";
import { TextField } from "../../design/Field";
import { ListRow, Section } from "../../design/ListRow";
import { Notice } from "../../design/Notice";
import { toast } from "../../design/Toast";
import { commandResult } from "../../host/commandResult";
import type { ScheduleDigestSettings } from "../../protocol/types";

function clock(minute: number): string {
  return [Math.floor(minute / 60), minute % 60].map(n => String(n).padStart(2, "0")).join(":");
}

function minutes(time: string): number | undefined {
  if (!/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(time)) return undefined;
  return Number(time.slice(0, 2)) * 60 + Number(time.slice(3));
}

export function ScheduleDigestSettingsPage() {
  const { profile, session } = useApp();
  const supported = useScheduleDigestSupported();
  const allowed = useHost(s => s.grants?.view === true);
  const canEdit = useHost(s => s.grants?.tasks === true || s.grants?.admin === true);
  const online = useLink().state === "online";
  const [attempt, retry] = useState(0);
  // The last settings read stay with a failed read again, so the form, and
  // what was typed in it, stays on screen beside the error.
  const [read, setRead] = useState<{ settings?: ScheduleDigestSettings; error?: string }>();

  useEffect(() => {
    if (!online || !supported || !allowed) return;
    let current = true;
    // Settings already on screen stay while they are read again after a
    // reconnect, so edits not yet saved aren't lost; only an error is cleared.
    setRead(r => r?.settings ? { settings: r.settings } : undefined);
    void session.query({ kind: "schedule_digest_settings" }).then(
      ({ settings }) => { if (current) setRead({ settings }); },
      (error: unknown) => { if (current) setRead(r => ({ settings: r?.settings, error: describeError(error, profile.name) })); },
    );
    return () => { current = false; };
  }, [session, profile.name, online, supported, allowed, attempt]);

  const form = read?.settings;
  // The form keeps one place in the tree, so a dropped connection disables it
  // rather than unmounting it and losing what was typed.
  return <Section title="Morning schedule digest" id="settings-schedule-digest">
    {!online ? <Notice tone="unknown" report={false}>Connect to this computer to change its schedule digest.</Notice>
      : !supported ? <Notice report={false}>Update Øphio on this computer to use the schedule digest.</Notice>
      : !allowed ? <Notice tone="warn" report={false}>This phone needs View permission to see these settings.</Notice>
      : !read ? <p className="settings-meta" role="status">Reading digest settings…</p>
      : read.error ? <Notice tone="warn" report={false} action={<Button size="sm" onClick={() => retry(n => n + 1)}>Try again</Button>}>{read.error}</Notice>
      : null}
    {form && supported && allowed && <DigestForm initial={form} canEdit={canEdit} online={online} />}
  </Section>;
}

function DigestForm({ initial, canEdit, online }: { initial: ScheduleDigestSettings; canEdit: boolean; online: boolean }) {
  const { profile, session } = useApp();
  const zone = useSchedules().view?.time_zone;
  const [saved, setSaved] = useState(initial);
  const [enabled, setEnabled] = useState(initial.enabled);
  const [start, setStart] = useState(() => clock(initial.start_minute));
  const [end, setEnd] = useState(() => clock(initial.end_minute));
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string>();
  const [taken, setTaken] = useState(initial);
  const startMinute = minutes(start), endMinute = minutes(end);
  if (initial !== taken) {
    // Settings read again, perhaps changed from another phone: they become
    // what is saved, and each field not being edited shows them.
    setTaken(initial);
    setSaved(initial);
    if (enabled === saved.enabled) setEnabled(initial.enabled);
    if (startMinute === saved.start_minute) setStart(clock(initial.start_minute));
    if (endMinute === saved.end_minute) setEnd(clock(initial.end_minute));
  }
  const timeError = startMinute === undefined || endMinute === undefined ? "Enter a start time and a delivery time."
    : startMinute === endMinute ? "Start and delivery times must be different." : null;
  const changed = enabled !== saved.enabled || startMinute !== saved.start_minute || endMinute !== saved.end_minute;
  const editable = canEdit && online && !saving;

  const save = async () => {
    if (!editable || !changed || timeError || startMinute === undefined || endMinute === undefined) return;
    setSaving(true);
    setError(undefined);
    const settings = { enabled, start_minute: startMinute, end_minute: endMinute };
    try {
      const receipt = await session.command({ command: "set_schedule_digest_settings", settings }, { label: "Save schedule digest settings" });
      await commandResult(session, receipt);
      setSaved(settings);
      toast("Morning schedule digest settings saved.");
    } catch (error) {
      setError(describeError(error, profile.name));
    } finally {
      setSaving(false);
    }
  };

  return <div className="settings-card settings-stack">
    <p className="settings-meta">Group scheduled results from the quiet window into one notification at delivery time. The window uses <bdi>{profile.name}</bdi>’s clock{zone ? <> ({zone})</> : null} and applies to every phone paired with this computer. The alert is silent by default. You can change how it appears on this phone under Notifications.</p>
    {!canEdit && <p className="settings-meta">This phone needs Tasks or Manage access permission to change these settings.</p>}
    <div className="group"><ListRow title="Group results into a morning digest" ticked={enabled} disabled={!editable}
      onClick={() => { setEnabled(!enabled); setError(undefined); }} /></div>
    <TextField type="time" label="Start of quiet window" value={start} disabled={!editable} onChange={value => { setStart(value); setError(undefined); }} />
    <TextField type="time" label="Digest delivery time" value={end} disabled={!editable} onChange={value => { setEnd(value); setError(undefined); }} error={timeError} />
    {error && <Notice tone="warn" report={false}>{error}</Notice>}
    <Button disabled={!editable || !changed || !!timeError} onClick={() => void save()}>{saving ? "Saving…" : "Save digest settings"}</Button>
  </div>;
}
