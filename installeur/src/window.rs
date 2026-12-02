//! Fenêtre Win32 : sans bordure, coins arrondis, dessinée par `scene.rs`.
use crate::audio::{Audio, Command};
use crate::draw::{load_font, Canvas, H, W};
use crate::install;
use crate::scene::{self, Id, Phase, View, STORY_END};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

mod music_data { include!(concat!(env!("OUT_DIR"), "/music.rs")); }

#[derive(Default, Clone)]
struct Job { progress: f32, status: String, result: Option<Result<(), String>> }

struct App {
    canvas: Canvas,
    pixels: Vec<u8>,
    view: View,
    job: Arc<Mutex<Job>>,
    started: Instant,
    last: Instant,
    music: Option<PathBuf>,
    audio: Option<Audio>,
    /// Fixé au démarrage : « Réessayer » refait toujours la même opération.
    uninstalling: bool,
    interval: u32,
}

/// Action à faire après avoir rendu l'état (certaines rappellent la fenêtre).
enum Action { None, Close, Minimize, Launch }

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Ta musique : `musique.mp3` ou `musique.wav` à côté de l'installateur, sinon celle intégrée.
fn find_music() -> Option<PathBuf> {
    let folder = std::env::current_exe().ok()?.parent()?.to_path_buf();
    if let Some(p) = ["musique.mp3", "musique.wav"].iter().map(|n| folder.join(n)).find(|p| p.is_file()) { return Some(p); }
    let (ext, bytes) = music_data::EMBEDDED?;
    let path = std::env::temp_dir().join(format!("coco-musique-{}.{ext}", std::process::id()));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

fn start_music(app: &mut App) {
    let (Some(path), Some(audio)) = (&app.music, &app.audio) else { return };
    audio.send(Command::Play(path.clone()));
    app.view.muted = Some(false);
}

fn sound(app: &App, command: Command) {
    if let Some(a) = &app.audio { a.send(command); }
}

fn start_install(app: &mut App) {
    let job = app.job.clone();
    *job.lock().unwrap() = Job { status: "Préparation…".into(), ..Job::default() };
    let desktop = app.view.desktop;
    app.view.phase = Phase::Story;
    app.view.story = 0.0;
    start_music(app);
    let music = app.music.clone();
    std::thread::spawn(move || {
        // La copie des fichiers passe après la musique.
        unsafe { let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL); }
        let icon = scene::icon_ico();
        let result = install::install(desktop, &icon, music.as_deref(), |p, s| {
            let mut j = job.lock().unwrap();
            j.progress = p;
            j.status = s.into();
        });
        job.lock().unwrap().result = Some(result);
    });
}

fn click(app: &mut App, id: Id) -> Action {
    let installing = app.view.phase == Phase::Story && app.job.lock().unwrap().result.is_none();
    match id {
        // On ne coupe pas la copie en plein milieu.
        Id::Close | Id::Finish => return if installing { Action::None } else { Action::Close },
        Id::Minimize => return Action::Minimize,
        Id::Desktop => app.view.desktop = !app.view.desktop,
        Id::Install | Id::Retry => {
            if app.uninstalling { remove(app) } else { start_install(app) }
        }
        Id::Skip => app.view.story = STORY_END,
        Id::Sound => {
            let mute = app.view.muted != Some(true);
            sound(app, if mute { Command::Pause } else { Command::Resume });
            app.view.muted = Some(mute);
        }
        Id::Launch => return Action::Launch,
        Id::Remove => remove(app),
    }
    Action::None
}

fn remove(app: &mut App) {
    match install::uninstall() {
        Ok(dir) => {
            app.view.phase = Phase::Removed;
            app.view.status = if dir.exists() { "Tes fichiers sont toujours dans le dossier de CocoNoyau.".into() } else { "Merci d'avoir essayé.".into() };
        }
        Err(e) => {
            app.view.phase = Phase::Failed;
            app.view.status = e;
        }
    }
}

