// SPDX-License-Identifier: Apache-2.0
//! When a schedule comes due: a 5-field cron line read in the computer's own
//! time zone, with daylight saving handled the way cron users expect.
//!
//! The lines are read by `croner`. A time that a spring-forward change skips
//! runs at the first minute after the gap; a time that a fall-back change
//! repeats runs once, the first time. Everything here is platform-neutral:
//! the computer's zone comes from `chrono::Local`, which reads the system's
//! own time zone database on Linux and macOS and the system's settings on
//! Windows.
use chrono::{DateTime, LocalResult, TimeZone, Utc};
use croner::{
    Cron,
    parser::{CronParser, Seconds, Year},
};
use protocol::time::Timestamp;

/// The time zone schedules are read in.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Zone {
    /// The computer's own, as it is set now.
    Local,
    #[cfg(test)]
    Named(chrono_tz::Tz),
}

impl Zone {
    /// The zone's name for people: its IANA name where the system says one.
    pub(crate) fn name(self) -> String {
        match self {
            Self::Local => iana_time_zone::get_timezone().unwrap_or_else(|_| {
                let offset = chrono::Local::now().format("%:z").to_string();
                format!("UTC{offset}")
            }),
            #[cfg(test)]
            Self::Named(tz) => tz.name().to_owned(),
        }
    }

    /// The date and time on this zone's clocks at `t`.
    pub(crate) fn local(self, t: Timestamp) -> Option<chrono::NaiveDateTime> {
        let utc = DateTime::<Utc>::from_timestamp_millis(t.0)?;
        Some(match self {
            Self::Local => utc.with_timezone(&chrono::Local).naive_local(),
            #[cfg(test)]
            Self::Named(tz) => utc.with_timezone(&tz).naive_local(),
        })
    }
}

/// A cron line, read and checked.
#[derive(Debug, Clone)]
pub(crate) struct Line(Cron, String);

/// Reads a 5-field line: minute, hour, day of month, month, day of week.
pub(crate) fn parse(line: &str) -> Result<Line, String> {
    let line = line.trim();
    if line.is_empty() {
        return Err("Write when it should run, such as 0 8 * * * for every day at 8:00.".into());
    }
    if line.len() > protocol::schedules::MAX_CRON {
        return Err("That timing is too long.".into());
    }
    if line.starts_with('@') {
        return Err(
            "Write the five fields (minute, hour, day of month, month, day of week) instead of a shortcut such as @daily."
                .into(),
        );
    }
    let fields = line.split_whitespace().count();
    if fields != 5 {
        return Err(format!(
            "A timing has five fields (minute, hour, day of month, month, day of week); this one has {fields}."
        ));
    }
    let parser = CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build();
    let cron = parser
        .parse(line)
        .map_err(|e| format!("That timing can't be read: {}.", plain(&e.to_string())))?;
    let line = Line(cron, line.split_whitespace().collect::<Vec<_>>().join(" "));
    // A line such as 0 0 31 2 * reads, but never comes due.
    if line
        .next_after(Timestamp(Utc::now().timestamp_millis()), Zone::Local)
        .is_none()
    {
        return Err("That timing never comes due.".into());
    }
    Ok(line)
}

