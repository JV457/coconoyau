//! Installation automatique des moteurs : llama.cpp (texte) et stable-diffusion.cpp (images).
//!
//! Comment ça marche :
//! 1. On demande à GitHub la dernière version de chaque moteur (version « win-cpu-x64 », qui marche sur tous les PC 64 bits).
//!    Si GitHub ne répond pas, on utilise une version connue (VERSIONS ÉPINGLÉES ci-dessous).
//! 2. On télécharge l'archive .zip dans le dossier « engines », on la décompresse, on supprime le .zip.
//! 3. On cherche llama-server et sd-cli dans ce qui a été décompressé et on retient leurs chemins.
//!
//! Rien n'est installé ailleurs que dans le dossier « engines » à côté de l'application.

use crate::hf::Hf;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Avancement affiché dans la fenêtre.
#[derive(Serialize, Clone, Default)]
pub struct EngineJob {
    pub active: bool,
    pub message: String,
    pub done: u64,
    pub total: u64,
    pub finished: bool,
    pub error: Option<String>,
}

/// Chemins trouvés après installation.
#[derive(Default, Debug, PartialEq)]
pub struct Found {
    pub llama: Option<PathBuf>,
    pub sd: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// Versions épinglées : utilisées seulement si l'API de GitHub ne répond pas (limite de requêtes, coupure…).
const PINNED_LLAMA: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b12948/llama-b12948-bin-win-cpu-x64.zip";
const PINNED_SD: &str = "https://github.com/leejet/stable-diffusion.cpp/releases/download/master-872-cc515a0/sd-master-cc515a0-bin-win-cpu-x64.zip";
/// Moteur de musique (audio.cpp) : dépôt séparé, qui publie de vraies versions Windows (le dépôt
/// d'origine, 0xShug0/audio.cpp, n'en publie aucune).
const PINNED_AUDIO: &str = "https://github.com/kigner/audio.cpp-webui/releases/download/v0.7.7/audiocpp-core-cpu-win-x64-v0.7.7.zip";

fn api() -> String {
    // GITHUB_ENDPOINT sert aux essais automatiques : il remplace api.github.com.
    std::env::var("GITHUB_ENDPOINT").unwrap_or_else(|_| "https://api.github.com".into()).trim_end_matches('/').to_string()
}

/// Un « tag » de llama.cpp ressemble à b12380 (les autres, comme v0.7.0, ne sont pas des archives du moteur).
fn is_llama_tag(tag: &str) -> bool {
    tag.strip_prefix('b').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn pick(assets: &[Asset], prefix: &str) -> Option<(String, u64)> {
    assets.iter()
        .find(|a| a.name.starts_with(prefix) && a.name.ends_with("bin-win-cpu-x64.zip"))
        .map(|a| (a.browser_download_url.clone(), a.size))
}

fn llama_source(hf: &Hf) -> (String, u64) {
    let found = hf.get(&format!("{}/repos/ggml-org/llama.cpp/releases?per_page=15", api()), None).ok()
        .and_then(|mut r| r.body_mut().read_json::<Vec<Release>>().ok())
        .and_then(|list| list.iter().filter(|r| is_llama_tag(&r.tag_name)).find_map(|r| pick(&r.assets, "llama-")));
    found.unwrap_or((PINNED_LLAMA.into(), 0))
}

fn sd_source(hf: &Hf) -> (String, u64) {
    let found = hf.get(&format!("{}/repos/leejet/stable-diffusion.cpp/releases/latest", api()), None).ok()
        .and_then(|mut r| r.body_mut().read_json::<Release>().ok())
        .and_then(|r| pick(&r.assets, "sd-"));
    found.unwrap_or((PINNED_SD.into(), 0))
}

fn audio_source(hf: &Hf) -> (String, u64) {
    let found = hf.get(&format!("{}/repos/kigner/audio.cpp-webui/releases/latest", api()), None).ok()
        .and_then(|mut r| r.body_mut().read_json::<Release>().ok())
        .and_then(|r| r.assets.iter().find(|a| a.name.starts_with("audiocpp-core-cpu-win") && a.name.ends_with(".zip"))
            .map(|a| (a.browser_download_url.clone(), a.size)));
    found.unwrap_or((PINNED_AUDIO.into(), 0))
}

/// Cherche un fichier de ce nom (avec ou sans .exe) dans un dossier et ses sous-dossiers.
pub fn find_exe(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() { todo.push(path); continue; }
            let name = e.file_name().to_string_lossy().to_lowercase();
            if names.contains(&name.as_str()) { return std::path::absolute(&path).ok().or(Some(path)); }
        }
    }
    None
}

