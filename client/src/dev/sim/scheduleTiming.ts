// SPDX-License-Identifier: Apache-2.0
import type { CronPreview } from "../../protocol/types";

// The simulated computer uses UTC, so previews don't depend on the phone's time zone.
export const SIM_SCHEDULE_ZONE = "UTC";
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = "JAN FEB MAR APR MAY JUN JUL AUG SEP OCT NOV DEC".split(" ");

/** End of the current quiet window on the simulator's UTC clock, if inside it. */
export function quietWindowEnd(start: number, end: number, now: number): number | undefined {
  const day = Math.floor(now / DAY) * DAY;
  const minute = Math.floor((now - day) / MINUTE);
  if (start < end) return start <= minute && minute < end ? day + end * MINUTE : undefined;
  if (minute >= start) return day + DAY + end * MINUTE;
  if (minute < end) return day + end * MINUTE;
  return undefined;
}

interface FieldSpec { label: string; min: number; max: number; names?: string[] }
const minute: FieldSpec = { label: "Minute", min: 0, max: 59 };
const hour: FieldSpec = { label: "Hour", min: 0, max: 23 };
const day: FieldSpec = { label: "Day of month", min: 1, max: 31 };
const month: FieldSpec = { label: "Month", min: 1, max: 12, names: MONTHS };
const weekday: FieldSpec = { label: "Day of week", min: 0, max: 7, names: DAYS.map(d => d.slice(0, 3).toUpperCase()) };

function field(text: string, { label, min, max, names }: FieldSpec): number[] {
  const value = (raw: string) => {
    const named = names?.indexOf(raw) ?? -1;
    const n = named >= 0 ? min + named : /^\d+$/.test(raw) ? Number(raw) : NaN;
    if (!(n >= min && n <= max)) throw new Error(`${label} must be from ${min} to ${max}; “${raw}” isn't in that range.`);
    return n;
  };
  const values = new Set<number>();
  for (const part of text.split(",")) {
    const [base = "", stepText, ...extra] = part.split("/");
    const step = stepText === undefined ? 1 : /^\d+$/.test(stepText) ? Number(stepText) : NaN;
    if (extra.length || !Number.isSafeInteger(step) || step < 1) throw new Error(`${label} needs a positive whole number as its step.`);
    const bounds = base.split("-");
    if (bounds.length > 2) throw new Error(`${label} ranges need a start and an end.`);
    const low = base === "*" ? min : value(bounds[0]!);
    const high = bounds.length === 2 ? value(bounds[1]!) : base === "*" || stepText !== undefined ? max : low;
    if (low > high) throw new Error(`${label} ranges must go from the smaller value to the larger one.`);
    for (let n = low; n <= high; n += step) values.add(n === 7 && label === weekday.label ? 0 : n);
  }
  return [...values].sort((a, b) => a - b);
}

const clock = (h: number, m: number) => `${h}:${String(m).padStart(2, "0")}`;
const ordinal = (d: number) => `${d}${d % 100 >= 11 && d % 100 <= 13 ? "th" : ["th", "st", "nd", "rd"][d % 10] ?? "th"}`;
const list = new Intl.ListFormat("en", { style: "long" });

