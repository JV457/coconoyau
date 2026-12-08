//! Fenêtre native "Parcourir..." (crate rfd : Win32 sous Windows, GTK sous Linux).
#[cfg(any(windows, target_os = "linux"))]
pub fn pick(file: bool) -> Result<Option<String>, String> {
    use std::sync::Mutex;
    // Une seule fenêtre à la fois, pour ne pas bloquer tout le serveur.
    static OPEN: Mutex<()> = Mutex::new(());
    let _guard = OPEN.try_lock().map_err(|_| "Une fenêtre « Parcourir » est déjà ouverte (regarde la barre des tâches).")?;
    let dialog = rfd::FileDialog::new().set_title(if file { "Choisir un fichier" } else { "Choisir un dossier" });
    let chosen = if file { dialog.pick_file() } else { dialog.pick_folder() };
    Ok(chosen.map(|p| p.display().to_string()))
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn pick(_file: bool) -> Result<Option<String>, String> {
    Err("« Parcourir » n'existe que dans les versions Windows et Linux : colle le chemin à la main.".into())
}
