//! Téléchargement du modèle de musique (Stable Audio 3 Small Music, lu par audio.cpp).
//!
//! Contrairement au texte et à l'image (recherche libre sur Hugging Face), la musique ne
//! propose qu'UN SEUL modèle choisi à l'avance. Après vérification détaillée (fichiers réels
//! sur Hugging Face, pas seulement la documentation), c'est le seul qui soit à la fois assez
//! léger pour un PC faible ET réellement complet : les autres modèles de musique « libres
//! d'accès » de ce moteur pèsent 6 à 11 Go (bien trop pour un PC faible), ou ont carrément des
//! fichiers manquants chez l'éditeur (ils ne fonctionneraient pas du tout, ce qu'on veut éviter).
//!
//! Le gros fichier (.gguf, environ 1,7 Go) vient d'un dépôt public, sans compte nécessaire.
//! Les petits fichiers d'accompagnement (l'encodeur de texte, qui comprend la description tapée :
//! environ 39 Mo au total) viennent du dépôt d'origine de Stability AI, qui demande un compte
//! Hugging Face gratuit, d'accepter une licence (acceptée automatiquement, en 2 clics, pas
//! d'attente), et un jeton personnel à coller une seule fois dans Réglages. Sans ce jeton, le
//! téléchargement s'arrête avec un message clair plutôt que d'échouer sans explication.
use crate::hf::Hf;
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Dépôt public (pas de compte nécessaire) : le poids principal, déjà au format GGUF.
const REPO_WEIGHTS: &str = "audio-cpp/audio.cpp-gguf";
const WEIGHTS_PATH: &str = "Stable-Audio-3-Small-Music-GGUF/stable-audio-3-small-music-q8_0.gguf";
pub const WEIGHTS_SIZE: u64 = 1_683_570_752;
/// Dépôt d'origine (Stability AI) : les petits fichiers d'accompagnement (encodeur de texte).
/// Licence à accepter + jeton personnel nécessaires (voir le module).
const REPO_ENCODER: &str = "stabilityai/stable-audio-3-small-music";
const ENCODER_FILES: [&str; 5] = [
    "model_config.json",
    "t5gemma-b-b-ul2/config.json",
    "t5gemma-b-b-ul2/tokenizer.json",
    "t5gemma-b-b-ul2/tokenizer.model",
    "t5gemma-b-b-ul2/tokenizer_config.json",
];
pub const DISPLAY_NAME: &str = "Stable Audio 3 (musique)";

#[derive(Serialize, Clone, Default)]
pub struct MusicJob {
    pub active: bool,
    pub message: String,
    pub done: u64,
    pub total: u64,
    pub finished: bool,
    pub error: Option<String>,
}

pub fn dir(models_dir: &Path) -> PathBuf { models_dir.join("audio").join("stable-audio-3-small-music") }
pub fn gguf_path(models_dir: &Path) -> PathBuf { dir(models_dir).join("stable-audio-3-small-music-q8_0.gguf") }

/// Tout est là : le .gguf principal ET les 5 petits fichiers d'accompagnement.
pub fn installed(models_dir: &Path) -> bool {
    let d = dir(models_dir);
    gguf_path(models_dir).is_file() && ENCODER_FILES.iter().all(|f| d.join(f).is_file())
}

fn set(state: &Mutex<MusicJob>, f: impl FnOnce(&mut MusicJob)) { f(&mut state.lock().unwrap_or_else(|e| e.into_inner())) }

fn fetch_to(hf: &Hf, url: &str, out: &Path, state: &Mutex<MusicJob>, label: &str) -> Result<(), String> {
    if let Some(parent) = out.parent() { std::fs::create_dir_all(parent).map_err(|e| format!("Dossier inutilisable : {e}"))?; }
    let mut res = hf.get(url, None)?;
    let len = res.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    set(state, |s| s.total += len);
    let part = out.with_extension("part");
    let mut file = File::create(&part).map_err(|e| format!("Écriture impossible : {e}"))?;
    let mut reader = res.body_mut().as_reader();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Téléchargement interrompu : {e}"))?;
        if n == 0 { break; }
        file.write_all(&buf[..n]).map_err(|e| format!("Écriture impossible : {e}"))?;
        set(state, |s| { s.done += n as u64; s.message = format!("Téléchargement de {label}…"); });
    }
    drop(file);
    std::fs::rename(&part, out).map_err(|e| format!("Écriture impossible : {e}"))
}

/// Télécharge le modèle de musique complet. `has_token` évite un échec confus : le dépôt de
/// l'encodeur ne répond qu'à qui a collé son jeton (voir le module).
pub fn install(hf: &Hf, models_dir: &Path, has_token: bool, state: &Mutex<MusicJob>) -> Result<(), String> {
    if !has_token {
        return Err("Il faut d'abord coller ton jeton Hugging Face dans Réglages (section Musique) : crée un compte gratuit sur huggingface.co, accepte la licence sur la page du modèle, puis colle un jeton d'accès (lecture seule).".into());
    }
    set(state, |s| *s = MusicJob { active: true, message: "Préparation…".into(), ..Default::default() });
    let d = dir(models_dir);
    std::fs::create_dir_all(&d).map_err(|e| format!("Dossier inutilisable : {e}"))?;

    // 1) Le gros fichier : dépôt public, pas besoin de jeton.
    let weights_url = hf.file_url(REPO_WEIGHTS, WEIGHTS_PATH);
    fetch_to(hf, &weights_url, &gguf_path(models_dir), state, "le modèle de musique")?;

    // 2) Les petits fichiers d'accompagnement : demandent le jeton (licence à accepter sur le dépôt).
    for name in ENCODER_FILES {
        let url = hf.file_url(REPO_ENCODER, name);
        let out = d.join(name);
        fetch_to(hf, &url, &out, state, "l'encodeur de texte")
            .map_err(|e| format!("{e} As-tu bien accepté la licence sur huggingface.co/{REPO_ENCODER} avec le même compte que ton jeton ?"))?;
    }
    set(state, |s| { s.active = false; s.finished = true; s.message = "Modèle de musique installé.".into(); });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_is_stable() {
        let d = dir(Path::new("./models"));
        assert_eq!(d, Path::new("./models/audio/stable-audio-3-small-music"));
        assert_eq!(gguf_path(Path::new("./models")), d.join("stable-audio-3-small-music-q8_0.gguf"));
        assert_eq!(ENCODER_FILES.len(), 5);
    }
}
