// SPDX-License-Identifier: Apache-2.0
//! Copies of a person's pictures sized for an agent's vision model.
//!
//! Vision models shrink what they are given: OpenAI's fit within 2048 by
//! 2048 pixels, Anthropic's to about 1568–2576 on the long edge, and to 2000
//! by 2000 once a request carries more than 20 pictures. A 12-megapixel phone
//! photo therefore shows the model nothing more than its 2000-pixel copy
//! does, but takes six times the room in the message, and a handful of them
//! no longer fit in one. [`for_agent`] makes that copy: upright, within
//! [`LONG_EDGE`], and re-encoded, or says to send the original as it is.

use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, images::Image};
use std::io::Cursor;

use crate::image::MAX_PIXELS;

/// Changes whenever the copies would come out differently, so copies kept
/// by an earlier version are made again rather than reused.
pub const VERSION: u32 = 1;
/// The longest side of a copy. Within every current model's own limit,
/// including Anthropic's 2000 pixels for requests with many pictures.
pub const LONG_EDGE: u32 = 2000;
/// A JPEG within [`LONG_EDGE`] is re-encoded only above this size.
const LARGE_JPEG: usize = 2 * 1024 * 1024;
/// A PNG within [`LONG_EDGE`] is re-encoded only above this size, and a
/// resized PNG stays a PNG only within it.
const LARGE_PNG: usize = 1024 * 1024;
/// Photos: indistinguishable from the original at the size the model sees.
const PHOTO_QUALITY: u8 = 85;
/// A screenshot that had to become a JPEG keeps its text crisp.
const SCREENSHOT_QUALITY: u8 = 90;

/// A copy of a picture for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentImage {
    pub bytes: Vec<u8>,
    /// `image/jpeg` or `image/png`.
    pub media_type: &'static str,
    /// Upright.
    pub width: u32,
    pub height: u32,
}

/// Why a picture could not be copied; the caller sends the original.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct AgentImageError(String);

fn failed(what: impl std::fmt::Display) -> AgentImageError {
    AgentImageError(what.to_string())
}

/// A copy of `bytes` (of `media_type`) sized for an agent, or `None` when
/// the original is already as good: small enough, upright, or of a kind
/// that is sent as it is (GIF, WebP and anything else that isn't a JPEG or
/// a PNG). Decoding is bounded by [`MAX_PIXELS`]. Slow for a large photo:
/// call it off the async runtime.
pub fn for_agent(bytes: &[u8], media_type: &str) -> Result<Option<AgentImage>, AgentImageError> {
    match media_type {
        "image/jpeg" => jpeg(bytes),
        "image/png" => png(bytes),
        _ => Ok(None),
    }
}

/// Check a small phone-supplied JPEG before passing its exact bytes to an
/// agent. A valid header alone is not enough; bound the decode by the claimed
/// size, and require the decoder to consume exactly one image.
pub fn valid_still(bytes: &[u8], width: u32, height: u32) -> bool {
    if !(1..=1920).contains(&width) || !(1..=1920).contains(&height) {
        return false;
    }
    let mut input = Cursor::new(bytes);
    let mut decoder = jpeg_decoder::Decoder::new(&mut input);
    if decoder.read_info().is_err()
        || !decoder.info().is_some_and(|info| {
            u32::from(info.width) == width
                && u32::from(info.height) == height
                && matches!(
                    info.pixel_format,
                    jpeg_decoder::PixelFormat::RGB24 | jpeg_decoder::PixelFormat::L8
                )
        })
    {
        return false;
    }
    decoder.set_max_decoding_buffer_size(1920 * 1920 * 3);
    decoder.decode().is_ok()
        && input.position() == bytes.len() as u64
        && bytes.ends_with(&[0xff, 0xd9])
}

