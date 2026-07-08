//! Compose the Now-Playing TFT frame (128 × 128 RGB565-LE).
//!
//! Layout: full-bleed album art, bottom gradient scrim, title / artist.
//! No timer or progress bar — the panel can't tick (every visible change
//! is a full re-upload through the firmware's loading animation), so the
//! card renders track identity only and refreshes on media changes.
//!
//! ```text
//!   ┌──────────────────────────────┐ y=0
//!   │                              │
//!   │        album art             │   (cover-fill 128×128, centre crop)
//!   │                          ‖   │   (pause badge when paused, top-right)
//!   │ ······ gradient scrim ······ │ y≈56…127
//!   │  Midnight City   (8×13 bold) │ y≈72–100 (1–2 lines)
//!   │  M83             (6×10 dim)  │
//!   └──────────────────────────────┘ y=127
//! ```
//!
//! Pure function of the [`NowPlaying`] snapshot — no I/O, no device
//! access — so it unit-tests without hardware.

use ak820_protocol::commands::tft::TftFrame;
use embedded_graphics::{
    mono_font::{
        iso_8859_1::{FONT_5X8, FONT_6X10, FONT_8X13_BOLD},
        MonoTextStyle,
    },
    pixelcolor::Rgb565,
    prelude::{Point, Primitive, RgbColor},
    primitives::{Circle, PrimitiveStyle},
    text::{Baseline, Text},
    Drawable,
};
use image::imageops::FilterType;

use crate::now_playing::NowPlaying;
use crate::tft_text::{fit_glyphs, Framebuffer128};

const W: i32 = 128;
/// Left/right content margin.
const MARGIN: i32 = 6;

/// Render the given snapshot into a single TFT frame.
pub fn render(np: &NowPlaying) -> TftFrame {
    let mut fb = Framebuffer128::new();

    if !np.has_track() {
        render_idle(&mut fb);
    } else {
        render_track(&mut fb, np);
    }

    TftFrame {
        pixels: fb.into_pixels(),
        // Single-frame animation: the device just holds the frame.
        delay_ms: 0,
    }
}

fn render_track(fb: &mut Framebuffer128, np: &NowPlaying) {
    // --- Background: album art or vinyl fallback -------------------------
    let art_drawn = np
        .art
        .as_deref()
        .and_then(|bytes| blit_art(fb, bytes))
        .is_some();
    if !art_drawn {
        render_vinyl_backdrop(fb);
    }

    // --- Scrim: ramp the darkening from ~y=56 to the bottom edge ---------
    // Factor 256 = untouched, 56 ≈ 22 % brightness at the very bottom.
    for y in 56..128 {
        let t = (y - 56) as u32; // 0..71
        let factor = 256u32.saturating_sub(t * 200 / 71).max(56) as u16;
        fb.darken_band(y as usize, y as usize + 1, factor);
    }

    // --- Pause badge (top-right) when not playing ------------------------
    if !np.is_playing {
        // Slightly darken a pad behind the badge so it reads on bright art.
        fb.darken_band(0, 22, 200);
        fb.fill_rect_rgb(W - 22, 6, 5, 14, (0xFF, 0xFF, 0xFF));
        fb.fill_rect_rgb(W - 13, 6, 5, 14, (0xFF, 0xFF, 0xFF));
    }

    // --- Title (up to two 8×13-bold lines) + artist ----------------------
    let title = np.title.as_deref().unwrap_or("");
    let artist = np.artist.as_deref().unwrap_or("");
    let title_style = MonoTextStyle::new(&FONT_8X13_BOLD, Rgb565::WHITE);
    let artist_style = MonoTextStyle::new(&FONT_6X10, Rgb565::new(24, 49, 24));

    // 8-px glyphs on a 116-px content width → 14 chars per line. With no
    // progress area below, the text block sits in the lower third like a
    // classic music-card caption.
    let (line1, line2) = split_for_two_lines(title, 14);
    if line2.is_empty() {
        draw_text(fb, &line1, MARGIN, 86, title_style);
        draw_text(fb, &fit_glyphs(artist, 19), MARGIN, 104, artist_style);
    } else {
        draw_text(fb, &line1, MARGIN, 72, title_style);
        draw_text(fb, &fit_glyphs(&line2, 14), MARGIN, 86, title_style);
        draw_text(fb, &fit_glyphs(artist, 19), MARGIN, 106, artist_style);
    }
}

/// "Nothing playing" idle card: dark backdrop, vinyl disc, hint text.
fn render_idle(fb: &mut Framebuffer128) {
    fb.clear_rgb(14, 14, 20);
    draw_vinyl(fb, Point::new(44, 18), 40);
    let big = MonoTextStyle::new(&FONT_8X13_BOLD, Rgb565::new(18, 38, 20));
    let small = MonoTextStyle::new(&FONT_5X8, Rgb565::new(10, 22, 12));
    draw_text(fb, "Nothing", 36, 76, big);
    draw_text(fb, "playing", 36, 92, big);
    draw_text(fb, "AK820 Pro", 42, 114, small);
}

/// Backdrop for tracks without art: dark field + large vinyl disc.
fn render_vinyl_backdrop(fb: &mut Framebuffer128) {
    fb.clear_rgb(16, 16, 24);
    draw_vinyl(fb, Point::new(34, 0), 60);
}

