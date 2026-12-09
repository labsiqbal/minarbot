#[derive(Clone, Debug)]
pub(super) struct RgbaFrame {
    pub width: u16,
    pub height: u16,
    pub delay_cs: u16,
    pub rgba: Vec<u8>,
}

/// Builds a 256-entry RGB palette prioritizing exact theme colors, then a
/// 6x6x6 RGB color cube, then smooth grayscale levels.
pub(super) fn build_palette(theme_colors: &[[u8; 3]]) -> [[u8; 3]; 256] {
    let mut palette = [[0_u8; 3]; 256];
    let mut idx = 0_usize;
    for &rgb in theme_colors.iter().take(16) {
        palette[idx] = rgb;
        idx += 1;
    }
    let steps = [0_u8, 51, 102, 153, 204, 255];
    for &r in &steps {
        for &g in &steps {
            for &b in &steps {
                if idx < 232 {
                    palette[idx] = [r, g, b];
                    idx += 1;
                }
            }
        }
    }
    let gray_start = idx;
    let gray_span = (255 - gray_start).max(1);
    while idx < 256 {
        let g = (((idx - gray_start) * 255) / gray_span).min(255) as u8;
        palette[idx] = [g, g, g];
        idx += 1;
    }
    palette
}

fn build_rgb555_lut(palette: &[[u8; 3]; 256]) -> Vec<u8> {
    let mut lut = vec![0_u8; 32_768];
    for r5 in 0..32_u16 {
        let r = ((r5 << 3) | (r5 >> 2)) as i32;
        for g5 in 0..32_u16 {
            let g = ((g5 << 3) | (g5 >> 2)) as i32;
            for b5 in 0..32_u16 {
                let b = ((b5 << 3) | (b5 >> 2)) as i32;
                let mut best_idx = 0_u8;
                let mut best_dist = i32::MAX;
                for (i, &[pr, pg, pb]) in palette.iter().enumerate() {
                    let dr = r - i32::from(pr);
                    let dg = g - i32::from(pg);
                    let db = b - i32::from(pb);
                    let dist = dr * dr + dg * dg + db * db;
                    if dist < best_dist {
                        best_dist = dist;
                        best_idx = i as u8;
                        if dist == 0 {
                            break;
                        }
                    }
                }
                let key = ((r5 as usize) << 10) | ((g5 as usize) << 5) | (b5 as usize);
                lut[key] = best_idx;
            }
        }
    }
    lut
}

fn quantize_rgba(rgba: &[u8], lut: &[u8]) -> Vec<u8> {
    let pixels = rgba.len() / 4;
    let mut out = Vec::with_capacity(pixels);
    for chunk in rgba.chunks_exact(4) {
        let r5 = (chunk[0] >> 3) as usize;
        let g5 = (chunk[1] >> 3) as usize;
        let b5 = (chunk[2] >> 3) as usize;
        out.push(lut[(r5 << 10) | (g5 << 5) | b5]);
    }
    out
}

/// Encodes indexed pixels using standard GIF89a variable-width LZW (min code size 8).
pub(super) fn lzw_encode(indices: &[u8], min_code_size: u8) -> Vec<u8> {
    let clear_code: u16 = 1 << min_code_size;
    let eoi_code: u16 = clear_code + 1;
    let mut next_code: u16 = eoi_code + 1;
    let mut code_size: u8 = min_code_size + 1;

    const TABLE_MASK: usize = 8191;
    let mut table = vec![(0_u32, 0_u16); TABLE_MASK + 1];

    let mut bit_buf: u32 = 0;
    let mut bit_count: u8 = 0;
    let mut bytes = Vec::with_capacity(indices.len() / 2 + 16);

    let mut emit = |code: u16, width: u8| {
        bit_buf |= u32::from(code) << bit_count;
        bit_count += width;
        while bit_count >= 8 {
            bytes.push((bit_buf & 0xFF) as u8);
            bit_buf >>= 8;
            bit_count -= 8;
        }
    };

    emit(clear_code, code_size);
    let Some((&first, rest)) = indices.split_first() else {
        emit(eoi_code, code_size);
        if bit_count > 0 {
            bytes.push((bit_buf & 0xFF) as u8);
        }
        return bytes;
    };

    let mut prefix = u16::from(first);
    for &byte in rest {
        let key = ((u32::from(prefix) << 8) | u32::from(byte)) + 1;
        let mut slot = ((key.wrapping_mul(2_654_435_761)) as usize) & TABLE_MASK;
        let mut found = None;
        loop {
            let entry = table[slot];
            if entry.0 == 0 {
                break;
            }
            if entry.0 == key {
                found = Some(entry.1);
                break;
            }
            slot = (slot + 1) & TABLE_MASK;
        }
        if let Some(code) = found {
            prefix = code;
        } else {
            emit(prefix, code_size);
            if next_code < 4096 {
                table[slot] = (key, next_code);
                next_code += 1;
                if next_code > (1 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            } else {
                emit(clear_code, code_size);
                table.fill((0, 0));
                next_code = eoi_code + 1;
                code_size = min_code_size + 1;
            }
            prefix = u16::from(byte);
        }
    }

    emit(prefix, code_size);
    emit(eoi_code, code_size);
    if bit_count > 0 {
        bytes.push((bit_buf & 0xFF) as u8);
    }
    bytes
}

pub(super) fn encode_gif89a(
    width: u16,
    height: u16,
    theme_colors: &[[u8; 3]],
    frames: &[RgbaFrame],
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("GIF dimensions must be non-zero.".into());
    }
    if frames.is_empty() {
        return Err("At least one frame is required to export a GIF.".into());
    }
    let expected_bytes = usize::from(width) * usize::from(height) * 4;
    for frame in frames {
        if frame.width != width || frame.height != height || frame.rgba.len() != expected_bytes {
            return Err("Frame dimensions did not match GIF canvas.".into());
        }
    }

    let palette = build_palette(theme_colors);
    let lut = build_rgb555_lut(&palette);

    let mut out = Vec::with_capacity(1024 + frames.len() * 8192);
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.push(0xF7);
    out.push(0x00);
    out.push(0x00);

    for rgb in &palette {
        out.extend_from_slice(rgb);
    }

    // Netscape 2.0 Application Extension (loop forever).
    out.extend_from_slice(&[
        0x21, 0xFF, 0x0B, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0', 0x03,
        0x01, 0x00, 0x00, 0x00,
    ]);

    for frame in frames {
        let delay = frame.delay_cs.max(4);
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x04]);
        out.extend_from_slice(&delay.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00]);

        out.push(0x2C);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out.push(0x00);

        let min_code_size = 8_u8;
        out.push(min_code_size);
        let indexed = quantize_rgba(&frame.rgba, &lut);
        let compressed = lzw_encode(&indexed, min_code_size);
        for chunk in compressed.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0x00);
    }

    out.push(0x3B);
    Ok(out)
}

