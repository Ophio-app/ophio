// SPDX-License-Identifier: Apache-2.0
//! The quiet note that alerts are paused.
//!
//! When the watcher has failed to reach a paired computer for about a
//! minute, it says so in the shade, once and without a sound, naming the
//! computer and, where it can tell, what would bring it back: Tailscale, or
//! the home Wi-Fi. The note goes as soon as every computer it names is
//! reached again, while the app is in front (which shows the same in its own
//! screens), and when the person turns it or alerts off.
//!
//! A note the person swiped away or tapped stays away until the computers
//! are back: it is not put back at the next failed attempt.
//!
//! It lives only in memory: after a restart the grace starts again.
use super::{Category, LEDGER, LOOK, Note, Posted, Shade, current, lock};
use crate::{error::Error, network::Reach};
use std::{collections::BTreeMap, sync::Mutex, time::Duration};
use tokio::{sync::Notify, time::Instant};

/// The note's tag. With no `/` it names no computer, so no computer's list
/// clears it and a swipe of it handles no alert.
pub(super) const PAUSED: &str = "paused";
/// How long a computer may be out of reach before the note says so, so
/// that a brief drop, such as walking between networks, says nothing.
pub(super) const GRACE: Duration = Duration::from_secs(60);
/// How many computers the note names before counting the rest.
const NAMED: usize = 3;

/// What the failure says about Tailscale, least sure first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hint {
    /// Tailscale is not suspected for this failure.
    Unrelated,
    /// The computer has a Tailscale address, so Tailscale may be off here.
    Check,
    /// The phone reached for its Tailscale address from outside Tailscale:
    /// Tailscale is off here.
    Off,
}

#[derive(Debug, Clone)]
struct Down {
    name: String,
    /// Its first failure in a row.
    since: Instant,
    hint: Hint,
    /// It may be reached on its own network, as the home Wi-Fi.
    home: bool,
}

#[derive(Debug, Default)]
struct Pause {
    /// The computers out of reach, by profile.
    down: BTreeMap<String, Down>,
    /// Last heard over Tailscale on each still-connected alerts socket.
    tailscale: BTreeMap<String, Instant>,
    /// The note in the shade, as posted.
    posted: Option<Note>,
    /// The person swiped the note away, or tapped it, since the computers
    /// went: it stays away until they are back.
    swiped: bool,
    /// Alerts when away are off, so the note suggests them.
    suggest: bool,
}

static PAUSE: Mutex<Pause> = Mutex::new(Pause {
    down: BTreeMap::new(),
    tailscale: BTreeMap::new(),
    posted: None,
    swiped: false,
    suggest: false,
});
/// Wakes the watcher's waits to look again: the person turned the note on.
static POKE: Notify = Notify::const_new();

/// What the shade is to do.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Nothing,
    Post(Box<Note>),
    Cancel,
}

/// What a failure to reach a computer suggests, by the computer's addresses
/// and the error.
pub(super) fn hint(reach: Reach, error: Option<&Error>) -> (Hint, bool) {
    match error {
        Some(Error::NoTailscale) => (Hint::Off, reach.home),
        // Android keeps the phone off its local network, so the home Wi-Fi
        // would not help until it allows it, which the app asks for itself.
        Some(Error::NoTailscaleWithLocalNetworkOff) => (Hint::Off, false),
        Some(Error::AlternateUnreachableWithLocalNetworkOff) if reach.tailscale => {
            (Hint::Check, false)
        }
        Some(Error::AlternateUnreachableWithLocalNetworkOff) => (Hint::Unrelated, false),
        _ if reach.tailscale => (Hint::Check, reach.home),
        _ => (Hint::Unrelated, reach.home),
    }
}

/// The watcher could not reach the computer `profile_id`, named `name`. Its
/// grace runs from its first failure in a row.
pub(super) fn failed(profile_id: &str, name: &str, (hint, home): (Hint, bool), now: Instant) {
    let mut pause = lock(&PAUSE);
    let down = pause
        .down
        .entry(profile_id.to_owned())
        .or_insert_with(|| Down {
            name: name.to_owned(),
            since: now,
            hint,
            home,
        });
    down.name = name.to_owned();
    down.hint = hint;
    down.home = home;
}

/// The watcher reached the computer, or it is not out of reach but waits on
/// something else, which the app's screen says.
pub(super) fn reached(profile_id: &str) {
    lock(&PAUSE).down.remove(profile_id);
}

