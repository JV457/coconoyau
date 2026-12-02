//! Coco, la petite noix de coco (personnage original), et son île.
use crate::draw::*;
use tiny_skia::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Mood { Sleep, Open, Sad, Wonder, Focus, Happy }

pub struct Pose {
    pub x: f32,
    /// Position des pieds.
    pub y: f32,
    /// > 1 : étirée, < 1 : écrasée (le « squash and stretch » des dessins animés).
    pub stretch: f32,
    pub tilt: f32,
    pub mood: Mood,
    /// Direction du regard, de -1 à 1.
    pub look: (f32, f32),
    pub arms_up: f32,
}

pub fn draw(c: &mut Canvas, p: &Pose, t: f32, scale: f32) {
    let r = 52.0 * scale;
    let (sx, sy) = (1.0 / p.stretch.sqrt(), p.stretch);
    let (cx, cy) = (p.x, p.y - r - 8.0 * scale);
    // Le corps s'écrase autour de ses pieds, puis tourne autour de son centre.
    let squash = Transform::from_translate(-p.x, -p.y).post_scale(sx, sy).post_translate(p.x, p.y);
    let tf = squash.post_concat(Transform::from_rotate_at(p.tilt, cx, p.y - (r + 8.0 * scale) * sy));
    let brown = rgba(122, 78, 46, 1.0);
    let dark = rgba(82, 50, 30, 1.0);
    // Pieds
    for side in [-1.0f32, 1.0] { c.oval(p.x + side * r * 0.42, p.y - 6.0 * scale, r * 0.24, r * 0.15, dark, tf); }
    // Bras
    for side in [-1.0f32, 1.0] {
        let wave = if p.arms_up > 0.5 { (t * 9.0 + side).sin() * 6.0 * scale } else { 0.0 };
        let hand = (cx + side * r * (1.38 - 0.18 * p.arms_up) + wave, cy + r * (0.45 - 1.25 * p.arms_up));
        c.line(curve((cx + side * r * 0.86, cy + r * 0.2), (cx + side * r * 1.35, cy + r * 0.35), hand), dark, 9.0 * scale, tf);
    }
    // Corps, ombre et reflet
    c.oval(cx, cy, r * 1.03, r, dark, tf);
    c.oval(cx - r * 0.04, cy - r * 0.04, r * 0.96, r * 0.93, brown, tf);
    c.oval(cx - r * 0.45, cy - r * 0.5, r * 0.22, r * 0.14, rgba(255, 225, 190, 0.22), tf);
    // Fibres de la coque
    for i in 0..16 {
        let a = i as f32 * 0.52 + 0.2;
        let d = r * (0.74 + 0.16 * ((i * 7 % 5) as f32 / 5.0));
        let (fx, fy) = (cx + a.cos() * d, cy + a.sin() * d);
        if fy > cy + r * 0.3 || (fx - cx).abs() > r * 0.62 {
            c.line(curve((fx, fy), (fx + 3.0 * scale, fy + 4.0 * scale), (fx + 2.0 * scale, fy + 9.0 * scale)), rgba(190, 140, 95, 0.55), 2.2 * scale, tf);
        }
    }
    // Petite touffe et feuille
    let sway = (t * 2.2).sin() * 3.0 * scale;
    for (dx, h) in [(-10.0, 17.0), (0.0, 25.0), (11.0, 15.0)] {
        c.line(curve((cx + dx * scale * 0.5, cy - r * 0.95), (cx + dx * scale, cy - r - h * 0.6 * scale), (cx + dx * 1.4 * scale + sway, cy - r - h * scale)), rgba(176, 126, 80, 1.0), 4.0 * scale, tf);
    }
    let mut leaf = PathBuilder::new();
    leaf.move_to(cx + 8.0 * scale, cy - r * 0.97);
    leaf.quad_to(cx + 30.0 * scale, cy - r - 36.0 * scale, cx + 58.0 * scale + sway, cy - r - 12.0 * scale);
    leaf.quad_to(cx + 34.0 * scale, cy - r + 2.0 * scale, cx + 8.0 * scale, cy - r * 0.97);
    c.path_t(leaf.finish(), rgba(84, 184, 105, 1.0), tf);
    // Visage clair
    c.oval(cx, cy + r * 0.1, r * 0.66, r * 0.55, rgba(247, 226, 196, 1.0), tf);
    let ink = rgba(48, 30, 22, 1.0);
    let blink = (t * 0.9).fract() > 0.95;
    for side in [-1.0f32, 1.0] {
        let (ex, ey) = (cx + side * r * 0.27, cy - r * 0.02);
        match p.mood {
            Mood::Sleep => c.line(curve((ex - 8.0 * scale, ey), (ex, ey + 8.0 * scale), (ex + 8.0 * scale, ey)), ink, 3.2 * scale, tf),
            Mood::Happy => c.line(curve((ex - 9.0 * scale, ey + 3.0 * scale), (ex, ey - 11.0 * scale), (ex + 9.0 * scale, ey + 3.0 * scale)), ink, 4.0 * scale, tf),
            _ if blink => c.line(curve((ex - 8.0 * scale, ey), (ex, ey + 2.0 * scale), (ex + 8.0 * scale, ey)), ink, 3.2 * scale, tf),
            mood => {
                let big = if mood == Mood::Wonder { 1.28 } else { 1.0 };
                let (lx, ly) = (ex + p.look.0 * 3.5 * scale, ey + p.look.1 * 3.5 * scale);
                c.oval(lx, ly, 8.0 * scale * big, 10.5 * scale * big, ink, tf);
                c.oval(lx + 2.8 * scale, ly - 3.8 * scale, 3.0 * scale * big, 3.0 * scale * big, rgba(255, 255, 255, 1.0), tf);
                c.oval(lx - 2.6 * scale, ly + 3.6 * scale, 1.4 * scale, 1.4 * scale, rgba(255, 255, 255, 0.85), tf);
            }
        }
        // Sourcils tristes ou concentrés
        if matches!(p.mood, Mood::Sad | Mood::Focus) {
            let lift = if p.mood == Mood::Sad { -6.0 } else { 4.0 };
            c.line(curve((ex - side * 9.0 * scale, ey - (17.0 - lift) * scale), (ex, ey - 17.0 * scale), (ex + side * 9.0 * scale, ey - 15.0 * scale)), ink, 2.8 * scale, tf);
        }
        c.oval(cx + side * r * 0.45, cy + r * 0.24, 7.5 * scale, 4.5 * scale, rgba(240, 130, 120, 0.55), tf);
    }
    let (mx, my) = (cx, cy + r * 0.3);
    match p.mood {
        Mood::Happy => {
            let mut m = PathBuilder::new();
            m.move_to(mx - 13.0 * scale, my - 2.0 * scale);
            m.quad_to(mx, my + 26.0 * scale, mx + 13.0 * scale, my - 2.0 * scale);
            m.close();
            c.path_t(m.finish(), rgba(120, 40, 40, 1.0), tf);
        }
        Mood::Wonder => c.oval(mx, my + 4.0 * scale, 5.0 * scale, 6.5 * scale, ink, tf),
        Mood::Sad => c.line(curve((mx - 9.0 * scale, my + 8.0 * scale), (mx, my - 2.0 * scale), (mx + 9.0 * scale, my + 8.0 * scale)), ink, 3.0 * scale, tf),
        Mood::Focus => c.line(curve((mx - 7.0 * scale, my + 4.0 * scale), (mx, my + 2.0 * scale), (mx + 8.0 * scale, my + 5.0 * scale)), ink, 3.0 * scale, tf),
        Mood::Sleep | Mood::Open => c.line(curve((mx - 8.0 * scale, my + 1.0 * scale), (mx, my + 9.0 * scale), (mx + 8.0 * scale, my + 1.0 * scale)), ink, 3.0 * scale, tf),
    }
    // Larme
    if p.mood == Mood::Sad {
        let k = (t * 0.8).fract();
        c.circle(cx - r * 0.34, cy + r * (0.14 + 0.5 * k), 4.0 * scale, rgba(130, 200, 255, 1.0 - k));
    }
}