fn jpeg(bytes: &[u8]) -> Result<Option<AgentImage>, AgentImageError> {
    let mut decoder = jpeg_decoder::Decoder::new(Cursor::new(bytes));
    decoder.read_info().map_err(failed)?;
    let info = decoder.info().ok_or_else(|| failed("no JPEG header"))?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let layout = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => Layout::Rgb,
        jpeg_decoder::PixelFormat::L8 => Layout::Gray,
        // Rare outside print and medical imaging; sent as they are.
        jpeg_decoder::PixelFormat::L16 | jpeg_decoder::PixelFormat::CMYK32 => return Ok(None),
    };
    within_bounds(width, height)?;
    let turn = decoder
        .exif_data()
        .and_then(orientation)
        .unwrap_or(Orientation::UPRIGHT);
    if turn == Orientation::UPRIGHT && width.max(height) <= LONG_EDGE && bytes.len() <= LARGE_JPEG {
        return Ok(None);
    }
    let (target_w, target_h) = fit(width, height);
    // Decode at the smallest power-of-two fraction still at least the
    // target: a 12-megapixel photo is decoded at a quarter of its pixels.
    let (scaled_w, scaled_h) = decoder
        .scale(target_w as u16, target_h as u16)
        .map_err(failed)?;
    decoder.set_max_decoding_buffer_size(MAX_PIXELS as usize * 3);
    let pixels = decoder.decode().map_err(failed)?;
    let icc = decoder.icc_profile();
    let picture = Picture {
        width: scaled_w.into(),
        height: scaled_h.into(),
        layout,
        pixels,
    };
    let picture = resize(picture, target_w, target_h)?;
    let picture = turn.apply(picture);
    let encoded = encode_jpeg(&picture, PHOTO_QUALITY, icc.as_deref())?;
    Ok(worth_it(
        bytes,
        (width, height),
        turn,
        AgentImage {
            bytes: encoded,
            media_type: "image/jpeg",
            width: picture.width,
            height: picture.height,
        },
    ))
}

fn png(bytes: &[u8]) -> Result<Option<AgentImage>, AgentImageError> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: MAX_PIXELS as usize * 4 + 1024 * 1024,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(failed)?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    within_bounds(width, height)?;
    if info.animation_control.is_some() {
        // An animated PNG keeps its frames.
        return Ok(None);
    }
    let turn = info
        .exif_metadata
        .as_deref()
        .and_then(orientation)
        .unwrap_or(Orientation::UPRIGHT);
    if turn == Orientation::UPRIGHT && width.max(height) <= LONG_EDGE && bytes.len() <= LARGE_PNG {
        return Ok(None);
    }
    let size = reader
        .output_buffer_size()
        .ok_or_else(|| failed("PNG too large"))?;
    let mut pixels = vec![0; size];
    let frame = reader.next_frame(&mut pixels).map_err(failed)?;
    pixels.truncate(frame.buffer_size());
    let layout = match frame.color_type {
        png::ColorType::Grayscale => Layout::Gray,
        png::ColorType::GrayscaleAlpha => Layout::GrayAlpha,
        png::ColorType::Rgb => Layout::Rgb,
        png::ColorType::Rgba => Layout::Rgba,
        png::ColorType::Indexed => return Err(failed("PNG palette was not expanded")),
    };
    if frame.bit_depth != png::BitDepth::Eight {
        return Err(failed("PNG depth was not normalised"));
    }
    let picture = Picture {
        width,
        height,
        layout,
        pixels,
    };
    let (target_w, target_h) = fit(width, height);
    let picture = turn.apply(resize(picture, target_w, target_h)?);
    let mut encoded = encode_png(&picture)?;
    let mut media_type = "image/png";
    // Still large after resizing, it is a photo saved as a PNG rather than
    // a screenshot, and a JPEG serves it better.
    if encoded.len() > LARGE_PNG {
        let jpeg = encode_jpeg(&picture.opaque(), SCREENSHOT_QUALITY, None)?;
        if jpeg.len() < encoded.len() {
            encoded = jpeg;
            media_type = "image/jpeg";
        }
    }
    Ok(worth_it(
        bytes,
        (width, height),
        turn,
        AgentImage {
            bytes: encoded,
            media_type,
            width: picture.width,
            height: picture.height,
        },
    ))
}

/// The copy, unless all it would change is making the file larger.
fn worth_it(
    original: &[u8],
    (width, height): (u32, u32),
    turn: Orientation,
    copy: AgentImage,
) -> Option<AgentImage> {
    let unchanged = turn == Orientation::UPRIGHT && (copy.width, copy.height) == (width, height);
    (!unchanged || copy.bytes.len() < original.len()).then_some(copy)
}