export function schedulePreview(cron: string, now = Date.now()): CronPreview {
  try {
    cron = cron.trim();
    if (!cron) throw new Error("Write when it should run, such as 0 8 * * * for every day at 8:00.");
    if (cron.length > 120) throw new Error("That timing is too long.");
    const fields = cron.toUpperCase().split(/\s+/);
    if (fields.length !== 5 || cron.startsWith("@")) {
      throw new Error("Write five fields: minute, hour, day of month, month, day of week. For example, 0 8 * * *.");
    }
    const [m, h, domText, mo, dowText] = fields as [string, string, string, string, string];
    const dom = domText.replace(/^\?$/, "*");
    const dow = dowText.replace(/^\+/, "").replace(/^\?$/, "*");
    const minutes = field(m, minute), hours = field(h, hour), months = field(mo, month);
    const monthRules = dom.split(",").map(part => {
      if (part === "L") return (date: number, end: number) => date === end;
      if (/^\d+W$/.test(part)) {
        const wanted = field(part.slice(0, -1), day)[0]!;
        return (date: number, end: number, weekDay: number) => {
          if (wanted > end) return false;
          const targetWeekday = (weekDay + wanted - date + 35) % 7;
          const shift = targetWeekday === 6 ? (wanted === 1 ? 2 : -1) : targetWeekday === 0 ? (wanted === end ? -2 : 1) : 0;
          return date === wanted + shift;
        };
      }
      const values = field(part, day);
      return (date: number) => values.includes(date);
    });
    const weekRules = dow.split(",").map(part => {
      const [base = "", nth, ...extra] = part.split("#");
      if (extra.length || (nth !== undefined && !/^[1-5L]$/.test(nth))) throw new Error("Use #1 to #5 or #L for the first through fifth or last weekday of a month.");
      const values = field(base, weekday);
      return (date: number, end: number, weekDay: number) => values.includes(weekDay)
        && (nth === undefined || (nth === "L" ? date + 7 > end : Math.ceil(date / 7) === Number(nth)));
    });

    const next: number[] = [];
    const start = Math.floor(now / DAY) * DAY;
    // The Gregorian calendar repeats every 400 years. Skip whole days, not minutes.
    for (let offset = 0; offset <= 146_097 && next.length < 3; offset++) {
      const at = start + offset * DAY;
      const stamp = new Date(at);
      const mo = stamp.getUTCMonth(), date = stamp.getUTCDate(), weekDay = stamp.getUTCDay();
      if (!months.includes(mo + 1)) continue;
      const end = new Date(Date.UTC(stamp.getUTCFullYear(), mo + 1, 0)).getUTCDate();
      const calendar = monthRules.some(rule => rule(date, end, weekDay));
      const week = weekRules.some(rule => rule(date, end, weekDay));
      if (!(dom === "*" || dow === "*" || dowText.startsWith("+") ? calendar && week : calendar || week)) continue;
      for (const h of hours) for (const m of minutes) {
        const due = at + (h * 60 + m) * MINUTE;
        if (due > now && next.length < 3) next.push(due);
      }
    }
    if (!next.length) throw new Error("That timing never comes due.");

    let when: string | undefined;
    if (mo === "*" && dom === "*" && dow === "*" && h === "*") {
      if (m === "*") when = "Every minute";
      else if (/^\*\/\d+$/.test(m) && minutes.length > 1) when = `Every ${minutes[1]} minutes`;
      else if (minutes.length === 1) when = minutes[0] ? `Every hour at ${minutes[0]} past` : "Every hour";
    }
    if (mo === "*" && dom === "*" && dow === "*" && /^\*\/\d+$/.test(h) && hours.length > 1 && minutes.length === 1) {
      when = `Every ${hours[1]} hours${minutes[0] ? ` at ${minutes[0]} past` : ""}`;
    }
    if (!when && mo === "*" && hours.length === 1 && minutes.length === 1) {
      const at = clock(hours[0]!, minutes[0]!);
      if (dom === "*" && dow === "*") when = `Every day at ${at}`;
      else if (dom === "*" && !dow.includes("#")) {
        const days = field(dow, weekday);
        const daysText = days.join(",");
        const period = daysText === "1,2,3,4,5" ? "Weekdays" : daysText === "0,6" ? "Weekends" : `Every ${list.format(days.map(d => DAYS[d]!))}`;
        when = `${period} at ${at}`;
      } else if (dow === "*" && /^\d+$/.test(dom)) when = `On the ${ordinal(Number(dom))} of every month at ${at}`;
    }
    return { next, when: when ?? `Custom timing (${cron.replace(/\s+/g, " ")})` };
  } catch (e) {
    return { next: [], problem: e instanceof Error ? e.message : "That timing can't be read." };
  }
}