/// L'île : ciel, étoiles, lune ou soleil, mer, sable et palmier. `day` va de 0 (nuit) à 1 (jour).
pub fn island(c: &mut Canvas, t: f32, day: f32, shake: f32) {
    c.sky(mix((13, 18, 46), (92, 176, 238), day), mix((50, 55, 105), (255, 208, 150), day));
    // Étoiles
    if day < 0.9 {
        for i in 0..55u32 {
            let h = i.wrapping_mul(2_654_435_761);
            let (x, y) = ((h % 797) as f32, ((h >> 11) % 250) as f32);
            let a = (0.35 + 0.4 * (t * 1.7 + i as f32).sin().abs()) * (1.0 - day);
            c.circle(x, y, 0.9 + (i % 3) as f32 * 0.45, rgba(255, 255, 240, a));
        }
        // Étoile filante, de temps en temps
        let k = (t % 7.0) / 0.9;
        if k < 1.0 {
            let (x, y) = (520.0 - 260.0 * k, 40.0 + 90.0 * k);
            c.line(polyline(&[(x, y), (x + 46.0, y - 16.0)]), rgba(255, 255, 255, (1.0 - k) * (1.0 - day)), 2.0, Transform::identity());
        }
        // Lune
        let a = 1.0 - day;
        c.glow(120.0, 92.0, 95.0, (200, 215, 255), 0.28 * a);
        c.circle(120.0, 92.0, 30.0, rgba(238, 240, 255, a));
        for (x, y, r) in [(110.0, 84.0, 6.0), (130.0, 100.0, 4.0), (127.0, 79.0, 2.5)] { c.circle(x, y, r, rgba(200, 206, 232, a)); }
    }
    // Soleil qui se lève
    if day > 0.0 {
        let y = 340.0 - 210.0 * day;
        c.glow(400.0, y, 210.0, (255, 214, 120), 0.65 * day);
        c.circle(400.0, y, 46.0, rgba(255, 224, 110, day));
    }
    // Nuages
    for (i, base) in [(0.0f32, 80.0f32), (1.0, 430.0), (2.0, 700.0)] {
        let x = (base + t * (7.0 + i * 3.0)) % 960.0 - 80.0;
        let y = 150.0 + i * 28.0;
        let col = mix((70, 78, 130), (255, 255, 255), day);
        for (dx, dy, r) in [(0.0, 0.0, 20.0), (24.0, -8.0, 26.0), (52.0, 0.0, 18.0)] { c.circle(x + dx, y + dy, r, rgba(col.0, col.1, col.2, 0.22 + 0.35 * day)); }
    }
    // Mer et vagues
    for (layer, base) in [(0.0f32, 292.0f32), (1.0, 316.0), (2.0, 340.0)] {
        let col = mix(mix((24, 40, 86), (40, 140, 190), day), mix((14, 24, 58), (22, 98, 152), day), layer / 2.0);
        let mut w = PathBuilder::new();
        w.move_to(0.0, 540.0);
        let mut x = 0.0;
        while x <= 816.0 {
            w.line_to(x, base + (x * 0.026 + t * (1.1 + layer * 0.45) + layer * 2.0).sin() * (3.0 + layer * 1.5));
            x += 16.0;
        }
        w.line_to(816.0, 540.0);
        w.close();
        c.path(w.finish(), rgba(col.0, col.1, col.2, 1.0));
    }
    // Sable
    let sand = mix((105, 90, 110), (240, 206, 140), day);
    let mut s = PathBuilder::new();
    s.move_to(0.0, 540.0);
    s.line_to(0.0, 392.0);
    s.cubic_to(220.0, 340.0, 520.0, 340.0, 800.0, 388.0);
    s.line_to(800.0, 540.0);
    s.close();
    c.path(s.finish(), rgba(sand.0, sand.1, sand.2, 1.0));
    palm(c, t, day, shake);
}

