// SPDX-License-Identifier: Apache-2.0
//! The same recording timeline for every native prompt format.
use super::{HarnessError, ImageInput, PromptInput};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct FeedbackInput {
    /// Independent Live playback, not part of a movie timeline.
    pub live_playback: bool,
    /// A read-only WAV attachment, only for a recipient that accepts audio.
    pub audio: Option<PathBuf>,
    /// One offset from the start of the recording per image, in image order.
    pub frame_times_ms: Vec<u64>,
    /// Speech segments in time order, on the same clock as the frames.
    pub transcript: Vec<(u64, String)>,
}

#[derive(Debug)]
pub enum PromptPart<'a> {
    Text(String),
    Image(&'a ImageInput),
}

fn time(ms: u64) -> String {
    format!("{:02}:{:02}.{:03}", ms / 60_000, ms / 1000 % 60, ms % 1000)
}

impl FeedbackInput {
    pub const MAX_LIVE_WAV: u32 = 44 + 15 * 16_000 * 2;

    /// The single native recording format: WAV, PCM16, mono, 16 kHz, with
    /// one data chunk and no trailing data. Callers impose their time limits.
    pub fn valid_wav(header: &[u8; 44], len: u32) -> bool {
        const HZ: u32 = 16_000;
        len >= 46
            && len.is_multiple_of(2)
            && &header[..4] == b"RIFF"
            && header[4..8] == (len - 8).to_le_bytes()
            && &header[8..16] == b"WAVEfmt "
            && header[16..20] == 16u32.to_le_bytes()
            && header[20..22] == 1u16.to_le_bytes()
            && header[22..24] == 1u16.to_le_bytes()
            && header[24..28] == HZ.to_le_bytes()
            && header[28..32] == (HZ * 2).to_le_bytes()
            && header[32..34] == 2u16.to_le_bytes()
            && header[34..36] == 16u16.to_le_bytes()
            && &header[36..40] == b"data"
            && header[40..] == (len - 44).to_le_bytes()
    }
}

impl PromptInput {
    /// What follows the main instructions and any native audio. Keep a caption
    /// next to its image, and retain all speech when sampling fewer frames.
    /// Ordinary, unrecorded images are neither captioned nor sampled.
    pub fn attachments(&self, frame_limit: usize) -> Result<Vec<PromptPart<'_>>, HarnessError> {
        let Some(feedback) = &self.feedback else {
            return Ok(self.images.iter().map(PromptPart::Image).collect());
        };
        // Live playback has no movie clock. Never invent timestamps to
        // pair independently sampled stills with the audio.
        if feedback.live_playback {
            if feedback.audio.is_none()
                || !feedback.frame_times_ms.is_empty()
                || !feedback.transcript.is_empty()
                || self.images.len() > 4
            {
                return Err(HarnessError::Protocol(
                    "Invalid Live playback attachments.".into(),
                ));
            }
            return Ok(self.images.iter().map(PromptPart::Image).collect());
        }
        let times = &feedback.frame_times_ms;
        if times.len() != self.images.len()
            || !times.is_sorted()
            || !feedback.transcript.is_sorted_by_key(|(ms, _)| *ms)
        {
            return Err(HarnessError::Protocol(
                "The recording’s frames and speech do not match its timeline.".into(),
            ));
        }
        let mut parts = Vec::new();
        let mut speech = feedback.transcript.iter().peekable();
        let caption = |(ms, words): &(u64, String)| {
            PromptPart::Text(format!("[{}] Speech: {words}", time(*ms)))
        };
        let count = times.len().min(frame_limit);
        for i in 0..count {
            // Round to the nearest sample, keeping both endpoints if possible.
            let intervals = (count - 1).max(1);
            let index = (i * (times.len() - 1) + intervals / 2) / intervals;
            let ms = times[index];
            while let Some(segment) = speech.next_if(|(at, _)| *at < ms) {
                parts.push(caption(segment));
            }
            parts.push(PromptPart::Text(format!("[{}] Frame {}:", time(ms), i + 1)));
            parts.push(PromptPart::Image(&self.images[index]));
        }
        parts.extend(speech.map(caption));
        Ok(parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording() -> PromptInput {
        PromptInput {
            text: "A recording".into(),
            images: (0..6)
                .map(|i| ImageInput {
                    path: format!("{i}.jpg").into(),
                    media_type: "image/jpeg".into(),
                })
                .collect(),
            feedback: Some(FeedbackInput {
                audio: None,
                live_playback: false,
                frame_times_ms: vec![50, 100, 150, 200, 250, 60_750],
                transcript: vec![
                    (10, "before".into()),
                    (100, "still spoken".into()),
                    (200, "with the frame".into()),
                    (61_000, "after".into()),
                ],
            }),
            media: vec![],
        }
    }

    #[test]
    fn sampling_preserves_endpoints_captions_and_all_speech() {
        let input = recording();
        let labels = input
            .attachments(3)
            .unwrap()
            .into_iter()
            .map(|part| match part {
                PromptPart::Text(text) => text,
                PromptPart::Image(image) => image.path.display().to_string(),
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            [
                "[00:00.010] Speech: before",
                "[00:00.050] Frame 1:",
                "0.jpg",
                "[00:00.100] Speech: still spoken",
                "[00:00.200] Frame 2:",
                "3.jpg",
                "[00:00.200] Speech: with the frame",
                "[01:00.750] Frame 3:",
                "5.jpg",
                "[01:01.000] Speech: after",
            ]
        );
        assert_eq!(input.attachments(1).unwrap().len(), 6);
        assert_eq!(input.attachments(0).unwrap().len(), 4);
    }

    #[test]
    fn missing_movie_timing_is_not_implicit_permission_for_live_playback() {
        let mut input = recording();
        let f = input.feedback.as_mut().unwrap();
        f.audio = Some("clip.wav".into());
        f.frame_times_ms.clear();
        f.transcript.clear();
        assert!(input.attachments(24).is_err());
        input.feedback.as_mut().unwrap().live_playback = true;
        assert!(input.attachments(24).is_err());
        input.images.truncate(4);
        assert_eq!(input.attachments(24).unwrap().len(), 4);
    }

    #[test]
    fn mismatched_or_unordered_recordings_never_get_misleading_captions() {
        let mut input = recording();
        input.feedback.as_mut().unwrap().transcript.swap(0, 1);
        assert!(input.attachments(24).is_err());
        let mut input = recording();
        input.feedback.as_mut().unwrap().frame_times_ms.swap(0, 1);
        assert!(input.attachments(24).is_err());
        input.images.pop();
        assert!(input.attachments(24).is_err());
        input.feedback = None;
        assert_eq!(input.attachments(1).unwrap().len(), 5);
    }
}
