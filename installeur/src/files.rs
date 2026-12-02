//! Écriture des fichiers (sans code Windows, donc testable partout).
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// Écrit à côté puis renomme : on ne laisse jamais un programme à moitié copié.
pub fn write_safe(path: &Path, data: &[u8], mut progress: impl FnMut(f32)) -> Result<(), String> {
    let mut part = path.as_os_str().to_owned();
    part.push(".nouveau");
    let part = Path::new(&part);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("fichier");
    let result = (|| {
        let mut f = File::create(part)?;
        let mut done = 0;
        for chunk in data.chunks(256 * 1024) {
            f.write_all(chunk)?;
            done += chunk.len();
            progress(done as f32 / data.len() as f32);
        }
        f.sync_all()?;
        drop(f);
        fs::rename(part, path)
    })();
    result.map_err(|e: std::io::Error| {
        let _ = fs::remove_file(part);
        format!("Impossible d'écrire {name}. Si CocoNoyau est ouvert, ferme-le puis réessaie. ({e})")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn writes_replaces_and_leaves_no_partial_file() {
        let dir = std::env::temp_dir().join(format!("coco_files_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("a.exe");
        let mut last = 0.0;
        write_safe(&target, &vec![1; 700_000], |p| last = p).unwrap();
        write_safe(&target, b"deux", |_| {}).unwrap();
        assert_eq!((fs::read(&target).unwrap().as_slice(), last), (&b"deux"[..], 1.0));
        // Cible impossible (un dossier) : erreur, et aucun fichier temporaire.
        fs::create_dir(dir.join("b")).unwrap();
        fs::write(dir.join("b/x"), "x").unwrap();
        assert!(write_safe(&dir.join("b"), b"z", |_| {}).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
}