fn palm(c: &mut Canvas, t: f32, day: f32, shake: f32) {
    let id = Transform::identity();
    let trunk = mix((58, 40, 50), (150, 100, 62), day);
    let top = (668.0 + (t * 28.0).sin() * 5.0 * shake, 150.0);
    c.line(curve((716.0, 392.0), (726.0, 250.0), top), rgba(trunk.0, trunk.1, trunk.2, 1.0), 20.0, id);
    for i in 0..9 {
        let k = i as f32 / 9.0;
        let (u, v) = (1.0 - k, k);
        let x = u * u * 716.0 + 2.0 * u * v * 726.0 + v * v * top.0;
        let y = u * u * 392.0 + 2.0 * u * v * 250.0 + v * v * top.1;
        c.line(polyline(&[(x - 9.0, y), (x + 9.0, y - 3.0)]), rgba(0, 0, 0, 0.18), 3.0, id);
    }
    let green = mix((30, 82, 72), (62, 160, 84), day);
    for (i, (dx, dy)) in [(-122.0, 12.0), (-92.0, -52.0), (-14.0, -76.0), (74.0, -48.0), (108.0, 22.0), (-70.0, 52.0)].into_iter().enumerate() {
        let sway = (t * 1.3 + i as f32).sin() * 4.0 + (t * 26.0).sin() * 7.0 * shake;
        let end = (top.0 + dx + sway, top.1 + dy + sway * 0.5);
        let mut leaf = PathBuilder::new();
        leaf.move_to(top.0, top.1);
        leaf.quad_to(top.0 + dx * 0.55, top.1 + dy * 0.55 - 42.0, end.0, end.1);
        leaf.quad_to(top.0 + dx * 0.45, top.1 + dy * 0.45 - 2.0, top.0, top.1);
        c.path(leaf.finish(), rgba(green.0, green.1, green.2, 1.0));
    }
}
