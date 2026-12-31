// SPDX-License-Identifier: Apache-2.0
//! The page's first reads, sent directly behind the signature.
use crate::error::{Error, Result};
use protocol::{BootEpoch, ClientFrame};

const MAX_FRAMES: usize = 32;
const MAX_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct Opening {
    /// Which of the page's openings this is, so the page knows whose answers
    /// come when it has replaced one that was already sent.
    number: u32,
    /// The boot the frames were made for: a computer in another one may not
    /// understand them.
    boot_epoch: BootEpoch,
    frames: Vec<String>,
}
impl Opening {
    /// Refuses anything but reads. A signature the computer is about to
    /// refuse, or a connection about to be dropped for a better one, must
    /// never have carried a command.
    pub fn new(number: u32, boot_epoch: BootEpoch, frames: Vec<serde_json::Value>) -> Result<Self> {
        let bad = || Error::Invalid("A connection can only open with reads.");
        if frames.len() > MAX_FRAMES {
            return Err(bad());
        }
        // Written again from what was understood, so nothing else goes along.
        let frames = frames
            .into_iter()
            .map(
                |frame| match serde_json::from_value(frame).map_err(|_| bad())? {
                    frame @ (ClientFrame::Query(_) | ClientFrame::Subscribe(_)) => {
                        serde_json::to_string(&frame).map_err(|_| bad())
                    }
                    _ => Err(bad()),
                },
            )
            .collect::<Result<Vec<_>>>()?;
        if frames.iter().map(String::len).sum::<usize>() > MAX_BYTES {
            return Err(bad());
        }
        Ok(Self {
            number,
            boot_epoch,
            frames,
        })
    }
}

/// Holds the opening for the next connection. It is closed from when a
/// connection could have sent one until that connection has ended, so an
/// opening that came too late is not kept for a later connection.
#[derive(Debug, Default)]
pub struct Slot {
    closed: bool,
    held: Option<Opening>,
    /// The opening this connection sent.
    sent: Option<u32>,
    /// A connection that sent one ended before it was signed in. Whatever the
    /// computer made of it, the next one signs in without.
    distrusted: bool,
}
impl Slot {
    pub fn set(&mut self, opening: Option<Opening>) {
        if !self.closed {
            self.held = opening;
        }
    }
    /// The frames to send to a computer in `boot`, about to be signed in to.
    pub fn take(&mut self, boot: &BootEpoch) -> Option<Vec<String>> {
        let open = !std::mem::replace(&mut self.closed, true);
        let opening = self
            .held
            .take()
            .filter(|o| open && !self.distrusted && o.boot_epoch == *boot)?;
        self.sent = Some(opening.number);
        Some(opening.frames)
    }
    /// A connection is signed in. Which opening it sent, if any.
    pub fn signed_in(&mut self) -> Option<u32> {
        self.closed = true;
        self.held = None;
        self.distrusted = false;
        self.sent.take()
    }
    /// That connection, or the attempt at one, is over.
    pub fn ended(&mut self) {
        self.closed = false;
        self.distrusted |= self.sent.take().is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opening(number: u32, boot: &BootEpoch) -> Opening {
        let query = json!({"type": "query", "query_id": protocol::QueryId::new(), "query": {"kind": "snapshot"}});
        Opening::new(number, *boot, vec![query]).unwrap()
    }

    #[test]
    fn only_reads_open_a_connection() {
        let boot = BootEpoch::new();
        for refused in [
            json!({"type": "command", "command_id": protocol::CommandId::new()}),
            json!({"type": "ping", "nonce": 1}),
            json!({"type": "authenticate", "signature": ""}),
            json!({"type": "nonsense"}),
            json!("query"),
        ] {
            assert!(
                Opening::new(1, boot, vec![refused.clone()]).is_err(),
                "{refused}"
            );
        }
        let query = json!({"type": "query", "query_id": protocol::QueryId::new(), "query": {"kind": "snapshot"}});
        assert!(Opening::new(1, boot, vec![query.clone(); MAX_FRAMES]).is_ok());
        assert!(Opening::new(1, boot, vec![query; MAX_FRAMES + 1]).is_err());
    }

    #[test]
    fn an_opening_is_used_once_by_the_connection_it_was_set_for() {
        let boot = BootEpoch::new();
        let mut slot = Slot::default();
        slot.set(Some(opening(1, &boot)));
        assert_eq!(slot.take(&boot).map(|f| f.len()), Some(1));
        // Late: this connection has gone out without it, and no other gets it.
        slot.set(Some(opening(2, &boot)));
        assert_eq!(slot.signed_in(), Some(1));
        slot.set(Some(opening(3, &boot)));
        slot.ended();
        assert!(slot.take(&boot).is_none());
        assert_eq!(slot.signed_in(), None);
        // Another boot of the computer may not understand it.
        slot.ended();
        slot.set(Some(opening(4, &boot)));
        assert!(slot.take(&BootEpoch::new()).is_none());
        // Refused with one, the next connection goes without.
        slot.ended();
        slot.set(Some(opening(5, &boot)));
        assert!(slot.take(&boot).is_some());
        slot.ended();
        slot.set(Some(opening(6, &boot)));
        assert!(slot.take(&boot).is_none());
        assert_eq!(slot.signed_in(), None);
        slot.ended();
        slot.set(Some(opening(7, &boot)));
        assert!(slot.take(&boot).is_some());
        assert_eq!(slot.signed_in(), Some(7));
    }
}