fn draw_vinyl(fb: &mut Framebuffer128, top_left: Point, diameter: u32) {
    let disc = PrimitiveStyle::with_fill(Rgb565::new(6, 12, 8));
    let groove = PrimitiveStyle::with_fill(Rgb565::new(10, 20, 12));
    let hole = PrimitiveStyle::with_fill(Rgb565::new(2, 4, 3));
    let _ = Circle::new(top_left, diameter).into_styled(disc).draw(fb);
    let inset = diameter / 4;
    let _ = Circle::new(
        Point::new(top_left.x + inset as i32, top_left.y + inset as i32),
        diameter - 2 * inset,
    )
    .into_styled(groove)
    .draw(fb);
    let hole_inset = diameter * 7 / 16;
    let _ = Circle::new(
        Point::new(
            top_left.x + hole_inset as i32,
            top_left.y + hole_inset as i32,
        ),
        diameter - 2 * hole_inset,
    )
    .into_styled(hole)
    .draw(fb);
}

fn draw_text(fb: &mut Framebuffer128, s: &str, x: i32, y: i32, style: MonoTextStyle<'_, Rgb565>) {
    let _ = Text::with_baseline(s, Point::new(x, y), style, Baseline::Top).draw(fb);
}

/// Decode + cover-fill the album art onto the framebuffer. `None` on any
/// decode failure so the caller can fall back to the vinyl backdrop.
fn blit_art(fb: &mut Framebuffer128, bytes: &[u8]) -> Option<()> {
    let img = image::load_from_memory(bytes).ok()?;
    // Triangle is the sweet spot: bilinear quality at a fraction of
    // Lanczos cost, and we're downscaling ~300 px → 128 px anyway.
    let resized = img.resize_to_fill(128, 128, FilterType::Triangle);
    fb.blit_background_rgb888(resized.to_rgb8().as_raw());
    Some(())
}

/// Split a string at a glyph boundary closest to `max` chars, preferring
/// a space if one falls in the last 5 chars before `max`. Returns
/// `(line1, line2)`. If `s` is `<= max` chars, `line2` is empty.
fn split_for_two_lines(s: &str, max: usize) -> (String, String) {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return (s.to_string(), String::new());
    }
    let lo = max.saturating_sub(5);
    let split_at = (lo..max)
        .rev()
        .find(|&i| chars.get(i) == Some(&' '))
        .unwrap_or(max);
    let line1: String = chars[..split_at].iter().collect();
    let line2: String = chars[split_at..].iter().collect();
    (line1.trim_end().to_string(), line2.trim_start().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ak820_protocol::commands::tft::FRAME_BYTES;

    fn sample(playing: bool) -> NowPlaying {
        NowPlaying {
            source: "Spotify".into(),
            is_playing: playing,
            title: Some("Midnight City".into()),
            artist: Some("M83".into()),
            art: None,
            art_hash: 0,
        }
    }

    #[test]
    fn render_full_frame_sizes() {
        for np in [sample(true), sample(false), NowPlaying::none()] {
            let frame = render(&np);
            assert_eq!(frame.pixels.len(), FRAME_BYTES);
        }
    }

    #[test]
    fn split_prefers_word_boundary() {
        let (a, b) = split_for_two_lines("A long song title here", 16);
        assert_eq!(a, "A long song");
        assert_eq!(b, "title here");
    }

    #[test]
    fn corrupt_art_falls_back_without_panic() {
        let mut np = sample(true);
        np.art = Some(vec![0xDE, 0xAD, 0xBE, 0xEF]);
        let frame = render(&np);
        assert_eq!(frame.pixels.len(), FRAME_BYTES);
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use crate::now_playing::NowPlaying;

    /// TEMP visual check: renders sample frames to PNG in the scratchpad.
    /// Run with: cargo test -p ak820pro-app preview -- --ignored
    #[test]
    #[ignore]
    fn dump_preview_pngs() {
        let dir = std::env::var("PREVIEW_DIR").expect("set PREVIEW_DIR");
        // Synthetic album art: sunset-ish vertical gradient, 300x300 PNG.
        let mut img = image::RgbImage::new(300, 300);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let t = y as f32 / 300.0;
            let r = (60.0 + 170.0 * t) as u8;
            let g = (90.0 + 60.0 * t) as u8;
            let b = (140.0 - 60.0 * t + (x as f32 / 300.0) * 30.0) as u8;
            *p = image::Rgb([r, g, b]);
        }
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();

        let with_art = NowPlaying {
            source: "Spotify".into(),
            is_playing: true,
            title: Some("Midnight City".into()),
            artist: Some("M83".into()),
            art: Some(png),
            art_hash: 1,
        };
        let mut paused = with_art.clone();
        paused.is_playing = false;
        let mut no_art = with_art.clone();
        no_art.art = None;
        no_art.title = Some("Some Longer Song Title".into());
        no_art.artist = Some("A Band With A Fairly Long Name".into());

        for (name, np) in [
            ("with_art", &with_art),
            ("paused", &paused),
            ("no_art", &no_art),
            ("idle", &NowPlaying::none()),
        ] {
            let frame = render(np);
            let mut out = image::RgbImage::new(128, 128);
            for (i, px) in out.pixels_mut().enumerate() {
                let v = u16::from_le_bytes([frame.pixels[i * 2], frame.pixels[i * 2 + 1]]);
                let r = ((v >> 11) & 0x1F) as u8;
                let g = ((v >> 5) & 0x3F) as u8;
                let b = (v & 0x1F) as u8;
                *px = image::Rgb([r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]);
            }
            out.save(format!("{dir}/preview_{name}.png")).unwrap();
        }
    }
}
