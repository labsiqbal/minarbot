//! Pictures prepared for a model. Every image an agent engine receives, from
//! an attachment, a screenshot or a tool, passes through here first: turned
//! upright, scaled down to what a model reads and re-encoded within a byte
//! budget. The stored file is never changed.

use base64::{engine::general_purpose::STANDARD, Engine};
use image::{imageops::FilterType, DynamicImage, ImageDecoder, ImageFormat};
use serde_json::{json, Value};
use std::io::Cursor;
use tokio::sync::Semaphore;

/// The longest side of a prepared image, in pixels. Claude scales anything
/// longer down to this before reading it, and Codex fits pictures into
/// 2048x768 itself, so a larger picture costs bytes without showing a model
/// more.
pub(crate) const LONG_EDGE: u32 = 1568;
/// The most pixels of a prepared image: Claude reads about 1.15 megapixels
/// and scales larger pictures down to that.
pub(crate) const MAX_PIXELS: u64 = 1_150_000;
/// The most bytes of one image sent beside a prompt. A screenshot full of
/// text or a detailed photo at the size bounds above is 215-240 KiB as a JPEG
/// of quality 85, so this keeps that quality, and seven such images still fit
/// an engine's input line.
pub(crate) const PROMPT_IMAGE_BYTES: usize = 300 * 1024;
/// The most bytes of one image in a tool reply. As base64 it stays well under
/// the 256 KiB a reply through Claude Code's stdio tool bridge may hold.
pub(crate) const TOOL_IMAGE_BYTES: usize = 160 * 1024;
/// The most images one prompt carries: four attachments and the last three
/// screenshots.
pub(crate) const PROMPT_IMAGES: usize = 7;
/// The largest picture decoded at all, in pixels: room for a 50-megapixel
/// phone photo, while a decoded picture stays within 256 MiB.
const DECODE_PIXELS: u64 = 64 * 1024 * 1024;
/// Below this longest side a picture is not scaled down any further.
const SMALLEST_EDGE: u32 = 64;
/// What stands in for an image that cannot be read.
pub(crate) const UNREADABLE: &str = "[An attached image could not be read.]";

/// Large images decode two at a time, so a burst of them cannot take every
/// blocking thread or hold several decoded photos in memory at once.
static DECODERS: Semaphore = Semaphore::const_new(2);

/// An image ready for a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModelImage {
    pub(crate) mime: &'static str,
    pub(crate) bytes: Vec<u8>,
}

/// The base64 length of `bytes` bytes.
pub(crate) const fn base64_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// `bytes` prepared for a model within `budget` bytes, or `None` when they
/// are not a PNG, JPEG or WebP image that decodes. An upright picture within
/// the size bounds and the budget keeps its exact bytes. This decodes the
/// image, so call it off the async runtime ([`prepare_owned`]).
pub(crate) fn prepare(bytes: &[u8], budget: usize) -> Option<ModelImage> {
    let format = image::guess_format(bytes).ok()?;
    let mime = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        _ => return None,
    };
    let mut decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .ok()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > DECODE_PIXELS {
        return None;
    }
    let fitted = fit(width, height);
    if orientation == image::metadata::Orientation::NoTransforms
        && fitted == (width, height)
        && bytes.len() <= budget
    {
        return Some(ModelImage {
            mime,
            bytes: bytes.to_vec(),
        });
    }
    let mut original = DynamicImage::from_decoder(decoder).ok()?;
    original.apply_orientation(orientation);
    let (mut width, mut height) = fit(original.width(), original.height());
    let photo = format != ImageFormat::Png;
    loop {
        let image = if (width, height) == (original.width(), original.height()) {
            original.clone()
        } else {
            original.resize_exact(width, height, FilterType::CatmullRom)
        };
        let encoded = encode(&image, photo, budget)?;
        if encoded.bytes.len() <= budget || width.max(height) <= SMALLEST_EDGE {
            return Some(encoded);
        }
        width = (width * 3 / 4).max(1);
        height = (height * 3 / 4).max(1);
    }
}

