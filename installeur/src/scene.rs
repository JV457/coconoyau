//! L'histoire de Coco et l'écran de l'installateur. Aucun code Windows ici :
//! le même dessin sert à la fenêtre et aux images d'aperçu.
use crate::coco::{self, Mood, Pose};
use crate::draw::*;
use tiny_skia::*;

pub const STORY_END: f32 = 36.0;
const GROUND: f32 = 396.0;
pub const DONE_DESKTOP: &str = "Raccourcis : Bureau et menu Démarrer.";
pub const DONE_MENU: &str = "Raccourci dans le menu Démarrer.";
const PANEL_Y: f32 = 424.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase { Welcome, Story, Done, Failed, ConfirmRemove, Removed }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Id { Close, Minimize, Install, Desktop, Skip, Sound, Launch, Finish, Retry, Remove }

pub struct View {
    pub phase: Phase,
    /// Temps depuis l'ouverture (mer, nuages, clignements).
    pub t: f32,
    /// Temps depuis le début de l'histoire.
    pub story: f32,
    /// Avancement réel de la copie, de 0 à 1.
    pub progress: f32,
    pub status: String,
    pub desktop: bool,
    /// None : pas de musique. Some(true) : coupée.
    pub muted: Option<bool>,
    pub hover: Option<Id>,
}