fn step(app: &mut App, minimized: bool) {
    let dt = app.last.elapsed().as_secs_f32();
    app.last = Instant::now();
    app.view.t = app.started.elapsed().as_secs_f32();
    // Réduite : l'histoire et la musique attendent, et on ne dessine rien.
    if minimized { return; }
    if app.view.phase == Phase::Story {
        app.view.story += dt.min(0.5);
        let job = app.job.lock().unwrap().clone();
        app.view.progress = job.progress;
        app.view.status = job.status;
        match job.result {
            Some(Err(e)) => { app.view.phase = Phase::Failed; app.view.status = e; sound(app, Command::Stop); }
            Some(Ok(())) if app.view.story >= STORY_END => {
                app.view.phase = Phase::Done;
                app.view.status = if app.view.desktop { scene::DONE_DESKTOP } else { scene::DONE_MENU }.into();
            }
            _ => {}
        }
    } else if app.view.phase == Phase::Done {
        app.view.story += dt.min(0.5);
    }
    draw(app);
}

fn draw(app: &mut App) {
    scene::render(&mut app.canvas, &app.view);
    // tiny-skia produit du RGBA ; Windows attend du BGRA.
    for (out, src) in app.pixels.chunks_exact_mut(4).zip(app.canvas.px.data().chunks_exact(4)) {
        out.copy_from_slice(&[src[2], src[1], src[0], 255]);
    }
}

fn mouse(l: LPARAM) -> (f32, f32) { ((l.0 & 0xffff) as i16 as f32, ((l.0 >> 16) & 0xffff) as i16 as f32) }

fn hit(app: &App, x: f32, y: f32) -> Option<Id> { scene::buttons(&app.view).iter().find(|b| b.contains(x, y)).map(|b| b.id) }

fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

