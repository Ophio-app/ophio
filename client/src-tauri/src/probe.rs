// SPDX-License-Identifier: Apache-2.0
//! Whether a connection that looks alive still is. The app comes back from
//! the background, or the phone from another network, with a socket nothing
//! will ever arrive on again, and nothing says so. A probe asks the computer
//! for a sign of life, and lines up another connection when none comes.
use crate::{
    error::Result,
    network::{Connected, Heard},
};
use std::{pin::Pin, time::Duration};
use tokio::time::Instant;

/// How long the computer has to answer: a few round trips, and not less than
/// a second, which a phone's radio can take to wake.
const GRACE: Duration = Duration::from_secs(1);
const MOST_GRACE: Duration = Duration::from_secs(3);
/// Probes start at least this far apart, however often one is asked for.
const SPACING: Duration = Duration::from_secs(1);
/// What arrives this soon after the ping may have been on its way, or waiting
/// in the phone, since before the connection died. Later, it is a sign of
/// life even without the pong, which a large message can hold up.
const STALE: Duration = Duration::from_millis(250);
/// How long after the ping the page is still told nothing. Then the link is
/// offline as far as anyone can tell, whatever comes of the new connection.
const GIVE_UP: Duration = Duration::from_secs(4);
/// Between attempts at another connection while the phone has no network.
const AGAIN: Duration = Duration::from_millis(500);
/// An attempt to connect this old when the app or the network comes back may
/// be on a network that is gone, so it starts over.
pub const OLD_ATTEMPT: Duration = Duration::from_secs(3);

/// What a probe's ping carries, and so its pong.
pub const ALIVE: &[u8] = b"alive?";

pub type Attempt<'a> = Pin<Box<dyn Future<Output = Result<Box<Connected>>> + Send + 'a>>;

pub struct Probe<'a> {
    round_trip: Duration,
    /// When the next ping goes out, once a check is asked for.
    due: Option<Instant>,
    /// When the last one did.
    sent: Option<Instant>,
    stage: Stage<'a>,
}
enum Stage<'a> {
    Alive,
    /// The computer has not answered the last ping yet.
    Waiting,
    /// Its answer is late, so another connection is being made.
    Replacing {
        attempt: Option<Attempt<'a>>,
        /// When the attempt started, or when to make the next.
        at: Instant,
    },
}
pub enum Turn {
    /// Ask the computer for a sign of life.
    Ping,
    /// It gave none in time, or an attempt to replace it failed: make another
    /// connection.
    Replace,
    /// Another connection is there, or can't be had.
    Replaced(Result<Box<Connected>>),
    /// None was there in time.
    GiveUp,
}
impl<'a> Probe<'a> {
    pub fn new(round_trip: Duration) -> Self {
        Self {
            round_trip,
            due: None,
            sent: None,
            stage: Stage::Alive,
        }
    }
    /// Something may have ended the connection unseen. Checks asked for while
    /// one is under way come down to one more after it.
    pub fn check(&mut self) {
        let now = Instant::now();
        match &mut self.stage {
            Stage::Replacing { attempt, at } => {
                if attempt.is_some() && now.duration_since(*at) >= OLD_ATTEMPT {
                    *attempt = None;
                    *at = now;
                }
            }
            _ => {
                let due = self.sent.map_or(now, |sent| now.max(sent + SPACING));
                self.due.get_or_insert(due);
            }
        }
    }
    /// Whether it will be known soon if the computer is there, so that its
    /// silence so far proves nothing.
    pub fn under_way(&self) -> bool {
        self.due.is_some() || !matches!(self.stage, Stage::Alive)
    }
    /// Nothing is lost when this is dropped before it returns.
    pub async fn turn(&mut self) -> Turn {
        let sent = self.sent.unwrap_or_else(Instant::now);
        match &mut self.stage {
            Stage::Alive => match self.due {
                Some(due) => {
                    tokio::time::sleep_until(due).await;
                    Turn::Ping
                }
                None => std::future::pending().await,
            },
            Stage::Waiting => {
                let grace = (self.round_trip * 4).clamp(GRACE, MOST_GRACE);
                tokio::time::sleep_until(sent + grace).await;
                Turn::Replace
            }
            Stage::Replacing { attempt, at } => {
                let next = async {
                    match attempt {
                        Some(dialing) => {
                            let ended = dialing.await;
                            *attempt = None;
                            Turn::Replaced(ended)
                        }
                        None => {
                            tokio::time::sleep_until(*at).await;
                            Turn::Replace
                        }
                    }
                };
                tokio::time::timeout_at(sent + GIVE_UP, next)
                    .await
                    .unwrap_or(Turn::GiveUp)
            }
        }
    }
    /// The ping goes out now. What its pong will carry.
    pub fn ping(&mut self) -> Vec<u8> {
        self.due = None;
        self.sent = Some(Instant::now());
        self.stage = Stage::Waiting;
        ALIVE.to_vec()
    }
    pub fn ponged(&mut self) {
        if let (Stage::Waiting, Some(sent)) = (&self.stage, self.sent) {
            self.round_trip = sent.elapsed();
        }
        self.stage = Stage::Alive;
    }
    /// Whether the computer has given a sign of life since the ping. Ends the
    /// probe, and any attempt to replace the connection, if so.
    pub fn alive(&mut self, heard: &Heard) -> bool {
        if !matches!(self.stage, Stage::Alive)
            && self
                .sent
                .is_some_and(|sent| heard.silent_for() + STALE < sent.elapsed())
        {
            self.stage = Stage::Alive;
        }
        matches!(self.stage, Stage::Alive)
    }
    pub fn replace(&mut self, attempt: Attempt<'a>) {
        self.stage = Stage::Replacing {
            attempt: Some(attempt),
            at: Instant::now(),
        };
    }
    /// The attempt failed. Another follows soon, unless it is given up first.
    pub fn retry(&mut self) {
        self.stage = Stage::Replacing {
            attempt: None,
            at: Instant::now() + AGAIN,
        };
    }
    /// The attempt still under way, for whoever goes on with it.
    pub fn attempt(self) -> Option<Attempt<'a>> {
        match self.stage {
            Stage::Replacing { attempt, .. } => attempt,
            _ => None,
        }
    }
}
