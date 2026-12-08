// SPDX-License-Identifier: GPL-2.0-or-later
//! Text rendering with the bundled Noto Sans (the Lichess UI font).

use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont, VariableFont};
use resvg::tiny_skia::Pixmap;

use super::draw::Rgba;

static NOTO_SANS: &[u8] = include_bytes!("../../assets/fonts/NotoSans.ttf");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Bold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Fonts {
    regular: FontRef<'static>,
    bold: FontRef<'static>,
}

impl Fonts {
    pub fn new() -> Fonts {
        let mut regular = FontRef::try_from_slice(NOTO_SANS).expect("fonte embutida inválida");
        regular.set_variation(b"wght", 400.0);
        let mut bold = FontRef::try_from_slice(NOTO_SANS).expect("fonte embutida inválida");
        bold.set_variation(b"wght", 700.0);
        Fonts { regular, bold }
    }

    fn font(&self, w: Weight) -> &FontRef<'static> {
        match w {
            Weight::Regular => &self.regular,
            Weight::Bold => &self.bold,
        }
    }

    pub fn width(&self, text: &str, px: f32, w: Weight) -> f32 {
        let scaled = self.font(w).as_scaled(PxScale::from(px));
        let mut x = 0.0;
        let mut prev = None;
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            if let Some(p) = prev {
                x += scaled.kern(p, id);
            }
            x += scaled.h_advance(id);
            prev = Some(id);
        }
        x
    }

    /// Cuts `text` with an ellipsis so it fits in `max_w`.
    pub fn fit(&self, text: &str, px: f32, w: Weight, max_w: f32) -> String {
        if self.width(text, px, w) <= max_w {
            return text.to_string();
        }
        let mut chars: Vec<char> = text.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>() + "…";
            if self.width(&candidate, px, w) <= max_w {
                return candidate;
            }
        }
        String::new()
    }

    /// Draws `text` with the baseline at `baseline`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, pm: &mut Pixmap, text: &str, x: f32, baseline: f32, px: f32, color: Rgba, w: Weight) {
        let font = self.font(w);
        let scale = PxScale::from(px);
        let scaled = font.as_scaled(scale);
        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        let mut caret = x;
        let mut prev = None;
        for c in text.chars() {
            let id = scaled.glyph_id(c);
            if let Some(p) = prev {
                caret += scaled.kern(p, id);
            }
            let glyph = id.with_scale_and_position(scale, point(caret, baseline));
            caret += scaled.h_advance(id);
            prev = Some(id);
            let Some(outline) = font.outline_glyph(glyph) else { continue };
            let b = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let x = b.min.x as i32 + gx as i32;
                let y = b.min.y as i32 + gy as i32;
                if x >= 0 && y >= 0 && x < pw && y < ph {
                    blend(data, (y * pw + x) as usize * 4, color, cov);
                }
            });
        }
    }

    /// Draws `text` vertically centered in the rect (on the cap height).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_in(
        &self,
        pm: &mut Pixmap,
        text: &str,
        rect: (f32, f32, f32, f32),
        px: f32,
        color: Rgba,
        w: Weight,
        align: Align,
    ) {
        let (x, y, rw, rh) = rect;
        let text = self.fit(text, px, w, rw);
        let tw = self.width(&text, px, w);
        let tx = match align {
            Align::Left => x,
            Align::Center => x + (rw - tw) / 2.0,
            Align::Right => x + rw - tw,
        };
        let baseline = y + rh / 2.0 + px * 0.714 / 2.0;
        self.draw(pm, &text, tx.round(), baseline.round(), px, color, w);
    }
}

fn blend(data: &mut [u8], i: usize, c: Rgba, cov: f32) {
    let a = (c.3 as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    data[i] = (c.0 as f32 * a + data[i] as f32 * inv) as u8;
    data[i + 1] = (c.1 as f32 * a + data[i + 1] as f32 * inv) as u8;
    data[i + 2] = (c.2 as f32 * a + data[i + 2] as f32 * inv) as u8;
    data[i + 3] = (255.0 * a + data[i + 3] as f32 * inv) as u8;
}