pub struct Button { pub id: Id, pub x: f32, pub y: f32, pub w: f32, pub h: f32, pub label: &'static str, pub primary: bool }

impl Button {
    pub fn contains(&self, x: f32, y: f32) -> bool { x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h }
}

/// Les boutons visibles. La fenêtre utilise la même liste pour les clics.
pub fn buttons(v: &View) -> Vec<Button> {
    let b = |id, x, y, w, h, label, primary| Button { id, x, y, w, h, label, primary };
    let mut out = vec![b(Id::Minimize, 706.0, 14.0, 36.0, 32.0, "", false), b(Id::Close, 750.0, 14.0, 36.0, 32.0, "", false)];
    match v.phase {
        Phase::Welcome => {
            out.push(b(Id::Desktop, 36.0, 474.0, 300.0, 36.0, "Créer un raccourci sur le Bureau", false));
            out.push(b(Id::Install, 584.0, 466.0, 180.0, 50.0, "Installer", true));
        }
        Phase::Story => out.push(b(Id::Skip, 604.0, 470.0, 160.0, 42.0, "Passer l'histoire", false)),
        Phase::Done => {
            out.push(b(Id::Finish, 420.0, 466.0, 150.0, 50.0, "Terminer", false));
            out.push(b(Id::Launch, 584.0, 466.0, 180.0, 50.0, "Lancer CocoNoyau", true));
        }
        Phase::Failed => out.push(b(Id::Retry, 584.0, 466.0, 180.0, 50.0, "Réessayer", true)),
        Phase::ConfirmRemove => {
            out.push(b(Id::Finish, 420.0, 466.0, 150.0, 50.0, "Annuler", false));
            out.push(b(Id::Remove, 584.0, 466.0, 180.0, 50.0, "Désinstaller", true));
        }
        Phase::Removed => out.push(b(Id::Finish, 584.0, 466.0, 180.0, 50.0, "Fermer", true)),
    }
    if v.muted.is_some() && matches!(v.phase, Phase::Story | Phase::Done) { out.push(b(Id::Sound, 584.0, 14.0, 114.0, 32.0, "", false)); }
    out
}

pub fn render(c: &mut Canvas, v: &View) {
    match v.phase {
        Phase::Welcome => sleeping(c, v.t),
        Phase::Story => story(c, v.t, v.story),
        Phase::Done => story(c, v.t, v.story.max(STORY_END)),
        Phase::Failed | Phase::ConfirmRemove => sad(c, v.t),
        Phase::Removed => sleeping(c, v.t),
    }
    panel(c, v);
    if matches!(v.phase, Phase::Welcome | Phase::ConfirmRemove | Phase::Removed) { logo(c); }
}

/// Logo en haut à gauche (décodé une seule fois).
fn logo(c: &mut Canvas) {
    static LOGO: std::sync::OnceLock<Option<tiny_skia::Pixmap>> = std::sync::OnceLock::new();
    let img = LOGO.get_or_init(|| tiny_skia::Pixmap::decode_png(include_bytes!("../assets/logo/logo-64.png")).ok());
    if let Some(img) = img {
        c.px.draw_pixmap(16, 14, img.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
    }
}

fn pose(x: f32, mood: Mood) -> Pose { Pose { x, y: GROUND, stretch: 1.0, tilt: 0.0, mood, look: (0.0, 0.0), arms_up: 0.0 } }

fn shadow(c: &mut Canvas, x: f32, height: f32) {
    let k = (1.0 - height / 320.0).clamp(0.25, 1.0);
    c.oval(x, GROUND + 2.0, 62.0 * k, 10.0 * k, rgba(0, 0, 0, 0.28 * k), Transform::identity());
}

fn zzz(c: &mut Canvas, x: f32, y: f32, t: f32) {
    for i in 0..3 {
        let k = (t * 0.35 + i as f32 / 3.0).fract();
        c.text("z", x + k * 46.0 + (k * 9.0).sin() * 5.0, y - k * 82.0, 16.0 + k * 18.0, true, (220, 228, 255), (1.0 - k) * ease(k, 0.0, 0.15));
    }
}

fn sleeping(c: &mut Canvas, t: f32) {
    coco::island(c, t, 0.0, 0.0);
    shadow(c, 340.0, 0.0);
    let breathe = 1.0 + (t * 1.9).sin() * 0.025;
    coco::draw(c, &Pose { stretch: breathe, ..pose(340.0, Mood::Sleep) }, t, 1.0);
    zzz(c, 396.0, 286.0, t);
}

fn sad(c: &mut Canvas, t: f32) {
    coco::island(c, t, 0.0, 0.0);
    shadow(c, 340.0, 0.0);
    coco::draw(c, &Pose { look: (0.0, 1.0), ..pose(340.0, Mood::Sad) }, t, 1.0);
}

/// La lumière venue aider Coco : un petit cube arrondi qui brille.
fn spark(c: &mut Canvas, x: f32, y: f32, t: f32) {
    c.glow(x, y, 86.0, (150, 210, 255), 0.55);
    let tf = Transform::from_rotate_at((t * 1.6).sin() * 18.0, x, y);
    c.path_t(round_path(x - 17.0, y - 17.0, 34.0, 34.0, 11.0), rgba(230, 244, 255, 1.0), tf);
    c.text_center("C", x, y + 8.0, 23.0, true, (45, 85, 150), 1.0);
    for i in 0..6 {
        let a = t * 2.0 + i as f32 * 1.047;
        let d = 34.0 + (t * 3.0 + i as f32).sin() * 6.0;
        c.circle(x + a.cos() * d, y + a.sin() * d * 0.7, 2.4, rgba(220, 240, 255, 0.85));
    }
}

/// Dessin lumineux tracé petit à petit (`k` de 0 à 1).
fn trace(c: &mut Canvas, points: &[(f32, f32)], k: f32, alpha: f32) {
    let n = ((points.len() as f32 * k) as usize).min(points.len());
    if n < 2 { return; }
    for (width, a) in [(14.0, 0.18), (5.0, 1.0)] {
        c.line(polyline(&points[..n]), rgba(255, 226, 120, a * alpha), width, Transform::identity());
    }
}

fn sun_drawing(c: &mut Canvas, x: f32, y: f32, k: f32, alpha: f32) {
    let ring: Vec<(f32, f32)> = (0..=40).map(|i| { let a = i as f32 / 40.0 * std::f32::consts::TAU; (x + a.cos() * 38.0, y + a.sin() * 38.0) }).collect();
    trace(c, &ring, k / 0.6, alpha);
    for i in 0..8 {
        let a = i as f32 * 0.785;
        let ray = [(x + a.cos() * 50.0, y + a.sin() * 50.0), (x + a.cos() * 74.0, y + a.sin() * 74.0)];
        if k > 0.6 + i as f32 * 0.045 { trace(c, &ray, 1.0, alpha); }
    }
}

fn confetti(c: &mut Canvas, t: f32) {
    for i in 0..70u32 {
        let h = i.wrapping_mul(2_246_822_519);
        let x = (h % 800) as f32 + (t * 2.0 + i as f32).sin() * 14.0;
        let y = (((h >> 10) % 460) as f32 + t * (46.0 + (i % 7) as f32 * 9.0)) % 460.0 - 20.0;
        let col = [(255, 105, 120), (255, 205, 80), (90, 200, 140), (110, 170, 255), (195, 135, 255)][(i % 5) as usize];
        let tf = Transform::from_rotate_at(t * 120.0 + (h % 360) as f32, x, y);
        c.path_t(round_path(x - 4.0, y - 3.0, 9.0, 6.0, 2.0), rgba(col.0, col.1, col.2, 0.95), tf);
    }
}

const CAPTIONS: [(f32, f32, &str); 8] = [
    (0.4, 5.4, "Il était une fois, sur une petite île, une noix de coco prénommée Coco."),
    (5.8, 10.2, "Cette nuit-là, elle ouvrit les yeux et regarda les étoiles."),
    (10.6, 15.6, "« J'aimerais créer des choses… mais je suis trop petite. »"),
    (16.0, 20.8, "Alors une petite lumière descendit jusqu'à elle."),
    (21.2, 24.6, "Coco essaya de dessiner… et rata."),
    (25.0, 29.6, "Elle ne baissa pas les bras. Elle recommença !"),
    (30.0, 34.2, "Et son soleil se leva pour de vrai."),
    (34.6, f32::MAX, "Bienvenue ! À toi de créer, maintenant."),
];

fn story(c: &mut Canvas, t: f32, s: f32) {
    let day = ease(s, 29.4, 34.0);
    // Le palmier tremble juste avant de lâcher la noix de coco.
    let shake = ease(s, 0.5, 1.0) * (1.0 - ease(s, 1.5, 2.2));
    coco::island(c, t, day, shake);
    let mut p = pose(340.0, Mood::Sleep);
    if s < 1.4 {
        p.x = 652.0;
        p.y = 232.0 + (t * 28.0).sin() * 3.0 * shake;
    } else if s < 3.6 {
        // Chute puis trois rebonds de plus en plus petits.
        let k = (s - 1.4) / 2.2;
        p.x = 652.0 - 312.0 * (1.0 - (1.0 - k) * (1.0 - k));
        let (start, end, height) = if k < 0.34 { (0.0, 0.34, 0.0) } else if k < 0.68 { (0.34, 0.68, 92.0) } else if k < 0.88 { (0.68, 0.88, 34.0) } else { (0.88, 1.0, 9.0) };
        let u = (k - start) / (end - start);
        p.y = if height == 0.0 { 232.0 + (GROUND - 232.0) * u * u - 40.0 * (u * std::f32::consts::PI).sin() } else { GROUND - height * 4.0 * u * (1.0 - u) };
        let near_ground = (1.0 - (GROUND - p.y) / 26.0).clamp(0.0, 1.0);
        p.stretch = 1.12 - 0.42 * near_ground;
        p.tilt = -360.0 * ease(k, 0.0, 0.9);
        p.mood = Mood::Wonder;
    } else if s < 6.2 {
        p.stretch = 1.0 + (t * 1.9).sin() * 0.025;
    } else if s < 10.4 {
        p.mood = if s < 7.0 { Mood::Open } else { Mood::Wonder };
        p.look = (((s - 7.0) * 1.4).sin(), -1.0);
        p.stretch = 1.0 + 0.16 * ((s - 6.2) * 12.0).sin() * (1.0 - ease(s, 6.2, 7.2));
    } else if s < 16.2 {
        p.mood = Mood::Sad;
        p.look = (0.0, 1.0);
        p.tilt = -6.0 * ease(s, 10.4, 11.6);
        p.stretch = 1.0 - 0.07 * ease(s, 10.4, 11.6);
    } else if s < 21.2 {
        p.mood = if s < 19.6 { Mood::Wonder } else { Mood::Open };
        p.look = (0.9, -0.7);
        let hop = ((s - 19.8) / 0.7).clamp(0.0, 1.0);
        p.y -= 40.0 * 4.0 * hop * (1.0 - hop);
    } else if s < 23.2 {
        p.mood = Mood::Focus;
        p.look = (0.8, -0.5);
        p.arms_up = 0.45 + 0.2 * (t * 11.0).sin();
    } else if s < 25.2 {
        p.mood = Mood::Sad;
        p.look = (0.3, 1.0);
        p.stretch = 1.0 - 0.1 * ease(s, 23.2, 23.7) + 0.1 * ease(s, 24.5, 25.2);
    } else if s < 30.4 {
        p.mood = Mood::Focus;
        p.look = (0.8, -0.5);
        p.arms_up = 0.45 + 0.2 * (t * 11.0).sin();
    } else {
        p.mood = Mood::Happy;
        p.arms_up = ease(s, 30.4, 31.0);
        let hop = (t * 1.7).fract();
        p.y -= 52.0 * 4.0 * hop * (1.0 - hop);
        p.stretch = 1.0 + 0.14 * (hop * std::f32::consts::TAU).sin().abs() - 0.18 * (1.0 - (hop.min(1.0 - hop) * 9.0).min(1.0));
    }
    if s >= 1.4 { shadow(c, p.x, GROUND - p.y); }

    // La lumière arrive du ciel puis reste près de Coco.
    if s > 15.6 {
        let k = ease(s, 15.6, 19.0);
        let x = 120.0 + 365.0 * k + (t * 1.3).sin() * 9.0;
        let y = -60.0 + 305.0 * k + (t * 2.1).sin() * 8.0;
        let y = y - 130.0 * ease(s, 29.6, 32.0);
        spark(c, x + 100.0 * ease(s, 21.0, 22.0), y, t);
    }
    // Premier essai raté, puis le vrai soleil.
    if (21.6..24.8).contains(&s) {
        let scribble: Vec<(f32, f32)> = (0..60).map(|i| { let k = i as f32 / 59.0; (440.0 + 90.0 * k + (k * 31.0).sin() * 34.0, 190.0 + (k * 23.0).cos() * 30.0 + 20.0 * k) }).collect();
        let fade = 1.0 - ease(s, 23.6, 24.8);
        trace(c, &scribble, ease(s, 21.6, 23.2), fade);
    }
    if (25.8..31.4).contains(&s) { sun_drawing(c, 478.0 - 78.0 * ease(s, 29.6, 31.0), 205.0 - 40.0 * ease(s, 29.6, 31.0), ease(s, 25.8, 29.2), 1.0 - ease(s, 30.4, 31.4)); }

    coco::draw(c, &p, t, 1.0);
    if (3.9..6.2).contains(&s) { zzz(c, 396.0, 286.0, t); }
    if (19.6..21.2).contains(&s) { c.text("!", p.x - 74.0, p.y - 128.0, 40.0, true, (255, 232, 130), 1.0); }
    if s > 31.0 { confetti(c, t); }

    // Bandes cinéma et sous-titres, comme dans une cinématique.
    let bars = ease(s, 0.0, 0.8) * (1.0 - ease(s, 34.4, 35.6));
    if bars > 0.0 { c.round_rect(-20.0, -20.0, 840.0, 20.0 + 64.0 * bars, 0.0, rgba(5, 6, 12, 0.92)); }
    for (from, to, text) in CAPTIONS {
        if s >= from && s < to {
            let a = ease(s, from, from + 0.5) * if to == f32::MAX { 1.0 } else { 1.0 - ease(s, to - 0.5, to) };
            let w = c.text_width(text, 19.0, false) + 44.0;
            c.round_rect(400.0 - w / 2.0, 74.0, w, 44.0, 16.0, rgba(8, 10, 20, 0.62 * a));
            c.text_center(text, 400.0, 103.0, 19.0, false, (255, 255, 255), a);
        }
    }
}

fn panel(c: &mut Canvas, v: &View) {
    c.round_rect(14.0, PANEL_Y, 772.0, 102.0, 24.0, rgba(14, 15, 22, 0.9));
    let white = (238, 240, 248);
    let grey = (160, 166, 186);
    match v.phase {
        Phase::Welcome => {
            c.text("Installer CocoNoyau", 36.0, 456.0, 22.0, true, white, 1.0);
        }
        Phase::Story => {
            c.text(&v.status, 36.0, 462.0, 17.0, true, white, 1.0);
            c.round_rect(36.0, 478.0, 540.0, 14.0, 5.0, rgba(60, 64, 84, 1.0));
            if v.progress > 0.0 { c.round_rect(36.0, 478.0, 540.0 * v.progress.min(1.0), 14.0, 5.0, rgba(112, 205, 135, 1.0)); }
            c.text("L'histoire continue pendant que tu patientes.", 36.0, 514.0, 13.0, false, grey, 1.0);
        }
        Phase::Done => {
            c.text("Installation terminée", 36.0, 466.0, 22.0, true, white, 1.0);
            c.text(&v.status, 36.0, 496.0, 14.0, false, grey, 1.0);
        }
        Phase::Failed => {
            c.text("Une erreur est survenue", 36.0, 460.0, 20.0, true, (255, 140, 135), 1.0);
            // Message d'erreur sur deux lignes au maximum.
            let mut line = String::new();
            let mut y = 486.0;
            for word in v.status.split_whitespace() {
                let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if c.text_width(&next, 13.0, false) > 520.0 && !line.is_empty() {
                    c.text(&line, 36.0, y, 13.0, false, white, 1.0);
                    y += 18.0;
                    line = word.to_string();
                } else { line = next; }
                if y > 506.0 { break; }
            }
            if y <= 506.0 { c.text(&line, 36.0, y, 13.0, false, white, 1.0); }
        }
        Phase::ConfirmRemove => {
            c.text("Désinstaller CocoNoyau ?", 36.0, 468.0, 21.0, true, white, 1.0);
            c.text("Tes modèles et tes images sont conservés.", 36.0, 498.0, 14.0, false, grey, 1.0);
        }
        Phase::Removed => {
            c.text("CocoNoyau est désinstallé", 36.0, 468.0, 21.0, true, white, 1.0);
            c.text(&v.status, 36.0, 498.0, 14.0, false, grey, 1.0);
        }
    }
    for b in buttons(v) {
        let hover = v.hover == Some(b.id);
        match b.id {
            Id::Close | Id::Minimize => {
                let bg = if hover && b.id == Id::Close { rgba(220, 70, 80, 0.95) } else { rgba(10, 12, 24, if hover { 0.8 } else { 0.5 }) };
                c.round_rect(b.x, b.y, b.w, b.h, 11.0, bg);
                let (mx, my) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
                let ink = rgba(240, 242, 250, 1.0);
                if b.id == Id::Close {
                    for d in [-1.0f32, 1.0] { c.line(polyline(&[(mx - 5.0, my - 5.0 * d), (mx + 5.0, my + 5.0 * d)]), ink, 2.0, Transform::identity()); }
                } else {
                    c.line(polyline(&[(mx - 6.0, my + 4.0), (mx + 6.0, my + 4.0)]), ink, 2.0, Transform::identity());
                }
            }
            Id::Sound => {
                c.round_rect(b.x, b.y, b.w, b.h, 11.0, rgba(10, 12, 24, if hover { 0.8 } else { 0.5 }));
                let label = if v.muted == Some(true) { "Son : coupé" } else { "Son : activé" };
                c.text_center(label, b.x + b.w / 2.0, b.y + 21.0, 13.0, false, white, 1.0);
            }
            Id::Desktop => {
                let bg = if v.desktop { rgba(112, 205, 135, 1.0) } else { rgba(55, 60, 80, if hover { 1.0 } else { 0.8 }) };
                c.round_rect(b.x, b.y + 6.0, 24.0, 24.0, 8.0, bg);
                if v.desktop { c.line(polyline(&[(b.x + 6.0, b.y + 18.0), (b.x + 10.5, b.y + 23.0), (b.x + 18.0, b.y + 13.0)]), rgba(14, 30, 20, 1.0), 3.0, Transform::identity()); }
                c.text(b.label, b.x + 36.0, b.y + 24.0, 15.0, false, white, 1.0);
            }
            _ => {
                let bg = match (b.primary, hover) {
                    (true, false) => rgba(238, 240, 248, 1.0),
                    (true, true) => rgba(255, 255, 255, 1.0),
                    (false, false) => rgba(46, 50, 68, 1.0),
                    (false, true) => rgba(66, 72, 96, 1.0),
                };
                c.round_rect(b.x, b.y, b.w, b.h, 16.0, bg);
                let ink = if b.primary { (18, 20, 30) } else { white };
                c.text_center(b.label, b.x + b.w / 2.0, b.y + b.h / 2.0 + 6.0, 16.0, b.primary, ink, 1.0);
            }
        }
    }
}

/// Icône des raccourcis : la tête de Coco, au format .ico (image PNG à l'intérieur).
/// Le logo (plusieurs tailles), utilisé pour les raccourcis et la désinstallation.
pub fn icon_ico() -> Vec<u8> { include_bytes!("../assets/logo/coconoyau.ico").to_vec() }

#[cfg(test)]
mod tests {
    use super::*;
    fn view(phase: Phase) -> View { View { phase, t: 1.0, story: 0.0, progress: 0.5, status: "x".into(), desktop: true, muted: Some(false), hover: None } }

    #[test]
    fn buttons_stay_inside_the_window_and_never_overlap() {
        for phase in [Phase::Welcome, Phase::Story, Phase::Done, Phase::Failed, Phase::ConfirmRemove, Phase::Removed] {
            let list = buttons(&view(phase));
            for (i, a) in list.iter().enumerate() {
                assert!(a.x >= 0.0 && a.y >= 0.0 && a.x + a.w <= W as f32 && a.y + a.h <= H as f32);
                for b in &list[i + 1..] { assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{phase:?}"); }
            }
        }
    }

    #[test]
    fn the_whole_story_renders_without_crashing() {
        let mut c = Canvas::new(W, H, None, None);
        let mut v = view(Phase::Story);
        for i in 0..=400 {
            v.story = i as f32 * 0.1;
            v.t = v.story;
            render(&mut c, &v);
        }
        assert!(icon_ico().len() > 1000);
    }
}
