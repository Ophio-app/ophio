// SPDX-License-Identifier: Apache-2.0
//! Sound and video in a message, given to a model that takes them itself.
//!
//! What a model takes is what Codex's own model list says, never its name.
//! Codex carries sound in a message. It carries no video: a model that takes
//! it watches with OpenAI's video viewer, a tool Codex offers its models,
//! which shows moving pictures and sound from a file on this computer.
use crate::wire::Input;
use ports::{MediaInput, MediaKind};
use serde_json::Value;

/// The viewer, as Codex names the connected app it belongs to.
pub(crate) const VIEWER: &str = "connector_openai_video_tool";
/// Codex's server for the tools of connected apps.
pub(crate) const VIEWER_SERVER: &str = "codex_apps";
/// Leaves only the viewer on, of all connected apps but those the person
/// turned on by name in their own Codex settings.
pub(crate) const ONLY_VIEWER: &str =
    "apps={_default={enabled=false},connector_openai_video_tool={enabled=true}}";

/// Sounds a message carries at most, in bytes together.
const MAX_SOUND: u64 = 40 * 1024 * 1024;
/// Endings Codex sends to the model as sound. It reads the ending rather
/// than the content, and leaves anything else out without saying so.
const SOUNDS: [&str; 5] = ["mp3", "m4a", "wav", "ogg", "webm"];
/// What the viewer opens.
const VIDEOS: [&str; 2] = ["mp4", "webm"];

/// Whether `mcpServerStatus/list`, asked for the viewer alone, lists it.
pub(crate) fn lists_viewer(result: &Value) -> bool {
    let servers = result["data"].as_array().into_iter().flatten();
    servers
        .filter(|server| server["name"] == VIEWER_SERVER)
        .filter_map(|server| server["tools"].as_object())
        .flat_map(|tools| tools.values())
        .any(|tool| tool["_meta"]["connector_id"] == VIEWER)
}

/// What the model of a run takes itself.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Takes {
    pub sound: bool,
    pub video: bool,
}

