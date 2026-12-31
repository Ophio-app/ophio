// SPDX-License-Identifier: Apache-2.0
//! Keeps an open preview on the app's current connection to the computer.
//!
//! The computer ties each preview stream to the control connection that owns
//! it. A phone changing networks, or a computer restarting, ends that
//! connection and makes another a moment later. The page stays open through
//! the change, and its next requests go through the new connection.
use super::{Connector, Cut, Events, PreviewState};
use crate::error::{Error, Result};
use async_trait::async_trait;
use protocol::ErrorCode;
use std::{sync::Arc, time::Duration};
use tokio::{io::DuplexStream, sync::watch, time::Instant};
use tokio_util::sync::CancellationToken;

/// How often an open preview asks whether the computer still allows it.
const CHECK: Duration = Duration::from_secs(5);
/// How often a preview without its connection looks for the next one.
const RETRY: Duration = Duration::from_secs(1);
/// How long a page's request waits for the connection to come back.
const WAIT: Duration = Duration::from_secs(12);
/// How long the computer may refuse before the refusal stands. A connection
/// that just ended is refused too, until the phone has made its next one.
const REFUSED: Duration = Duration::from_secs(12);

/// Streams through one control connection, and when that connection ends.
#[derive(Clone)]
pub struct Live {
    pub connector: Arc<dyn Connector>,
    pub control: CancellationToken,
}
/// Where the app keeps its connection to the preview's computer.
#[async_trait]
pub trait Source: Send + Sync {
    /// The connection now. An error means there is none at the moment.
    async fn live(&self) -> Result<Live>;
    /// Whether the app is still keeping one. Not once the person has removed
    /// the computer, or the app's screen that opened the preview is gone.
    async fn kept(&self) -> bool;
}

enum Trouble {
    /// The connection was lost. The next one may be moments away.
    Dropped,
    /// The computer answered, and the page's own server didn't.
    ServerDown,
    /// As many streams as the computer allows are open: the page is in use.
    Full,
    /// The computer refuses this connection, or this phone.
    Refused,
    /// The preview is over.
    Ended,
}
fn trouble(error: &Error) -> Trouble {
    match error {
        Error::Remote(remote) => match remote.code {
            ErrorCode::Conflict | ErrorCode::TemporarilyUnavailable => Trouble::ServerDown,
            ErrorCode::LimitExceeded => Trouble::Full,
            ErrorCode::PermissionDenied => Trouble::Refused,
            // How a computer that is shutting down answers.
            ErrorCode::Expired => Trouble::Dropped,
            _ => Trouble::Ended,
        },
        error if error.failure().is_some() => Trouble::Ended,
        _ => Trouble::Dropped,
    }
}

/// Why a preview that is over closed, as the app's screen words it.
fn ended(error: &Error) -> String {
    match (error.remote_code(), error.failure()) {
        (Some(ErrorCode::NotFound), _) => "removed".to_owned(),
        (_, Some("revoked" | "unauthenticated")) => "device_revoked".to_owned(),
        _ => error.connection_message(),
    }
}

/// Follows the connection until the preview has to close, and says why.
pub(super) async fn follow(
    id: String,
    source: Arc<dyn Source>,
    live: watch::Sender<Option<Live>>,
    address: String,
    events: Arc<dyn Events>,
) -> String {
    let mut told = PreviewState::Open {
        connected_address: address,
    };
    let mut tell = |state: PreviewState| {
        if told != state {
            told = state.clone();
            events.emit(&id, state);
        }
    };
    let mut refused: Option<Instant> = None;
    let mut wait = CHECK;
    loop {
        let current = live.borrow().clone();
        let Some(Live { connector, control }) = current else {
            tokio::time::sleep(wait).await;
            match source.live().await {
                // Offered to the page only once a stream through it opens.
                Ok(next) => match stream(&next).await {
                    Ok((_, address, _)) => {
                        refused = None;
                        live.send_replace(Some(next));
                        tell(PreviewState::Open {
                            connected_address: address,
                        });
                        wait = CHECK;
                    }
                    Err(error) => match trouble(&error) {
                        Trouble::ServerDown => {
                            refused = None;
                            live.send_replace(Some(next));
                            tell(PreviewState::ServerStopped);
                            wait = CHECK;
                        }
                        Trouble::Refused
                            if refused.get_or_insert_with(Instant::now).elapsed() < REFUSED =>
                        {
                            wait = RETRY;
                        }
                        Trouble::Refused | Trouble::Ended => return ended(&error),
                        Trouble::Dropped | Trouble::Full => wait = RETRY,
                    },
                },
                Err(_) if source.kept().await => wait = RETRY,
                Err(_) => return "lost_connection".to_owned(),
            }
            continue;
        };
        let checked = tokio::select! {
            biased;
            _ = control.cancelled() => Err(Error::Closed),
            checked = async {
                tokio::time::sleep(wait).await;
                connector.open().await
            } => checked,
        };
        match checked.map_err(|error| (trouble(&error), error)) {
            Ok((_, address, _)) => {
                refused = None;
                tell(PreviewState::Open {
                    connected_address: address,
                });
            }
            Err((Trouble::Full, _)) => {}
            Err((Trouble::ServerDown, _)) => tell(PreviewState::ServerStopped),
            Err((Trouble::Ended, error)) => return ended(&error),
            Err((why @ (Trouble::Dropped | Trouble::Refused), _)) => {
                if matches!(why, Trouble::Refused) {
                    refused.get_or_insert_with(Instant::now);
                }
                live.send_replace(None);
                tell(PreviewState::Reconnecting);
                // Often there already: a phone opens its next connection
                // before it closes the last.
                wait = Duration::ZERO;
            }
        }
    }
}

async fn stream(live: &Live) -> Result<(DuplexStream, String, Cut)> {
    tokio::select! {
        biased;
        _ = live.control.cancelled() => Err(Error::Closed),
        opened = live.connector.open() => opened,
    }
}

/// A stream for one request, which waits out a short break in the
/// connection. Nothing has been sent yet, so trying again repeats nothing.
pub(super) async fn open_stream(
    mut live: watch::Receiver<Option<Live>>,
) -> Result<(DuplexStream, String, Cut)> {
    let opened = async {
        loop {
            let now = live
                .wait_for(Option::is_some)
                .await
                .map_err(|_| Error::Closed)?
                .clone()
                .ok_or(Error::Closed)?;
            match stream(&now).await {
                Err(error)
                    if matches!(
                        trouble(&error),
                        Trouble::Dropped | Trouble::Refused | Trouble::Full
                    ) =>
                {
                    tokio::time::sleep(RETRY / 2).await;
                }
                done => return done,
            }
        }
    };
    tokio::time::timeout(WAIT, opened)
        .await
        .map_err(|_| Error::Timeout)?
}
