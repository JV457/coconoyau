//! Mises à jour : on compare la version installée à la dernière version publiée.
//!
//! La source est réglée dans les Réglages, sous l'une de ces deux formes :
//! - `proprietaire/depot` : les « Releases » GitHub du dépôt (le fichier *Installer*.exe joint est téléchargé) ;
//! - une adresse `https://…` d'un petit fichier JSON : `{"version":"2.7.0","url":"https://…/CocoNoyau-Installer.exe","notes":"…"}`.
//!
//! Rien n'est installé sans clic de la personne. Aucune donnée n'est envoyée : on lit seulement une page publique.

use crate::hf::Hf;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Dépôt GitHub public où sont publiées les versions (« Releases »), utilisé si les Réglages sont vides.
pub const DEFAULT_SOURCE: &str = "JV457/coconoyau";

/// Ce que la fenêtre affiche.
#[derive(Serialize, Clone, Default, Debug, PartialEq)]
pub struct Info {
    pub current: String,
    pub latest: String,
    pub available: bool,
    pub notes: String,
    /// Fichier à télécharger (installateur). Vide : on ne propose que d'ouvrir la page.
    pub url: String,
    pub page: String,
    /// Même numéro de version, mais fichier différent (correctif sans changement de numéro).
    pub rebuild: bool,
    /// Début de l'empreinte du fichier publié : sert à reconnaître cette révision précise.
    pub build: String,
}

/// Avancement du téléchargement de la mise à jour.
#[derive(Serialize, Clone, Default)]
pub struct UpdateJob {
    pub active: bool,
    pub message: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    /// Vrai quand l'installateur est lancé : l'application peut se fermer.
    pub launched: bool,
}

#[derive(Deserialize)]
struct Asset { name: String, browser_download_url: String }
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)] body: Option<String>,
    #[serde(default)] html_url: String,
    #[serde(default)] assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)] url: String,
    #[serde(default)] notes: String,
    #[serde(default)] page: String,
    /// Empreinte SHA-256 de coconoyau.exe publié : détecte un changement même si le numéro est resté le même.
    #[serde(default)] exe_sha256: String,
}

/// Empreinte SHA-256 de ce programme (calculée une seule fois, ~3 Mo lus : négligeable).
fn own_sha256() -> Option<String> {
    use sha2::{Digest, Sha256};
    static CACHE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut f = File::open(std::env::current_exe().ok()?).ok()?;
        let (mut h, mut buf) = (Sha256::new(), vec![0u8; 64 * 1024]);
        loop { let n = f.read(&mut buf).ok()?; if n == 0 { break; } h.update(&buf[..n]); }
        Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    }).clone()
}

/// (mise à jour disponible, c'est une simple révision). Un numéro plus grand suffit ; sinon, à numéro égal,
/// un fichier publié dont l'empreinte diffère du programme installé est aussi une mise à jour.
/// Un numéro publié PLUS PETIT n'est jamais proposé (jamais de retour en arrière).
pub fn decide(latest: &str, current: &str, published_sha: &str, own_sha: Option<&str>) -> (bool, bool) {
    if is_newer(latest, current) { return (true, false); }
    let same = !is_newer(current, latest) && !parse_version(latest).is_empty();
    let (p, o) = (published_sha.trim().to_lowercase(), own_sha.unwrap_or("").to_lowercase());
    let rebuild = same && p.len() == 64 && !o.is_empty() && p != o;
    (rebuild, rebuild)
}

/// « v2.6.0 » ou « 2.6 » → [2, 6, 0]. Tout ce qui n'est pas un nombre est ignoré (« 2.7.0-beta » → [2,7,0]).
pub fn parse_version(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).map_while(|p| p.parse::<u64>().ok()).collect()
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    let (mut a, mut b) = (parse_version(latest), parse_version(current));
    if a.is_empty() { return false; }
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

/// Fichier de version publié dans le dépôt (branche main) : sert quand aucune « release » GitHub n'existe.
/// Même format que la source « adresse https » : {"version","url","notes","page"}.
pub fn manifest_url(repo: &str) -> String {
    let raw = std::env::var("GITHUB_RAW").unwrap_or_else(|_| "https://raw.githubusercontent.com".into());
    format!("{}/{repo}/main/update.json", raw.trim_end_matches('/'))
}

fn github_api() -> String {
    std::env::var("GITHUB_ENDPOINT").unwrap_or_else(|_| "https://api.github.com".into()).trim_end_matches('/').to_string()
}

fn is_repo(s: &str) -> bool {
    let mut it = s.split('/');
    let ok = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    matches!((it.next(), it.next(), it.next()), (Some(a), Some(b), None) if ok(a) && ok(b))
}