fn within_bounds(width: u32, height: u32) -> Result<(), AgentImageError> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(failed(format!("unsupported picture size {width}x{height}")));
    }
    Ok(())
}

/// `width` by `height` scaled to fit within [`LONG_EDGE`], keeping its
/// aspect ratio; never enlarged.
fn fit(width: u32, height: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= LONG_EDGE {
        return (width, height);
    }
    let scale = |side: u32| {
        ((u64::from(side) * u64::from(LONG_EDGE) + u64::from(long) / 2) / u64::from(long)).max(1)
            as u32
    };
    (scale(width), scale(height))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layout {
    Gray,
    GrayAlpha,
    Rgb,
    Rgba,
}

impl Layout {
    fn channels(self) -> usize {
        match self {
            Layout::Gray => 1,
            Layout::GrayAlpha => 2,
            Layout::Rgb => 3,
            Layout::Rgba => 4,
        }
    }
    fn pixel_type(self) -> PixelType {
        match self {
            Layout::Gray => PixelType::U8,
            Layout::GrayAlpha => PixelType::U8x2,
            Layout::Rgb => PixelType::U8x3,
            Layout::Rgba => PixelType::U8x4,
        }
    }
}

struct Picture {
    width: u32,
    height: u32,
    layout: Layout,
    pixels: Vec<u8>,
}

impl Picture {
    /// Transparent parts laid over white, as a viewer shows them.
    fn opaque(&self) -> Picture {
        let over_white = |value: u8, alpha: u8| {
            let (v, a) = (u32::from(value), u32::from(alpha));
            ((v * a + 255 * (255 - a) + 127) / 255) as u8
        };
        let (layout, pixels) = match self.layout {
            Layout::Gray | Layout::Rgb => (self.layout, self.pixels.clone()),
            Layout::GrayAlpha => (
                Layout::Gray,
                self.pixels
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[v, a]| over_white(v, a))
                    .collect(),
            ),
            Layout::Rgba => (
                Layout::Rgb,
                self.pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|&[r, g, b, a]| [r, g, b].map(|c| over_white(c, a)))
                    .collect(),
            ),
        };
        Picture {
            width: self.width,
            height: self.height,
            layout,
            pixels,
        }
    }
}

fn resize(picture: Picture, width: u32, height: u32) -> Result<Picture, AgentImageError> {
    if (picture.width, picture.height) == (width, height) {
        return Ok(picture);
    }
    let layout = picture.layout;
    let source = Image::from_vec_u8(
        picture.width,
        picture.height,
        picture.pixels,
        layout.pixel_type(),
    )
    .map_err(failed)?;
    let mut dest = Image::new(width, height, layout.pixel_type());
    // Transparent pixels are weighted by their alpha by default, so their
    // hidden colour doesn't bleed into the edges of what is visible.
    Resizer::new()
        .resize(
            &source,
            &mut dest,
            &ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3)),
        )
        .map_err(failed)?;
    Ok(Picture {
        width,
        height,
        layout,
        pixels: dest.into_vec(),
    })
}

fn encode_jpeg(
    picture: &Picture,
    quality: u8,
    icc: Option<&[u8]>,
) -> Result<Vec<u8>, AgentImageError> {
    let color = match picture.layout {
        Layout::Gray => jpeg_encoder::ColorType::Luma,
        Layout::Rgb => jpeg_encoder::ColorType::Rgb,
        Layout::GrayAlpha | Layout::Rgba => return Err(failed("JPEG has no transparency")),
    };
    let mut output = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut output, quality);
    encoder.set_sampling_factor(if quality < SCREENSHOT_QUALITY {
        jpeg_encoder::SamplingFactor::F_2_2
    } else {
        // 4:4:4 keeps coloured text from bleeding into its background.
        jpeg_encoder::SamplingFactor::F_1_1
    });
    encoder.set_optimized_huffman_tables(true);
    if let Some(icc) = icc {
        // A wide-gamut phone photo keeps its colours.
        encoder.add_icc_profile(icc).map_err(failed)?;
    }
    encoder
        .encode(
            &picture.pixels,
            picture.width as u16,
            picture.height as u16,
            color,
        )
        .map_err(failed)?;
    Ok(output)
}

