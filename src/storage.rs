//! Dossier local : chemins sûrs, téléchargement avec reprise, scan et suppression.
use crate::compat::DISK_RESERVE;
use crate::hardware::disk_for;
use crate::hf::{split_part, Hf};
use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Refuse tout chemin qui pourrait sortir du dossier ou être invalide sous Windows.
pub fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split('/') {
        let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.as_bytes()[3].is_ascii_digit());
        if part.is_empty() || part == "." || part == ".." || reserved || part.ends_with('.') || part.ends_with(' ')
            || part.chars().any(|c| c.is_control() || "\\:*?\"<>|".contains(c)) {
            return None;
        }
        out.push(part);
    }
    Some(out)
}

pub fn repo_dir(repo: &str) -> String { repo.replace('/', "__") }

pub fn local_path(root: &Path, repo: &str, file: &str) -> Option<PathBuf> {
    Some(root.join(safe_relative(&repo_dir(repo))?).join(safe_relative(file)?))
}

fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

#[derive(Serialize, Clone, Default)]
pub struct Job {
    pub label: String,
    pub done: u64,
    pub total: u64,
    pub speed: f64,
    pub eta_secs: Option<f64>,
    pub active: bool,
    pub message: String,
}

#[derive(Default)]
pub struct Downloader {
    pub job: Mutex<Job>,
    cancel: AtomicBool,
    /// Dernier débit mesuré (octets/s), utilisé pour annoncer la durée avant de télécharger.
    pub last_speed: Mutex<Option<f64>>,
    /// Empreintes SHA256 attendues (fichier de destination -> empreinte publiée). Un fichier
    /// listé ici est relu et vérifié avant d'être gardé : s'il est corrompu, il est supprimé.
    pub expected: Mutex<HashMap<PathBuf, String>>,
}

/// Empreinte SHA256 d'un fichier, lue par petits blocs (peu de RAM).
fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break; }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

