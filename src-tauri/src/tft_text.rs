//! Tiny raster surface for the AK820 Pro TFT panel.
//!
//! Bridges [`embedded-graphics`](https://docs.rs/embedded-graphics) onto
//! our 128 × 128 RGB565-LE wire format. The TFT firmware accepts frames
//! as little-endian RGB565; everything in this module produces that
//! directly so the caller can hand the buffer straight to
//! `TftFrame::pixels`.
//!
//! Used by the Now-Playing TFT feature (`now_playing_render.rs`) to
//! compose album art + track text + progress bar every refresh tick.
//!
//! ## What we don't do
//!
//! - No proportional-width fonts. `embedded-graphics`'s monospace
//!   `MonoFont` lookup is the cheapest path and a 128 × 128 panel reads
//!   fine with it.
//! - No anti-aliasing. The panel is small and the firmware's gamma is
//!   unknown; AA would mostly produce blurry grey edges.

use ak820_protocol::commands::tft::{rgb888_to_rgb565, FRAME_BYTES, PIXELS_PER_FRAME, TFT_WIDTH};
use embedded_graphics::{
    pixelcolor::Rgb565,
    prelude::{DrawTarget, OriginDimensions, Pixel, RgbColor, Size},
    primitives::Rectangle,
};

/// 128 × 128 RGB565-LE framebuffer. Stored as `Vec<u8>` so we can move
/// the inner buffer into a `TftFrame` without copying.
pub struct Framebuffer128 {
    pixels: Vec<u8>,
}

impl Framebuffer128 {
    pub fn new() -> Self {
        Self {
            pixels: vec![0u8; FRAME_BYTES],
        }
    }

    /// Clear the entire surface to an RGB888 colour.
    pub fn clear_rgb(&mut self, r: u8, g: u8, b: u8) {
        let v = rgb888_to_rgb565(r, g, b);
        let lo = (v & 0xFF) as u8;
        let hi = (v >> 8) as u8;
        for i in 0..PIXELS_PER_FRAME {
            self.pixels[i * 2] = lo;
            self.pixels[i * 2 + 1] = hi;
        }
    }

    /// Blit a full-surface 128 × 128 RGB888 buffer (3 bytes/px, row-major)
    /// as the background. Used for album art after `image` has resized it.
    pub fn blit_background_rgb888(&mut self, rgb: &[u8]) {
        debug_assert_eq!(rgb.len(), PIXELS_PER_FRAME * 3);
        for i in 0..PIXELS_PER_FRAME {
            let v = rgb888_to_rgb565(rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]);
            self.pixels[i * 2] = (v & 0xFF) as u8;
            self.pixels[i * 2 + 1] = (v >> 8) as u8;
        }
    }

    /// Multiply a horizontal band `[y0, y1)` by `factor/256` — the poor
    /// man's alpha scrim that keeps text legible over bright album art.
    /// Operates directly on the RGB565 channels so no round-trip through
    /// RGB888 is needed.
    pub fn darken_band(&mut self, y0: usize, y1: usize, factor: u16) {
        let w = TFT_WIDTH as usize;
        for y in y0..y1.min(w) {
            for x in 0..w {
                let idx = (y * w + x) * 2;
                let v = u16::from_le_bytes([self.pixels[idx], self.pixels[idx + 1]]);
                let r = ((v >> 11) & 0x1F) * factor / 256;
                let g = ((v >> 5) & 0x3F) * factor / 256;
                let b = (v & 0x1F) * factor / 256;
                let out = (r << 11) | (g << 5) | b;
                self.pixels[idx] = (out & 0xFF) as u8;
                self.pixels[idx + 1] = (out >> 8) as u8;
            }
        }
    }

    /// Fill an axis-aligned rect (clipped to the surface) with an RGB888
    /// colour. Convenience over the `DrawTarget` path for the progress bar.
    pub fn fill_rect_rgb(&mut self, x0: i32, y0: i32, w: u32, h: u32, (r, g, b): (u8, u8, u8)) {
        let s = TFT_WIDTH as i32;
        let x1 = (x0 + w as i32).min(s);
        let y1 = (y0 + h as i32).min(s);
        let v = rgb888_to_rgb565(r, g, b);
        for y in y0.max(0)..y1 {
            for x in x0.max(0)..x1 {
                self.set_unchecked(x as usize, y as usize, v);
            }
        }
    }

    /// Consume into the raw RGB565-LE pixel buffer suitable for
    /// `ak820_protocol::commands::tft::TftFrame::pixels`.
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    /// Write a single RGB565 (LE) pixel without bounds checking.
    /// Caller must have verified `x < 128 && y < 128`.
    fn set_unchecked(&mut self, x: usize, y: usize, v: u16) {
        let idx = (y * TFT_WIDTH as usize + x) * 2;
        self.pixels[idx] = (v & 0xFF) as u8;
        self.pixels[idx + 1] = (v >> 8) as u8;
    }
}

