//! Mises à jour des IA locales : on compare chaque modèle téléchargé à ce qui est publié MAINTENANT sur Hugging Face.
//!
//! Un modèle est « à mettre à jour » quand :
//! - sa taille locale n'est plus celle du fichier publié, ou
//! - son empreinte SHA-256 (enregistrée au téléchargement) n'est plus celle du fichier publié.
//!
//! Le nouveau fichier est téléchargé à côté (`.part`) ; l'ancien n'est remplacé qu'une fois le nouveau complet.

use crate::hf::{Hf, ModelFile};
use crate::storage::{self, LocalModel};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE: &str = ".coconoyau-versions.json";
static LOCK: Mutex<()> = Mutex::new(());

pub fn meta_path(root: &Path) -> PathBuf { root.join(FILE) }

pub fn load(root: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(meta_path(root)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Enregistre (ou efface si `value` est None) une valeur dans le fichier de versions.
pub fn set(root: &Path, key: &str, value: Option<&str>) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load(root);
    match value { Some(v) => { map.insert(key.to_string(), v.to_string()); } None => { map.remove(key); } }
    if let Ok(json) = serde_json::to_string_pretty(&map) {
        let tmp = meta_path(root).with_extension("tmp");
        if std::fs::write(&tmp, json).is_ok() { let _ = std::fs::rename(&tmp, meta_path(root)); }
    }
}

/// Clé d'un fichier : « proprietaire/depot/premier-fichier ».
pub fn key(repo: &str, file: &ModelFile) -> String { format!("{repo}/{}", file.parts.first().map_or(file.name.as_str(), |p| p.0.as_str())) }

#[derive(Debug, PartialEq)]
pub enum Verdict { Update, Ok { record: Option<String> } }

pub fn judge(local_size: u64, remote_size: u64, stored: Option<&str>, remote_oid: Option<&str>) -> Verdict {
    if local_size != remote_size { return Verdict::Update; }
    match (stored, remote_oid) {
        (Some(s), Some(r)) if s != r => Verdict::Update,
        (None, Some(r)) => Verdict::Ok { record: Some(r.to_string()) }, // première vérification : référence enregistrée
        _ => Verdict::Ok { record: None },
    }
}

/// « owner__repo/dossier/fichier.gguf » → (« owner/repo », « owner__repo »).
pub fn split_repo(model_name: &str) -> Option<(String, String)> {
    let dir = model_name.split('/').next()?;
    let (owner, repo) = dir.split_once("__")?;
    (!owner.is_empty() && !repo.is_empty() && model_name.contains('/')).then(|| (format!("{owner}/{repo}"), dir.to_string()))
}

/// Le fichier publié qui correspond au modèle local (toutes ses parties présentes localement).
pub fn find_remote<'a>(remote: &'a [ModelFile], dir: &str, local: &LocalModel) -> Option<&'a ModelFile> {
    remote.iter().find(|f| !f.parts.is_empty() && f.parts.iter().all(|(p, _)| local.files.iter().any(|l| l.strip_suffix(".part").unwrap_or(l) == format!("{dir}/{p}"))))
}

#[derive(Serialize, Clone, Debug)]
pub struct Status {
    pub name: String,
    /// "update" (nouvelle version), "ok" (à jour) ou "unknown" (impossible de vérifier)
    pub status: &'static str,
    pub local_size: u64,
    pub remote_size: u64,
}

/// Vérifie tous les modèles complets du dossier (une requête par dépôt).
pub fn check(hf: &Hf, root: &Path) -> Vec<Status> {
    let mut by_repo: BTreeMap<String, Vec<LocalModel>> = BTreeMap::new();
    for m in storage::scan(root).into_iter().filter(|m| !m.partial) {
        if let Some((repo, _)) = split_repo(&m.name) { by_repo.entry(repo).or_default().push(m); }
    }
    let stored = load(root);
    let mut out = Vec::new();
    for (repo, models) in by_repo {
        let remote = hf.remote(&repo);
        for m in models {
            let dir = storage::repo_dir(&repo);
            let unknown = || Status { name: m.name.clone(), status: "unknown", local_size: m.size, remote_size: 0 };
            let Ok((files, oids)) = &remote else { out.push(unknown()); continue };
            let Some(f) = find_remote(files, &dir, &m) else { out.push(unknown()); continue };
            let first = f.parts.first().map(|p| p.0.clone()).unwrap_or_default();
            let k = key(&repo, f);
            match judge(m.size, f.size, stored.get(&k).map(String::as_str), oids.get(&first).map(String::as_str)) {
                Verdict::Update => out.push(Status { name: m.name.clone(), status: "update", local_size: m.size, remote_size: f.size }),
                Verdict::Ok { record } => {
                    if let Some(r) = record { set(root, &k, Some(&r)); }
                    out.push(Status { name: m.name.clone(), status: "ok", local_size: m.size, remote_size: f.size });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn judge_detects_size_and_hash_changes() {
        assert_eq!(judge(10, 12, None, None), Verdict::Update);
        assert_eq!(judge(10, 10, Some("a"), Some("b")), Verdict::Update); // même taille, contenu différent
        assert_eq!(judge(10, 10, Some("a"), Some("a")), Verdict::Ok { record: None });
        assert_eq!(judge(10, 10, None, Some("a")), Verdict::Ok { record: Some("a".into()) });
        assert_eq!(judge(10, 10, None, None), Verdict::Ok { record: None });
    }

    #[test]
    fn repo_is_recovered_from_the_local_name() {
        assert_eq!(split_repo("bartowski__Qwen-GGUF/Q4/m.gguf"), Some(("bartowski/Qwen-GGUF".into(), "bartowski__Qwen-GGUF".into())));
        assert_eq!(split_repo("fichier-manuel.gguf"), None);
        assert_eq!(split_repo("dossier/m.gguf"), None);
    }

    #[test]
    fn remote_file_is_matched_by_its_parts() {
        let remote = vec![
            ModelFile { name: "m-Q4.gguf".into(), parts: vec![("m-Q4.gguf".into(), 5)], size: 5, companion: false },
            ModelFile { name: "m-Q8.gguf".into(), parts: vec![("m-Q8-00001-of-00002.gguf".into(), 4), ("m-Q8-00002-of-00002.gguf".into(), 4)], size: 8, companion: false },
        ];
        let local = |files: &[&str]| LocalModel { name: "o__r/x".into(), files: files.iter().map(|s| s.to_string()).collect(), size: 0, partial: false, mmproj: None, vision: false, helper: false };
        assert_eq!(find_remote(&remote, "o__r", &local(&["o__r/m-Q4.gguf"])).unwrap().name, "m-Q4.gguf");
        assert_eq!(find_remote(&remote, "o__r", &local(&["o__r/m-Q8-00001-of-00002.gguf", "o__r/m-Q8-00002-of-00002.gguf"])).unwrap().size, 8);
        assert!(find_remote(&remote, "o__r", &local(&["o__r/autre.gguf"])).is_none());
    }

    #[test]
    fn versions_file_round_trip() {
        let root = std::env::temp_dir().join(format!("mh_ver_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        set(&root, "a/b/c.gguf", Some("123"));
        assert_eq!(load(&root).get("a/b/c.gguf").map(String::as_str), Some("123"));
        set(&root, "a/b/c.gguf", None);
        assert!(load(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
