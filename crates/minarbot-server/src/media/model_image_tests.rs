use super::*;
use image::{ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// A photo-like picture: smooth gradients under fine grain, which JPEG
/// compresses about as well as it does a camera photo.
fn photo(width: u32, height: u32) -> RgbImage {
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    RgbImage::from_fn(width, height, |x, y| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let grain = (state % 48) as u32;
        Rgb([
            ((x * 160 / width) + grain) as u8,
            ((y * 160 / height) + grain) as u8,
            (((x + y) * 80 / (width + height)) + grain) as u8,
        ])
    })
}

fn jpeg(image: &RgbImage, quality: u8, exif: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
    if let Some(exif) = exif {
        encoder.set_exif_metadata(exif)?;
    }
    encoder.write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgb8,
    )?;
    Ok(bytes)
}

/// A big-endian Exif block whose only entry is the orientation.
fn orientation(value: u8) -> Vec<u8> {
    let mut exif = b"MM\x00\x2a\x00\x00\x00\x08\x00\x01".to_vec();
    exif.extend([0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01]);
    exif.extend([0x00, value, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    exif
}

fn decoded(image: &ModelImage) -> Result<DynamicImage> {
    Ok(image::load_from_memory(&image.bytes)?)
}

#[test]
fn a_small_upright_image_keeps_its_exact_bytes() -> Result {
    let mut bytes = Vec::new();
    DynamicImage::ImageRgb8(photo(64, 48))
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
    let prepared = prepare(&bytes, TOOL_IMAGE_BYTES).ok_or("unread")?;
    assert_eq!(prepared.mime, "image/png");
    assert_eq!(prepared.bytes, bytes);
    Ok(())
}

#[test]
fn exif_orientation_turns_the_picture_upright() -> Result {
    // A wide picture, red on its left half, that the camera marked as
    // rotated 90 degrees clockwise.
    let wide = RgbImage::from_fn(80, 40, |x, _| {
        if x < 40 {
            Rgb([255, 0, 0])
        } else {
            Rgb([0, 0, 255])
        }
    });
    let prepared =
        prepare(&jpeg(&wide, 90, Some(orientation(6)))?, TOOL_IMAGE_BYTES).ok_or("unread")?;
    let upright = decoded(&prepared)?.to_rgb8();
    assert_eq!(upright.dimensions(), (40, 80));
    // Turned clockwise, the left half becomes the top.
    let top = upright.get_pixel(20, 5);
    let bottom = upright.get_pixel(20, 75);
    assert!(top[0] > 200 && top[2] < 60, "top {top:?}");
    assert!(bottom[2] > 200 && bottom[0] < 60, "bottom {bottom:?}");
    Ok(())
}

#[test]
fn a_large_picture_fits_the_bound_and_the_budget() -> Result {
    let mut bytes = Vec::new();
    DynamicImage::ImageRgb8(photo(3000, 1000))
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
    let prepared = prepare(&bytes, TOOL_IMAGE_BYTES).ok_or("unread")?;
    let image = decoded(&prepared)?;
    assert!(image.width().max(image.height()) <= LONG_EDGE);
    assert!(u64::from(image.width()) * u64::from(image.height()) <= MAX_PIXELS);
    // The aspect ratio holds.
    assert_eq!(image.width() / image.height(), 3);
    assert!(
        prepared.bytes.len() <= TOOL_IMAGE_BYTES,
        "{}",
        prepared.bytes.len()
    );
    // A photo-like PNG is smaller as a JPEG.
    assert_eq!(prepared.mime, "image/jpeg");
    Ok(())
}

#[test]
fn a_phone_photo_of_three_and_a_half_megabytes_becomes_a_small_jpeg() -> Result {
    let bytes = jpeg(&photo(4032, 3024), 97, Some(orientation(6)))?;
    assert!(bytes.len() > 3_500_000, "fixture is {} bytes", bytes.len());
    let prepared = prepare(&bytes, TOOL_IMAGE_BYTES).ok_or("unread")?;
    assert_eq!(prepared.mime, "image/jpeg");
    assert!(
        prepared.bytes.len() <= TOOL_IMAGE_BYTES,
        "{}",
        prepared.bytes.len()
    );
    let image = decoded(&prepared)?;
    // Turned upright, the landscape frame becomes a portrait photo.
    assert!(image.height() > image.width());
    assert!(image.height() <= LONG_EDGE);
    assert!(u64::from(image.width()) * u64::from(image.height()) <= MAX_PIXELS);
    Ok(())
}

#[test]
fn a_picture_beside_a_prompt_keeps_more_than_one_in_a_tool_reply() -> Result {
    // Fine detail in every pixel, as a page full of small text has: too much
    // for either budget at full size.
    let mut state: u64 = 7;
    let detailed = RgbImage::from_fn(1400, 800, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let v = state.to_le_bytes();
        Rgb([v[0], v[1], v[2]])
    });
    let bytes = jpeg(&detailed, 97, None)?;
    let beside = prepare(&bytes, PROMPT_IMAGE_BYTES).ok_or("unread")?;
    let reply = prepare(&bytes, TOOL_IMAGE_BYTES).ok_or("unread")?;
    assert!(beside.bytes.len() <= PROMPT_IMAGE_BYTES);
    assert!(reply.bytes.len() <= TOOL_IMAGE_BYTES);
    assert!(
        beside.bytes.len() > reply.bytes.len(),
        "{} and {}",
        beside.bytes.len(),
        reply.bytes.len()
    );
    let (beside, reply) = (decoded(&beside)?, decoded(&reply)?);
    assert!(beside.width() >= reply.width());
    Ok(())
}

#[test]
fn transparency_keeps_a_png() -> Result {
    let image = RgbaImage::from_fn(2400, 1200, |x, y| {
        Rgba([
            (x % 256) as u8,
            (y % 256) as u8,
            90,
            if x < 1200 { 0 } else { 255 },
        ])
    });
    let mut bytes = Vec::new();
    DynamicImage::ImageRgba8(image).write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)?;
    let prepared = prepare(&bytes, TOOL_IMAGE_BYTES).ok_or("unread")?;
    assert_eq!(prepared.mime, "image/png");
    assert!(
        prepared.bytes.len() <= TOOL_IMAGE_BYTES,
        "{}",
        prepared.bytes.len()
    );
    let image = decoded(&prepared)?.to_rgba8();
    assert!(image.width() <= LONG_EDGE);
    assert_eq!(image.get_pixel(1, 1)[3], 0);
    Ok(())
}