fn encode_png(picture: &Picture) -> Result<Vec<u8>, AgentImageError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, picture.width, picture.height);
        encoder.set_color(match picture.layout {
            Layout::Gray => png::ColorType::Grayscale,
            Layout::GrayAlpha => png::ColorType::GrayscaleAlpha,
            Layout::Rgb => png::ColorType::Rgb,
            Layout::Rgba => png::ColorType::Rgba,
        });
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(failed)?;
        writer.write_image_data(&picture.pixels).map_err(failed)?;
    }
    Ok(output)
}

/// How a picture is stored relative to upright: EXIF's orientation tag,
/// 1 (upright) to 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Orientation(u16);

impl Orientation {
    const UPRIGHT: Orientation = Orientation(1);

    /// `picture` turned upright. Orientations 5 to 8 swap width and height.
    fn apply(self, picture: Picture) -> Picture {
        if self == Self::UPRIGHT {
            return picture;
        }
        let (w, h) = (picture.width as usize, picture.height as usize);
        let channels = picture.layout.channels();
        let swaps = self.0 >= 5;
        let (out_w, out_h) = if swaps { (h, w) } else { (w, h) };
        let mut pixels = vec![0; picture.pixels.len()];
        for y in 0..out_h {
            for x in 0..out_w {
                // The stored pixel shown at (x, y) once upright.
                let (sx, sy) = match self.0 {
                    2 => (w - 1 - x, y),
                    3 => (w - 1 - x, h - 1 - y),
                    4 => (x, h - 1 - y),
                    5 => (y, x),
                    6 => (y, h - 1 - x),
                    7 => (w - 1 - y, h - 1 - x),
                    8 => (w - 1 - y, x),
                    _ => (x, y),
                };
                let from = (sy * w + sx) * channels;
                let to = (y * out_w + x) * channels;
                pixels[to..to + channels].copy_from_slice(&picture.pixels[from..from + channels]);
            }
        }
        Picture {
            width: out_w as u32,
            height: out_h as u32,
            layout: picture.layout,
            pixels,
        }
    }
}