fn plain(error: &str) -> String {
    let error = error.trim().trim_end_matches('.');
    let mut chars = error.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn in_zone<Tz: TimeZone>(at: Timestamp, tz: &Tz) -> Option<DateTime<Tz>> {
    match Utc.timestamp_millis_opt(at.0) {
        LocalResult::Single(t) => Some(t.with_timezone(tz)),
        _ => None,
    }
}

impl Line {
    /// The first time after `after`, strictly.
    pub(crate) fn next_after(&self, after: Timestamp, zone: Zone) -> Option<Timestamp> {
        match zone {
            Zone::Local => self.next_in(after, &chrono::Local),
            #[cfg(test)]
            Zone::Named(tz) => self.next_in(after, &tz),
        }
    }
    fn next_in<Tz: TimeZone>(&self, after: Timestamp, tz: &Tz) -> Option<Timestamp> {
        // croner searches the clock on the wall. In the hour an autumn
        // change repeats, it answers with the first copy of a time, which
        // can be earlier than `after`: those times have already come once,
        // so search on from each answer until one is truly later. An hour
        // of a minute-by-minute line is the longest such walk.
        let mut start = in_zone(after, tz)?;
        for _ in 0..1_000 {
            let next = self.0.find_next_occurrence(&start, false).ok()?;
            if next.timestamp_millis() > after.0 {
                return Some(Timestamp(next.timestamp_millis()));
            }
            start = next;
        }
        None
    }
    /// The next `count` times after `after`.
    pub(crate) fn upcoming(&self, after: Timestamp, zone: Zone, count: usize) -> Vec<Timestamp> {
        let mut times = Vec::with_capacity(count);
        let mut at = after;
        while times.len() < count {
            match self.next_after(at, zone) {
                Some(next) => {
                    times.push(next);
                    at = next;
                }
                None => break,
            }
        }
        times
    }
    /// The latest time due after `since` and no later than `now`: what a
    /// computer that was asleep or off runs once when it is back. Missed
    /// times before it are passed over, never run as a backlog.
    pub(crate) fn latest_due(
        &self,
        since: Timestamp,
        now: Timestamp,
        zone: Zone,
    ) -> Option<Timestamp> {
        let mut at = since;
        let mut due = None;
        // A minute-by-minute line asleep for a week is ten thousand steps;
        // past that, take the latest by walking back from now instead.
        for _ in 0..20_000 {
            match self.next_after(at, zone) {
                Some(next) if next <= now => {
                    due = Some(next);
                    at = next;
                }
                _ => return due,
            }
        }
        self.previous_at_or_before(now, zone)
            .filter(|t| *t > since && *t <= now)
    }
    fn previous_at_or_before(&self, now: Timestamp, zone: Zone) -> Option<Timestamp> {
        fn back<Tz: TimeZone>(cron: &Cron, now: Timestamp, tz: &Tz) -> Option<Timestamp> {
            let start = in_zone(now, tz)?;
            let t = cron.find_previous_occurrence(&start, true).ok()?;
            Some(Timestamp(t.timestamp_millis()))
        }
        match zone {
            Zone::Local => back(&self.0, now, &chrono::Local),
            #[cfg(test)]
            Zone::Named(tz) => back(&self.0, now, &tz),
        }
    }
    /// The line as kept: its fields separated by single spaces.
    pub(crate) fn text(&self) -> &str {
        &self.1
    }
    /// The line in words: "Every day at 8:00", "Weekdays at 9:00".
    pub(crate) fn words(&self) -> String {
        words(&self.1).unwrap_or_else(|| {
            let mut fields = self.1.split_whitespace();
            let minute = fields.next().unwrap_or_default();
            let hour = fields.next().unwrap_or_default();
            // Croner describes steps as uniform even for a partial range or
            // a step that doesn't fit evenly in the hour/day. Leave the
            // parsed clock values intact but make it list them in those cases.
            let mut pattern = self.0.pattern.clone();
            if periodic_step(minute, 60).is_none() {
                pattern.minutes.step = 1;
            }
            if periodic_step(hour, 24).is_none() {
                pattern.hours.step = 1;
            }
            pattern.describe().trim().trim_end_matches('.').to_owned()
        })
    }
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn number(field: &str, max: u32) -> Option<u32> {
    field.parse::<u32>().ok().filter(|n| *n <= max)
}

fn clock(hour: u32, minute: u32) -> String {
    format!("{hour}:{minute:02}")
}

fn day(field: &str) -> Option<usize> {
    let names = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
    let field = field.to_ascii_uppercase();
    match field.parse::<usize>() {
        Ok(7) => Some(0),
        Ok(n) if n < 7 => Some(n),
        Ok(_) => None,
        Err(_) => names.iter().position(|n| *n == field),
    }
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// A wildcard step is an even cadence on the clock only if it divides the
/// whole field, including the gap from its last value back to zero.
fn periodic_step(field: &str, cycle: u32) -> Option<u32> {
    let step = number(field.strip_prefix("*/")?, cycle)?;
    (step != 0 && cycle.is_multiple_of(step)).then_some(step)
}

/// Words for the shapes people write most; None leaves it to croner.
fn words(line: &str) -> Option<String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let [minute, hour, dom, month, dow] = fields.as_slice() else {
        return None;
    };
    if *month != "*" {
        return None;
    }
    // Every N minutes, or every minute.
    if *hour == "*" && *dom == "*" && *dow == "*" {
        if *minute == "*" {
            return Some("Every minute".into());
        }
        if let Some(step) = periodic_step(minute, 60) {
            return Some(match step {
                1 => "Every minute".into(),
                60 => "Every hour".into(),
                step => format!("Every {step} minutes"),
            });
        }
        let m = number(minute, 59)?;
        return Some(match m {
            0 => "Every hour".into(),
            m => format!("Every hour at {m} past"),
        });
    }
    let m = number(minute, 59)?;
    // Every N hours.
    if let Some(step) = periodic_step(hour, 24)
        && *dom == "*"
        && *dow == "*"
    {
        return Some(match (step, m) {
            (1, 0) => "Every hour".into(),
            (1, m) => format!("Every hour at {m} past"),
            (24, m) => format!("Every day at {}", clock(0, m)),
            (step, 0) => format!("Every {step} hours"),
            (step, m) => format!("Every {step} hours at {m} past"),
        });
    }
    let h = number(hour, 23)?;
    let at = clock(h, m);
    match (*dom, *dow) {
        ("*", "*") => Some(format!("Every day at {at}")),
        ("*", days) => {
            let upper = days.to_ascii_uppercase();
            if upper == "1-5" || upper == "MON-FRI" {
                return Some(format!("Weekdays at {at}"));
            }
            if matches!(
                upper.as_str(),
                "0,6" | "6,0" | "SAT,SUN" | "SUN,SAT" | "6,7"
            ) {
                return Some(format!("Weekends at {at}"));
            }
            let named: Option<Vec<usize>> = days.split(',').map(day).collect();
            let mut named = named?;
            named.sort_unstable();
            named.dedup();
            let names: Vec<&str> = named.iter().map(|d| DAYS[*d]).collect();
            Some(match names.as_slice() {
                [one] => format!("Every {one} at {at}"),
                [rest @ .., last] => format!("Every {} and {last} at {at}", rest.join(", ")),
                [] => return None,
            })
        }
        (d, "*") => {
            let d = number(d, 31).filter(|d| *d >= 1)?;
            Some(format!("On the {} of every month at {at}", ordinal(d)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::Tz;

    fn at(tz: Tz, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Timestamp {
        Timestamp(
            tz.with_ymd_and_hms(y, mo, d, h, mi, 0)
                .earliest()
                .unwrap()
                .timestamp_millis(),
        )
    }

    fn local(tz: Tz, t: Timestamp) -> String {
        in_zone(t, &tz)
            .unwrap()
            .format("%Y-%m-%d %H:%M %Z")
            .to_string()
    }

    #[test]
    fn presets_read_in_plain_words() {
        for (line, said) in [
            ("0 8 * * *", "Every day at 8:00"),
            ("0 9 * * 1-5", "Weekdays at 9:00"),
            ("0 9 * * 1", "Every Monday at 9:00"),
            ("0 */6 * * *", "Every 6 hours"),
            ("30 7 * * 1,4", "Every Monday and Thursday at 7:30"),
            ("0 10 * * 6,0", "Weekends at 10:00"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("*/1 * * * *", "Every minute"),
            ("*/60 * * * *", "Every hour"),
            ("30 */1 * * *", "Every hour at 30 past"),
            ("30 */24 * * *", "Every day at 0:30"),
            ("0 * * * *", "Every hour"),
            ("0 6 1 * *", "On the 1st of every month at 6:00"),
        ] {
            assert_eq!(parse(line).unwrap().words(), said, "{line}");
        }
        // Anything else is still said in words, croner's own.
        let other = parse("0 9 1-7 * 1").unwrap().words();
        assert!(other.contains("09:00"), "{other}");
    }

    #[test]
    fn only_a_five_field_line_that_comes_due_is_taken() {
        for line in [
            "",
            "0 8 * *",
            "0 0 8 * * *",
            "@daily",
            "61 8 * * *",
            "0 0 31 2 *",
        ] {
            assert!(parse(line).is_err(), "{line:?}");
        }
        let said = parse("0 8 * *").unwrap_err();
        assert!(said.contains("five fields") && said.contains("4"), "{said}");
    }

    /// The night the clocks go forward, 2:30 doesn't exist: that day's run
    /// is at 3:00, and the next day's at 2:30 again. The night they go back,
    /// 1:30 happens twice: it runs once.
    #[test]
    fn daylight_saving_changes_neither_skip_nor_double_a_run() {
        let tz: Tz = "America/New_York".parse().unwrap();
        let zone = Zone::Named(tz);
        let spring = parse("30 2 * * *").unwrap();
        let times = spring.upcoming(at(tz, 2026, 3, 7, 12, 0), zone, 3);
        assert_eq!(
            times.iter().map(|t| local(tz, *t)).collect::<Vec<_>>(),
            [
                "2026-03-08 03:00 EDT",
                "2026-03-09 02:30 EDT",
                "2026-03-10 02:30 EDT"
            ]
        );
        let fall = parse("30 1 * * *").unwrap();
        let times = fall.upcoming(at(tz, 2026, 10, 31, 12, 0), zone, 3);
        assert_eq!(
            times.iter().map(|t| local(tz, *t)).collect::<Vec<_>>(),
            [
                "2026-11-01 01:30 EDT",
                "2026-11-02 01:30 EST",
                "2026-11-03 01:30 EST"
            ]
        );
        // "Every day at 8:00" stays at 8:00 on the clock across the change,
        // so the gap between runs is 23 or 25 hours.
        let daily = parse("0 8 * * *").unwrap();
        let [a, b] = daily.upcoming(at(tz, 2026, 3, 7, 7, 0), zone, 2)[..] else {
            panic!()
        };
        assert_eq!(b.0 - a.0, 23 * 3_600_000);
        assert_eq!(local(tz, a), "2026-03-07 08:00 EST");
        assert_eq!(local(tz, b), "2026-03-08 08:00 EDT");
    }

    /// The night the clocks go back, a start inside the repeated hour (on
    /// its second, standard-time pass) never gets a time before itself: the
    /// times of that hour came on the first pass and aren't repeated.
    #[test]
    fn a_start_inside_the_repeated_hour_only_gets_later_times() {
        let tz: Tz = "America/New_York".parse().unwrap();
        let zone = Zone::Named(tz);
        // 1:10 EST, 06:10 UTC: the second 1:10 that night.
        let start = Timestamp(
            chrono::DateTime::parse_from_rfc3339("2026-11-01T06:10:00Z")
                .unwrap()
                .timestamp_millis(),
        );
        assert_eq!(local(tz, start), "2026-11-01 01:10 EST");
        for (line, first) in [
            ("30 1 * * *", "2026-11-02 01:30 EST"),
            ("*/15 * * * *", "2026-11-01 02:00 EST"),
        ] {
            let line = parse(line).unwrap();
            let next = line.next_after(start, zone).unwrap();
            assert!(next > start, "{}: {}", line.text(), local(tz, next));
            assert_eq!(local(tz, next), first, "{}", line.text());
            let times = line.upcoming(start, zone, 5);
            assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");
            assert!(times.iter().all(|t| *t > start));
            // Nothing is due between the start and a minute later.
            assert_eq!(
                line.latest_due(start, Timestamp(start.0 + 60_000), zone),
                None
            );
        }
        // From before the change, every quarter of the repeated hour comes
        // once, on the first pass, and then 2:00 standard time.
        let quarter = parse("*/15 * * * *").unwrap();
        let times = quarter.upcoming(at(tz, 2026, 11, 1, 0, 50), zone, 6);
        assert_eq!(
            times.iter().map(|t| local(tz, *t)).collect::<Vec<_>>(),
            [
                "2026-11-01 01:00 EDT",
                "2026-11-01 01:15 EDT",
                "2026-11-01 01:30 EDT",
                "2026-11-01 01:45 EDT",
                "2026-11-01 02:00 EST",
                "2026-11-01 02:15 EST",
            ]
        );
    }

    #[test]
    fn a_long_sleep_runs_the_latest_missed_time_once() {
        let tz: Tz = "Europe/London".parse().unwrap();
        let zone = Zone::Named(tz);
        let daily = parse("0 8 * * *").unwrap();
        let since = at(tz, 2026, 11, 1, 9, 0);
        // Asleep from Sunday morning until Thursday at noon.
        let now = at(tz, 2026, 11, 5, 12, 0);
        let due = daily.latest_due(since, now, zone).unwrap();
        assert_eq!(local(tz, due), "2026-11-05 08:00 GMT");
        // Nothing more is due until tomorrow.
        assert_eq!(daily.latest_due(due, now, zone), None);
        // A line that came due many thousand times still gives just one.
        let often = parse("* * * * *").unwrap();
        let later = Timestamp(now.0 + 30 * 86_400_000);
        let due = often.latest_due(now, later, zone).unwrap();
        assert_eq!(due, later);
    }
    #[test]
    fn irregular_clock_steps_are_described_by_their_run_times() {
        let tz = chrono_tz::UTC;
        let zone = Zone::Named(tz);

        let minutes = parse("*/40 * * * *").unwrap();
        let [a, b, c] = minutes.upcoming(Timestamp(0), zone, 3)[..] else {
            panic!("expected three runs")
        };
        assert_eq!([(b.0 - a.0) / 60_000, (c.0 - b.0) / 60_000], [20, 40]);
        assert_eq!(minutes.words(), "At minute 0 and 40 past every hour");

        let hours = parse("10 */5 * * *").unwrap();
        let last_today = at(tz, 2026, 11, 27, 15, 10);
        let [a, b, c] = hours.upcoming(last_today, zone, 3)[..] else {
            panic!("expected three runs")
        };
        assert_eq!([(b.0 - a.0) / 3_600_000, (c.0 - b.0) / 3_600_000], [4, 5]);
        assert_eq!(hours.words(), "At minute 10, of hour 0, 5, 10, 15, and 20");

        // A range or a mixed list isn't a uniform interval even when the
        // step would divide the full hour. Keep any date restrictions too.
        let limited = parse("0-30/15 * * * MON").unwrap();
        let description = limited.words();
        assert!(
            description.starts_with("At minute 0, 15, and 30 past every hour"),
            "{description}"
        );
        assert!(description.contains("Monday"), "{description}");
        let combined = parse("0-30/15,40 * * * *").unwrap();
        assert_eq!(
            combined.words(),
            "At minute 0, 15, 30, and 40 past every hour"
        );
    }
}
