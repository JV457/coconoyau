//! Mode « projet » : le code donné par le chat est écrit dans un dossier choisi par l'utilisateur.
//!
//! Tout ce que dit un modèle est non fiable (un petit modèle se trompe, un document collé peut
//! contenir une consigne piégée). Ce module n'écrit donc JAMAIS en dehors du dossier choisi :
//! chemins absolus, `..`, lecteurs Windows, liens symboliques et dossier `.git` sont refusés,
//! et un fichier existant n'est remplacé que sur demande explicite.

use serde::Serialize;
use std::path::{Component, PathBuf};

const MAX_FILE: usize = 5 * 1024 * 1024;
const MAX_TREE: usize = 300;
const MAX_READ: u64 = 200 * 1024;
const SKIP_DIRS: [&str; 7] = [".git", "node_modules", "target", "__pycache__", ".venv", "venv", "dist"];

#[derive(Serialize, Debug, PartialEq)]
pub struct Written {
    pub ok: bool,
    /// Vrai si le fichier existe déjà et n'a PAS été remplacé (demander confirmation).
    pub exists: bool,
    /// Chemin relatif propre, tel qu'il est enregistré.
    pub path: String,
    pub bytes: usize,
}

/// Le dossier de projet, vérifié : il doit exister et être un vrai dossier.
fn root(folder: &str) -> Result<PathBuf, String> {
    let folder = folder.trim().trim_matches('"');
    if folder.is_empty() { return Err("Choisis d'abord un dossier de projet.".into()); }
    let p = PathBuf::from(folder);
    if !p.is_dir() { return Err(format!("Le dossier « {folder} » n'existe pas.")); }
    p.canonicalize().map_err(|e| format!("Dossier illisible : {e}"))
}

/// Chemin relatif sûr, ou erreur claire. Accepte « ./a/b.py » et « a\b.py ».
pub fn clean_rel(name: &str) -> Result<PathBuf, String> {
    let name = name.trim().trim_matches(|c| c == '`' || c == '"' || c == '\'').replace('\\', "/");
    let name = name.trim_start_matches("./");
    if name.is_empty() || name.len() > 400 || name.contains('\0') { return Err("Nom de fichier invalide.".into()); }
    if name.starts_with('/') || name.starts_with('~') || name.as_bytes().get(1) == Some(&b':') {
        return Err(format!("« {name} » : chemin absolu refusé, donne un chemin relatif au projet."));
    }
    let mut out = PathBuf::new();
    for part in name.split('/') {
        match part {
            "" | "." => continue,
            ".." => return Err(format!("« {name} » : « .. » refusé, le fichier doit rester dans le projet.")),
            ".git" => return Err("Le dossier .git est protégé.".into()),
            p if p.len() > 120 => return Err("Nom trop long.".into()),
            p => out.push(p),
        }
    }
    if out.as_os_str().is_empty() || out.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err("Nom de fichier invalide.".into());
    }
    Ok(out)
}

/// Écrit `content` dans `folder/name`. Crée les sous-dossiers. Ne remplace un fichier existant que si `overwrite`.
pub fn write_file(folder: &str, name: &str, content: &str, overwrite: bool) -> Result<Written, String> {
    let root = root(folder)?;
    let rel = clean_rel(name)?;
    if content.len() > MAX_FILE { return Err("Fichier trop gros (5 Mo maximum).".into()); }
    let shown = rel.to_string_lossy().replace('\\', "/");

    // On descend dossier par dossier : aucun lien symbolique n'est suivi, donc aucune évasion possible.
    let mut cur = root.clone();
    let comps: Vec<_> = rel.components().collect();
    for (i, c) in comps.iter().enumerate() {
        cur.push(c);
        let last = i + 1 == comps.len();
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => return Err(format!("« {shown} » passe par un lien symbolique : refusé.")),
            Ok(m) if last && m.is_dir() => return Err(format!("« {shown} » est un dossier.")),
            Ok(m) if last && m.is_file() => {
                if !overwrite { return Ok(Written { ok: false, exists: true, path: shown, bytes: 0 }); }
            }
            Ok(m) if !last && !m.is_dir() => return Err(format!("« {} » est un fichier, pas un dossier.", cur.display())),
            Ok(_) => {}
            Err(_) if !last => std::fs::create_dir(&cur).map_err(|e| format!("Dossier impossible : {e}"))?,
            Err(_) => {}
        }
    }
    // Contrôle final : le résultat est bien à l'intérieur du projet.
    let parent = cur.parent().ok_or("Chemin invalide.")?.canonicalize().map_err(|e| e.to_string())?;
    if !parent.starts_with(&root) { return Err("Chemin hors du projet : refusé.".into()); }
    std::fs::write(&cur, content).map_err(|e| format!("Écriture impossible : {e}"))?;
    Ok(Written { ok: true, exists: false, path: shown, bytes: content.len() })
}

