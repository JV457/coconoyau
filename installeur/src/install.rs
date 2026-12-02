//! Installation et désinstallation (Windows). Tout reste dans le compte de
//! l'utilisateur : aucun droit administrateur n'est nécessaire.
use crate::files::write_safe;
use std::path::{Path, PathBuf};
use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;

const PAYLOAD: &[u8] = include_bytes!("../assets/coconoyau.exe");
const LOADER: &[u8] = include_bytes!("../assets/WebView2Loader.dll");
const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\CocoNoyau";
const LINK: &str = "CocoNoyau.lnk";

fn known(id: &GUID) -> Result<PathBuf, String> {
    // Windows donne le vrai chemin, même si le Bureau est synchronisé par OneDrive.
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| format!("Dossier Windows introuvable : {e}"))?;
        let text = raw.to_string().map_err(|_| "Chemin Windows illisible.".to_string());
        CoTaskMemFree(Some(raw.0 as *const _));
        text.map(PathBuf::from)
    }
}

/// Le raccourci du Bureau existe-t-il déjà ? (une mise à jour garde ce choix)
pub fn desktop_link_exists() -> bool { known(&FOLDERID_Desktop).map(|d| d.join(LINK).exists()).unwrap_or(false) }

pub fn install_dir() -> Result<PathBuf, String> { Ok(known(&FOLDERID_LocalAppData)?.join("Programs").join("CocoNoyau")) }

fn shortcut(link: &Path, dir: &Path) -> Result<(), String> {
    let fail = |e: windows::core::Error| format!("Raccourci impossible : {e}");
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(fail)?;
        shell.SetPath(&HSTRING::from(dir.join("coconoyau.exe").as_os_str())).map_err(fail)?;
        // Indispensable : CocoNoyau range ses modèles et réglages dans son dossier de travail.
        shell.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(fail)?;
        shell.SetIconLocation(&HSTRING::from(dir.join("coco.ico").as_os_str()), 0).map_err(fail)?;
        shell.SetDescription(&HSTRING::from("CocoNoyau : modèles d'IA en local")).map_err(fail)?;
        let file: IPersistFile = shell.cast().map_err(fail)?;
        file.Save(&HSTRING::from(link.as_os_str()), true).map_err(fail)
    }
}

fn register(dir: &Path) -> Result<(), String> {
    let uninstall = format!("\"{}\" --uninstall", dir.join("desinstaller.exe").display());
    let values = [
        ("DisplayName", "CocoNoyau".to_string()),
        ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
        ("DisplayIcon", dir.join("coco.ico").display().to_string()),
        ("InstallLocation", dir.display().to_string()),
        ("UninstallString", uninstall),
    ];
    for (name, value) in values {
        let wide: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
        let status = unsafe {
            RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), &HSTRING::from(name), REG_SZ.0, Some(wide.as_ptr().cast()), (wide.len() * 2) as u32)
        };
        if status.is_err() { return Err("Impossible d'ajouter CocoNoyau à la liste des applications.".into()); }
    }
    Ok(())
}

fn with_com<T>(work: impl FnOnce() -> T) -> T {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let out = work();
        if init.is_ok() { CoUninitialize(); }
        out
    }
}

/// `progress` reçoit l'avancement réel (0 à 1) et l'étape en cours.
pub fn install(desktop: bool, icon: &[u8], music: Option<&Path>, mut progress: impl FnMut(f32, &str)) -> Result<(), String> {
    let dir = install_dir()?;
    progress(0.02, "Préparation du dossier…");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Impossible de créer le dossier : {e}"))?;
    // Petit fichier de Microsoft qui permet à l'application d'utiliser WebView2.
    write_safe(&dir.join("WebView2Loader.dll"), LOADER, |_| progress(0.04, "Préparation de l'affichage…"))?;
    write_safe(&dir.join("coconoyau.exe"), PAYLOAD, |k| progress(0.05 + 0.55 * k, "Copie de CocoNoyau…"))?;
    // La musique de démarrage de CocoNoyau (MP3 uniquement).
    if let Some(source) = music.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mp3"))) {
        let bytes = std::fs::read(source).map_err(|e| format!("Lecture de la musique impossible : {e}"))?;
        write_safe(&dir.join("musique.mp3"), &bytes, |_| progress(0.62, "Copie de la musique…"))?;
    }
    write_safe(&dir.join("coco.ico"), icon, |_| progress(0.64, "Dessin de l'icône…"))?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninstaller = dir.join("desinstaller.exe");
    if me != uninstaller {
        let bytes = std::fs::read(&me).map_err(|e| format!("Lecture de l'installateur impossible : {e}"))?;
        write_safe(&uninstaller, &bytes, |k| progress(0.66 + 0.2 * k, "Préparation de la désinstallation…"))?;
    }
    progress(0.9, "Création des raccourcis…");
    with_com(|| -> Result<(), String> {
        shortcut(&known(&FOLDERID_Programs)?.join(LINK), &dir)?;
        if desktop { shortcut(&known(&FOLDERID_Desktop)?.join(LINK), &dir)?; }
        Ok(())
    })?;
    register(&dir)?;
    progress(1.0, "CocoNoyau est installé.");
    Ok(())
}

/// Ne supprime que ce que l'installateur a créé : modèles, images et réglages restent.
pub fn uninstall() -> Result<PathBuf, String> {
    let dir = install_dir()?;
    let remove = |p: PathBuf| match std::fs::remove_file(&p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Ferme CocoNoyau puis réessaie. ({e})")),
        _ => Ok(()),
    };
    // En premier : si CocoNoyau est ouvert, on s'arrête avant d'avoir touché au reste.
    remove(dir.join("coconoyau.exe"))?;
    remove(dir.join("coco.ico"))?;
    remove(dir.join("WebView2Loader.dll"))?;
    remove(dir.join("musique.mp3"))?;
    // L'ancien désinstalleur peut mettre un instant à se fermer.
    for _ in 0..20 {
        if remove(dir.join("desinstaller.exe")).is_ok() { break; }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    remove(known(&FOLDERID_Programs)?.join(LINK))?;
    remove(known(&FOLDERID_Desktop)?.join(LINK))?;
    unsafe { let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(HSTRING::from(UNINSTALL_KEY).as_ptr())); }
    let _ = std::fs::remove_dir(&dir); // seulement s'il est vide
    Ok(dir)
}
