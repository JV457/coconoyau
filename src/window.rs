//! La fenêtre de l'application. L'affichage utilise le composant intégré au système
//! (WebView2 sous Windows) ; les demandes passent par le protocole interne « coco ».
use crate::{web, App};
use std::borrow::Cow;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::{Theme, WindowBuilder};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, RequestAsyncResponder, WebContext, WebViewBuilder};

/// Sous Windows, WebView2 présente le protocole interne sous cette forme.
#[cfg(windows)]
const HOME: &str = "http://coco.localhost/";
#[cfg(not(windows))]
const HOME: &str = "coco://localhost/";

type Job = (Request<Vec<u8>>, RequestAsyncResponder);

/// 4 fils : une recherche lente ne bloque ni la fenêtre ni le suivi en direct.
fn workers(app: Arc<App>) -> Sender<Job> {
    let (send, receive) = channel::<Job>();
    let receive = Arc::new(Mutex::new(receive));
    for _ in 0..4 {
        let (receive, app) = (receive.clone(), app.clone());
        std::thread::spawn(move || loop {
            let job = receive.lock().unwrap_or_else(|e| e.into_inner()).recv();
            let Ok((request, responder)) = job else { return };
            // Une erreur dans une demande ne doit pas fermer l'application.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| respond(&app, &request)));
            responder.respond(result.unwrap_or_else(|_| {
                let mut r = Response::new(Cow::Borrowed(&br#"{"error":"Erreur interne."}"#[..]));
                *r.status_mut() = wry::http::StatusCode::INTERNAL_SERVER_ERROR;
                r
            }));
        });
    }
    send
}

fn respond(app: &App, request: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let answer = app.answer(web::Request {
        method: request.method().as_str(),
        path: request.uri().path(),
        from_ui: request.headers().contains_key("x-modelhub"),
        range: request.headers().get("range").and_then(|v| v.to_str().ok()),
        body: request.body(),
    });
    let mut builder = Response::builder().status(answer.status).header("Content-Length", answer.body.len());
    for (name, value) in answer.headers { builder = builder.header(name, value); }
    builder.body(Cow::Owned(answer.body)).unwrap_or_else(|_| Response::new(Cow::Borrowed(&b""[..])))
}

/// Les liens vers l'extérieur s'ouvrent dans le navigateur habituel, jamais dans l'application.
fn outside(url: &str) {
    if url.starts_with("https://") { crate::open_browser(url); }
}

fn fail(text: &str) -> ! {
    #[cfg(windows)]
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("CocoNoyau").set_description(text).show();
    eprintln!("{text}");
    std::process::exit(1)
}

/// Une seule fenêtre à la fois : la relancer ramène celle qui est déjà ouverte.
#[cfg(windows)]
fn already_open() -> bool {
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    unsafe {
        // Le verrou reste en place jusqu'à la fin du programme.
        if CreateMutexW(None, false, w!("CocoNoyau-instance-unique")).is_err() || GetLastError() != ERROR_ALREADY_EXISTS { return false; }
        if let Ok(other) = FindWindowW(PCWSTR::null(), w!("CocoNoyau")) {
            let _ = ShowWindow(other, SW_RESTORE);
            let _ = SetForegroundWindow(other);
        }
        true
    }
}

/// Où la fenêtre garde ses réglages et l'historique des conversations.
fn profile_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(if cfg!(windows) { "LOCALAPPDATA" } else { "XDG_DATA_HOME" })
        .map(|base| std::path::PathBuf::from(base).join("CocoNoyau").join("fenetre"))
}

pub fn run() {
    #[cfg(windows)]
    {
        if already_open() { return; }
        // Les réglages et les modèles sont relatifs au dossier de l'application.
        if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.to_path_buf())) {
            let _ = std::env::set_current_dir(dir);
        }
    }
    let event_loop = EventLoop::new();
    let builder = WindowBuilder::new()
        .with_title("CocoNoyau")
        .with_theme(Some(Theme::Dark))
        .with_background_color((23, 23, 23, 255))
        .with_inner_size(LogicalSize::new(1100.0, 720.0))
        .with_min_inner_size(LogicalSize::new(520.0, 480.0));
    // Icône n°1 du .exe : le logo.
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows};
        let icon = |size| tao::window::Icon::from_resource(1, Some(tao::dpi::PhysicalSize::new(size, size))).ok();
        builder.with_window_icon(icon(32)).with_taskbar_icon(icon(64))
    };
    let window = builder.build(&event_loop).unwrap_or_else(|e| fail(&format!("Impossible d'ouvrir la fenêtre : {e}")));

    let app = crate::new_app();
    let jobs = workers(app.clone());
    let mut context = WebContext::new(profile_dir());
    let view = WebViewBuilder::new_with_web_context(&mut context)
        .with_asynchronous_custom_protocol("coco".into(), move |_, request, responder| { let _ = jobs.send((request, responder)); })
        .with_url(HOME)
        .with_background_color((23, 23, 23, 255))
        // La musique de démarrage peut partir sans clic.
        .with_autoplay(true)
        .with_navigation_handler(|url| {
            let ours = url.starts_with(HOME);
            if !ours { outside(&url); }
            ours
        })
        .with_new_window_req_handler(|url, _| { outside(&url); NewWindowResponse::Deny });
    #[cfg(windows)]
    let view = view.build(&window);
    #[cfg(not(windows))]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        view.build_gtk(window.default_vbox().expect("zone de la fenêtre"))
    };
    let view = view.unwrap_or_else(|e| fail(&format!(
        "L'affichage n'a pas pu démarrer : {e}\n\nCocoNoyau a besoin de « Microsoft Edge WebView2 Runtime » (déjà présent sur la plupart des PC Windows 10 et 11). \
         Tu peux l'installer depuis le site de Microsoft : https://developer.microsoft.com/microsoft-edge/webview2/")));

    event_loop.run(move |event, _, control| {
        *control = ControlFlow::Wait; // aucun processeur utilisé tant qu'il ne se passe rien
        let _ = (&window, &view);
        if let Event::WindowEvent { event: WindowEvent::CloseRequested, .. } = event {
            app.shutdown();
            *control = ControlFlow::Exit;
        }
    });
}
