//! Les demandes de l'interface, indépendantes de la façon dont elles arrivent.
use crate::{runner, App, Params, UI};
use serde_json::{json, Value};

const CSP: &str = "default-src 'self'; img-src 'self' data:; style-src 'unsafe-inline'; script-src 'unsafe-inline'; frame-ancestors 'none'";
// Plus de limite pratique sur la taille des fichiers joints (garde-fou technique seulement).
const MAX_BODY: usize = 512 * 1024 * 1024;

pub struct Request<'a> {
    pub method: &'a str,
    /// Chemin seul, par exemple "/api/status".
    pub path: &'a str,
    /// Présence de l'en-tête que seule notre interface ajoute.
    pub from_ui: bool,
    pub range: Option<&'a str>,
    pub body: &'a [u8],
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

fn answer(status: u16, kind: &str, body: Vec<u8>) -> Answer {
    Answer { status, headers: vec![("Content-Type", kind.to_string())], body }
}

fn not_found() -> Answer { answer(404, "text/plain; charset=utf-8", b"Introuvable".to_vec()) }

/// "bytes=10-" ou "bytes=10-20" -> (début, fin incluse), pour le lecteur de musique.
pub fn byte_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let (from, to) = header.strip_prefix("bytes=")?.split_once('-')?;
    let from: usize = from.parse().ok()?;
    let to = if to.is_empty() { len.checked_sub(1)? } else { to.parse::<usize>().ok()?.min(len.checked_sub(1)?) };
    (from <= to).then_some((from, to))
}

fn file(data: Vec<u8>, kind: &str, range: Option<&str>) -> Answer {
    let len = data.len();
    let mut out = match range.and_then(|r| byte_range(r, len)) {
        Some((from, to)) => {
            let mut a = answer(206, kind, data[from..=to].to_vec());
            a.headers.push(("Content-Range", format!("bytes {from}-{to}/{len}")));
            a
        }
        None => answer(200, kind, data),
    };
    out.headers.push(("Accept-Ranges", "bytes".to_string()));
    out
}

impl App {
    pub fn answer(&self, req: Request) -> Answer {
        let get = req.method == "GET";
        if get && req.path == "/" {
            let mut page = answer(200, "text/html; charset=utf-8", UI.as_bytes().to_vec());
            page.headers.push(("Content-Security-Policy", CSP.to_string()));
            return page;
        }
        // Musique de démarrage : un seul nom de fichier possible, à côté de l'application.
        if get && req.path == "/musique.mp3" {
            let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("musique.mp3")));
            let data = std::fs::read("musique.mp3").ok().or_else(|| beside.and_then(|p| std::fs::read(p).ok()));
            return data.map_or_else(not_found, |d| file(d, "audio/mpeg", req.range));
        }
        // Images créées : seuls les noms générés par l'application sont donnés.
        if let Some(name) = req.path.strip_prefix("/output/").filter(|n| get && runner::valid_output_name(n)) {
            let (mime, range) = if name.ends_with(".webm") { ("video/webm", req.range) }
                else if name.ends_with(".jpg") { ("image/jpeg", None) }
                else if name.ends_with(".webp") { ("image/webp", None) }
                else { ("image/png", None) };
            return self.image_path(name).and_then(|p| std::fs::read(p).ok()).map_or_else(not_found, |d| file(d, mime, range));
        }
        // Musiques créées : même principe, pour pouvoir les écouter et les télécharger.
        if let Some(name) = req.path.strip_prefix("/song/").filter(|n| get && runner::valid_audio_name(n)) {
            return self.audio_path(name).and_then(|p| std::fs::read(p).ok()).map_or_else(not_found, |d| file(d, "audio/wav", req.range));
        }
        let Some(route) = req.path.strip_prefix("/api/").filter(|_| req.method == "POST" && req.from_ui) else { return not_found() };
        let result: Result<Value, String> = if req.body.len() > MAX_BODY {
            Err("Demande trop grosse (1 Mo maximum).".into())
        } else {
            serde_json::from_slice::<Params>(if req.body.is_empty() { b"{}" } else { req.body })
                .map_err(|e| e.to_string())
                .and_then(|p| self.api(route, p))
        };
        let (status, value) = match result { Ok(v) => (200, v), Err(e) => (400, json!({ "error": e })) };
        answer(status, "application/json", value.to_string().into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::byte_range;
    #[test]
    fn ranges() {
        assert_eq!(byte_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(byte_range("bytes=2-4", 10), Some((2, 4)));
        assert_eq!(byte_range("bytes=2-99", 10), Some((2, 9)));
        for bad in ["bytes=10-", "bytes=5-2", "bytes=-3", "x"] { assert_eq!(byte_range(bad, 10), None, "{bad}"); }
        assert_eq!(byte_range("bytes=0-", 0), None);
    }
}
