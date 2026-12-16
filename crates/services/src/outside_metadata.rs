// SPDX-License-Identifier: Apache-2.0
//! Share one read-only T3 snapshot across outside conversation requests.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
pub(crate) use store::outside_metadata::T3Snapshot;

pub(crate) struct Cached {
    pub(crate) at: Instant,
    pub(crate) snapshot: Arc<T3Snapshot>,
    pub(crate) error: Option<String>,
}

impl crate::CompanionHub {
    pub(crate) async fn outside_t3_snapshot(&self) -> (Arc<T3Snapshot>, Option<String>) {
        let mut last = self.inner.observed.t3.lock().await;
        let now = self.inner.clock.monotonic();
        let cached = if let Some(last) = last
            .as_ref()
            .filter(|last| now.saturating_duration_since(last.at) < Duration::from_secs(10))
        {
            last
        } else {
            let result = tokio::task::spawn_blocking(store::outside_metadata::read)
                .await
                .unwrap_or_else(|_| {
                    Err("Øphio could not read T3 Code’s conversation database.".into())
                });
            last.insert(match result {
                Ok(snapshot) => Cached {
                    at: now,
                    snapshot: snapshot.into(),
                    error: None,
                },
                Err(error) => Cached {
                    at: now,
                    snapshot: Arc::default(),
                    error: Some(error),
                },
            })
        };
        (cached.snapshot.clone(), cached.error.clone())
    }
}
