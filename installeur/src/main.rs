//! Installateur de CocoNoyau avec l'histoire de Coco.
#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod coco;
mod draw;
mod files;
#[cfg(windows)]
mod install;
mod scene;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::current_exe().unwrap_or_default();
    let installed = me.file_name().is_some_and(|n| n.eq_ignore_ascii_case("desinstaller.exe"));
    let result = if args.iter().any(|a| a == "--maj") {
        update_in_place()
    } else if args.iter().any(|a| a == "--uninstall-run") {
        window::run(true)
    } else if installed || args.iter().any(|a| a == "--uninstall") {
        // Un programme ne peut pas s'effacer lui-même : on continue depuis une copie temporaire.
        let copy = std::env::temp_dir().join("coco-desinstallation.exe");
        std::fs::copy(&me, &copy)
            .and_then(|_| std::process::Command::new(&copy).arg("--uninstall-run").spawn())
            .map(|_| ())
            .map_err(|e| format!("Désinstallation impossible : {e}"))
    } else {
        window::run(false)
    };
    if let Err(e) = result { window::message(&e); }
}

/// Mise à jour lancée par CocoNoyau (« --maj ») : pas de fenêtre ni de clic. On attend que CocoNoyau se ferme
/// (Windows interdit de remplacer un programme ouvert), on remplace les fichiers, puis on rouvre CocoNoyau.
/// Modèles, images et réglages ne sont jamais touchés ; le choix du raccourci Bureau est gardé.
#[cfg(windows)]
fn update_in_place() -> Result<(), String> {
    let desktop = install::desktop_link_exists();
    let icon = scene::icon_ico();
    let mut tries = 0;
    loop {
        match install::install(desktop, &icon, None, |_, _| {}) {
            Ok(()) => break,
            Err(e) if tries >= 120 => return Err(format!("La mise à jour n'a pas pu être installée : {e}")),
            Err(_) => { tries += 1; std::thread::sleep(std::time::Duration::from_millis(500)); }
        }
    }
    let dir = install::install_dir()?;
    std::process::Command::new(dir.join("coconoyau.exe")).current_dir(&dir).spawn()
        .map(|_| ())
        .map_err(|e| format!("Mise à jour installée, mais CocoNoyau n'a pas pu se rouvrir : {e}. Ouvre-le depuis le menu Démarrer. ({e})"))
}

/// Hors Windows : enregistre des images de l'animation pour la contrôler.
#[cfg(not(windows))]
fn main() {
    use draw::{load_font, Canvas, H, W};
    use scene::{Phase, View};
    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "apercu".into()));
    std::fs::create_dir_all(&out).unwrap();
    let dir = "/usr/share/fonts/truetype/dejavu/";
    let mut canvas = Canvas::new(W, H, load_font(&[&format!("{dir}DejaVuSans.ttf")]), load_font(&[&format!("{dir}DejaVuSans-Bold.ttf")]));
    let mut view = View { phase: Phase::Welcome, t: 1.3, story: 0.0, progress: 0.0, status: String::new(), desktop: true, muted: None, hover: None };
    let mut save = |view: &View, name: String| { scene::render(&mut canvas, view); canvas.px.save_png(out.join(name)).unwrap(); };
    save(&view, "accueil.png".into());
    view.phase = Phase::Story;
    view.muted = Some(false);
    let (fps, started) = (12.0, std::time::Instant::now());
    let frames = (38.0 * fps) as u32;
    for i in 0..frames {
        view.story = i as f32 / fps;
        view.t = view.story + 1.3;
        view.progress = (view.story / 3.0).min(1.0);
        view.status = if view.progress < 1.0 { "Copie de CocoNoyau…".into() } else { "CocoNoyau est installé.".into() };
        if view.story >= scene::STORY_END { view.phase = Phase::Done; view.status = scene::DONE_DESKTOP.into(); }
        save(&view, format!("f{i:04}.png"));
    }
    println!("{frames} images, {:.1} ms par image (dessin + écriture PNG)", started.elapsed().as_secs_f64() * 1000.0 / frames as f64);
    std::fs::write(out.join("coco.ico"), scene::icon_ico()).unwrap();
    // Mesure du dessin seul.
    view.phase = Phase::Story;
    let t = std::time::Instant::now();
    for i in 0..360 { view.story = i as f32 * 0.1; view.t = view.story; scene::render(&mut canvas, &view); }
    println!("dessin seul : {:.1} ms par image", t.elapsed().as_secs_f64() * 1000.0 / 360.0);
}
