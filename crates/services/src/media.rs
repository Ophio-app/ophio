// SPDX-License-Identifier: Apache-2.0
//! Which attached files are sound or video, going by what they hold.
//!
//! A name and a type come from whoever sent the file, and an agent's program
//! can go by either: given an MP3 named `.wav`, one refused the whole
//! message. So the content decides, and says which extension its copy needs.
//! Anything not recognized here is an ordinary file, read from its path.

use ports::MediaKind;
use std::io::{self, Read, Seek, SeekFrom};

/// What a sound or video file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sort {
    pub kind: MediaKind,
    pub media_type: &'static str,
    /// The extension programs know it by, without its dot.
    pub ext: &'static str,
}

const fn sound(media_type: &'static str, ext: &'static str) -> Option<Sort> {
    Some(Sort {
        kind: MediaKind::Sound,
        media_type,
        ext,
    })
}

const fn video(media_type: &'static str, ext: &'static str) -> Option<Sort> {
    Some(Sort {
        kind: MediaKind::Video,
        media_type,
        ext,
    })
}

impl Sort {
    /// Whether `name` already ends in this extension.
    pub fn fits(&self, name: &str) -> bool {
        name.rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(self.ext))
    }

    /// `name`, ending in this extension.
    pub fn named(&self, name: String) -> String {
        if self.fits(&name) {
            name
        } else {
            format!("{name}.{}", self.ext)
        }
    }
}

/// Room for the start of every format, and for a WebM's list of tracks.
const HEAD: u64 = 256 * 1024;

/// What `file` holds, or none if it isn't sound or video known here. Reads
/// its start, and steps over the rest to what says so.
pub(crate) fn identify(file: &mut (impl Read + Seek)) -> io::Result<Option<Sort>> {
    let head = read_at(file, 0, HEAD)?;
    let at = |offset: usize, magic: &[u8]| head.get(offset..offset + magic.len()) == Some(magic);
    let has = |what: &[u8]| {
        let start = &head[..head.len().min(4096)];
        start.windows(what.len()).any(|w| w == what)
    };
    Ok(if at(4, b"ftyp") {
        iso(file, &head)?
    } else if at(0, b"\x1a\x45\xdf\xa3") {
        matroska(&head)
    } else if at(0, b"OggS") {
        if has(b"\x80theora") {
            video("video/ogg", "ogv")
        } else if has(b"OpusHead") || has(b"\x01vorbis") || has(b"\x7fFLAC") {
            sound("audio/ogg", "ogg")
        } else {
            None
        }
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        sound("audio/wav", "wav")
    } else if at(0, b"RIFF") && at(8, b"AVI ") {
        video("video/x-msvideo", "avi")
    } else if at(0, b"ID3") {
        // The tag can hold a cover picture, so it can be long. What follows
        // it may be padded.
        let size = head.get(6..10).map_or(0, |b| {
            (b.iter()).fold(0u64, |n, b| (n << 7) | u64::from(b & 0x7f))
        });
        let after = read_at(file, 10 + size, 8192)?;
        (0..after.len())
            .any(|i| mp3_frame(&after[i..]).is_some())
            .then_some(())
            .and(sound("audio/mpeg", "mp3"))
    } else if at(0, b"fLaC") {
        sound("audio/flac", "flac")
    } else if at(0, b"FORM") && (at(8, b"AIFF") || at(8, b"AIFC")) {
        sound("audio/aiff", "aiff")
    } else if at(0, b"#!AMR") {
        sound("audio/amr", "amr")
    } else if mp3_frame(&head)
        // Two bytes alike are chance; a second frame where the first says
        // it ends is not.
        .is_some_and(|len| head.get(len..).is_some_and(|b| mp3_frame(b).is_some()))
    {
        sound("audio/mpeg", "mp3")
    } else {
        None
    })
}

fn read_at(file: &mut (impl Read + Seek), at: u64, most: u64) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.take(most).read_to_end(&mut out)?;
    Ok(out)
}

