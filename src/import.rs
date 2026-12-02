//! Charger un modèle `.safetensors` depuis un dossier du PC (sans passer par Hugging Face).
//!
//! Comment : le fichier choisi est vérifié (c'est bien un safetensors ?), puis placé dans `models/local/`
//! pour apparaître dans « Mes modèles » comme les autres. On essaie d'abord un LIEN DUR (instantané, 0 octet
//! de plus sur le disque, possible si c'est le même lecteur) ; sinon on COPIE par morceaux de 4 Mo, avec
//! une barre de progression, en vérifiant l'espace libre avant. Le fichier d'origine n'est jamais modifié.

use serde::Serialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Default, Serialize, Clone)]
pub struct ImportJob {
    pub active: bool,
    pub done: u64,
    pub total: u64,
    pub message: String,
    pub error: Option<String>,
}

pub type Shared = Arc<Mutex<ImportJob>>;

/// Un safetensors commence par 8 octets (taille de l'en-tête) puis un en-tête JSON `{...}`.
pub fn check_safetensors(path: &Path) -> Result<u64, String> {
    let mut f = File::open(path).map_err(|e| format!("Lecture impossible : {e}"))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut head = [0u8; 9];
    f.read_exact(&mut head).map_err(|_| "Fichier trop court : ce n'est pas un .safetensors.".to_string())?;
    let header = u64::from_le_bytes(head[..8].try_into().unwrap());
    if header == 0 || header > 100 << 20 || header + 8 > len || head[8] != b'{' {
        return Err("Ce fichier n'a pas le format .safetensors (en-tête invalide).".into());
    }
    Ok(len)
}

/// Fichiers à importer : le fichier choisi, ou tous les `.safetensors` d'un dossier (sans descendre dedans).
pub fn collect(src: &Path) -> Result<Vec<PathBuf>, String> {
    if src.is_file() {
        if !src.extension().is_some_and(|e| e.eq_ignore_ascii_case("safetensors")) { return Err("Choisis un fichier .safetensors.".into()); }
        return Ok(vec![src.to_path_buf()]);
    }
    if !src.is_dir() { return Err("Chemin introuvable.".into()); }
    let mut v: Vec<PathBuf> = fs::read_dir(src).map_err(|e| e.to_string())?.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("safetensors")))
        .map(|e| e.path()).collect();
    v.sort();
    if v.is_empty() { Err("Aucun fichier .safetensors dans ce dossier.".into()) } else { Ok(v) }
}

/// Nom de destination sûr : uniquement le nom du fichier, jamais de chemin, jamais d'écrasement.
fn dest_for(root: &Path, src: &Path) -> Result<PathBuf, String> {
    let name = src.file_name().and_then(|n| n.to_str()).ok_or("Nom de fichier illisible.")?;
    if crate::storage::safe_relative(name).is_none() { return Err(format!("Nom de fichier refusé : {name}")); }
    let dir = root.join("local");
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "safetensors"));
    let mut dest = dir.join(name);
    let mut n = 2;
    while dest.exists() { dest = dir.join(format!("{stem}-{n}.{ext}")); n += 1; }
    Ok(dest)
}

/// Lance l'import en arrière-plan.
pub fn start(job: &Shared, root: PathBuf, src: PathBuf, free: Option<u64>) -> Result<(), String> {
    if job.lock().unwrap().active { return Err("Un import est déjà en cours.".into()); }
    let files = collect(&src)?;
    let mut sizes = Vec::new();
    for f in &files { sizes.push(check_safetensors(f).map_err(|e| format!("{} : {e}", f.display()))?); }
    let total: u64 = sizes.iter().sum();
    // Le lien dur ne coûte rien, mais on ne sait qu'à l'essai s'il est possible : on exige la place pour la pire hypothèse.
    if let Some(free) = free { if total + (256 << 20) > free { return Err("Pas assez de place sur le disque des modèles.".into()); } }
    fs::create_dir_all(root.join("local")).map_err(|e| format!("Dossier des modèles inutilisable : {e}"))?;
    *job.lock().unwrap() = ImportJob { active: true, done: 0, total, message: "Import…".into(), error: None };
    let job = job.clone();
    std::thread::spawn(move || {
        let mut base = 0u64;
        let result = (|| -> Result<usize, String> {
            for (f, size) in files.iter().zip(&sizes) {
                let dest = dest_for(&root, f)?;
                job.lock().unwrap().message = format!("Import de {}…", f.file_name().unwrap_or_default().to_string_lossy());
                if fs::hard_link(f, &dest).is_err() { copy(&job, f, &dest, base)?; }
                base += size;
                job.lock().unwrap().done = base;
            }
            Ok(files.len())
        })();
        let mut j = job.lock().unwrap();
        j.active = false;
        match result {
            Ok(n) => j.message = format!("{n} modèle(s) ajouté(s) à « Mes modèles »."),
            Err(e) => { j.error = Some(e.clone()); j.message = e; }
        }
    });
    Ok(())
}

