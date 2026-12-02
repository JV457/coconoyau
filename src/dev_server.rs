//! Réservé aux tests automatiques (cargo build --features dev-server).
//! L'application livrée ne contient pas ce code.
use crate::{web, App};
use std::io::Read;
use std::sync::Arc;
use tiny_http::{Header, Response, Server};

pub fn run(app: Arc<App>) {
    let server = Arc::new(Server::http(("127.0.0.1", 7860)).expect("port de test"));
    let workers: Vec<_> = (0..4).map(|_| {
        let (server, app) = (server.clone(), app.clone());
        std::thread::spawn(move || for mut req in server.incoming_requests() {
            let get = |name: &'static str| req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string());
            let (host, range, from_ui) = (get("Host").unwrap_or_default(), get("Range"), get("X-ModelHub").is_some());
            if host != "127.0.0.1:7860" { let _ = req.respond(Response::empty(403)); continue; }
            let (method, path) = (req.method().to_string(), req.url().to_string());
            let mut body = Vec::new();
            let _ = req.as_reader().take(512 << 20).read_to_end(&mut body);
            let a = app.answer(web::Request { method: &method, path: &path, from_ui, range: range.as_deref(), body: &body });
            let mut out = Response::from_data(a.body).with_status_code(a.status);
            for (n, v) in a.headers { out.add_header(Header::from_bytes(n.as_bytes(), v.as_bytes()).expect("en-tête")); }
            let _ = req.respond(out);
        })
    }).collect();
    for w in workers { let _ = w.join(); }
}