pub(super) fn sample_frame_steps(total_steps: usize, max_frames: usize) -> Vec<usize> {
    if total_steps == 0 {
        return vec![0];
    }
    let cap = max_frames.max(2);
    if total_steps <= cap {
        return (1..=total_steps).collect();
    }
    let mut steps = Vec::with_capacity(cap);
    for i in 0..cap {
        let pos = 1 + (i * (total_steps - 1)) / (cap - 1);
        if steps.last().copied() != Some(pos) {
            steps.push(pos);
        }
    }
    if steps.last().copied() != Some(total_steps) {
        steps.push(total_steps);
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_frame(
        width: u16,
        height: u16,
        fill: [u8; 3],
        accent: [u8; 3],
        box_x: u16,
    ) -> RgbaFrame {
        let mut rgba = vec![0_u8; usize::from(width) * usize::from(height) * 4];
        for y in 0..height {
            for x in 0..width {
                let in_box = x >= box_x && x < box_x + 6 && (4..12).contains(&y);
                let rgb = if in_box { accent } else { fill };
                let idx = (usize::from(y) * usize::from(width) + usize::from(x)) * 4;
                rgba[idx] = rgb[0];
                rgba[idx + 1] = rgb[1];
                rgba[idx + 2] = rgb[2];
                rgba[idx + 3] = 255;
            }
        }
        RgbaFrame {
            width,
            height,
            delay_cs: 25,
            rgba,
        }
    }

    #[test]
    fn encodes_valid_animated_gif89a_with_three_frames() -> Result<(), Box<dyn std::error::Error>> {
        let theme = [[0x14, 0x15, 0x1a], [0x7c, 0x83, 0xff], [0x25, 0xc6, 0x7a]];
        let frames = vec![
            synthetic_frame(24, 16, theme[0], theme[1], 2),
            synthetic_frame(24, 16, theme[0], theme[2], 8),
            synthetic_frame(24, 16, theme[0], theme[1], 14),
        ];
        let gif = encode_gif89a(24, 16, &theme, &frames)?;

        assert_eq!(&gif[..6], b"GIF89a");
        assert_eq!(gif.last().copied(), Some(0x3B));
        assert!(gif.windows(11).any(|w| w == b"NETSCAPE2.0"));

        let mut cursor = 13 + 256 * 3;
        let mut gce_count = 0_usize;
        let mut img_count = 0_usize;
        while cursor < gif.len() {
            match gif[cursor] {
                0x21 => {
                    let label = gif.get(cursor + 1).copied().ok_or("ext label")?;
                    if label == 0xF9 {
                        gce_count += 1;
                    }
                    cursor += 2;
                    while cursor < gif.len() {
                        let size = usize::from(gif[cursor]);
                        cursor += 1;
                        if size == 0 {
                            break;
                        }
                        cursor += size;
                    }
                }
                0x2C => {
                    img_count += 1;
                    cursor += 10;
                    let lzw_min = gif.get(cursor).copied().ok_or("lzw min")?;
                    assert_eq!(lzw_min, 8);
                    cursor += 1;
                    let mut total_lzw_bytes = 0_usize;
                    while cursor < gif.len() {
                        let size = usize::from(gif[cursor]);
                        cursor += 1;
                        if size == 0 {
                            break;
                        }
                        total_lzw_bytes += size;
                        cursor += size;
                    }
                    assert!(total_lzw_bytes > 0);
                }
                0x3B => break,
                other => return Err(format!("Unexpected GIF block 0x{other:02X}").into()),
            }
        }
        assert_eq!(gce_count, 3);
        assert_eq!(img_count, 3);
        Ok(())
    }

    #[test]
    fn sample_frame_steps_caps_long_timelines_including_endpoints(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sampled = sample_frame_steps(150, 60);
        assert!(sampled.len() <= 60);
        assert_eq!(sampled.first().copied(), Some(1));
        assert_eq!(sampled.last().copied(), Some(150));
        Ok(())
    }
}