/// The orientation tag of EXIF data starting at its TIFF header, if it
/// names one of the eight orientations.
fn orientation(tiff: &[u8]) -> Option<Orientation> {
    let little = match tiff.get(..4)? {
        [b'I', b'I', 42, 0] => true,
        [b'M', b'M', 0, 42] => false,
        _ => return None,
    };
    let u16_at = |at: usize| {
        let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| {
        let b: [u8; 4] = tiff.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let entries = u16_at(ifd)?;
    for i in 0..usize::from(entries) {
        let entry = ifd.checked_add(2 + i * 12)?;
        // Tag 0x0112, a SHORT.
        if u16_at(entry)? == 0x0112 && u16_at(entry + 2)? == 3 {
            let value = u16_at(entry + 8)?;
            return (1..=8).contains(&value).then_some(Orientation(value));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TIFF data naming `orientation`, as a JPEG's APP1 carries it.
    fn exif(orientation: u16) -> Vec<u8> {
        let mut tiff = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
        tiff.extend_from_slice(&[0x01, 0x12, 0, 3, 0, 0, 0, 1]);
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        tiff
    }

    /// A `width` by `height` RGB picture: red in the stored top-left
    /// quarter, blue elsewhere, with `grain` levels of fine noise.
    fn pixels(width: u32, height: u32, grain: u32) -> Vec<u8> {
        let mut seed = 0x2545_f491_u32;
        let mut data = Vec::with_capacity(width as usize * height as usize * 3);
        for y in 0..height {
            for x in 0..width {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = if grain == 0 { 0 } else { (seed % grain) as u8 };
                let red = x < width / 2 && y < height / 2;
                let shade = ((x + y) % 64) as u8;
                if red {
                    data.extend_from_slice(&[200 + noise / 8, shade / 4, noise]);
                } else {
                    data.extend_from_slice(&[noise, shade / 4, 200 + noise / 8]);
                }
            }
        }
        data
    }

    fn jpeg_of(width: u32, height: u32, grain: u32, orientation: Option<u16>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 95);
        if let Some(o) = orientation {
            encoder.add_app_segment(1, &exif(o)).unwrap();
        }
        encoder
            .encode(
                &pixels(width, height, grain),
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Rgb,
            )
            .unwrap();
        out
    }

    fn png_of(width: u32, height: u32, grain: u32) -> Vec<u8> {
        encode_png(&Picture {
            width,
            height,
            layout: Layout::Rgb,
            pixels: pixels(width, height, grain),
        })
        .unwrap()
    }

    fn decoded(jpeg: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut decoder = jpeg_decoder::Decoder::new(jpeg);
        let pixels = decoder.decode().unwrap();
        let info = decoder.info().unwrap();
        (info.width.into(), info.height.into(), pixels)
    }

    fn is_red(pixels: &[u8], width: u32, x: u32, y: u32) -> bool {
        let at = ((y * width + x) * 3) as usize;
        let p = &pixels[at..at + 3];
        p[0] > 150 && p[2] < 100
    }

    #[test]
    fn live_stills_need_an_exact_complete_bounded_jpeg() {
        let mut bytes = jpeg_of(40, 30, 1, None);
        assert!(valid_still(&bytes, 40, 30));
        assert!(!valid_still(&bytes, 30, 40));
        assert!(!valid_still(&bytes[..bytes.len() - 2], 40, 30));
        bytes.extend_from_slice(&[0xff, 0xd9]);
        assert!(!valid_still(&bytes, 40, 30));
        assert!(!valid_still(&png_of(40, 30, 1), 40, 30));
        assert!(!valid_still(&jpeg_of(1921, 3, 1, None), 1921, 3));
    }

    #[test]
    fn a_sideways_phone_photo_comes_out_upright() {
        // Stored landscape, tagged "turn 90° clockwise to view".
        let photo = jpeg_of(400, 300, 0, Some(6));
        let copy = for_agent(&photo, "image/jpeg").unwrap().unwrap();
        assert_eq!(copy.media_type, "image/jpeg");
        assert_eq!((copy.width, copy.height), (300, 400));
        let (w, h, pixels) = decoded(&copy.bytes);
        assert_eq!((w, h), (300, 400));
        // The stored top-left corner is now the top-right.
        assert!(is_red(&pixels, w, w - 20, 20));
        assert!(!is_red(&pixels, w, 20, 20));
        assert!(!is_red(&pixels, w, w - 20, h - 20));
        // No EXIF is carried over to turn it a second time.
        let mut decoder = jpeg_decoder::Decoder::new(&copy.bytes[..]);
        decoder.read_info().unwrap();
        assert!(decoder.exif_data().is_none());
    }

    #[test]
    fn every_orientation_puts_the_stored_corner_where_a_viewer_sees_it() {
        // Where the stored top-left quarter appears once upright.
        let corners = [
            (1, false, false),
            (2, true, false),
            (3, true, true),
            (4, false, true),
            (5, false, false),
            (6, true, false),
            (7, true, true),
            (8, false, true),
        ];
        for (o, right, bottom) in corners {
            let copy = for_agent(&jpeg_of(240, 160, 0, Some(o)), "image/jpeg").unwrap();
            let Some(copy) = copy else {
                assert_eq!(o, 1, "only upright small pictures pass through");
                continue;
            };
            let (w, h, pixels) = decoded(&copy.bytes);
            assert_eq!((w, h), if o >= 5 { (160, 240) } else { (240, 160) });
            let x = if right { w - 10 } else { 10 };
            let y = if bottom { h - 10 } else { 10 };
            assert!(is_red(&pixels, w, x, y), "orientation {o}");
            assert!(!is_red(&pixels, w, w - 1 - x, h - 1 - y), "orientation {o}");
        }
    }

    #[test]
    fn a_large_photo_comes_out_within_the_long_edge() {
        let photo = jpeg_of(3000, 4000, 48, Some(1));
        let copy = for_agent(&photo, "image/jpeg").unwrap().unwrap();
        assert_eq!((copy.width, copy.height), (1500, 2000));
        assert_eq!(decoded(&copy.bytes).0, 1500);
        assert!(
            copy.bytes.len() * 3 < photo.len(),
            "{} of {}",
            copy.bytes.len(),
            photo.len()
        );
        // Sideways as well: fitted, then turned.
        let photo = jpeg_of(4000, 3000, 0, Some(8));
        let copy = for_agent(&photo, "image/jpeg").unwrap().unwrap();
        assert_eq!((copy.width, copy.height), (1500, 2000));
    }

    #[test]
    fn small_pictures_gifs_and_webp_pass_through() {
        assert_eq!(
            for_agent(&jpeg_of(640, 480, 8, None), "image/jpeg").unwrap(),
            None
        );
        assert_eq!(
            for_agent(&jpeg_of(640, 480, 8, Some(1)), "image/jpeg").unwrap(),
            None
        );
        assert_eq!(for_agent(&png_of(800, 600, 0), "image/png").unwrap(), None);
        let gif = b"GIF89a\x01\0\x01\0\0\0\0;";
        assert_eq!(for_agent(gif, "image/gif").unwrap(), None);
        assert_eq!(for_agent(b"RIFF\0\0\0\0WEBP", "image/webp").unwrap(), None);
    }

    #[test]
    fn a_large_screenshot_stays_a_png_and_a_large_photo_png_becomes_a_jpeg() {
        let shot = png_of(1440, 3200, 0);
        let copy = for_agent(&shot, "image/png").unwrap().unwrap();
        assert_eq!(copy.media_type, "image/png");
        assert_eq!((copy.width, copy.height), (900, 2000));
        let photo = png_of(2400, 3200, 256);
        let copy = for_agent(&photo, "image/png").unwrap().unwrap();
        assert_eq!(copy.media_type, "image/jpeg");
        assert_eq!((copy.width, copy.height), (1500, 2000));
    }

    #[test]
    fn transparency_is_kept_in_a_png_and_laid_over_white_in_a_jpeg() {
        let clear = Picture {
            width: 2,
            height: 1,
            layout: Layout::Rgba,
            pixels: vec![0, 0, 0, 0, 10, 20, 30, 255],
        };
        assert_eq!(clear.opaque().pixels, vec![255, 255, 255, 10, 20, 30]);
        let big = Picture {
            width: 2400,
            height: 100,
            layout: Layout::Rgba,
            pixels: [0, 0, 0, 0].repeat(2400 * 100),
        };
        let copy = for_agent(&encode_png(&big).unwrap(), "image/png")
            .unwrap()
            .unwrap();
        assert_eq!(
            (copy.media_type, copy.width, copy.height),
            ("image/png", 2000, 83)
        );
    }

    #[test]
    fn unreadable_or_oversized_pictures_are_refused_so_the_original_is_sent() {
        assert!(for_agent(b"synthetic-image", "image/jpeg").is_err());
        assert!(for_agent(b"synthetic-image", "image/png").is_err());
        // Cut short after the header: decoding fails, it does not panic.
        let photo = jpeg_of(3000, 2000, 8, None);
        assert!(for_agent(&photo[..photo.len() / 3], "image/jpeg").is_err());
        // A header claiming more pixels than allowed is refused before
        // anything is decoded.
        let mut huge = jpeg_of(16, 16, 0, None);
        let sof = huge.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        huge[sof + 5..sof + 9].copy_from_slice(&[0xFF, 0xF0, 0xFF, 0xF0]);
        assert!(for_agent(&huge, "image/jpeg").is_err());
    }

    #[test]
    fn exif_orientation_is_read_in_either_byte_order_and_ignored_when_malformed() {
        assert_eq!(orientation(&exif(6)[6..]), Some(Orientation(6)));
        let little = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x03\0\0\0";
        assert_eq!(orientation(little), Some(Orientation(3)));
        assert_eq!(orientation(&exif(9)[6..]), None);
        assert_eq!(orientation(b"MM\0\x2a\xff\xff\xff\xff"), None);
        assert_eq!(orientation(b"II"), None);
    }
}
