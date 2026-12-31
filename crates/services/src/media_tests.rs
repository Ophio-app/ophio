// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::io::Cursor;

/// One box of an MP4: its length, its name and what it holds.
fn boxed(name: &[u8; 4], holds: &[u8]) -> Vec<u8> {
    let mut out = (8 + holds.len() as u32).to_be_bytes().to_vec();
    out.extend(name);
    out.extend(holds);
    out
}

/// An MP4 of `brand` with a track of each of `tracks`, its list of tracks
/// after its sound and pictures, as cameras write it.
pub(crate) fn mp4(brand: &[u8; 4], tracks: &[&[u8; 4]]) -> Vec<u8> {
    let tracks: Vec<u8> = tracks
        .iter()
        .flat_map(|kind| {
            let handler = [&[0; 8][..], *kind, &[0; 12]].concat();
            boxed(b"trak", &boxed(b"mdia", &boxed(b"hdlr", &handler)))
        })
        .collect();
    [
        boxed(b"ftyp", &[&brand[..], &[0; 4]].concat()),
        boxed(b"mdat", &[7; 3000]),
        boxed(b"moov", &[boxed(b"mvhd", &[0; 100]), tracks].concat()),
    ]
    .concat()
}

/// Two frames of MPEG-1 layer III at 128 kbit/s and 44.1 kHz.
pub(crate) fn mp3() -> Vec<u8> {
    let mut frame = vec![0xff, 0xfb, 0x90, 0x00];
    frame.resize(417, 0);
    [frame.clone(), frame].concat()
}

pub(crate) fn wav() -> Vec<u8> {
    b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data\x02\0\0\0\0\0"
        .to_vec()
}

fn matroska_file(doctype: &[u8], codecs: &[&[u8]], rest: &[u8]) -> Vec<u8> {
    let mut out = b"\x1a\x45\xdf\xa3\x93\x42\x82".to_vec();
    out.push(0x80 | doctype.len() as u8);
    out.extend(doctype);
    for codec in codecs {
        out.push(0x86);
        out.push(0x80 | codec.len() as u8);
        out.extend(*codec);
    }
    out.extend(b"\x1f\x43\xb6\x75");
    out.extend(rest);
    out
}

fn is(bytes: &[u8]) -> Option<(MediaKind, &'static str)> {
    identify(&mut Cursor::new(bytes))
        .unwrap()
        .map(|sort| (sort.kind, sort.ext))
}

#[test]
fn sound_and_video_are_told_by_what_they_hold() {
    use MediaKind::{Sound, Video};
    assert_eq!(is(&wav()), Some((Sound, "wav")));
    assert_eq!(is(&mp3()), Some((Sound, "mp3")));
    assert_eq!(is(b"OggS\0\0\0\0OpusHead"), Some((Sound, "ogg")));
    assert_eq!(is(b"OggS\0\0\0\0\x80theora"), Some((Video, "ogv")));
    assert_eq!(is(b"fLaC\0\0\0\x22"), Some((Sound, "flac")));
    assert_eq!(is(b"FORM\0\0\0\0AIFFCOMM"), Some((Sound, "aiff")));
    assert_eq!(is(b"RIFF\0\0\0\0AVI LIST"), Some((Video, "avi")));

    let both: &[&[u8; 4]] = &[b"soun", b"vide"];
    assert_eq!(is(&mp4(b"isom", both)), Some((Video, "mp4")));
    assert_eq!(is(&mp4(b"qt  ", both)), Some((Video, "mov")));
    // Sound alone in an MP4, which Codex plays only when named M4A.
    assert_eq!(is(&mp4(b"isom", &[b"soun"])), Some((Sound, "m4a")));
    // An audiobook's chapter pictures don't make it a video.
    assert_eq!(is(&mp4(b"M4A ", both)), Some((Sound, "m4a")));

    let webm = |codecs: &[&[u8]]| is(&matroska_file(b"webm", codecs, b""));
    assert_eq!(webm(&[b"V_VP9", b"A_OPUS"]), Some((Video, "webm")));
    assert_eq!(webm(&[b"A_OPUS"]), Some((Sound, "webm")));
    assert_eq!(
        is(&matroska_file(b"matroska", &[b"V_MPEG4/ISO/AVC"], b"")),
        Some((Video, "mkv"))
    );
    // What the sound itself happens to hold says nothing.
    assert_eq!(
        is(&matroska_file(b"webm", &[b"A_OPUS"], b"\x86\x85V_VP9")),
        Some((Sound, "webm"))
    );
}

#[test]
fn an_mp3s_cover_picture_is_stepped_over() {
    let picture = vec![0x55; 300_000];
    let size = picture.len() as u32;
    let sevens = [21, 14, 7, 0].map(|by| (size >> by) as u8 & 0x7f);
    let tagged = [&b"ID3\x04\0\0"[..], &sevens, &picture, &[0; 64], &mp3()].concat();
    assert_eq!(is(&tagged), Some((MediaKind::Sound, "mp3")));
    // A tag with nothing after it isn't sound.
    assert_eq!(is(b"ID3\x04\0\0\0\0\0\x05hello"), None);
}

#[test]
fn anything_else_is_an_ordinary_file() {
    for bytes in [
        &b""[..],
        b"RIFF",
        b"RIFF\0\0\0\0WEBPVP8 ",
        b"%PDF-1.7",
        b"\x89PNG\r\n\x1a\n",
        b"\xff\xd8\xff\xe0\0\x10JFIF",
        // One pair of bytes like an MP3's, and no second frame.
        b"\xff\xfb\x90\x00 text in UTF-16 can start like this",
        b"\0\0\0\x18ftyp",
    ] {
        assert_eq!(is(bytes), None, "{bytes:?}");
    }
    assert_eq!(is(&mp4(b"heic", &[b"vide"])), None);
    assert_eq!(is(&mp4(b"isom", &[])), None);
    // A box that says it is longer than the file, or has no length at all.
    let mut broken = mp4(b"isom", &[b"vide"]);
    broken[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    assert_eq!(is(&broken), None);
    broken[16..20].copy_from_slice(&2u32.to_be_bytes());
    assert_eq!(is(&broken), None);
}

#[test]
fn a_name_ends_as_its_content_needs() {
    let sort = identify(&mut Cursor::new(mp3())).unwrap().unwrap();
    assert!(sort.fits("Voice.MP3"));
    assert_eq!(sort.named("Voice.MP3".into()), "Voice.MP3");
    // An MP3 called a WAV once made an agent refuse the whole message.
    assert_eq!(sort.named("voice.wav".into()), "voice.wav.mp3");
    assert_eq!(sort.named("voice".into()), "voice.mp3");
}
