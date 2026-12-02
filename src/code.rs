//! Commande /code : prompt strict, lecture de la réponse, écriture prudente sur le disque.
use crate::storage::safe_relative;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const BACKUP_DIR: &str = ".coconoyau-backup";

#[derive(Clone)]
pub struct Target {
    /// Dossier dans lequel on écrit (le parent si la cible est un fichier).
    pub root: PathBuf,
    /// Nom du fichier unique si la cible est un fichier.
    pub file: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct CodeFile {
    pub path: String,
    pub content: String,
    /// false = bloc coupé : il ne sera jamais écrit.
    pub complete: bool,
}

/// Comprend si la cible est un dossier ou un fichier.
pub fn resolve_target(raw: &str) -> Result<Target, String> {
    let path = PathBuf::from(raw.trim().trim_matches('"'));
    if !path.is_absolute() { return Err("Donne un chemin complet (ex : C:\\Users\\Toi\\projet) ou utilise « Parcourir... ».".into()); }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) { return Err("Le chemin ne doit pas contenir « .. ».".into()); }
    if path.parent().is_none() { return Err("Choisis un dossier précis, pas la racine du disque.".into()); }
    const CODE: [&str; 24] = ["rs", "py", "html", "css", "js", "ts", "jsx", "tsx", "json", "toml", "yaml", "yml", "md", "txt", "c", "cpp", "h", "cs", "java", "php", "sql", "sh", "bat", "ps1"];
    let is_file = path.is_file()
        || (!path.exists() && path.extension().and_then(|e| e.to_str()).is_some_and(|e| CODE.contains(&e.to_lowercase().as_str())));
    if !is_file { return Ok(Target { root: path, file: None }); }
    let name = path.file_name().and_then(|n| n.to_str()).ok_or("Nom de fichier invalide.")?.to_string();
    let root = path.parent().ok_or("Chemin invalide.")?.to_path_buf();
    Ok(Target { root, file: Some(name) })
}