impl Pause {
    fn connected(&mut self, profile_id: &str, tailscale: bool, now: Instant) {
        self.down.remove(profile_id);
        if tailscale {
            self.heard_over_tailscale(profile_id, now);
        } else {
            self.tailscale.remove(profile_id);
        }
    }

    fn disconnected(&mut self, profile_id: &str) -> bool {
        self.tailscale.remove(profile_id).is_some()
    }

    /// A fresh reply can change the wording if it arrived during another
    /// computer's outage and this connection hadn't already shown that.
    fn heard_over_tailscale(&mut self, profile_id: &str, now: Instant) -> bool {
        let before = self.tailscale.insert(profile_id.to_owned(), now);
        self.down.iter().any(|(id, down)| {
            id != profile_id
                && down.hint == Hint::Check
                && now >= down.since
                && before.is_none_or(|at| at < down.since)
        })
    }
}

pub(super) fn connected(profile_id: &str, watcher: u64, tailscale: bool, now: Instant) {
    let mut pause = lock(&PAUSE);
    if current(watcher) {
        pause.connected(profile_id, tailscale, now);
    }
}

pub(super) fn heard_over_tailscale(profile_id: &str, watcher: u64, now: Instant) -> bool {
    let mut pause = lock(&PAUSE);
    current(watcher) && pause.heard_over_tailscale(profile_id, now)
}

/// Once the socket ends, it no longer counts as evidence, even if the
/// watcher hasn't started the next connection attempt yet.
pub(super) fn disconnected(profile_id: &str, watcher: u64) -> bool {
    let mut pause = lock(&PAUSE);
    current(watcher) && pause.disconnected(profile_id)
}

/// Only the computers in `ids` are paired now.
pub(super) fn keep(ids: &std::collections::BTreeSet<String>) {
    let mut pause = lock(&PAUSE);
    pause.down.retain(|id, _| ids.contains(id));
    pause.tailscale.retain(|id, _| ids.contains(id));
}

/// Forgets everything, for a watcher starting or stopped, and clears the
/// note from the shade.
pub(super) fn reset(shade: &dyn Shade) {
    let mut pause = lock(&PAUSE);
    *pause = Pause::default();
    shade.cancel(PAUSED);
}

/// Forgets everything, leaving the shade as it is.
#[cfg(test)]
pub(super) fn forget() {
    *lock(&PAUSE) = Pause::default();
}

/// Waits until something asks the watcher to look at the note again.
pub(super) async fn poked() {
    POKE.notified().await;
}
pub(super) fn poke() {
    POKE.notify_waiters();
}

/// Brings the shade in line with what is out of reach now, unless `watcher`
/// was stopped. Returns how soon to look again, if anything could change
/// before the next event: a computer's grace running out, or the app
/// leaving the screen while the note waits for that.
pub(super) fn refresh(shade: &dyn Shade, watcher: u64) -> Option<Duration> {
    // Posted under the book's lock, as every alert is, so the app's own
    // posts and clears take turns with it.
    let guard = lock(&LEDGER);
    let book = &guard.as_ref()?.book;
    if !current(watcher) {
        return None;
    }
    let allowed = book.settings.is_some_and(|s| s.enabled) && book.paused_notice;
    let mut pause = lock(&PAUSE);
    pause.suggest = !book.push.on;
    let (step, next) = decide(
        &mut pause,
        allowed,
        shade.on_screen(),
        &shade.shown(),
        Instant::now(),
    );
    match step {
        Step::Nothing => {}
        Step::Cancel => shade.cancel(PAUSED),
        Step::Post(note) => match shade.post(&note, None) {
            Ok(Posted::Shown | Posted::Sounded) => pause.posted = Some(*note),
            // Its category is off, or notifications are: nothing shows,
            // and the next look tries again.
            Ok(_) => {}
            Err(error) => tracing::debug!(%error, "alerts: could not say alerts are paused"),
        },
    }
    next
}

/// The person turned the note on or off. Off, a note showing goes at once.
pub(super) fn turned(on: bool, shade: Option<&dyn Shade>) {
    if on {
        poke();
        return;
    }
    let mut pause = lock(&PAUSE);
    if let Some(shade) = shade {
        shade.cancel(PAUSED);
    }
    pause.posted = None;
}