/// Adds a message's sound and video to `input` for a model that takes them,
/// and says so where it can't be given one. The message already names each
/// file and where it is, so a model that takes neither needs nothing more.
/// `viewer` is whether this run has the video viewer.
pub(crate) fn give(input: &mut Vec<Input>, media: &[MediaInput], takes: Takes, viewer: bool) {
    let mut room = MAX_SOUND;
    for file in media {
        let name = Value::from(file.name.as_str());
        let path = Value::from(file.path.to_string_lossy());
        let ends_in = |endings: &[&str]| {
            (file.path.extension().and_then(|ext| ext.to_str()))
                .is_some_and(|ext| endings.iter().any(|e| ext.eq_ignore_ascii_case(e)))
        };
        let mut say = |text: String| {
            input.push(Input::Text {
                text,
                text_elements: vec![],
            });
        };
        match file.kind {
            MediaKind::Sound if !takes.sound => {}
            MediaKind::Sound if ends_in(&SOUNDS) && file.size <= room => {
                room -= file.size;
                say(format!(
                    "The sound of {name} follows. Listen to it yourself rather than working from a transcript or measurements."
                ));
                input.push(Input::LocalAudio {
                    path: file.path.clone(),
                });
            }
            MediaKind::Sound => say(format!(
                "You can hear sound, but {name} couldn’t be played to you: a message carries MP3, M4A, WAV, Ogg and WebM sound, up to 40 MB together. You haven’t heard it, so say so rather than describe how it sounds."
            )),
            MediaKind::Video if !takes.video => {}
            MediaKind::Video if !viewer => say(format!(
                "You can watch video, but your video viewer is off here, so you can’t watch {name} itself. If you use still pictures taken from it instead, say so, and don’t describe its movement, timing or sound as if you had seen and heard it."
            )),
            MediaKind::Video if ends_in(&VIDEOS) => say(format!(
                "Watch {name} yourself, with its sound, using your video viewer (video_view) on {path}. Don’t judge it from extracted still pictures, a transcript or measurements. Watch all of it that matters, and ask for more frames a second where things move fast."
            )),
            MediaKind::Video => say(format!(
                "You can watch video, but your video viewer (video_view) opens only MP4 and WebM, and {name} is neither. If you can make an MP4 copy with its sound, watch that; otherwise say you couldn’t watch it."
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(kind: MediaKind, name: &str, size: u64) -> MediaInput {
        MediaInput {
            kind,
            path: format!("/attached/{name}").into(),
            name: name.into(),
            media_type: String::new(),
            size,
        }
    }

    fn given(media: &[MediaInput], sound: bool, video: bool, viewer: bool) -> Vec<Value> {
        let mut input = vec![];
        give(&mut input, media, Takes { sound, video }, viewer);
        input
            .iter()
            .map(|i| serde_json::to_value(i).unwrap())
            .collect()
    }

    #[test]
    fn a_model_that_takes_neither_is_told_nothing_more() {
        let media = [
            file(MediaKind::Sound, "voice.mp3", 10),
            file(MediaKind::Video, "clip.mp4", 10),
        ];
        assert!(given(&media, false, false, true).is_empty());
    }

    #[test]
    fn a_model_that_hears_is_given_each_sound_after_its_name() {
        let media = [
            file(MediaKind::Sound, "voice.OGG", 10),
            file(MediaKind::Sound, "say \"hi\".mp3", 10),
        ];
        let given = given(&media, true, false, false);
        assert_eq!(given.len(), 4);
        assert!(given[0]["text"].as_str().unwrap().contains("\"voice.OGG\""));
        assert_eq!(
            given[1],
            json!({"type":"localAudio","path":"/attached/voice.OGG"})
        );
        assert!(
            (given[2]["text"].as_str().unwrap()).contains(r#""say \"hi\".mp3""#),
            "names are quoted as data"
        );
    }

    #[test]
    fn a_sound_that_cannot_be_played_is_owned_up_to() {
        // Codex drops these without a word, so the model would guess.
        let flac = given(&[file(MediaKind::Sound, "a.flac", 1)], true, true, true);
        assert_eq!(flac.len(), 1);
        assert!(flac[0]["text"].as_str().unwrap().contains("haven’t heard"));

        let media = [
            file(MediaKind::Sound, "a.wav", MAX_SOUND - 5),
            file(MediaKind::Sound, "b.wav", 6),
            file(MediaKind::Sound, "c.wav", 5),
        ];
        let given = given(&media, true, true, true);
        let played: Vec<_> = given.iter().filter_map(|v| v["path"].as_str()).collect();
        assert_eq!(played, ["/attached/a.wav", "/attached/c.wav"]);
        assert!(given[2]["text"].as_str().unwrap().contains("\"b.wav\""));
    }

    #[test]
    fn video_is_watched_only_with_the_viewer() {
        let clip = [file(MediaKind::Video, "clip.mp4", 10)];
        let on = given(&clip, true, true, true);
        let text = on[0]["text"].as_str().unwrap();
        assert!(text.contains("\"/attached/clip.mp4\""), "{text}");
        let off = given(&clip, true, true, false);
        let text = off[0]["text"].as_str().unwrap();
        assert!(text.contains("viewer is off"), "{text}");
        assert!(!text.contains("/attached"), "{text}");
        let mov = given(&[file(MediaKind::Video, "a.mov", 1)], true, true, true);
        assert!(mov[0]["text"].as_str().unwrap().contains("neither"));
    }

    #[test]
    fn the_viewer_is_known_by_its_app_not_its_tools_names() {
        let status = |server: &str, connector: &str| json!({"data":[{"name":server,"tools":{"renamed":{"_meta":{"connector_id":connector}}}}]});
        assert!(lists_viewer(&status(VIEWER_SERVER, VIEWER)));
        assert!(!lists_viewer(&status(VIEWER_SERVER, "connector_other")));
        // A server of the person's own can't pass for it.
        assert!(!lists_viewer(&status("mine", VIEWER)));
        assert!(!lists_viewer(&json!({"data":[]})));
        assert!(ONLY_VIEWER.contains(VIEWER));
    }
}