unsafe fn perform(hwnd: HWND, action: Action) {
    match action {
        Action::None => {}
        Action::Close => { let _ = DestroyWindow(hwnd); }
        Action::Minimize => { with_app(|a| sound(a, Command::Pause)); let _ = ShowWindow(hwnd, SW_MINIMIZE); }
        Action::Launch => {
            if let Ok(dir) = install::install_dir() {
                let exe = HSTRING::from(dir.join("coconoyau.exe").as_os_str());
                let folder = HSTRING::from(dir.as_os_str());
                ShellExecuteW(None, w!("open"), &exe, PCWSTR::null(), &folder, SW_SHOWNORMAL);
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            let minimized = IsIconic(hwnd).as_bool();
            let wanted = with_app(|a| {
                let began = Instant::now();
                step(a, minimized);
                // 25 images/s au plus pendant l'histoire, 15 sinon. Sur un PC lent, l'intervalle
                // s'allonge : le dessin n'occupe jamais plus d'un tiers d'un cœur (par paliers de 10 ms).
                let base = if a.view.phase == Phase::Story { 40 } else { 66 };
                let needed = (began.elapsed().as_millis() as u32 * 3).div_ceil(10) * 10;
                let wanted = if minimized { 250 } else { base.max(needed.min(200)) };
                (wanted != a.interval).then(|| { a.interval = wanted; wanted })
            }).flatten();
            if let Some(ms) = wanted { SetTimer(Some(hwnd), 1, ms, None); }
            if !minimized { let _ = InvalidateRect(Some(hwnd), None, false); }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            with_app(|a| {
                let info = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: W as i32, biHeight: -(H as i32), biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                    ..Default::default()
                };
                SetDIBitsToDevice(dc, 0, 0, W, H, 0, 0, 0, H, a.pixels.as_ptr().cast(), &info, DIB_RGB_COLORS);
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        // On peut déplacer la fenêtre en la tirant n'importe où sauf sur un bouton.
        WM_NCHITTEST => {
            let mut p = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut p);
            let on_button = with_app(|a| hit(a, p.x as f32, p.y as f32).is_some()).unwrap_or(true);
            LRESULT(if on_button { HTCLIENT } else { HTCAPTION } as isize)
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse(lp);
            with_app(|a| a.view.hover = hit(a, x, y));
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hand = with_app(|a| a.view.hover.is_some()).unwrap_or(false);
            if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) { SetCursor(Some(c)); }
            LRESULT(1)
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse(lp);
            let action = with_app(|a| { let id = hit(a, x, y)?; Some(click(a, id)) }).flatten();
            if let Some(action) = action { perform(hwnd, action); }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wp.0 as u16;
            let action = with_app(|a| {
                if key == VK_ESCAPE.0 { return Some(click(a, Id::Close)); }
                if key == VK_RETURN.0 { let id = scene::buttons(&a.view).iter().find(|b| b.primary).map(|b| b.id)?; return Some(click(a, id)); }
                None
            }).flatten();
            if let Some(action) = action { perform(hwnd, action); }
            LRESULT(0)
        }
        WM_SIZE => {
            if wp.0 as u32 != SIZE_MINIMIZED { with_app(|a| if a.view.muted == Some(false) { sound(a, Command::Resume); }); }
            LRESULT(0)
        }
        WM_CLOSE => {
            let action = with_app(|a| click(a, Id::Close)).unwrap_or(Action::Close);
            perform(hwnd, action);
            LRESULT(0)
        }
        WM_DESTROY => {
            with_app(|a| sound(a, Command::Stop));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn message(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("CocoNoyau"), MB_OK | MB_ICONERROR); }
}

pub fn run(uninstalling: bool) -> Result<(), String> {
    let fonts = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\";
    let font = |names: [&str; 2]| { let p = names.map(|n| format!("{fonts}{n}")); load_font(&[&p[0], &p[1]]) };
    let regular = font(["segoeui.ttf", "arial.ttf"]).ok_or("Police Windows introuvable.")?;
    let bold = font(["segoeuib.ttf", "arialbd.ttf"]).ok_or("Police Windows introuvable.")?;
    let view = View {
        phase: if uninstalling { Phase::ConfirmRemove } else { Phase::Welcome },
        t: 0.0, story: 0.0, progress: 0.0,
        status: String::new(),
        desktop: true, muted: None, hover: None,
    };
    let music = if uninstalling { None } else { find_music() };
    let temp_music = music.clone().filter(|p| p.starts_with(std::env::temp_dir()) && music_data::EMBEDDED.is_some());
    let mut app = App { canvas: Canvas::new(W, H, Some(regular), Some(bold)), pixels: vec![0; (W * H * 4) as usize], view, job: Arc::default(), started: Instant::now(), last: Instant::now(), music, audio: if uninstalling { None } else { Audio::new() }, uninstalling, interval: 66 };
    draw(&mut app);
    APP.with(|a| *a.borrow_mut() = Some(app));
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: instance.into(), lpszClassName: w!("CocoInstalleur"),
            // Icône n°1 du .exe (le logo), affichée dans la barre des tâches.
            hIcon: LoadIconW(Some(instance.into()), windows::core::PCWSTR(1 as *const u16)).unwrap_or_default(), ..Default::default() };
        if RegisterClassW(&class) == 0 { return Err("Fenêtre impossible à créer.".into()); }
        let mut area = RECT::default();
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&mut area as *mut RECT).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        let x = area.left + (area.right - area.left - W as i32) / 2;
        let y = area.top + (area.bottom - area.top - H as i32) / 2;
        let hwnd = CreateWindowExW(WS_EX_APPWINDOW, w!("CocoInstalleur"), w!("Installation de CocoNoyau"), WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX, x.max(0), y.max(0), W as i32, H as i32, None, None, Some(instance.into()), None)
            .map_err(|e| e.to_string())?;
        let region = CreateRoundRectRgn(0, 0, W as i32 + 1, H as i32 + 1, 48, 48);
        SetWindowRgn(hwnd, Some(region), true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(Some(hwnd), 1, 66, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // Ferme la musique (et son fil) avant d'effacer le fichier temporaire.
    APP.with(|a| a.borrow_mut().take());
    if let Some(p) = temp_music { let _ = std::fs::remove_file(p); }
    Ok(())
}