const LLAMA_NAMES: [&str; 2] = ["llama-server.exe", "llama-server"];
const SD_NAMES: [&str; 4] = ["sd-cli.exe", "sd-cli", "sd.exe", "sd"];
const AUDIO_NAMES: [&str; 2] = ["audiocpp_cli.exe", "audiocpp_cli"];

/// Retrouve des moteurs déjà installés (sans rien télécharger).
pub fn detect(dir: &Path) -> Found {
    Found { llama: find_exe(&dir.join("llama"), &LLAMA_NAMES), sd: find_exe(&dir.join("sd"), &SD_NAMES) }
}

/// Le moteur de musique se détecte à part : il ne s'installe que si l'utilisateur le demande (voir `install_audio`).
pub fn detect_audio(dir: &Path) -> Option<PathBuf> { find_exe(&dir.join("audio"), &AUDIO_NAMES) }

fn set(state: &Mutex<EngineJob>, f: impl FnOnce(&mut EngineJob)) { f(&mut state.lock().unwrap_or_else(|e| e.into_inner())) }

/// Télécharge `url` dans `zip_path` en mettant l'avancement à jour.
fn download(hf: &Hf, url: &str, zip_path: &Path, state: &Mutex<EngineJob>, label: &str) -> Result<(), String> {
    let mut res = hf.get(url, None)?;
    let len = res.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    set(state, |s| { s.total += len; });
    let mut file = File::create(zip_path).map_err(|e| format!("Écriture impossible : {e}"))?;
    let mut reader = res.body_mut().as_reader();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Téléchargement interrompu : {e}"))?;
        if n == 0 { break; }
        file.write_all(&buf[..n]).map_err(|e| format!("Écriture impossible : {e}"))?;
        set(state, |s| { s.done += n as u64; s.message = format!("Téléchargement de {label}…"); });
    }
    Ok(())
}