/// Construit les messages et calcule la longueur de réponse possible avec ce contexte.
pub fn build_messages(target: &Target, request: &str, ctx: u32) -> Result<(Vec<Value>, u32), String> {
    let system = "Tu es un générateur de code. Réponds UNIQUEMENT avec des fichiers, sans explication.\n\
Format obligatoire pour chaque fichier :\n\
<<<FILE: chemin/relatif.ext>>>\n\
contenu complet du fichier\n\
<<<END>>>\n\
Règles : code complet et fonctionnel, jamais de « ... » ni de TODO, chemins relatifs avec des /, \
pas de balises ``` autour du contenu, le moins de fichiers possible. \
Les chemins restent DANS le dossier du projet : jamais de chemin absolu (/etc, /usr, /bin, C:\\…). \
Si la demande est trop grande pour une seule réponse (un système d'exploitation, une application entière), \
fais seulement la première étape utile et petite (par exemple un script de construction ou un fichier de configuration), pas tout à la fois. \
N'écris jamais de fichiers binaires (polices, images, exécutables).";
    let mut user = format!("Demande : {}\n", request.trim());
    if let Some(name) = &target.file {
        user.push_str(&format!("Produis uniquement le fichier « {name} ».\n"));
        let path = target.root.join(name);
        if path.is_file() {
            if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 200_000 { return Err("Fichier trop gros pour être modifié par un modèle local.".into()); }
            let old = fs::read_to_string(&path).map_err(|_| "Ce fichier n'est pas un texte UTF-8.")?;
            user.push_str(&format!("Voici son contenu actuel. Renvoie le fichier ENTIER modifié :\n{old}"));
        }
    } else {
        // Dossier : on donne seulement les noms, pour ménager le contexte.
        let mut names: Vec<String> = fs::read_dir(&target.root).into_iter().flatten().flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).take(40).collect();
        names.sort();
        if !names.is_empty() { user.push_str(&format!("Éléments déjà dans le dossier : {}\n", names.join(", "))); }
    }
    // Approximation prudente : 1 token pour 3 octets.
    let prompt_tokens = ((system.len() + user.len()) / 3) as u32;
    let room = ctx.saturating_sub(prompt_tokens + 64).min(8192);
    if room < 256 { return Err(format!("Contexte trop petit ({ctx}) : relance le modèle avec un contexte 4096 ou 8192, ou vise un fichier plus petit.")); }
    Ok((vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": user })], room))
}

/// Normalise et vérifie un chemin proposé par le modèle.
fn clean_path(raw: &str) -> Option<String> {
    let p = raw.trim().trim_matches(['`', '*', '"', '\'']).replace('\\', "/");
    let p = p.strip_prefix("./").unwrap_or(&p).to_string();
    safe_relative(&p)?;
    let forbidden = p.split('/').any(|part| part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(BACKUP_DIR));
    (!forbidden && p.len() < 200).then_some(p)
}

fn strip_fences(mut lines: Vec<&str>) -> String {
    while lines.first().is_some_and(|l| l.trim().is_empty()) { lines.remove(0); }
    while lines.last().is_some_and(|l| l.trim().is_empty()) { lines.pop(); }
    if lines.len() >= 2 && lines[0].trim_start().starts_with("```") && lines[lines.len() - 1].trim() == "```" {
        lines.remove(0);
        lines.pop();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// "### src/main.rs", "**app.py**", "FILE: a.html" -> nom de fichier.
fn heading_name(line: &str) -> Option<String> {
    let t = line.trim();
    let marked = t.starts_with('#') || t.starts_with("**") || t.to_uppercase().starts_with("FILE:");
    if !marked { return None; }
    let t = t.trim_start_matches('#').trim().trim_matches('*').trim();
    let t = if t.to_uppercase().starts_with("FILE:") { &t[5..] } else { t };
    let t = t.trim().trim_end_matches(':').trim_matches(['`', '*']);
    (t.contains('.') && !t.contains(' ') && !t.ends_with('.')).then(|| t.to_string())
}

/// Renvoie les fichiers trouvés et les chemins refusés.
pub fn parse_files(answer: &str, single: Option<&str>) -> (Vec<CodeFile>, Vec<String>) {
    // Retire la réflexion des modèles "thinking".
    let text = answer.rsplit_once("</think>").map_or(answer, |x| x.1);
    let lines: Vec<&str> = text.lines().collect();
    let mut raw: Vec<(String, String, bool)> = Vec::new();

    // 1. Format demandé.
    let mut current: Option<(String, Vec<&str>)> = None;
    for line in &lines {
        let t = line.trim();
        if let Some(name) = t.strip_prefix("<<<FILE:").and_then(|r| r.strip_suffix(">>>")) {
            if let Some((n, body)) = current.take() { raw.push((n, strip_fences(body), false)); }
            current = Some((name.to_string(), Vec::new()));
        } else if t == "<<<END>>>" {
            if let Some((n, body)) = current.take() { raw.push((n, strip_fences(body), true)); }
        } else if let Some((_, body)) = &mut current {
            body.push(line);
        }
    }
    if let Some((n, body)) = current { raw.push((n, strip_fences(body), false)); }

    // 2. Secours pour les petits modèles : titre + bloc ```.
    if raw.is_empty() {
        let mut name: Option<String> = None;
        let mut i = 0;
        while i < lines.len() {
            if lines[i].trim_start().starts_with("```") {
                let end = (i + 1..lines.len()).find(|&j| lines[j].trim() == "```");
                let body = lines[i + 1..end.unwrap_or(lines.len())].to_vec();
                if let Some(n) = name.take().or_else(|| single.map(str::to_string)) {
                    raw.push((n, strip_fences(body), end.is_some()));
                }
                i = end.map_or(lines.len(), |e| e + 1);
                continue;
            }
            if !lines[i].trim().is_empty() { name = heading_name(lines[i]); }
            i += 1;
        }
    }

    let (mut files, mut refused): (Vec<CodeFile>, Vec<String>) = (Vec::new(), Vec::new());
    for (name, content, complete) in raw {
        match clean_path(&name) {
            // En mode "un fichier", seul ce fichier est accepté.
            Some(path) if single.is_none_or(|s| s == path) => {
                files.retain(|f| f.path != path);
                files.push(CodeFile { path, content, complete });
            }
            _ => refused.push(name.trim().to_string()),
        }
    }
    (files, refused)
}

/// Vérifie qu'aucun lien ou jonction ne fait sortir l'écriture du dossier choisi.
fn inside(root: &Path, dest: &Path) -> bool {
    if fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) { return false; }
    let mut probe = dest.to_path_buf();
    while !probe.exists() { if !probe.pop() { return false; } }
    match (root.canonicalize(), probe.canonicalize()) {
        (Ok(root), Ok(probe)) => probe.starts_with(root),
        _ => false,
    }
}

#[derive(Serialize)]
pub struct Written {
    pub written: Vec<String>,
    pub skipped: Vec<String>,
    pub backup: Option<String>,
}

/// Écrit les fichiers complets. Tout fichier remplacé est d'abord sauvegardé.
pub fn write_files(target: &Target, files: &[CodeFile]) -> Result<Written, String> {
    fs::create_dir_all(&target.root).map_err(|e| format!("Impossible de créer le dossier : {e}"))?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let backup = target.root.join(BACKUP_DIR).join(stamp.to_string());
    let mut result = Written { written: vec![], skipped: vec![], backup: None };
    for f in files {
        let Some(rel) = safe_relative(&f.path).filter(|_| f.complete) else { result.skipped.push(f.path.clone()); continue };
        let dest = target.root.join(&rel);
        if !inside(&target.root, &dest) { result.skipped.push(f.path.clone()); continue; }
        let io = |e: std::io::Error| format!("{} : {e} (déjà écrits : {})", f.path, result.written.join(", "));
        if dest.is_file() {
            if fs::read(&dest).is_ok_and(|old| old == f.content.as_bytes()) { continue; }
            let copy = backup.join(&rel);
            // La sauvegarde ne doit pas, elle non plus, passer par un lien.
            if !inside(&target.root, &copy) { result.skipped.push(f.path.clone()); continue; }
            fs::create_dir_all(copy.parent().unwrap_or(&backup)).map_err(io)?;
            fs::copy(&dest, &copy).map_err(io)?;
            result.backup = Some(backup.display().to_string());
        }
        fs::create_dir_all(dest.parent().unwrap_or(&target.root)).map_err(io)?;
        if !inside(&target.root, &dest) { result.skipped.push(f.path.clone()); continue; }
        fs::write(&dest, &f.content).map_err(io)?;
        result.written.push(f.path.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn marker_format_and_truncation() {
        let a = "<think>x</think>\n<<<FILE: src/main.rs>>>\n```rust\nfn main() {}\n```\n<<<END>>>\n<<<FILE: b.py>>>\nprint(1)";
        let (f, _) = parse_files(a, None);
        assert_eq!(f[0], CodeFile { path: "src/main.rs".into(), content: "fn main() {}\n".into(), complete: true });
        assert!(!f[1].complete);
    }
    #[test]
    fn markdown_fallback() {
        let (f, _) = parse_files("### app.py\n\n```python\nprint(1)\n```\n**index.html**\n```\n<p></p>\n```", None);
        assert_eq!(f.iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), ["app.py", "index.html"]);
        assert_eq!(parse_files("```\nx\n```", Some("a.rs")).0[0].path, "a.rs");
    }
    #[test]
    fn dangerous_paths_are_refused() {
        for p in ["../x.rs", "C:/x.rs", "/etc/x", ".git/config", "a/.GIT/hooks/x", ".coconoyau-backup/x"] {
            let (f, refused) = parse_files(&format!("<<<FILE: {p}>>>\nx\n<<<END>>>"), None);
            assert!(f.is_empty() && refused.len() == 1, "{p}");
        }
        assert!(parse_files("<<<FILE: other.rs>>>\nx\n<<<END>>>", Some("a.rs")).0.is_empty());
        assert!(resolve_target("relatif/dossier").is_err());
        assert!(resolve_target("/").is_err());
    }
    #[test]
    fn prompt_asks_for_small_relative_steps() {
        let t = Target { root: PathBuf::from("/tmp/x"), file: None };
        let (m, _) = build_messages(&t, "un os", 4096).unwrap();
        let sys = m[0]["content"].as_str().unwrap();
        assert!(sys.contains("jamais de chemin absolu") && sys.contains("première étape"));
    }

    #[test]
    fn writes_with_backup_and_skips_incomplete() {
        let root = std::env::temp_dir().join(format!("mh_code_{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.txt"), "ancien\n").unwrap();
        let t = Target { root: root.clone(), file: None };
        let file = |p: &str, c: &str, ok| CodeFile { path: p.into(), content: c.into(), complete: ok };
        let r = write_files(&t, &[file("a.txt", "neuf\n", true), file("sub/deep/b.rs", "x\n", true), file("c.py", "coupé", false)]).unwrap();
        assert_eq!((r.written.len(), r.skipped.len()), (2, 1));
        assert_eq!(fs::read_to_string(PathBuf::from(r.backup.unwrap()).join("a.txt")).unwrap(), "ancien\n");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "neuf\n");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(std::env::temp_dir(), root.join("lien")).unwrap();
            let r = write_files(&t, &[file("lien/evasion.txt", "x", true)]).unwrap();
            assert_eq!(r.skipped.len(), 1);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