/// `width` x `height` scaled down, keeping the aspect ratio, so the longest
/// side is at most [`LONG_EDGE`] and the area at most [`MAX_PIXELS`].
fn fit(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = (f64::from(LONG_EDGE) / w.max(h))
        .min((MAX_PIXELS as f64 / (w * h)).sqrt())
        .min(1.0);
    if scale >= 1.0 {
        return (width, height);
    }
    (
        ((w * scale).floor() as u32).max(1),
        ((h * scale).floor() as u32).max(1),
    )
}

/// The smallest encoding of `image` among those that keep it intact: PNG
/// when it has transparency, otherwise JPEG at falling quality and, for a
/// picture that came as a PNG such as a screenshot, PNG when that is smaller.
/// The quality stops falling at the first encoding within `budget`.
fn encode(image: &DynamicImage, photo: bool, budget: usize) -> Option<ModelImage> {
    let transparent = image.color().has_alpha() && image.to_rgba8().pixels().any(|p| p[3] < 255);
    if transparent {
        return png(&DynamicImage::ImageRgba8(image.to_rgba8()));
    }
    let rgb = DynamicImage::ImageRgb8(image.to_rgb8());
    let mut best: Option<ModelImage> = if photo { None } else { png(&rgb) };
    for quality in [85, 70, 55] {
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode_image(&rgb)
            .ok()?;
        if best
            .as_ref()
            .is_none_or(|best| bytes.len() < best.bytes.len())
        {
            best = Some(ModelImage {
                mime: "image/jpeg",
                bytes,
            });
        }
        if best.as_ref().is_some_and(|best| best.bytes.len() <= budget) {
            break;
        }
    }
    best
}

fn png(image: &DynamicImage) -> Option<ModelImage> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .ok()?;
    Some(ModelImage {
        mime: "image/png",
        bytes,
    })
}

/// [`prepare`] on a blocking thread, at most two at a time.
pub(crate) async fn prepare_owned(bytes: Vec<u8>, budget: usize) -> Option<ModelImage> {
    let _slot = DECODERS.acquire().await.ok()?;
    crate::supervisor::spawn_blocking("model image", move || prepare(&bytes, budget))
        .await
        .ok()
        .flatten()
}

/// The image of a `data:` URL, prepared to go beside a prompt.
async fn prepare_data_url(url: &str) -> Option<ModelImage> {
    let (_, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    prepare_owned(STANDARD.decode(data).ok()?, PROMPT_IMAGE_BYTES).await
}

/// The data URL of `image`.
pub(crate) fn data_url(image: &ModelImage) -> String {
    format!(
        "data:{};base64,{}",
        image.mime,
        STANDARD.encode(&image.bytes)
    )
}

/// `messages` with each `image_url` part prepared, or `None` when they hold
/// no image. An image that cannot be read becomes a short note.
pub(crate) async fn messages(messages: &[Value]) -> Option<Vec<Value>> {
    let has_image = |message: &Value| {
        message["content"].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|part| part["image_url"]["url"].is_string())
        })
    };
    if !messages.iter().any(has_image) {
        return None;
    }
    let mut prepared = messages.to_vec();
    for message in prepared.iter_mut().filter(|message| has_image(message)) {
        let Some(parts) = message["content"].as_array_mut() else {
            continue;
        };
        for part in parts.iter_mut() {
            let Some(url) = part["image_url"]["url"].as_str() else {
                continue;
            };
            *part = match prepare_data_url(url).await {
                Some(image) => json!({"type":"image_url","image_url":{"url":data_url(&image)}}),
                None => json!({"type":"text","text":UNREADABLE}),
            };
        }
    }
    Some(prepared)
}

/// A tool result with each MCP `image` block of its `content` prepared. An
/// image that cannot be read becomes a short note.
pub(crate) async fn content(mut result: Value) -> Value {
    let Some(blocks) = result["content"].as_array_mut() else {
        return result;
    };
    for block in blocks.iter_mut().filter(|block| block["type"] == "image") {
        let image = match block["data"].as_str().map(|data| STANDARD.decode(data)) {
            Some(Ok(bytes)) => prepare_owned(bytes, TOOL_IMAGE_BYTES).await,
            _ => None,
        };
        *block = match image {
            Some(image) => {
                json!({"type":"image","mimeType":image.mime,"data":STANDARD.encode(&image.bytes)})
            }
            None => json!({"type":"text","text":UNREADABLE}),
        };
    }
    result
}

#[cfg(test)]
#[path = "model_image_tests.rs"]
mod tests;
