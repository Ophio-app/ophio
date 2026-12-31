// SPDX-License-Identifier: Apache-2.0
use ports::Clock;
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct Backoff {
    failures: u32,
    /// Connections in a row that were made but didn't last.
    short: u32,
    /// The last connection was a stable one, so the next attempt waits for
    /// nothing.
    at_once: bool,
}
/// The waits after each failure in a row, in milliseconds, before jitter.
/// What drops a connection is usually over in a moment: the phone changed
/// networks, or the computer restarted Øphio.
const WAITS: [u64; 7] = [500, 1000, 2000, 4000, 8000, 16_000, MAX_WAIT];
const MAX_WAIT: u64 = 30_000;
#[derive(Debug)]
pub struct Retry {
    pub at: Instant,
    pub wall_ms: i64,
}
/// How long a connection has to last before the next one starts at once, and
/// the waits after it from the shortest again. One the computer accepts and
/// then ends at once is a failure like any other, so its retries wait longer
/// each time.
pub const STABLE: Duration = Duration::from_secs(10);
/// Who asked the link to try again now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ask {
    /// The page, for no reason it says.
    Page,
    /// The app came back to the screen, or the network came back.
    Event,
    /// The person tapped Retry.
    Person,
}
impl Ask {
    pub fn named(name: Option<&str>) -> Self {
        match name {
            Some("person") => Self::Person,
            Some("event") => Self::Event,
            _ => Self::Page,
        }
    }
    /// How soon after the last request that ended a wait this one may.
    fn spacing(self) -> Duration {
        match self {
            Self::Person => Duration::ZERO,
            Self::Event => Duration::from_secs(1),
            Self::Page => Duration::from_secs(5),
        }
    }
}
/// Requests to try now. One ends the wait at once unless another did too
/// recently for its kind. The page's is then dropped, not held, and the wait
/// runs its course, so a page asking on every failure can't turn the waits
/// into a storm or flatten their doubling. An event's is held until its
/// spacing is over: nothing else says that the network came back.
#[derive(Debug, Default)]
pub struct Asks {
    last: Option<Instant>,
}
impl Asks {
    /// Whether `ask`, made at `now`, ends the wait.
    pub fn take(&mut self, ask: Ask, now: Instant) -> bool {
        let soon = self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < ask.spacing());
        if !soon {
            self.last = Some(now);
        }
        !soon
    }
    /// When an event asking now may end a wait.
    pub fn event_due(&self, now: Instant) -> Instant {
        self.last.map_or(now, |last| last + Ask::Event.spacing())
    }
}

impl Backoff {
    /// A connection ended after lasting `lasted`.
    pub fn ended_after(&mut self, lasted: Duration) {
        self.at_once = lasted >= STABLE;
        // Failures to reach the computer are over with. Reaching it only to
        // lose it again is not.
        self.failures = if self.at_once { 0 } else { self.short };
        self.short = if self.at_once { 0 } else { self.short + 1 };
    }
    /// The network or the person may have changed what the failures were
    /// about, so the next waits are short again, though not the shortest.
    pub fn shorten(&mut self) {
        self.failures = self.failures.min(1);
    }
    /// Whether connections keep ending soon after they are made.
    pub fn unsteady(&self) -> bool {
        self.short > 3
    }
    pub fn next(&mut self, clock: &dyn Clock, entropy: u16) -> Retry {
        let delay = if std::mem::take(&mut self.at_once) {
            0
        } else {
            let base = WAITS[(self.failures as usize).min(WAITS.len() - 1)];
            self.failures = self.failures.saturating_add(1);
            // ±20% jitter avoids synchronized reconnects.
            (base * (800 + u64::from(entropy) * 400 / 65535) / 1000).min(MAX_WAIT)
        };
        Retry {
            at: clock.monotonic() + Duration::from_millis(delay),
            wall_ms: clock.now().0.saturating_add(delay as i64),
        }
    }
}
pub async fn wait(clock: &dyn Clock, end: Instant) {
    loop {
        let left = end.saturating_duration_since(clock.monotonic());
        if left.is_zero() {
            return;
        }
        tokio::time::sleep(left.min(Duration::from_millis(100))).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug)]
    struct Fake {
        mono: Instant,
        wall: i64,
    }
    impl Clock for Fake {
        fn now(&self) -> protocol::time::Timestamp {
            protocol::time::Timestamp(self.wall)
        }
        fn monotonic(&self) -> Instant {
            self.mono
        }
    }
    #[test]
    fn a_page_asking_on_every_failure_is_dropped_but_the_person_is_not() {
        let start = Instant::now();
        let at = |s: f64| start + Duration::from_secs_f64(s);
        let mut asks = Asks::default();
        // The first ends the wait; the page's next ones within 5 s are
        // dropped, and dropping one doesn't push the next turn later.
        assert!(asks.take(Ask::Page, at(0.0)));
        assert!(!asks.take(Ask::Page, at(0.1)));
        assert!(!asks.take(Ask::Page, at(4.9)));
        assert!(asks.take(Ask::Page, at(5.0)));
        // Coming back to the app or the network waits a second at most.
        assert!(!asks.take(Ask::Event, at(5.5)));
        assert!(asks.take(Ask::Event, at(6.0)));
        // The person's Retry always goes through.
        assert!(asks.take(Ask::Person, at(6.0)));
        assert!(asks.take(Ask::Person, at(6.01)));
        assert_eq!(Ask::named(Some("person")), Ask::Person);
        assert_eq!(Ask::named(Some("event")), Ask::Event);
        assert_eq!(Ask::named(None), Ask::Page);
    }
    #[test]
    fn exponential_jitter_cap_reset_and_wall_clock_independence() {
        let mut clock = Fake {
            mono: Instant::now(),
            wall: 100000,
        };
        let mut b = Backoff::default();
        let waits = |b: &mut Backoff, entropy| {
            let retry = b.next(&clock, entropy);
            let wait = retry.at.duration_since(clock.mono).as_millis();
            assert_eq!(retry.wall_ms, clock.wall + wait as i64);
            wait
        };
        for ms in [400, 800, 1600, 3200, 6400, 12800, 24000, 24000] {
            assert_eq!(waits(&mut b, 0), ms);
        }
        assert_eq!(waits(&mut b, u16::MAX), 30000);
        // Reaching the computer does, but losing it again at once counts.
        // Each in a row makes the next wait longer.
        for ms in [400, 800, 1600, 3200] {
            assert!(!b.unsteady());
            b.ended_after(Duration::from_millis(20));
            assert_eq!(waits(&mut b, 0), ms);
        }
        assert!(b.unsteady());
        // After a stable one the next attempt waits for nothing, once.
        b.ended_after(STABLE);
        assert!(!b.unsteady());
        assert_eq!(waits(&mut b, u16::MAX), 0);
        assert_eq!(waits(&mut b, u16::MAX), 600);
        assert_eq!(waits(&mut b, u16::MAX), 1200);
        // The network came back: short waits, but never the storm of an
        // attempt at once each time.
        b.shorten();
        assert_eq!(waits(&mut b, 0), 800);
        clock.wall = -1000;
        assert_eq!(b.next(&clock, 0).wall_ms, 600);
    }
}