/// The length of the MPEG layer III frame `bytes` start with.
fn mp3_frame(bytes: &[u8]) -> Option<usize> {
    let &[a, b, c, _, ..] = bytes else {
        return None;
    };
    if a != 0xff || b & 0xe0 != 0xe0 || (b >> 1) & 3 != 1 {
        return None;
    }
    let first = match (b >> 3) & 3 {
        3 => true,
        0 | 2 => false,
        _ => return None,
    };
    let kbits: [usize; 16] = if first {
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ]
    } else {
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ]
    };
    let bits = kbits[usize::from(c >> 4)] * 1000;
    let rate = [44_100, 48_000, 32_000].get(usize::from((c >> 2) & 3))?
        / match (b >> 3) & 3 {
            3 => 1,
            2 => 2,
            _ => 4,
        };
    if bits == 0 {
        return None;
    }
    let samples = if first { 144 } else { 72 };
    Some(samples * bits / rate + usize::from((c >> 1) & 1))
}

/// WebM, or the wider format it comes from: which tracks it lists. Each
/// track names its codec, `V_…` for pictures and `A_…` for sound.
fn matroska(head: &[u8]) -> Option<Sort> {
    // The tracks come before the first cluster of sound and pictures, whose
    // bytes could look like anything.
    let cluster = head.windows(4).position(|w| w == b"\x1f\x43\xb6\x75");
    let head = &head[..cluster.unwrap_or(head.len())];
    let webm = head[..head.len().min(64)].windows(4).any(|w| w == b"webm");
    let codec = |kind: u8| {
        head.windows(4)
            .any(|w| w[0] == 0x86 && w[1] & 0x80 != 0 && w[2] == kind && w[3] == b'_')
    };
    match (codec(b'V'), codec(b'A'), webm) {
        (true, _, true) => video("video/webm", "webm"),
        (true, _, false) => video("video/x-matroska", "mkv"),
        (false, true, true) => sound("audio/webm", "webm"),
        (false, true, false) => sound("audio/x-matroska", "mka"),
        (false, false, _) => None,
    }
}

/// MP4, M4A, QuickTime and their kin: which tracks it lists.
fn iso(file: &mut (impl Read + Seek), head: &[u8]) -> io::Result<Option<Sort>> {
    let brand = head.get(8..12).unwrap_or_default();
    match brand {
        // Pictures.
        b"heic" | b"heix" | b"hevc" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif" | b"avis" => {
            return Ok(None);
        }
        // Sound by name. An audiobook's chapter pictures are a track of
        // their own, which doesn't make it a video.
        b"M4A " | b"M4B " => return Ok(sound("audio/mp4", "m4a")),
        _ => {}
    }
    let end = file.seek(SeekFrom::End(0))?;
    let (mut pictures, mut sounds) = (false, false);
    for (from, to) in boxes(file, 0, end, b"moov")? {
        for (from, to) in boxes(file, from, to, b"trak")? {
            for (from, to) in boxes(file, from, to, b"mdia")? {
                for (from, _) in boxes(file, from, to, b"hdlr")? {
                    match read_at(file, from + 8, 4)?.as_slice() {
                        b"vide" => pictures = true,
                        b"soun" => sounds = true,
                        _ => {}
                    }
                }
            }
        }
    }
    Ok(match (pictures, sounds) {
        (true, _) if brand == b"qt  " => video("video/quicktime", "mov"),
        (true, _) => video("video/mp4", "mp4"),
        (false, true) => sound("audio/mp4", "m4a"),
        (false, false) => None,
    })
}

/// Where the contents of each `kind` box between `from` and `to` lie. Gives
/// up on a list too long or too broken to be real.
fn boxes(
    file: &mut (impl Read + Seek),
    from: u64,
    to: u64,
    kind: &[u8; 4],
) -> io::Result<Vec<(u64, u64)>> {
    let mut found = Vec::new();
    let mut at = from;
    for _ in 0..1000 {
        let header = read_at(file, at, 16)?;
        let (Some(size), Some(name)) = (header.get(..4), header.get(4..8)) else {
            break;
        };
        let mut start = at + 8;
        let mut size = size.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
        if size == 1 {
            let Some(long) = header.get(8..16) else { break };
            size = long.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
            start = at + 16;
        } else if size == 0 {
            size = to.saturating_sub(at);
        }
        let Some(next) = at.checked_add(size).filter(|n| *n >= start && *n <= to) else {
            break;
        };
        if name == kind && found.len() < 64 {
            found.push((start, next));
        }
        at = next;
        if at >= to {
            break;
        }
    }
    Ok(found)
}

#[cfg(test)]
#[path = "media_tests.rs"]
pub(crate) mod tests;