/// Copie par morceaux ; en cas d'échec, le fichier incomplet est supprimé (jamais un modèle tronqué dans la liste).
fn copy(job: &Shared, src: &Path, dest: &Path, base: u64) -> Result<(), String> {
    let part = dest.with_extension("safetensors.part");
    let run = || -> std::io::Result<()> {
        let mut r = File::open(src)?;
        let mut w = File::create(&part)?;
        let mut buf = vec![0u8; 4 << 20];
        let mut done = 0u64;
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 { break; }
            w.write_all(&buf[..n])?;
            done += n as u64;
            job.lock().unwrap().done = base + done;
        }
        w.sync_all()
    };
    match run().and_then(|_| fs::rename(&part, dest)) {
        Ok(()) => Ok(()),
        Err(e) => { let _ = fs::remove_file(&part); Err(format!("Copie impossible : {e}")) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mh_imp_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    fn fake(path: &Path) {
        let json = br#"{"a":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}"#;
        let mut b = (json.len() as u64).to_le_bytes().to_vec();
        b.extend_from_slice(json);
        b.extend_from_slice(&[0, 0]);
        fs::write(path, b).unwrap();
    }
    fn wait(job: &Shared) { while job.lock().unwrap().active { std::thread::sleep(std::time::Duration::from_millis(10)); } }

    #[test]
    fn header_check() {
        let d = tmp("hdr");
        fake(&d.join("ok.safetensors"));
        assert!(check_safetensors(&d.join("ok.safetensors")).is_ok());
        fs::write(d.join("bad.safetensors"), b"not a model at all").unwrap();
        assert!(check_safetensors(&d.join("bad.safetensors")).is_err());
        fs::write(d.join("tiny.safetensors"), b"x").unwrap();
        assert!(check_safetensors(&d.join("tiny.safetensors")).is_err());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn imports_file_and_folder_without_overwriting() {
        let d = tmp("run");
        let (src, root) = (d.join("src"), d.join("models"));
        fs::create_dir_all(&src).unwrap();
        fake(&src.join("a.safetensors"));
        fake(&src.join("b.safetensors"));
        fs::write(src.join("notes.txt"), b"x").unwrap();
        let job: Shared = Default::default();
        start(&job, root.clone(), src.clone(), None).unwrap();
        wait(&job);
        assert!(job.lock().unwrap().error.is_none(), "{}", job.lock().unwrap().message);
        assert!(root.join("local/a.safetensors").is_file() && root.join("local/b.safetensors").is_file());
        // 2e import du même fichier : nouveau nom, l'existant n'est pas touché
        start(&job, root.clone(), src.join("a.safetensors"), None).unwrap();
        wait(&job);
        assert!(root.join("local/a-2.safetensors").is_file());
        // le modèle apparaît dans « Mes modèles »
        let names: Vec<String> = crate::storage::scan(&root).into_iter().map(|m| m.name).collect();
        assert!(names.contains(&"local/a.safetensors".to_string()), "{names:?}");
        // l'original est intact
        assert!(src.join("a.safetensors").is_file());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn refuses_bad_input_and_full_disk() {
        let d = tmp("bad");
        let job: Shared = Default::default();
        fs::write(d.join("x.safetensors"), b"junk junk junk junk").unwrap();
        assert!(start(&job, d.join("m"), d.join("x.safetensors"), None).is_err());
        fs::write(d.join("y.gguf"), b"x").unwrap();
        assert!(start(&job, d.join("m"), d.join("y.gguf"), None).is_err());
        fake(&d.join("ok.safetensors"));
        assert!(start(&job, d.join("m"), d.join("ok.safetensors"), Some(10)).unwrap_err().contains("place"));
        fs::remove_dir_all(&d).unwrap();
    }
}