/// What the shade is to do about the note, and how soon to look again.
fn decide(
    pause: &mut Pause,
    allowed: bool,
    on_screen: bool,
    shown: &[String],
    now: Instant,
) -> (Step, Option<Duration>) {
    if pause.posted.is_some() && !shown.iter().any(|t| t == PAUSED) {
        pause.posted = None;
        pause.swiped = true;
    }
    if pause.down.is_empty() {
        pause.swiped = false;
    }
    let overdue: Vec<(&String, &Down)> = (pause.down.iter())
        .filter(|(_, d)| now.saturating_duration_since(d.since) >= GRACE)
        .collect();
    // The soonest a computer still within its grace runs out of it.
    let due = (pause.down.values())
        .map(|d| (d.since + GRACE).saturating_duration_since(now))
        .filter(|d| !d.is_zero())
        .min();
    let clear = |pause: &mut Pause| {
        if pause.posted.take().is_some() {
            Step::Cancel
        } else {
            Step::Nothing
        }
    };
    if overdue.is_empty() || !allowed || pause.swiped {
        return (clear(pause), due);
    }
    if on_screen {
        // The app's screen says it itself; the note waits for it to go.
        return (clear(pause), Some(due.map_or(LOOK, |d| d.min(LOOK))));
    }
    let note = note(
        &overdue,
        pause.tailscale.values().copied().max(),
        pause.suggest,
    );
    let step = if pause.posted.as_ref() == Some(&note) {
        Step::Nothing
    } else {
        Step::Post(Box::new(note))
    };
    (step, due)
}

/// The note for the computers out of reach past their grace, by profile,
/// in the order of their profiles. A tap opens the first one's notification
/// settings, which show each computer's connection and this note's switch.
/// With `suggest`, it says how to get alerts while away.
fn note(overdue: &[(&String, &Down)], tailscale: Option<Instant>, suggest: bool) -> Note {
    let names: Vec<&str> = overdue.iter().map(|(_, d)| d.name.as_str()).collect();
    let hint = (overdue.iter())
        .map(|(_, d)| match d.hint {
            Hint::Check if tailscale.is_some_and(|at| at >= d.since) => Hint::Unrelated,
            hint => hint,
        })
        .max()
        .unwrap_or(Hint::Unrelated);
    let home = overdue.iter().any(|(_, d)| d.home);
    let first = overdue.first().map_or("", |(id, _)| id.as_str());
    let one = overdue.len() == 1;
    let fix = match (hint, home) {
        (Hint::Off, true) => "Turn on Tailscale or join your home Wi-Fi.",
        (Hint::Off, false) => "Turn on Tailscale.",
        (Hint::Check, true) => "Check that Tailscale is on, or join your home Wi-Fi.",
        (Hint::Check, false) => "Check that Tailscale is on.",
        (Hint::Unrelated, true) if one => "Check that it’s on, or join your home Wi-Fi.",
        (Hint::Unrelated, true) => "Check that they’re on, or join your home Wi-Fi.",
        (Hint::Unrelated, false) if one => "Check that it’s on and online.",
        (Hint::Unrelated, false) => "Check that they’re on and online.",
    };
    Note {
        tag: PAUSED.into(),
        category: Category::Paused,
        title: "Alerts are paused".into(),
        body: format!(
            "Øphio can’t reach {}. {fix}{}",
            listed(&names),
            if suggest { AWAY } else { "" }
        ),
        group: None,
        group_title: None,
        route: serde_json::json!({ "kind": "alerts_paused", "profileId": first }),
        question: None,
        silent: true,
        alert_type: None,
        want: None,
        handles: Vec::new(),
    }
}

/// How to get alerts while the phone can't reach a computer, for a phone
/// that hasn't set that up.
const AWAY: &str = " To get alerts while you’re away, turn on Alerts when away in Settings.";