#[test]
fn what_is_not_a_picture_is_refused() {
    assert_eq!(prepare(b"%PDF-1.7", TOOL_IMAGE_BYTES), None);
    assert_eq!(
        prepare(&[0xff, 0xd8, 0xff, 0x00, 0x01], TOOL_IMAGE_BYTES),
        None
    );
}

#[tokio::test]
async fn messages_and_tool_results_carry_prepared_images() -> Result {
    let big = jpeg(&photo(2000, 1500), 95, None)?;
    let url = format!("data:image/jpeg;base64,{}", STANDARD.encode(&big));
    let input = vec![
        json!({"role":"system","content":"Rules"}),
        json!({"role":"user","content":[{"type":"text","text":"Look"},{"type":"image_url","image_url":{"url":url}},{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]}),
    ];
    assert_eq!(messages(&input[..1]).await, None);
    let prepared = messages(&input).await.ok_or("no images")?;
    assert_eq!(prepared[0], input[0]);
    let parts = prepared[1]["content"].as_array().ok_or("parts")?;
    let url = parts[1]["image_url"]["url"].as_str().ok_or("url")?;
    let data = url.strip_prefix("data:image/jpeg;base64,").ok_or("mime")?;
    assert!(STANDARD.decode(data)?.len() <= PROMPT_IMAGE_BYTES);
    assert_eq!(parts[2], json!({"type":"text","text":UNREADABLE}));

    let reply = content(json!({"content":[{"type":"text","text":"{}"},{"type":"image","mimeType":"image/jpeg","data":STANDARD.encode(&big)}]})).await;
    assert_eq!(reply["content"][0], json!({"type":"text","text":"{}"}));
    assert_eq!(reply["content"][1]["mimeType"], "image/jpeg");
    let data = reply["content"][1]["data"].as_str().ok_or("data")?;
    assert!(data.len() <= base64_len(TOOL_IMAGE_BYTES));
    Ok(())
}