impl Default for Framebuffer128 {
    fn default() -> Self {
        Self::new()
    }
}

impl OriginDimensions for Framebuffer128 {
    fn size(&self) -> Size {
        Size::new(TFT_WIDTH, TFT_WIDTH)
    }
}

impl DrawTarget for Framebuffer128 {
    type Color = Rgb565;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        let w = TFT_WIDTH as i32;
        for Pixel(p, c) in pixels {
            if p.x < 0 || p.y < 0 || p.x >= w || p.y >= w {
                continue;
            }
            let r = c.r() << 3 | c.r() >> 2;
            let g = c.g() << 2 | c.g() >> 4;
            let b = c.b() << 3 | c.b() >> 2;
            let v = rgb888_to_rgb565(r, g, b);
            self.set_unchecked(p.x as usize, p.y as usize, v);
        }
        Ok(())
    }

    /// Specialised fast-path for solid rects — used by background fills.
    fn fill_solid(&mut self, area: &Rectangle, c: Self::Color) -> Result<(), Self::Error> {
        let w = TFT_WIDTH as i32;
        let x0 = area.top_left.x.max(0);
        let y0 = area.top_left.y.max(0);
        let x1 = (area.top_left.x + area.size.width as i32).min(w);
        let y1 = (area.top_left.y + area.size.height as i32).min(w);
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let r = c.r() << 3 | c.r() >> 2;
        let g = c.g() << 2 | c.g() >> 4;
        let b = c.b() << 3 | c.b() >> 2;
        let v = rgb888_to_rgb565(r, g, b);
        for y in y0..y1 {
            for x in x0..x1 {
                self.set_unchecked(x as usize, y as usize, v);
            }
        }
        Ok(())
    }
}

/// Truncate a string to `max` glyphs by character count (not bytes), so
/// "Naïve" with a 4-char budget stays "Naïv" not "Na?v". Overflow is
/// marked with ASCII `"..."` — the single-codepoint ellipsis `…` is not
/// in ISO-8859-1, so the embedded-graphics fonts would render it as the
/// `?` fallback glyph on the panel.
pub fn fit_glyphs(s: &str, max: usize) -> String {
    let len = s.chars().count();
    if len <= max {
        return s.to_string();
    }
    if max <= 3 {
        return s.chars().take(max).collect();
    }
    let mut out: String = s.chars().take(max - 3).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_glyphs_short_returns_unchanged() {
        assert_eq!(fit_glyphs("Hi", 10), "Hi");
    }

    #[test]
    fn fit_glyphs_long_appends_ascii_dots() {
        // No `…`: it's outside ISO-8859-1 and would draw as `?`.
        assert_eq!(fit_glyphs("Hello world", 5), "He...");
    }

    #[test]
    fn fit_glyphs_unicode_counts_chars_not_bytes() {
        assert_eq!(fit_glyphs("Naïve pop song", 7), "Naïv...");
    }

    #[test]
    fn fit_glyphs_tiny_budgets_hard_cut() {
        assert_eq!(fit_glyphs("anything", 0), "");
        assert_eq!(fit_glyphs("anything", 3), "any");
    }

    #[test]
    fn framebuffer_clear_writes_full_buffer() {
        let mut fb = Framebuffer128::new();
        fb.clear_rgb(0xFF, 0, 0); // red = 0xF800 LE = [0x00, 0xF8]
        assert_eq!(fb.pixels[0], 0x00);
        assert_eq!(fb.pixels[1], 0xF8);
        assert_eq!(fb.pixels[FRAME_BYTES - 1], 0xF8);
    }

    #[test]
    fn darken_band_scales_channels() {
        let mut fb = Framebuffer128::new();
        fb.clear_rgb(0xFF, 0xFF, 0xFF);
        fb.darken_band(0, 1, 128); // ≈ 50 %
        let v = u16::from_le_bytes([fb.pixels[0], fb.pixels[1]]);
        assert_eq!((v >> 11) & 0x1F, 15); // 31 * 128 / 256
        assert_eq!((v >> 5) & 0x3F, 31); // 63 * 128 / 256
                                         // Row 1 untouched.
        let idx = TFT_WIDTH as usize * 2;
        let v1 = u16::from_le_bytes([fb.pixels[idx], fb.pixels[idx + 1]]);
        assert_eq!(v1, 0xFFFF);
    }

    #[test]
    fn fill_rect_clips_to_surface() {
        let mut fb = Framebuffer128::new();
        fb.fill_rect_rgb(120, 120, 20, 20, (0xFF, 0, 0));
        // In-bounds corner painted…
        let idx = (127 * TFT_WIDTH as usize + 127) * 2;
        assert_eq!(
            u16::from_le_bytes([fb.pixels[idx], fb.pixels[idx + 1]]),
            0xF800
        );
        // …and no panic / overflow for the out-of-bounds remainder.
    }
}
