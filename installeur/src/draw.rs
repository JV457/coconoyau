//! Petites fonctions de dessin au-dessus de tiny-skia et fontdue.
#![allow(clippy::too_many_arguments)] // les fonctions de dessin ont naturellement beaucoup de paramètres
use fontdue::{Font, FontSettings};
use tiny_skia::*;

pub const W: u32 = 800;
pub const H: u32 = 540;

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a.clamp(0.0, 1.0) * 255.0) as u8)
}
pub fn mix(a: (u8, u8, u8), b: (u8, u8, u8), k: f32) -> (u8, u8, u8) {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * k.clamp(0.0, 1.0)) as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}
/// 0 → 1 entre `a` et `b`, avec départ et arrivée en douceur.
pub fn ease(t: f32, a: f32, b: f32) -> f32 {
    let k = ((t - a) / (b - a)).clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

pub struct Canvas {
    pub px: Pixmap,
    regular: Option<Font>,
    bold: Option<Font>,
}

fn paint(color: Color) -> Paint<'static> {
    let mut p = Paint { anti_alias: true, ..Paint::default() };
    p.set_color(color);
    p
}

pub fn load_font(paths: &[&str]) -> Option<Font> {
    paths.iter().filter_map(|p| std::fs::read(p).ok()).find_map(|b| Font::from_bytes(b, FontSettings::default()).ok())
}

impl Canvas {
    pub fn new(w: u32, h: u32, regular: Option<Font>, bold: Option<Font>) -> Canvas {
        Canvas { px: Pixmap::new(w, h).expect("mémoire"), regular, bold }
    }
    pub fn path(&mut self, path: Option<Path>, color: Color) {
        if let Some(p) = path { self.px.fill_path(&p, &paint(color), FillRule::Winding, Transform::identity(), None); }
    }
    pub fn path_t(&mut self, path: Option<Path>, color: Color, t: Transform) {
        if let Some(p) = path { self.px.fill_path(&p, &paint(color), FillRule::Winding, t, None); }
    }
    pub fn line(&mut self, path: Option<Path>, color: Color, width: f32, t: Transform) {
        let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
        if let Some(p) = path { self.px.stroke_path(&p, &paint(color), &stroke, t, None); }
    }
    pub fn circle(&mut self, x: f32, y: f32, r: f32, color: Color) {
        self.path(PathBuilder::from_circle(x, y, r.max(0.1)), color);
    }
    pub fn oval(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, color: Color, t: Transform) {
        let path = Rect::from_xywh(cx - rx, cy - ry, (2.0 * rx).max(0.1), (2.0 * ry).max(0.1)).and_then(PathBuilder::from_oval);
        self.path_t(path, color, t);
    }
    /// Halo lumineux : dégradé rond qui s'efface vers l'extérieur.
    pub fn glow(&mut self, x: f32, y: f32, r: f32, c: (u8, u8, u8), a: f32) {
        let stops = vec![GradientStop::new(0.0, rgba(c.0, c.1, c.2, a)), GradientStop::new(1.0, rgba(c.0, c.1, c.2, 0.0))];
        let center = Point::from_xy(x, y);
        let Some(shader) = RadialGradient::new(center, center, r, stops, SpreadMode::Pad, Transform::identity()) else { return };
        let p = Paint { shader, anti_alias: true, ..Paint::default() };
        if let Some(path) = PathBuilder::from_circle(x, y, r) { self.px.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None); }
    }
    /// Fond en dégradé vertical, écrit ligne par ligne (très rapide).
    pub fn sky(&mut self, top: (u8, u8, u8), bottom: (u8, u8, u8)) {
        let (w, h) = (self.px.width() as usize, self.px.height());
        for (y, row) in self.px.data_mut().chunks_exact_mut(w * 4).enumerate() {
            let c = mix(top, bottom, y as f32 / (h as f32 * 0.75));
            for p in row.chunks_exact_mut(4) { p.copy_from_slice(&[c.0, c.1, c.2, 255]); }
        }
    }
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
        self.path(round_path(x, y, w, h, r), color);
    }

    pub fn text_width(&self, s: &str, size: f32, bold: bool) -> f32 {
        let Some(font) = (if bold { &self.bold } else { &self.regular }) else { return 0.0 };
        s.chars().map(|c| font.metrics(c, size).advance_width).sum()
    }
    /// `y` est la ligne de base du texte.
    pub fn text(&mut self, s: &str, x: f32, y: f32, size: f32, bold: bool, c: (u8, u8, u8), alpha: f32) {
        let Some(font) = (if bold { &self.bold } else { &self.regular }) else { return };
        let (w, h) = (self.px.width() as i32, self.px.height() as i32);
        let data = self.px.data_mut();
        let mut pen = x;
        for ch in s.chars() {
            let (m, bitmap) = font.rasterize(ch, size);
            let (gx, gy) = (pen.round() as i32 + m.xmin, y.round() as i32 - m.height as i32 - m.ymin);
            for (i, &cover) in bitmap.iter().enumerate() {
                let (px, py) = (gx + (i % m.width.max(1)) as i32, gy + (i / m.width.max(1)) as i32);
                if cover == 0 || px < 0 || py < 0 || px >= w || py >= h { continue; }
                let a = cover as f32 / 255.0 * alpha.clamp(0.0, 1.0);
                let at = ((py * w + px) * 4) as usize;
                for (k, v) in [c.0, c.1, c.2].into_iter().enumerate() {
                    data[at + k] = (data[at + k] as f32 * (1.0 - a) + v as f32 * a) as u8;
                }
            }
            pen += m.advance_width;
        }
    }
    pub fn text_center(&mut self, s: &str, cx: f32, y: f32, size: f32, bold: bool, c: (u8, u8, u8), alpha: f32) {
        let x = cx - self.text_width(s, size, bold) / 2.0;
        self.text(s, x, y, size, bold, c, alpha);
    }
}

pub fn round_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = r * 0.448; // approximation d'un quart de cercle
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + k, x + k, y, x + r, y);
    p.close();
    p.finish()
}

/// Courbe simple : point de départ, point de contrôle, arrivée.
pub fn curve(a: (f32, f32), c: (f32, f32), b: (f32, f32)) -> Option<Path> {
    let mut p = PathBuilder::new();
    p.move_to(a.0, a.1);
    p.quad_to(c.0, c.1, b.0, b.1);
    p.finish()
}

pub fn polyline(points: &[(f32, f32)]) -> Option<Path> {
    let mut p = PathBuilder::new();
    let (first, rest) = points.split_first()?;
    p.move_to(first.0, first.1);
    for q in rest { p.line_to(q.0, q.1); }
    p.finish()
}