/// Liste des fichiers du projet (relatifs, triés), sans les dossiers volumineux ou cachés habituels.
pub fn tree(folder: &str) -> Result<Vec<String>, String> {
    let root = root(folder)?;
    let mut out = Vec::new();
    let mut stack = vec![(root.clone(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_symlink() { continue; }
            if ft.is_dir() {
                if depth < 5 && !SKIP_DIRS.contains(&name.as_str()) { stack.push((e.path(), depth + 1)); }
            } else if let Ok(rel) = e.path().strip_prefix(&root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
            if out.len() >= MAX_TREE { out.sort(); return Ok(out); }
        }
    }
    out.sort();
    Ok(out)
}

/// Lit un fichier texte du projet (pour le donner au modèle quand on lui demande de le modifier).
pub fn read_file(folder: &str, name: &str) -> Result<String, String> {
    let root = root(folder)?;
    let rel = clean_rel(name)?;
    let path = root.join(&rel);
    let real = path.canonicalize().map_err(|_| format!("« {} » est introuvable.", rel.display()))?;
    if !real.starts_with(&root) { return Err("Fichier hors du projet : refusé.".into()); }
    let meta = std::fs::metadata(&real).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_READ { return Err("Fichier trop gros ou illisible (200 Ko maximum).".into()); }
    let bytes = std::fs::read(&real).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "Ce n'est pas un fichier texte.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("coco-proj-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn writes_nested_files_and_protects_existing_ones() {
        let d = tmp("w");
        let f = d.to_str().unwrap();
        let w = write_file(f, "./src/app/main.py", "print('a')", false).unwrap();
        assert_eq!((w.ok, w.path.as_str()), (true, "src/app/main.py"));
        assert_eq!(std::fs::read_to_string(d.join("src/app/main.py")).unwrap(), "print('a')");
        // un fichier existant n'est pas remplacé sans demande
        let again = write_file(f, "src/app/main.py", "print('b')", false).unwrap();
        assert!(again.exists && !again.ok);
        assert_eq!(std::fs::read_to_string(d.join("src/app/main.py")).unwrap(), "print('a')");
        assert!(write_file(f, "src/app/main.py", "print('b')", true).unwrap().ok);
        assert_eq!(std::fs::read_to_string(d.join("src/app/main.py")).unwrap(), "print('b')");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn refuses_every_way_out_of_the_project() {
        let d = tmp("esc");
        let f = d.to_str().unwrap();
        for bad in ["../x.txt", "a/../../x.txt", "/etc/passwd", "~/x", "C:/x", "C:\\x", "..\\x", ".git/config", "a/.git/hooks/x", "", "   ", "a/b\0c"] {
            assert!(write_file(f, bad, "x", true).is_err(), "« {bad} » aurait dû être refusé");
        }
        assert!(!d.parent().unwrap().join("x.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_that_point_outside() {
        let d = tmp("sym");
        let outside = tmp("sym-out");
        std::os::unix::fs::symlink(&outside, d.join("lien")).unwrap();
        std::os::unix::fs::symlink(outside.join("cible.txt"), d.join("f.txt")).unwrap();
        let f = d.to_str().unwrap();
        assert!(write_file(f, "lien/x.txt", "pwn", true).is_err());
        assert!(write_file(f, "f.txt", "pwn", true).is_err());
        assert!(!outside.join("x.txt").exists() && !outside.join("cible.txt").exists());
        assert!(read_file(f, "lien/x.txt").is_err());
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn rejects_bad_folder_directory_target_and_huge_files() {
        let d = tmp("bad");
        let f = d.to_str().unwrap();
        assert!(write_file("", "a.txt", "x", false).is_err());
        assert!(write_file("/dossier/qui/n/existe/pas", "a.txt", "x", false).is_err());
        std::fs::create_dir(d.join("sub")).unwrap();
        assert!(write_file(f, "sub", "x", true).is_err(), "un dossier n'est pas un fichier");
        std::fs::write(d.join("fichier"), "x").unwrap();
        assert!(write_file(f, "fichier/enfant.txt", "x", true).is_err(), "un fichier n'est pas un dossier");
        assert!(write_file(f, "gros.bin", &"x".repeat(MAX_FILE + 1), true).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lists_and_reads_inside_the_project_only() {
        let d = tmp("t");
        let f = d.to_str().unwrap();
        write_file(f, "b.py", "1", false).unwrap();
        write_file(f, "src/a.py", "héllo", false).unwrap();
        std::fs::create_dir_all(d.join("node_modules")).unwrap();
        std::fs::write(d.join("node_modules/x.js"), "x").unwrap();
        assert_eq!(tree(f).unwrap(), vec!["b.py".to_string(), "src/a.py".to_string()]);
        assert_eq!(read_file(f, "src/a.py").unwrap(), "héllo");
        assert!(read_file(f, "../etc/passwd").is_err());
        assert!(read_file(f, "absent.py").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