/// Seules les adresses chiffrées (https) sont acceptées ; http reste permis pour la machine locale (essais).
pub fn safe_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost")
}

fn from_release(r: Release) -> Info {
    let installer = r.assets.iter()
        .find(|a| { let n = a.name.to_lowercase(); n.contains("install") && n.ends_with(".exe") })
        .map(|a| a.browser_download_url.clone()).unwrap_or_default();
    Info {
        current: CURRENT.into(), available: is_newer(&r.tag_name, CURRENT),
        latest: r.tag_name.trim_start_matches(['v', 'V']).into(),
        notes: r.body.unwrap_or_default().chars().take(1200).collect(),
        url: if safe_url(&installer) { installer } else { String::new() }, page: r.html_url,
        rebuild: false, build: String::new(),
    }
}

fn from_manifest(m: Manifest) -> Info {
    // exe_sha256 (update.json) est toujours le hash de l'installateur Windows : le comparer au hash
    // du binaire actuellement lancé n'a de sens que sous Windows. Sous Linux, le binaire local est un
    // ELF, donc son hash ne correspondra JAMAIS à celui d'un .exe Windows — même juste après une mise à
    // jour réussie. Sans ce garde-fou, le badge « révision disponible » resterait allumé en permanence
    // sur Linux. On ignore donc own_sha256() sur Linux : seule une version strictement plus récente
    // déclenche une notification.
    let own = if cfg!(target_os = "linux") { None } else { own_sha256() };
    let (available, rebuild) = decide(&m.version, CURRENT, &m.exe_sha256, own.as_deref());
    Info {
        current: CURRENT.into(), available, rebuild, build: m.exe_sha256.chars().take(8).collect(),
        latest: m.version.trim_start_matches(['v', 'V']).into(), notes: m.notes.chars().take(1200).collect(),
        // update.json pointe vers un installateur Windows (.exe) : sous Linux, le télécharger et
        // essayer de le lancer échouerait à coup sûr (fichier non reconnu comme exécutable → « Permission
        // non accordée »). On laisse donc l'adresse vide, ce qui fait afficher « ouvre la page de la
        // version » au lieu de tenter une installation en un clic vouée à l'échec.
        url: if !cfg!(target_os = "linux") && safe_url(&m.url) { m.url } else { String::new() },
        page: if safe_url(&m.page) { m.page } else { String::new() },
    }
}

/// Interroge la source. `Ok(None)` : aucune source réglée.
/// « https://github.com/auteur/depot » (adresse de la PAGE, copiée du navigateur) devient « auteur/depot ».
/// Les autres adresses (fichier de version, raw.githubusercontent.com…) restent telles quelles.
pub fn normalize_source(source: &str) -> String {
    let t = source.trim().trim_matches('"').trim_end_matches('/');
    let rest = ["https://github.com/", "http://github.com/", "https://www.github.com/", "github.com/"].iter().find_map(|p| t.strip_prefix(p));
    if let Some(rest) = rest {
        let mut it = rest.split(['/', '?', '#']);
        if let (Some(owner), Some(repo)) = (it.next(), it.next()) {
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            let candidate = format!("{owner}/{repo}");
            if is_repo(&candidate) { return candidate; }
        }
    }
    t.to_string()
}

pub fn check(hf: &Hf, source: &str) -> Result<Option<Info>, String> {
    let source = normalize_source(source);
    let source = source.as_str();
    if source.is_empty() { return Ok(None); }
    if is_repo(source) {
        // 1) la dernière « release » GitHub ; 2) à défaut (aucune release, dépôt sans release), le fichier update.json du dépôt.
        let release = hf.get(&format!("{}/repos/{source}/releases/latest", github_api()), None)
            .map_err(|e| format!("Vérification impossible : {e}"))
            .and_then(|mut res| res.body_mut().read_json::<Release>().map_err(|e| format!("Réponse illisible : {e}")));
        return match release {
            Ok(r) => Ok(Some(from_release(r))),
            Err(first) => {
                let first = if first.contains("404") {
                    format!("Aucune version trouvée pour {source} : GitHub répond « introuvable ». Le dépôt est probablement encore privé : passe-le en public (GitHub → Settings → Danger Zone → Change visibility), ou vérifie le nom dans Réglages.")
                } else { first };
                let mut res = hf.get(&manifest_url(source), None).map_err(|_| first.clone())?;
                let m: Manifest = res.body_mut().read_json().map_err(|_| first)?;
                Ok(Some(from_manifest(m)))
            }
        };
    }
    if !safe_url(source) { return Err("La source des mises à jour doit être « proprietaire/depot » ou une adresse https://".into()); }
    let mut res = hf.get(source, None).map_err(|e| format!("Vérification impossible : {e}"))?;
    let m: Manifest = res.body_mut().read_json().map_err(|e| format!("Fichier de version illisible : {e}"))?;
    Ok(Some(from_manifest(m)))
}

