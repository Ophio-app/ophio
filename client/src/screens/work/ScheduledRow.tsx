// SPDX-License-Identifier: Apache-2.0
import { CalendarClock } from "lucide-react";
import { useApp } from "../../app/context";
import { scheduleTime, useSchedules } from "../../app/schedules";
import { ListRow } from "../../design/ListRow";

export function ScheduledRow() {
  const { ui } = useApp();
  const { view, supported, allowed, online, error } = useSchedules();
  if (!supported || !allowed) return null;
  const count = view?.schedules.length ?? 0;
  const next = view?.schedules.find((s) => !s.paused && s.next_run_at !== undefined)?.next_run_at;
  const subtitle = !view ? (error || !online ? "See schedules when the computer answers" : "Checking with the computer…")
    : count === 0 ? "None yet"
    : `${count} ${count === 1 ? "schedule" : "schedules"} · ${next !== undefined ? `Next run ${scheduleTime(next, view.time_zone)}`
      : view.schedules.every((s) => s.paused) ? "Paused" : "No next run set yet"}`;
  return <ListRow icon={CalendarClock} title="Scheduled" ariaLabel="Scheduled" subtitle={subtitle} chevron onClick={() => ui.push({ screen: "schedules" })} />;
}