impl Downloader {
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    /// Démarre un téléchargement en arrière-plan (un seul à la fois, pour ménager le PC).
    pub fn start(self: &Arc<Self>, hf: Arc<Hf>, root: PathBuf, repo: String, label: String, parts: Vec<(String, u64)>, force: bool, record: Option<(String, String)>) -> Result<(), String> {
        let mut plan = Vec::new();
        for (name, size) in &parts {
            let dest = local_path(&root, &repo, name).ok_or("Nom de fichier refusé (chemin dangereux).")?;
            plan.push((name.clone(), *size, dest));
        }
        // « force » : mise à jour d'un modèle déjà présent. Le fichier actuel est ignoré et reste en place jusqu'à la fin du nouveau.
        let have = |d: &Path, size: u64| {
            if !force && fs::metadata(d).is_ok_and(|m| m.len() == size) { size }
            else { fs::metadata(part_path(d)).map_or(0, |m| m.len().min(size)) }
        };
        let total: u64 = plan.iter().map(|p| p.1).sum();
        let present: u64 = plan.iter().map(|p| have(&p.2, p.1)).sum();
        fs::create_dir_all(&root).map_err(|e| format!("Impossible de créer le dossier : {e}"))?;
        let disk = disk_for(&root).ok_or("Impossible de lire l'espace libre de ce lecteur.")?;
        if (total - present).saturating_add(DISK_RESERVE) > disk.free {
            return Err("Espace disque insuffisant (1 Go de marge est conservé).".into());
        }
        {
            let mut job = self.job.lock().unwrap();
            if job.active { return Err("Un téléchargement est déjà en cours.".into()); }
            *job = Job { label, done: present, total, active: true, message: "Connexion…".into(), ..Job::default() };
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        let root2 = root.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| me.run(&hf, &root, &repo, &plan, force)))
                .unwrap_or_else(|_| Err("Erreur interne pendant le téléchargement.".into()));
            let mut job = me.job.lock().unwrap();
            job.active = false;
            job.eta_secs = None;
            // L'empreinte du fichier publié est gardée seulement si tout est bien arrivé : elle sert à détecter les prochaines mises à jour.
            if result.is_ok() {
                if let Some((key, oid)) = &record { crate::versions::set(&root2, key, Some(oid)); crate::versions::set(&root2, &format!("pending:{key}"), None); }
            }
            job.message = match result { Ok(()) => "Terminé ✔".into(), Err(e) => e };
        });
        Ok(())
    }

    fn run(&self, hf: &Hf, root: &Path, repo: &str, plan: &[(String, u64, PathBuf)], force: bool) -> Result<(), String> {
        let io = |e: std::io::Error| format!("Erreur disque/réseau : {e}. Relance pour reprendre.");
        let mut finished: u64 = 0;
        let mut buf = vec![0u8; 256 * 1024]; // petit tampon : peu de RAM utilisée
        for (name, size, dest) in plan {
            if !force && fs::metadata(dest).is_ok_and(|m| m.len() == *size) { finished += size; continue; }
            fs::create_dir_all(dest.parent().ok_or("Chemin invalide")?).map_err(io)?;
            let part = part_path(dest);
            let mut have = fs::metadata(&part).map_or(0, |m| m.len());
            if have > *size { have = 0; }
            if have < *size {
                let range = (have > 0).then(|| format!("bytes={have}-"));
                let mut res = hf.get(&hf.file_url(repo, name), range)?;
                if res.status().as_u16() != 206 { have = 0; } // reprise refusée : on repart de zéro
                let mut file = OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(&part).map_err(io)?;
                let mut reader = res.body_mut().as_reader();
                let (mut mark, mut since_mark, mut since_disk) = (Instant::now(), 0u64, 0u64);
                loop {
                    if self.cancel.load(Ordering::Relaxed) { return Err("Mis en pause. Relance pour reprendre.".into()); }
                    let n = reader.read(&mut buf).map_err(io)?;
                    if n == 0 { break; }
                    if have + n as u64 > *size { return Err("Le serveur envoie plus de données que prévu.".into()); }
                    file.write_all(&buf[..n]).map_err(io)?;
                    have += n as u64;
                    since_mark += n as u64;
                    since_disk += n as u64;
                    if since_disk >= 256 << 20 {
                        since_disk = 0;
                        if disk_for(root).is_some_and(|d| d.free < DISK_RESERVE / 2) { return Err("Disque presque plein : arrêt de sécurité.".into()); }
                    }
                    let secs = mark.elapsed().as_secs_f64();
                    if secs >= 1.0 {
                        let now = since_mark as f64 / secs;
                        let mut job = self.job.lock().unwrap();
                        job.speed = if job.speed > 0.0 { job.speed * 0.7 + now * 0.3 } else { now };
                        job.done = finished + have;
                        job.eta_secs = Some((job.total - job.done) as f64 / job.speed.max(1.0));
                        job.message = format!("Téléchargement de {name}");
                        *self.last_speed.lock().unwrap() = Some(job.speed);
                        mark = Instant::now();
                        since_mark = 0;
                    }
                }
                file.flush().map_err(io)?;
            }
            if have != *size { return Err("Connexion coupée avant la fin. Relance pour reprendre.".into()); }
            let expected = self.expected.lock().unwrap().get(dest).cloned();
            if let Some(expected) = expected {
                self.job.lock().unwrap().message = format!("Vérification de {name}…");
                if sha256_file(&part).map_err(io)? != expected.to_lowercase() {
                    let _ = fs::remove_file(&part); // un fichier corrompu ne doit jamais être gardé
                    return Err(format!("{name} est arrivé corrompu (empreinte SHA256 différente) : il a été supprimé. Relance pour le retélécharger."));
                }
            }
            fs::rename(&part, dest).map_err(io)?;
            finished += size;
            self.job.lock().unwrap().done = finished;
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct LocalModel {
    pub name: String,
    pub files: Vec<String>,
    pub size: u64,
    pub partial: bool,
    /// Fichier « mmproj » (vision) rangé à côté du modèle : s'il existe, le modèle sait lire les images.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<String>,
    pub vision: bool,
    /// LoRA, VAE, encodeur de texte… : une pièce qui s'ajoute à un modèle, impossible à lancer seule.
    pub helper: bool,
}

/// Vrai pour un fichier de vision (mmproj) : il accompagne un modèle de texte et ne se lance pas seul.
pub fn is_mmproj(name: &str) -> bool {
    let n = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    n.contains("mmproj") && n.ends_with(".gguf")
}

fn is_model_file(name: &str) -> bool {
    let n = name.to_lowercase();
    let n = n.strip_suffix(".part").unwrap_or(&n);
    n.ends_with(".gguf") || n.ends_with(".safetensors") || n.ends_with(".ckpt") || n.ends_with(".mcz")
}

fn walk(root: &Path, dir: &Path, depth: u8, out: &mut Vec<(String, u64)>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        // file_type() ne suit pas les liens : on ne sort jamais du dossier.
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() && depth < 6 { walk(root, &e.path(), depth + 1, out); }
        else if t.is_file() && is_model_file(&e.file_name().to_string_lossy()) {
            if let (Ok(rel), Ok(meta)) = (e.path().strip_prefix(root).map(Path::to_path_buf), e.metadata()) {
                out.push((rel.to_string_lossy().replace('\\', "/"), meta.len()));
            }
        }
    }
}

pub fn scan(root: &Path) -> Vec<LocalModel> {
    let mut files = Vec::new();
    walk(root, root, 0, &mut files);
    files.sort();
    let mut groups: std::collections::BTreeMap<String, LocalModel> = Default::default();
    for (path, size) in files {
        let partial = path.ends_with(".part");
        let clean = path.strip_suffix(".part").unwrap_or(&path);
        let name = split_part(clean).map_or_else(|| clean.to_string(), |s| s.0);
        let g = groups.entry(name.clone()).or_insert_with(|| LocalModel { name, files: vec![], size: 0, partial: false, mmproj: None, vision: false, helper: false });
        g.size += size;
        g.partial |= partial;
        g.files.push(path);
    }
    let mut list: Vec<LocalModel> = groups.into_values().collect();
    // Un fichier mmproj complet dans le même dossier (le plus léger) rend le modèle capable de lire les images.
    let dir_of = |m: &LocalModel| m.files[0].rsplit_once('/').map_or(String::new(), |d| d.0.to_string());
    let mut projectors: std::collections::HashMap<String, (String, u64)> = Default::default();
    for m in list.iter().filter(|m| is_mmproj(&m.name) && !m.partial) {
        let e = projectors.entry(dir_of(m)).or_insert((m.files[0].clone(), m.size));
        if m.size < e.1 { *e = (m.files[0].clone(), m.size); }
    }
    for m in list.iter_mut() { m.helper = !is_mmproj(&m.name) && crate::hf::is_companion(&m.name); }
    for m in list.iter_mut().filter(|m| !is_mmproj(&m.name) && m.name.to_lowercase().ends_with(".gguf")) {
        if let Some((path, _)) = projectors.get(&dir_of(m)) { m.mmproj = Some(path.clone()); m.vision = true; }
    }
    list
}

/// Supprime un modèle (uniquement les fichiers trouvés par le scan, jamais autre chose).
pub fn delete(root: &Path, name: &str) -> Result<u64, String> {
    let model = scan(root).into_iter().find(|m| m.name == name).ok_or("Modèle introuvable.")?;
    for f in &model.files {
        fs::remove_file(root.join(f)).map_err(|e| format!("Suppression impossible (modèle en cours d'utilisation ?) : {e}"))?;
    }
    // Retire les dossiers devenus vides (remove_dir échoue s'ils ne le sont pas).
    for f in &model.files {
        let mut dir = root.join(f);
        while dir.pop() && dir != root {
            if fs::remove_dir(&dir).is_err() { break; }
        }
    }
    Ok(model.size)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dangerous_paths_are_rejected() {
        for bad in ["../a.gguf", "a/../../b", "C:/x.gguf", "a\\b.gguf", "/etc/passwd", "CON.gguf", "x/ .", "com1.gguf"] {
            assert!(safe_relative(bad).is_none(), "{bad}");
        }
        assert!(safe_relative("Q4/model-Q4_K_M.gguf").is_some());
    }
    #[test]
    fn model_with_mmproj_next_to_it_has_vision() {
        let root = std::env::temp_dir().join(format!("mh_vis_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("o__vl");
        let b = root.join("o__plain");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("vl-Q4_K_M.gguf"), b"1234").unwrap();
        fs::write(a.join("mmproj-F16.gguf"), b"12345678").unwrap();
        fs::write(a.join("mmproj-Q8_0.gguf"), b"1234").unwrap();
        fs::write(b.join("plain-Q4_K_M.gguf"), b"1234").unwrap();
        let list = scan(&root);
        let vl = list.iter().find(|m| m.name == "o__vl/vl-Q4_K_M.gguf").unwrap();
        assert!(vl.vision);
        assert_eq!(vl.mmproj.as_deref(), Some("o__vl/mmproj-Q8_0.gguf")); // le plus léger
        assert!(!list.iter().find(|m| m.name == "o__plain/plain-Q4_K_M.gguf").unwrap().vision);
        assert!(!list.iter().find(|m| m.name.ends_with("mmproj-F16.gguf")).unwrap().vision);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn loras_and_vae_are_flagged_as_helpers() {
        let d = std::env::temp_dir().join(format!("mh_help_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("o__r/loras")).unwrap();
        fs::write(d.join("o__r/loras/style.safetensors"), b"1").unwrap();
        fs::write(d.join("o__r/model.safetensors"), b"1").unwrap();
        let list = scan(&d);
        assert!(list.iter().find(|m| m.name.ends_with("style.safetensors")).unwrap().helper);
        assert!(!list.iter().find(|m| m.name == "o__r/model.safetensors").unwrap().helper);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn scan_and_delete_only_touch_models() {
        let root = std::env::temp_dir().join(format!("mh_test_{}", std::process::id()));
        let d = root.join("a__b");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("m-00001-of-00002.gguf"), b"12").unwrap();
        fs::write(d.join("m-00002-of-00002.gguf.part"), b"3").unwrap();
        fs::write(root.join("notes.txt"), b"keep").unwrap();
        let list = scan(&root);
        assert_eq!((list.len(), list[0].size, list[0].partial), (1, 3, true));
        assert!(delete(&root, "../notes.txt").is_err());
        delete(&root, &list[0].name).unwrap();
        assert!(!d.exists() && root.join("notes.txt").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