/// "A", "A or B", "A, B or C", and past three, "A, B or 2 other computers".
fn listed(names: &[&str]) -> String {
    match names {
        [] => "your computer".into(),
        [one] => (*one).into(),
        _ if names.len() > NAMED => {
            let rest = names.len() - (NAMED - 1);
            format!(
                "{} or {rest} other computers",
                names[..NAMED - 1].join(", ")
            )
        }
        [first @ .., last] => format!("{} or {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(name: &str, since: Instant, hint: Hint, home: bool) -> Down {
        Down {
            name: name.into(),
            since,
            hint,
            home,
        }
    }
    fn pause(downs: &[(&str, Down)]) -> Pause {
        Pause {
            down: downs
                .iter()
                .map(|(id, d)| ((*id).to_owned(), d.clone()))
                .collect(),
            ..Pause::default()
        }
    }
    fn body(step: &Step) -> &str {
        match step {
            Step::Post(note) => &note.body,
            other => panic!("expected a post, got {other:?}"),
        }
    }
    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn nothing_shows_within_the_grace_and_the_note_comes_once_it_runs_out() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Check, true))]);
        let (step, next) = decide(&mut p, true, false, &[], start + 10 * SECOND);
        assert_eq!(step, Step::Nothing);
        assert_eq!(next, Some(50 * SECOND));
        let (step, next) = decide(&mut p, true, false, &[], start + GRACE);
        let Step::Post(note) = &step else {
            panic!("expected the note")
        };
        assert_eq!(note.tag, PAUSED);
        assert_eq!(note.category, Category::Paused);
        assert!(note.silent);
        assert_eq!(note.title, "Alerts are paused");
        assert_eq!(
            note.body,
            "Øphio can’t reach Studio. Check that Tailscale is on, or join your home Wi-Fi."
        );
        assert_eq!(
            note.route,
            serde_json::json!({ "kind": "alerts_paused", "profileId": "p1" })
        );
        assert_eq!(next, None);
    }

    #[test]
    fn the_note_shows_once_and_goes_when_the_computer_is_back() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, false))]);
        let later = start + 2 * GRACE;
        let (Step::Post(note), _) = decide(&mut p, true, false, &[], later) else {
            panic!("expected the note")
        };
        p.posted = Some(*note);
        let shown = [PAUSED.to_owned()];
        // Each failed attempt after says nothing new.
        assert_eq!(decide(&mut p, true, false, &shown, later).0, Step::Nothing);
        p.down.clear();
        assert_eq!(decide(&mut p, true, false, &shown, later).0, Step::Cancel);
        assert!(p.posted.is_none());
        assert_eq!(decide(&mut p, true, false, &[], later).0, Step::Nothing);
    }

    #[test]
    fn a_brief_drop_never_shows_the_note() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, true))]);
        assert_eq!(
            decide(&mut p, true, false, &[], start + 30 * SECOND).0,
            Step::Nothing
        );
        p.down.clear();
        assert_eq!(
            decide(&mut p, true, false, &[], start + GRACE).0,
            Step::Nothing
        );
        assert!(p.posted.is_none());
    }

    #[test]
    fn the_app_on_screen_holds_the_note_back_and_looks_again_soon() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, true))]);
        let later = start + GRACE;
        let (step, next) = decide(&mut p, true, true, &[], later);
        assert_eq!(step, Step::Nothing);
        assert_eq!(next, Some(LOOK));
        // Shown before the app came to the front, it goes at once.
        p.posted = Some(note(&[(&"p1".to_owned(), &p.down["p1"])], None, false));
        let shown = [PAUSED.to_owned()];
        assert_eq!(decide(&mut p, true, true, &shown, later).0, Step::Cancel);
        // And comes back once the app leaves the screen.
        assert!(matches!(
            decide(&mut p, true, false, &[], later).0,
            Step::Post(_)
        ));
    }

    #[test]
    fn alerts_off_or_the_note_turned_off_shows_nothing_and_clears_it() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, true))]);
        let later = start + GRACE;
        assert_eq!(
            decide(&mut p, false, false, &[], later),
            (Step::Nothing, None)
        );
        p.posted = Some(note(&[(&"p1".to_owned(), &p.down["p1"])], None, false));
        let shown = [PAUSED.to_owned()];
        assert_eq!(decide(&mut p, false, false, &shown, later).0, Step::Cancel);
        assert!(p.posted.is_none());
    }

    #[test]
    fn a_swiped_note_stays_away_until_the_computers_are_back() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, true))]);
        let later = start + GRACE;
        p.posted = Some(note(&[(&"p1".to_owned(), &p.down["p1"])], None, false));
        // Gone from the shade without the watcher clearing it: swiped.
        assert_eq!(decide(&mut p, true, false, &[], later).0, Step::Nothing);
        assert!(p.swiped);
        p.down
            .insert("p2".into(), down("Laptop", start, Hint::Off, true));
        assert_eq!(decide(&mut p, true, false, &[], later).0, Step::Nothing);
        // Back, and gone again for a minute: it shows again.
        p.down.clear();
        assert_eq!(decide(&mut p, true, false, &[], later).0, Step::Nothing);
        assert!(!p.swiped);
        p.down
            .insert("p1".into(), down("Studio", later, Hint::Off, true));
        assert!(matches!(
            decide(&mut p, true, false, &[], later + GRACE).0,
            Step::Post(_)
        ));
    }

    #[test]
    fn a_change_in_what_is_out_of_reach_replaces_the_note() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Studio", start, Hint::Off, false))]);
        let later = start + GRACE;
        let (Step::Post(first), _) = decide(&mut p, true, false, &[], later) else {
            panic!("expected the note")
        };
        p.posted = Some(*first);
        let shown = [PAUSED.to_owned()];
        p.down
            .insert("p2".into(), down("Laptop", start, Hint::Off, false));
        let (step, _) = decide(&mut p, true, false, &shown, later);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Studio or Laptop. Turn on Tailscale."
        );
        // One still in its grace waits for it.
        p.down.insert(
            "p3".into(),
            down("Mini", later - 10 * SECOND, Hint::Off, false),
        );
        let (step, next) = decide(&mut p, true, false, &shown, later);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Studio or Laptop. Turn on Tailscale."
        );
        assert_eq!(next, Some(50 * SECOND));
    }

    #[test]
    fn the_wording_suggests_tailscale_only_for_a_computer_reached_over_it() {
        let at = Instant::now();
        let p1 = "p1".to_owned();
        let p2 = "p2".to_owned();
        let say = |hint, home| note(&[(&p1, &down("Studio", at, hint, home))], None, false).body;
        assert_eq!(
            say(Hint::Off, true),
            "Øphio can’t reach Studio. Turn on Tailscale or join your home Wi-Fi."
        );
        assert_eq!(
            say(Hint::Off, false),
            "Øphio can’t reach Studio. Turn on Tailscale."
        );
        assert_eq!(
            say(Hint::Check, false),
            "Øphio can’t reach Studio. Check that Tailscale is on."
        );
        assert_eq!(
            say(Hint::Unrelated, true),
            "Øphio can’t reach Studio. Check that it’s on, or join your home Wi-Fi."
        );
        assert_eq!(
            say(Hint::Unrelated, false),
            "Øphio can’t reach Studio. Check that it’s on and online."
        );
        let two = note(
            &[
                (&p1, &down("Studio", at, Hint::Unrelated, false)),
                (&p2, &down("Laptop", at, Hint::Unrelated, false)),
            ],
            None,
            false,
        );
        assert_eq!(
            two.body,
            "Øphio can’t reach Studio or Laptop. Check that they’re on and online."
        );
    }

    #[test]
    fn another_computer_reached_over_tailscale_during_the_outage_changes_the_hint() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Laptop", start, Hint::Check, false))]);
        p.connected("p2", true, start + 30 * SECOND);
        let (step, _) = decide(&mut p, true, false, &[], start + GRACE);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Laptop. Check that it’s on and online."
        );

        // The observed route only overrides a guess, not positive evidence.
        p.down.get_mut("p1").unwrap().hint = Hint::Off;
        let (step, _) = decide(&mut p, true, false, &[], start + GRACE);
        assert_eq!(body(&step), "Øphio can’t reach Laptop. Turn on Tailscale.");
    }

    #[test]
    fn another_computer_reached_only_over_home_wifi_does_not_change_the_hint() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Laptop", start, Hint::Check, false))]);
        p.connected("p2", false, start + 30 * SECOND);
        let (step, _) = decide(&mut p, true, false, &[], start + GRACE);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Laptop. Check that Tailscale is on."
        );
    }

    #[test]
    fn when_all_computers_are_down_the_hint_does_not_change() {
        let start = Instant::now();
        let mut p = pause(&[("p1", down("Laptop", start, Hint::Check, false))]);
        p.connected("p2", true, start + SECOND);
        assert!(p.disconnected("p2"));
        p.down.insert(
            "p2".into(),
            down("Studio", start + 2 * SECOND, Hint::Check, false),
        );
        let (step, _) = decide(&mut p, true, false, &[], start + GRACE + 2 * SECOND);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Laptop or Studio. Check that Tailscale is on."
        );
    }

    #[test]
    fn a_quiet_tailscale_connection_counts_once_it_replies_during_the_outage() {
        let start = Instant::now();
        let failed = start + SECOND;
        let now = failed + GRACE;
        let mut p = pause(&[("p1", down("Laptop", failed, Hint::Check, true))]);
        p.connected("p2", true, start);
        let (step, _) = decide(&mut p, true, false, &[], now);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Laptop. Check that Tailscale is on, or join your home Wi-Fi."
        );
        assert!(p.heard_over_tailscale("p2", now));
        let (step, _) = decide(&mut p, true, false, &[], now);
        assert_eq!(
            body(&step),
            "Øphio can’t reach Laptop. Check that it’s on, or join your home Wi-Fi."
        );
        assert!(!p.heard_over_tailscale("p2", now + SECOND));
    }

    #[test]
    fn the_note_suggests_alerts_when_away_only_while_they_are_off() {
        let at = Instant::now();
        let p1 = "p1".to_owned();
        let down = down("Studio", at, Hint::Unrelated, false);
        assert_eq!(
            note(&[(&p1, &down)], None, true).body,
            "Øphio can’t reach Studio. Check that it’s on and online. To get alerts while \
             you’re away, turn on Alerts when away in Settings."
        );
        assert!(!note(&[(&p1, &down)], None, false).body.contains("away"));
        // Turning them on replaces a note that suggested them.
        let mut p = Pause::default();
        p.down.insert(p1.clone(), down);
        p.suggest = true;
        let later = at + GRACE;
        let (Step::Post(first), _) = decide(&mut p, true, false, &[], later) else {
            panic!("the note")
        };
        p.posted = Some(*first);
        p.suggest = false;
        let shown = vec![PAUSED.to_owned()];
        let (Step::Post(second), _) = decide(&mut p, true, false, &shown, later) else {
            panic!("the note again, without the suggestion")
        };
        assert!(!second.body.contains("away"));
    }

    #[test]
    fn many_computers_are_named_up_to_three() {
        assert_eq!(listed(&["A"]), "A");
        assert_eq!(listed(&["A", "B"]), "A or B");
        assert_eq!(listed(&["A", "B", "C"]), "A, B or C");
        assert_eq!(listed(&["A", "B", "C", "D"]), "A, B or 2 other computers");
        assert_eq!(
            listed(&["A", "B", "C", "D", "E"]),
            "A, B or 3 other computers"
        );
    }

    #[test]
    fn the_hint_follows_the_error_and_the_addresses() {
        let both = Reach {
            tailscale: true,
            home: true,
        };
        let home = Reach {
            tailscale: false,
            home: true,
        };
        assert_eq!(hint(both, Some(&Error::NoTailscale)), (Hint::Off, true));
        assert_eq!(
            hint(both, Some(&Error::NoTailscaleWithLocalNetworkOff)),
            (Hint::Off, false)
        );
        assert_eq!(
            hint(both, Some(&Error::AlternateUnreachableWithLocalNetworkOff)),
            (Hint::Check, false)
        );
        assert_eq!(hint(both, Some(&Error::Unreachable)), (Hint::Check, true));
        assert_eq!(hint(both, None), (Hint::Check, true));
        assert_eq!(
            hint(home, Some(&Error::Unreachable)),
            (Hint::Unrelated, true)
        );
        assert_eq!(
            hint(home, Some(&Error::AlternateUnreachableWithLocalNetworkOff)),
            (Hint::Unrelated, false)
        );
    }

    #[test]
    fn a_failure_keeps_the_first_time_in_a_row_and_a_reach_forgets_it() {
        let _one = lock(&super::super::tests::ONE_LEDGER);
        *lock(&PAUSE) = Pause::default();
        let start = Instant::now();
        failed("p1", "Studio", (Hint::Check, true), start);
        failed("p1", "Studio Mac", (Hint::Off, false), start + 30 * SECOND);
        {
            let pause = lock(&PAUSE);
            let d = &pause.down["p1"];
            assert_eq!(d.since, start);
            assert_eq!(
                (d.name.as_str(), d.hint, d.home),
                ("Studio Mac", Hint::Off, false)
            );
        }
        failed("p2", "Laptop", (Hint::Off, false), start);
        keep(&["p1".to_owned()].into_iter().collect());
        assert!(!lock(&PAUSE).down.contains_key("p2"));
        reached("p1");
        assert!(lock(&PAUSE).down.is_empty());
    }
}
