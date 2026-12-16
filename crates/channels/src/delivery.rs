// SPDX-License-Identifier: Apache-2.0
//! A reply can span several platform messages. Remember only confirmed posts.
use crate::{Error, Result};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, OwnedMutexGuard},
    time::Instant,
};

const MAX_REPLIES: usize = 256;
const KEEP_FOR: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, PartialEq, Eq, Hash)]
struct ReplyKey {
    chat: String,
    first: String,
    thread: Option<String>,
}

struct SentPart {
    id: String,
    text: String,
}
struct Progress {
    parts: Vec<SentPart>,
    touched: Instant,
}
impl Default for Progress {
    fn default() -> Self {
        Self {
            parts: Vec::new(),
            touched: Instant::now(),
        }
    }
}

#[derive(Default)]
pub(crate) struct Deliveries {
    replies: Mutex<HashMap<ReplyKey, Arc<Mutex<Progress>>>>,
}

pub(crate) enum Part<'a> {
    Write {
        id: Option<&'a str>,
        first: bool,
        text: &'a str,
    },
    Delete(&'a str),
}

pub(crate) trait PartTransport: Sync {
    /// Returns the platform message ID after posting a new part.
    fn write(&self, part: Part<'_>) -> impl Future<Output = Result<Option<String>>> + Send;
}

impl Deliveries {
    async fn lock(
        &self,
        chat: &str,
        first: &str,
        thread: Option<&str>,
    ) -> OwnedMutexGuard<Progress> {
        let key = ReplyKey {
            chat: chat.into(),
            first: first.into(),
            thread: thread.map(str::to_owned),
        };
        let entry = {
            let mut replies = self.replies.lock().await;
            // Keep active deliveries (including anyone waiting on their lock),
            // but drop completed single-part or abandoned multipart replies.
            replies.retain(|_, value| {
                Arc::strong_count(value) > 1
                    || value.try_lock().is_ok_and(|value| {
                        !value.parts.is_empty() && value.touched.elapsed() < KEEP_FOR
                    })
            });
            if let Some(value) = replies.get(&key) {
                Arc::clone(value)
            } else {
                if replies.len() >= MAX_REPLIES {
                    let oldest = replies
                        .iter()
                        .filter(|(_, value)| Arc::strong_count(value) == 1)
                        .filter_map(|(key, value)| {
                            value.try_lock().ok().map(|value| (key, value.touched))
                        })
                        .min_by_key(|(_, touched)| *touched)
                        .map(|(key, _)| key.clone());
                    if let Some(oldest) = oldest {
                        replies.remove(&oldest);
                    }
                }
                let entry = Arc::new(Mutex::new(Progress::default()));
                if replies.len() < MAX_REPLIES {
                    replies.insert(key, Arc::clone(&entry));
                }
                entry
            }
        };
        entry.lock_owned().await
    }

    /// An edit can resume from its first message ID. Unkeyed sends always start
    /// a new reply, even when its text matches another one. Only a known success
    /// advances progress; a lost response cannot prove whether a post arrived.
    pub(crate) async fn deliver(
        &self,
        chat: &str,
        id: Option<&str>,
        thread: Option<&str>,
        chunks: Vec<String>,
        transport: &impl PartTransport,
    ) -> Result<String> {
        let mut progress = match id {
            Some(id) => Some(self.lock(chat, id, thread).await),
            None => None,
        };
        let mut new_parts = Vec::new();
        let parts = progress.as_mut().map_or(&mut new_parts, |p| &mut p.parts);
        let result = async {
            let mut chunks = chunks.into_iter();
            let first_text = chunks.next().ok_or(Error::PlatformProtocol)?;
            let posted = transport
                .write(Part::Write {
                    id,
                    first: true,
                    text: &first_text,
                })
                .await?;
            let first = id
                .map(str::to_owned)
                .or(posted)
                .ok_or(Error::PlatformProtocol)?;
            let remaining = chunks.len();
            for (index, text) in chunks.enumerate() {
                if let Some(part) = parts.get_mut(index) {
                    if part.text != text {
                        transport
                            .write(Part::Write {
                                id: Some(&part.id),
                                first: false,
                                text: &text,
                            })
                            .await?;
                        part.text = text;
                    }
                } else {
                    let id = transport
                        .write(Part::Write {
                            id: None,
                            first: false,
                            text: &text,
                        })
                        .await?
                        .ok_or(Error::PlatformProtocol)?;
                    parts.push(SentPart { id, text });
                }
            }
            // A newer edit (or a rebuilt reply on retry) can have fewer parts.
            while parts.len() > remaining {
                let part = parts.last().expect("extra part");
                transport.write(Part::Delete(&part.id)).await?;
                parts.pop();
            }
            Ok(first)
        }
        .await;
        if let Some(mut progress) = progress {
            progress.touched = Instant::now();
        } else if let Ok(first) = &result
            && !new_parts.is_empty()
        {
            self.lock(chat, first, thread).await.parts = new_parts;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn continuation_history_is_bounded_and_expires_without_evicting_active_replies() {
        let deliveries = Deliveries::default();
        for n in 0..=MAX_REPLIES {
            let key = n.to_string();
            deliveries
                .lock("42", &key, None)
                .await
                .parts
                .push(SentPart {
                    id: key,
                    text: "sent".into(),
                });
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let oldest = ReplyKey {
            chat: "42".into(),
            first: "0".into(),
            thread: None,
        };
        {
            let replies = deliveries.replies.lock().await;
            assert_eq!(replies.len(), MAX_REPLIES);
            assert!(!replies.contains_key(&oldest));
        }
        let active = deliveries.lock("42", "1", None).await;
        tokio::time::advance(KEEP_FOR).await;
        let new = deliveries.lock("42", "new", None).await;
        assert_eq!(deliveries.replies.lock().await.len(), 2);
        assert_eq!(active.parts.len(), 1);
        assert!(new.parts.is_empty());
    }
}
