//! Tiny software renderer over an ARGB8888 (premultiplied) shm buffer.

use std::collections::HashMap;

use fontdue::{Font, FontSettings, Metrics};

/// Colors are 0xAARRGGBB, not premultiplied.
pub type Color = u32;

pub struct Text {
    font: Font,
    cache: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

impl Text {
    pub fn load() -> anyhow::Result<Text> {
        let path = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "monospace:bold"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf".into());
        let bytes = std::fs::read(&path)
            .map_err(|e| anyhow::anyhow!("cannot read font {path}: {e}"))?;
        let font = Font::from_bytes(bytes, FontSettings::default())
            .map_err(|e| anyhow::anyhow!("cannot parse font {path}: {e}"))?;
        Ok(Text { font, cache: HashMap::new() })
    }

    fn glyph(&mut self, c: char, px: f32) -> &(Metrics, Vec<u8>) {
        let key = (c, px.to_bits());
        let font = &self.font;
        self.cache.entry(key).or_insert_with(|| font.rasterize(c, px))
    }

    pub fn width(&mut self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.glyph(c, px).0.advance_width).sum()
    }

    pub fn ascent(&self, px: f32) -> f32 {
        self.font.horizontal_line_metrics(px).map_or(px * 0.8, |m| m.ascent)
    }

    pub fn descent(&self, px: f32) -> f32 {
        self.font.horizontal_line_metrics(px).map_or(px * 0.2, |m| -m.descent)
    }
}

pub struct Canvas<'a> {
    pub buf: &'a mut [u8],
    pub w: i32,
    pub h: i32,
}

impl Canvas<'_> {
    pub fn clear(&mut self, color: Color) {
        let px = premultiply(color).to_le_bytes();
        for chunk in self.buf.chunks_exact_mut(4) {
            chunk.copy_from_slice(&px);
        }
    }

    #[inline]
    fn blend(&mut self, x: i32, y: i32, color: Color, coverage: u8) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let a = ((color >> 24) & 0xff) * coverage as u32 / 255;
        if a == 0 {
            return;
        }
        let i = ((y * self.w + x) * 4) as usize;
        let dst = u32::from_le_bytes(self.buf[i..i + 4].try_into().unwrap());
        let ch = |shift: u32| {
            let s = ((color >> shift) & 0xff) * a / 255;
            let d = ((dst >> shift) & 0xff) * (255 - a) / 255;
            (s + d).min(255)
        };
        let da = (dst >> 24) & 0xff;
        let out_a = (a + da * (255 - a) / 255).min(255);
        let out = (out_a << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0);
        self.buf[i..i + 4].copy_from_slice(&out.to_le_bytes());
    }

    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, color: Color) {
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        let (x1, y1) = ((x + w).round() as i32, (y + h).round() as i32);
        for py in y0.max(0)..y1.min(self.h) {
            for px in x0.max(0)..x1.min(self.w) {
                self.blend(px, py, color, 255);
            }
        }
    }

    /// Filled rectangle with rounded corners of radius `r`.
    pub fn rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64, color: Color) {
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        let (x1, y1) = ((x + w).round() as i32, (y + h).round() as i32);
        let r = r.min(w / 2.0).min(h / 2.0);
        for py in y0.max(0)..y1.min(self.h) {
            for px in x0.max(0)..x1.min(self.w) {
                let (fx, fy) = (px as f64 + 0.5, py as f64 + 0.5);
                let cx = fx.clamp(x + r, x + w - r);
                let cy = fy.clamp(y + r, y + h - r);
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                let cov = (r - d + 0.5).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(px, py, color, (cov * 255.0) as u8);
                }
            }
        }
    }

    /// Draws `s` with its top-left corner at (x, y). Returns the advance width.
    pub fn text(&mut self, text: &mut Text, s: &str, px: f32, x: f64, y: f64, color: Color) -> f64 {
        let baseline = y as f32 + text.ascent(px);
        let mut pen = x as f32;
        for c in s.chars() {
            let (m, bitmap) = text.glyph(c, px).clone();
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (baseline - m.height as f32 - m.ymin as f32).round() as i32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let cov = bitmap[row * m.width + col];
                    if cov > 0 {
                        self.blend(gx + col as i32, gy + row as i32, color, cov);
                    }
                }
            }
            pen += m.advance_width;
        }
        (pen - x as f32) as f64
    }
}

fn premultiply(c: Color) -> u32 {
    let a = (c >> 24) & 0xff;
    let ch = |shift: u32| ((c >> shift) & 0xff) * a / 255;
    (a << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}
