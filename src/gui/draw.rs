// SPDX-License-Identifier: GPL-2.0-or-later
//! Drawing primitives on top of tiny-skia.

use resvg::tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, Paint, PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient,
    Rect, SpreadMode, Stroke, Transform,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn hex(v: u32) -> Rgba {
        Rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
    }

    pub fn alpha(self, a: f32) -> Rgba {
        Rgba(self.0, self.1, self.2, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    pub fn sk(self) -> resvg::tiny_skia::Color {
        resvg::tiny_skia::Color::from_rgba8(self.0, self.1, self.2, self.3)
    }
}

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba(r, g, b, 0).alpha(a)
}

fn paint(c: Rgba, aa: bool) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.0, c.1, c.2, c.3);
    p.anti_alias = aa;
    p
}

pub fn rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        pm.fill_rect(r, &paint(c, false), Transform::identity(), None);
    }
}

pub fn round_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.447_715 * r; // (1 - 0.5523) * r: cubic approximation of a quarter circle
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + k, x + k, y, x + r, y);
    pb.close();
    if let Some(path) = pb.finish() {
        pm.fill_path(&path, &paint(c, true), FillRule::Winding, Transform::identity(), None);
    }
}

pub fn circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, c: Rgba) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pm.fill_path(&path, &paint(c, true), FillRule::Winding, Transform::identity(), None);
    }
}

pub fn ring(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, width: f32, c: Rgba) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        let stroke = Stroke { width, ..Stroke::default() };
        pm.stroke_path(&path, &paint(c, true), &stroke, Transform::identity(), None);
    }
}

/// Equivalent of CSS `radial-gradient(<stops>)` on a square of side `s`
/// (default shape: ellipse/farthest-corner, i.e. radius = s·√2/2).
pub fn radial_square(pm: &mut Pixmap, x: f32, y: f32, s: f32, stops: &[(f32, Rgba)]) {
    let center = Point::from_xy(x + s / 2.0, y + s / 2.0);
    let radius = s * std::f32::consts::FRAC_1_SQRT_2;
    let stops = stops.iter().map(|(pos, c)| GradientStop::new(*pos, c.sk())).collect();
    let Some(shader) = RadialGradient::new(center, center, radius, stops, SpreadMode::Pad, Transform::identity()) else {
        return;
    };
    let p = Paint { shader, anti_alias: false, ..Paint::default() };
    if let Some(r) = Rect::from_xywh(x, y, s, s) {
        pm.fill_rect(r, &p, Transform::identity(), None);
    }
}

/// Chessground-style arrow: shaft of `width` and a triangular head whose tip
/// lies on `to`.
pub fn arrow(pm: &mut Pixmap, from: (f32, f32), to: (f32, f32), width: f32, c: Rgba) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (px, py) = (-uy, ux);
    let head_len = width * 3.0;
    let head_half = width * 2.0;
    let base = (to.0 - ux * head_len, to.1 - uy * head_len);
    let hw = width / 2.0;
    let mut pb = PathBuilder::new();
    pb.move_to(from.0 + px * hw, from.1 + py * hw);
    pb.line_to(base.0 + px * hw, base.1 + py * hw);
    pb.line_to(base.0 + px * head_half, base.1 + py * head_half);
    pb.line_to(to.0, to.1);
    pb.line_to(base.0 - px * head_half, base.1 - py * head_half);
    pb.line_to(base.0 - px * hw, base.1 - py * hw);
    pb.line_to(from.0 - px * hw, from.1 - py * hw);
    pb.close();
    if let Some(path) = pb.finish() {
        pm.fill_path(&path, &paint(c, true), FillRule::Winding, Transform::identity(), None);
    }
}

pub fn image(pm: &mut Pixmap, src: &Pixmap, x: f32, y: f32, opacity: f32) {
    let paint = PixmapPaint { opacity, blend_mode: BlendMode::SourceOver, quality: FilterQuality::Nearest };
    pm.draw_pixmap(x.round() as i32, y.round() as i32, src.as_ref(), &paint, Transform::identity(), None);
}

/// Draws `src` scaled by `scale` around the center of the box at (x, y, size).
pub fn image_scaled(pm: &mut Pixmap, src: &Pixmap, x: f32, y: f32, size: f32, scale: f32) {
    let sw = src.width() as f32;
    let k = size * scale / sw;
    let off = size * (1.0 - scale) / 2.0;
    let paint = PixmapPaint { opacity: 1.0, blend_mode: BlendMode::SourceOver, quality: FilterQuality::Bilinear };
    let t = Transform::from_row(k, 0.0, 0.0, k, x + off, y + off);
    pm.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
}

/// Copies the frame to a softbuffer buffer (0RGB).
pub fn blit(src: &Pixmap, dst: &mut [u32]) {
    for (d, px) in dst.iter_mut().zip(src.data().chunks_exact(4)) {
        *d = (px[0] as u32) << 16 | (px[1] as u32) << 8 | px[2] as u32;
    }
}