fn set(state: &Mutex<UpdateJob>, f: impl FnOnce(&mut UpdateJob)) { f(&mut state.lock().unwrap_or_else(|e| e.into_inner())) }

/// Nom de fichier sûr pour l'installateur téléchargé.
fn target_path(dir: &Path) -> PathBuf { dir.join("CocoNoyau-Installer-maj.exe") }

/// Télécharge l'installateur dans le dossier temporaire, puis le lance. L'ancien exe n'est jamais touché avant l'installation.
pub fn download_and_launch(hf: &Hf, url: &str, state: &Mutex<UpdateJob>) -> Result<(), String> {
    if !safe_url(url) { return Err("Adresse de téléchargement refusée (https obligatoire).".into()); }
    set(state, |s| *s = UpdateJob { active: true, message: "Téléchargement de la mise à jour…".into(), ..Default::default() });
    let result = (|| -> Result<(), String> {
        let mut res = hf.get(url, None)?;
        let total = res.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        set(state, |s| s.total = total);
        let path = target_path(&std::env::temp_dir());
        let part = path.with_extension("part");
        let mut file = File::create(&part).map_err(|e| format!("Écriture impossible : {e}"))?;
        let mut reader = res.body_mut().as_reader();
        let mut buf = vec![0u8; 128 * 1024];
        let mut head = [0u8; 2];
        let mut got = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("Téléchargement interrompu : {e}"))?;
            if n == 0 { break; }
            if got < 2 { for (i, b) in buf[..n].iter().take(2 - got as usize).enumerate() { head[got as usize + i] = *b; } }
            got += n as u64;
            file.write_all(&buf[..n]).map_err(|e| format!("Écriture impossible : {e}"))?;
            set(state, |s| s.done = got);
        }
        drop(file);
        // Garde-fous : fichier complet et vrai programme Windows (« MZ »).
        if (total > 0 && got != total) || got < 1024 || &head != b"MZ" {
            let _ = std::fs::remove_file(&part);
            return Err("Le fichier téléchargé est incomplet ou n'est pas un programme valide : mise à jour annulée.".into());
        }
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&part, &path).map_err(|e| format!("Écriture impossible : {e}"))?;
        set(state, |s| s.message = "Installation de la mise à jour…".into());
        // « --maj » : installation directe, sans fenêtre à valider ; l'installateur attend la fermeture de CocoNoyau, remplace les fichiers, puis le rouvre.
        std::process::Command::new(&path).arg("--maj").spawn().map_err(|e| format!("Impossible de lancer l'installateur : {e}"))?;
        Ok(())
    })();
    match result {
        Ok(()) => { set(state, |s| { s.active = false; s.launched = true; s.message = "Installateur lancé.".into(); }); Ok(()) }
        Err(e) => { set(state, |s| { s.active = false; s.error = Some(e.clone()); }); Err(e) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_text() {
        assert!(is_newer("2.10.0", "2.9.0"));
        assert!(is_newer("v2.6.1", "2.6.0"));
        assert!(is_newer("3", "2.9.9"));
        assert!(!is_newer("2.6.0", "2.6.0"));
        assert!(!is_newer("2.6", "2.6.0"));
        assert!(!is_newer("2.5.9", "2.6.0"));
        assert!(!is_newer("n'importe quoi", "2.6.0"));
        assert_eq!(parse_version("v2.7.0-beta"), vec![2, 7, 0]);
    }

    #[test]
    fn same_number_new_file_is_detected() {
        let a = "a".repeat(64); let b = "b".repeat(64);
        assert_eq!(decide("2.9.13", "2.9.12", "", None), (true, false));      // numéro plus grand
        assert_eq!(decide("2.9.13", "2.9.13", &a, Some(&b)), (true, true));   // même numéro, fichier différent
        assert_eq!(decide("2.9.13", "2.9.13", &a, Some(&a)), (false, false)); // identique : à jour
        assert_eq!(decide("2.9.13", "2.9.13", "", Some(&b)), (false, false)); // pas d'empreinte publiée
        assert_eq!(decide("2.9.12", "2.9.13", &a, Some(&b)), (false, false)); // jamais de retour en arrière
        assert_eq!(decide("2.9.13", "2.9.13", &a.to_uppercase(), Some(&a)), (false, false));
        assert_eq!(decide("2.9.13", "2.9.13", "pas-une-empreinte", Some(&b)), (false, false));
    }

    #[test]
    fn source_forms() {
        assert!(is_repo("coco/coconoyau") && is_repo("a-b/c_d.e"));
        assert!(!is_repo("coco") && !is_repo("a/b/c") && !is_repo("a/ b") && !is_repo("https://x.fr/a"));
        assert!(safe_url("https://x.fr/a.exe") && safe_url("http://127.0.0.1:1/a"));
        assert!(!safe_url("http://evil.fr/a.exe") && !safe_url("file:///c:/a.exe") && !safe_url("ftp://x/a"));
    }

    #[test]
    fn manifest_url_points_to_update_json_on_main() {
        assert_eq!(manifest_url("JV457/coconoyau"), "https://raw.githubusercontent.com/JV457/coconoyau/main/update.json");
    }

    // update.json pointe toujours vers un installateur Windows (.exe) : sous Linux, le proposer en
    // un clic téléchargerait un fichier inutilisable et le lancement échouerait (« Permission non
    // accordée », vu en vrai sur un poste Arch). from_manifest() doit donc renvoyer une adresse vide
    // sur Linux, pour que l'appli propose d'ouvrir la page au lieu de tenter l'installation.
    #[test]
    #[cfg(target_os = "linux")]
    fn manifest_installer_url_is_hidden_on_linux() {
        let m = Manifest {
            version: "9.9.9".into(),
            url: "https://example.com/CocoNoyau-Installer.exe".into(),
            notes: String::new(),
            page: "https://example.com/page".into(),
            exe_sha256: String::new(),
        };
        let info = from_manifest(m);
        assert_eq!(info.url, "");
        assert_eq!(info.page, "https://example.com/page"); // la page, elle, reste proposée
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn no_false_rebuild_notice_on_linux_same_version() {
        // exe_sha256 dans update.json est TOUJOURS le hash du .exe Windows, jamais celui du binaire
        // Linux en cours d'exécution. Avant ce correctif, own_sha256() (hash de l'ELF Linux) ne
        // pouvait donc jamais correspondre à exe_sha256, même juste après une mise à jour réussie :
        // decide() renvoyait alors rebuild=true pour toujours, et l'appli affichait en permanence
        // « révision disponible » sous Linux, même à jour. Ce test fixe un hash Windows factice (donc
        // garanti différent du hash du binaire de test Linux) à la même version que CURRENT, et vérifie
        // qu'aucune notification n'apparaît.
        let m = Manifest {
            version: CURRENT.into(),
            url: String::new(),
            notes: String::new(),
            page: String::new(),
            // 64 caractères hex, mais ne correspond à aucun binaire réel : simule le hash Windows.
            exe_sha256: "0".repeat(64),
        };
        let info = from_manifest(m);
        assert!(!info.available, "pas de notification quand la version publiée == version installée, sous Linux");
        assert!(!info.rebuild, "le hash Windows de update.json ne doit jamais être comparé au binaire Linux en cours d'exécution");
    }

    #[test]
    fn github_page_urls_become_owner_repo() {
        assert_eq!(normalize_source("https://github.com/JV457/coconoyau"), "JV457/coconoyau");
        assert_eq!(normalize_source(" https://github.com/JV457/coconoyau/ "), "JV457/coconoyau");
        assert_eq!(normalize_source("https://github.com/JV457/coconoyau.git"), "JV457/coconoyau");
        assert_eq!(normalize_source("github.com/JV457/coconoyau/releases"), "JV457/coconoyau");
        assert_eq!(normalize_source("JV457/coconoyau"), "JV457/coconoyau");
        assert_eq!(normalize_source("https://raw.githubusercontent.com/JV457/coconoyau/main/update.json"), "https://raw.githubusercontent.com/JV457/coconoyau/main/update.json");
    }

    #[test]
    fn release_picks_the_installer_and_refuses_unsafe_links() {
        let r = Release {
            tag_name: "v99.0.0".into(), body: Some("Nouveautés".into()), html_url: "https://github.com/a/b/releases/v99".into(),
            assets: vec![
                Asset { name: "CocoNoyau.zip".into(), browser_download_url: "https://x/CocoNoyau.zip".into() },
                Asset { name: "CocoNoyau-Installer.exe".into(), browser_download_url: "https://x/CocoNoyau-Installer.exe".into() },
            ],
        };
        let i = from_release(r);
        assert!(i.available);
        assert_eq!(i.latest, "99.0.0");
        assert_eq!(i.url, "https://x/CocoNoyau-Installer.exe");
        let m = from_manifest(Manifest { version: "0.0.1".into(), url: "http://evil.fr/a.exe".into(), notes: String::new(), page: String::new(), exe_sha256: String::new() });
        assert!(!m.available && m.url.is_empty());
    }
}
