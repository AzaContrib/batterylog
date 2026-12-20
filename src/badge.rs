//! Transparent tray-icon badge: just the rounded wattage digits and a
//! small "W", drawn in the caller's color on a fully transparent tile.
//! BGRA pixels are returned ready for a top-down 32-bit DIB.

fn digit_glyph(ch: u8) -> Option<[u8; 5]> {
    Some(match ch {
        b'0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => [0b111, 0b001, 0b001, 0b010, 0b010],
        b'8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        b'-' => [0b000, 0b000, 0b111, 0b000, 0b000],
        _ => return None,
    })
}

fn fill_rect(px: &mut [u32], size: i32, x: i32, y: i32, w: i32, h: i32, color: u32) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + w).min(size);
    let y1 = (y + h).min(size);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for yy in y0..y1 {
        let row = (yy * size) as usize;
        for xx in x0..x1 {
            px[row + xx as usize] = color;
        }
    }
}

/// Render `label` (digits or "--") with a small "W" underneath, using
/// `rgb` for every glyph pixel and leaving all other pixels transparent.
pub fn render_badge(label: &str, rgb: [u8; 3], size: i32) -> Vec<u32> {
    let size = size.max(16);
    let pixel = 0xFF00_0000u32 | (rgb[0] as u32) << 16 | (rgb[1] as u32) << 8 | rgb[2] as u32;
    let mut px = vec![0u32; (size * size) as usize];
    let bytes = label.as_bytes();
    let n = bytes.len() as i32;
    if n == 0 || n > 3 {
        return px;
    }
    let k = (size / 16).max(1);
    // Up to 2 characters use a 2x-scaled 3x5 font; 3 digits condense
    // horizontally so 3-digit wattages still fit at 16 px.
    let digit_sx = if n >= 3 { k } else { 2 * k };
    let digit_sy = 2 * k;
    let gap = digit_sx;
    let char_w = 3 * digit_sx;
    let digits_w = n * char_w + (n - 1) * gap;
    let digits_h = 5 * digit_sy;
    let w_sx = k;
    let w_sy = k;
    let w_w = 5 * w_sx;
    let w_h = 5 * w_sy;
    let block_h = digits_h + k + w_h;
    let top = (size - block_h) / 2;
    let left = (size - digits_w) / 2;

    for (i, &ch) in bytes.iter().enumerate() {
        if let Some(rows) = digit_glyph(ch) {
            let x0 = left + i as i32 * (char_w + gap);
            for (gy, &row) in rows.iter().enumerate() {
                for gx in 0..3 {
                    if row & (1 << (2 - gx)) != 0 {
                        fill_rect(
                            &mut px,
                            size,
                            x0 + gx * digit_sx,
                            top + gy as i32 * digit_sy,
                            digit_sx,
                            digit_sy,
                            pixel,
                        );
                    }
                }
            }
        }
    }

    // 5x5 "W" under the digits, so the number reads as watts.
    const W_GLYPH: [u8; 5] = [0b10001, 0b10001, 0b10101, 0b10101, 0b01010];
    let wx = (size - w_w) / 2;
    let wy = top + digits_h + k;
    for (gy, &row) in W_GLYPH.iter().enumerate() {
        for gx in 0..5 {
            if row & (1 << (4 - gx)) != 0 {
                fill_rect(
                    &mut px,
                    size,
                    wx + gx * w_sx,
                    wy + gy as i32 * w_sy,
                    w_sx,
                    w_sy,
                    pixel,
                );
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_only_colored_glyph_pixels() {
        let color = [38, 168, 92];
        let px = render_badge("12", color, 16);
        assert_eq!(px.len(), 16 * 16);
        let expected = 0xFF00_0000 | 38 << 16 | 168 << 8 | 92;
        let drawn = px.iter().filter(|&&p| p != 0).count();
        assert!(drawn > 20, "expected visible glyph, got {drawn}");
        assert!(drawn < px.len() / 2, "no opaque background should remain");
        assert!(px.iter().all(|&p| p == 0 || p == expected));
        // Corners stay transparent (no border/background tile).
        for (x, y) in [(0, 0), (15, 0), (0, 15), (15, 15)] {
            assert_eq!(px[y * 16 + x], 0);
        }
    }

    #[test]
    fn handles_three_digits_and_unknown() {
        assert!(render_badge("125", [220, 40, 50], 16).iter().any(|&p| p != 0));
        assert!(render_badge("--", [176, 182, 188], 32).iter().any(|&p| p != 0));
        // Unknown label length draws nothing rather than panicking.
        assert!(render_badge("1234", [0, 0, 0], 16).iter().all(|&p| p == 0));
    }
}