/// Décompresse en refusant tout chemin qui sortirait du dossier de destination.
fn unzip(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(File::open(zip_path).map_err(|e| e.to_string())?).map_err(|e| format!("Archive illisible : {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else { continue }; // chemin dangereux : ignoré
        let out = dest.join(rel);
        if entry.is_dir() { std::fs::create_dir_all(&out).map_err(|e| e.to_string())?; continue; }
        if let Some(parent) = out.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
        let mut f = File::create(&out).map_err(|e| format!("Écriture impossible : {e}"))?;
        std::io::copy(&mut entry, &mut f).map_err(|e| format!("Décompression impossible : {e}"))?;
    }
    Ok(())
}

fn one(hf: &Hf, url: &str, folder: &Path, state: &Mutex<EngineJob>, label: &str) -> Result<(), String> {
    // On repart d'un dossier propre : pas de mélange entre deux versions.
    let _ = std::fs::remove_dir_all(folder);
    std::fs::create_dir_all(folder).map_err(|e| format!("Dossier inutilisable : {e}"))?;
    let zip_path = folder.join("archive.zip.part");
    let result = download(hf, url, &zip_path, state, label).and_then(|_| {
        set(state, |s| s.message = format!("Décompression de {label}…"));
        unzip(&zip_path, folder)
    });
    let _ = std::fs::remove_file(&zip_path);
    result
}

/// Installe les moteurs demandés dans `dir` (llama/ et sd/).
/// Vérifie qu'un moteur fraîchement téléchargé démarre vraiment et répond comme attendu
/// (son `--help` contient `marker`), pour détecter tout de suite une archive corrompue ou
/// incompatible (exécutable qui ne se lance pas, ou qui plante sans rien afficher) plutôt
/// que de laisser l'utilisateur tomber dessus bien plus tard, au premier chargement d'un modèle.
fn verify(exe: &Path, label: &str, marker: &str, state: &Mutex<EngineJob>) -> Result<(), String> {
    set(state, |s| s.message = format!("Vérification du moteur {label}…"));
    let help = crate::runner::help_text(&exe.display().to_string())
        .map_err(|e| format!("Le moteur {label} téléchargé ne démarre pas sur ce PC : {e}"))?;
    if !help.to_lowercase().contains(marker) {
        return Err(format!("Le moteur {label} téléchargé a démarré mais ne répond pas comme attendu (fichier corrompu ou incompatible avec ce PC) : réessaie l'installation."));
    }
    Ok(())
}

pub fn install(hf: &Hf, dir: &Path, want_llama: bool, want_sd: bool, state: &Mutex<EngineJob>) -> Result<Found, String> {
    set(state, |s| *s = EngineJob { active: true, message: "Recherche de la dernière version…".into(), ..Default::default() });
    let mut found = Found::default();
    if want_llama {
        let (url, _) = llama_source(hf);
        one(hf, &url, &dir.join("llama"), state, "llama.cpp (texte)")?;
        let exe = find_exe(&dir.join("llama"), &LLAMA_NAMES).ok_or("llama-server introuvable dans l'archive téléchargée.")?;
        verify(&exe, "llama.cpp (texte)", "--model", state)?;
        found.llama = Some(exe);
    }
    if want_sd {
        let (url, _) = sd_source(hf);
        one(hf, &url, &dir.join("sd"), state, "stable-diffusion.cpp (images)")?;
        let exe = find_exe(&dir.join("sd"), &SD_NAMES).ok_or("sd-cli introuvable dans l'archive téléchargée.")?;
        verify(&exe, "stable-diffusion.cpp (images)", "prompt", state)?;
        found.sd = Some(exe);
    }
    Ok(found)
}

/// Installe le moteur de musique (audio.cpp), à part des deux autres : contrairement à
/// llama.cpp et stable-diffusion.cpp, il n'est utile qu'à ceux qui veulent la musique.
pub fn install_audio(hf: &Hf, dir: &Path, state: &Mutex<EngineJob>) -> Result<PathBuf, String> {
    set(state, |s| *s = EngineJob { active: true, message: "Recherche de la dernière version…".into(), ..Default::default() });
    let (url, _) = audio_source(hf);
    one(hf, &url, &dir.join("audio"), state, "audio.cpp (musique)")?;
    let exe = find_exe(&dir.join("audio"), &AUDIO_NAMES).ok_or("audiocpp_cli introuvable dans l'archive téléchargée.")?;
    verify(&exe, "audio.cpp (musique)", "--family", state)?;
    Ok(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llama_tags() {
        assert!(is_llama_tag("b12380"));
        assert!(!is_llama_tag("v0.7.0"));
        assert!(!is_llama_tag("b"));
        assert!(!is_llama_tag("b12x"));
    }

    #[test]
    fn picks_the_cpu_zip_only() {
        let a = |n: &str| Asset { name: n.into(), size: 1, browser_download_url: format!("https://x/{n}") };
        let list = vec![a("llama-b1-bin-win-cuda-12.4-x64.zip"), a("cudart-llama-bin-win-cpu-x64.zip"), a("llama-b1-bin-win-cpu-x64.zip"), a("llama-b1-bin-win-cpu-arm64.zip")];
        assert_eq!(pick(&list, "llama-").unwrap().0, "https://x/llama-b1-bin-win-cpu-x64.zip");
        let sd = vec![a("sd-master-cc-bin-Darwin-macOS-arm64.zip"), a("sd-master-cc-bin-win-cpu-x64.zip")];
        assert_eq!(pick(&sd, "sd-").unwrap().0, "https://x/sd-master-cc-bin-win-cpu-x64.zip");
        assert!(pick(&[a("nightly-tag.txt")], "llama-").is_none());
    }

    #[test]
    fn unzip_refuses_paths_that_escape() {
        let dir = std::env::temp_dir().join(format!("coco-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("t.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&zip_path).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("bin/llama-server.exe", o).unwrap(); w.write_all(b"ok").unwrap();
            w.start_file("../evil.txt", o).unwrap(); w.write_all(b"no").unwrap();
            w.finish().unwrap();
        }
        let out = dir.join("out");
        unzip(&zip_path, &out).unwrap();
        assert!(!dir.join("evil.txt").exists() && !out.join("evil.txt").exists());
        assert_eq!(find_exe(&out, &LLAMA_NAMES).map(|p| p.file_name().unwrap().to_string_lossy().into_owned()), Some("llama-server.exe".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
