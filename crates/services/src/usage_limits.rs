// SPDX-License-Identifier: Apache-2.0
//! An account out of usage, carried to the agent tool's catalog entry so a
//! device can say so instead of "ready". Starting a run stays allowed: the
//! limit may lift before anyone says so, and only a reply proves it did.
use crate::CompanionHub;
use protocol::{
    ProtocolError,
    capability::{HarnessInfo, HarnessKind, UsageLimit},
    event::Event,
    time::Timestamp,
};

impl CompanionHub {
    pub(crate) fn usage_limited(
        &self,
        harness: HarnessKind,
        resets_at: Option<Timestamp>,
    ) -> Result<(), ProtocolError> {
        let reached_at = self.inner.clock.now();
        self.write(|tx| {
            set(
                tx,
                harness,
                Some(UsageLimit {
                    reached_at,
                    resets_at,
                }),
            )
        })
    }
}

/// A reply from the model on any run proves the account has usage again.
pub(crate) fn usage_returned(tx: &mut store::Write<'_>, harness: HarnessKind) -> store::Result<()> {
    /// The part of a stored catalog entry that says whether there is a limit
    /// to clear. Nearly every agent event finds none, so the rest of the
    /// catalog is not decoded for it.
    #[derive(serde::Deserialize)]
    struct Usage {
        kind: HarnessKind,
        #[serde(default)]
        usage_limit: Option<UsageLimit>,
    }
    // An entry without a limit leaves the key out, so where it appears
    // nowhere there is nothing to clear.
    let Some(json) = tx.read().text("meta", crate::CATALOG)? else {
        return Ok(());
    };
    if !json.contains(r#""usage_limit""#) {
        return Ok(());
    }
    let usage: Vec<Usage> = serde_json::from_str(&json)?;
    if !usage
        .iter()
        .any(|u| u.kind == harness && u.usage_limit.is_some())
    {
        return Ok(());
    }
    set(tx, harness, None)
}

fn set(
    tx: &mut store::Write<'_>,
    harness: HarnessKind,
    limit: Option<UsageLimit>,
) -> store::Result<()> {
    let mut harnesses: Vec<HarnessInfo> =
        tx.read().get("meta", crate::CATALOG)?.unwrap_or_default();
    let Some(info) = harnesses.iter_mut().find(|h| h.kind == harness) else {
        return Ok(());
    };
    if info.usage_limit == limit {
        return Ok(());
    }
    info.usage_limit = limit;
    tx.put("meta", crate::CATALOG, &harnesses)?;
    tx.emit(Event::HarnessesChanged { harnesses })?;
    Ok(())
}

/// A fresh probe knows nothing of usage; keep a recorded limit until its
/// reset time has passed.
pub(crate) fn carry(probed: &mut [HarnessInfo], stored: &[HarnessInfo], now: Timestamp) {
    for info in probed {
        info.usage_limit = stored
            .iter()
            .find(|s| s.kind == info.kind)
            .and_then(|s| s.usage_limit.clone())
            .filter(|l| l.resets_at.is_none_or(|at| at > now));
    }
}

/// Remember notices with the conversation, not the native process: each reply
/// may start a new process, and all phones must see the same saved timeline.
/// A UTC calendar day is used so the rule doesn't depend on a device's zone.
/// This record and the timeline note are written in the same transaction.
pub(crate) fn notice_once(
    tx: &mut store::Write<'_>,
    task: protocol::ids::TaskId,
    text: &str,
    now: Timestamp,
) -> store::Result<bool> {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Notices {
        day: i64,
        wording: std::collections::BTreeSet<String>,
    }
    let day = now.0.div_euclid(86_400_000);
    let mut notices: Notices = tx
        .read()
        .get("usage_notices", task)?
        .filter(|n: &Notices| n.day == day)
        .unwrap_or_else(|| Notices {
            day,
            wording: Default::default(),
        });
    if !notices.wording.insert(text.to_owned()) {
        return Ok(false);
    }
    tx.put("usage_notices", task, &notices)?;
    Ok(true)
}
