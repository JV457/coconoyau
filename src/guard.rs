//! Garde-fou mémoire : si le moteur d'IA avale presque toute la RAM, on le ralentit ×5.
//!
//! Comment : le moteur est mis en pause puis relancé en boucle (50 ms de travail, 200 ms de pause).
//! Il travaille donc 1 fois sur 5 : 5 fois plus lent, mais le PC garde de la place pour respirer.
//! Attention : ralentir ne rend PAS la RAM déjà prise ; pour la rendre, il faut « Libérer la RAM »
//! ou choisir un mode plus économe pour ce modèle.

/// Le moteur travaille ce temps-là…
pub const RUN_MS: u64 = 50;
/// …puis dort ce temps-là : 50 / (50 + 200) = 1/5 de la vitesse.
pub const PAUSE_MS: u64 = 200;

/// Décide s'il faut ralentir. `engine` = RAM du moteur, `total` = RAM du PC, `available` = RAM encore libre.
/// Deux seuils différents (entrée / sortie) évitent que le ralentissement clignote sans arrêt.
pub fn decide(slowed: bool, engine: u64, total: u64, available: u64) -> bool {
    if total == 0 { return false; }
    let share = engine as f64 / total as f64; // part de la RAM du PC prise par le moteur
    let free = available as f64 / total as f64; // part de RAM encore libre
    if slowed {
        // On reste lent tant que la situation n'est pas vraiment redevenue calme.
        free < 0.12 && share > 0.20
    } else {
        // On ralentit si le moteur prend presque tout, ou si le PC n'a presque plus rien ET que c'est lui le gros mangeur.
        share > 0.85 || (free < 0.07 && share > 0.30)
    }
}

/// Plafond choisi par l'utilisateur (`cap` en octets, 0 = pas de plafond) : vrai si le moteur le dépasse.
/// Une fois ralenti, on ne se détend qu'en dessous de 95 % du plafond (évite le clignotement).
pub fn over_cap(slowed: bool, engine: u64, cap: u64) -> bool {
    if cap == 0 { return false; }
    let limit = if slowed { cap as f64 * 0.95 } else { cap as f64 };
    engine as f64 > limit
}

/// Met le processus en pause (`stop = true`) ou le reprend (`stop = false`).
#[cfg(unix)]
pub fn set_paused(pid: u32, stop: bool) {
    unsafe { libc::kill(pid as i32, if stop { libc::SIGSTOP } else { libc::SIGCONT }); }
}

#[cfg(windows)]
pub fn set_paused(pid: u32, stop: bool) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
    #[link(name = "ntdll")]
    extern "system" {
        fn NtSuspendProcess(handle: HANDLE) -> i32;
        fn NtResumeProcess(handle: HANDLE) -> i32;
    }
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) {
            if stop { NtSuspendProcess(h); } else { NtResumeProcess(h); }
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = 1 << 30;

    #[test]
    fn user_cap_slows_only_above_the_limit() {
        assert!(!over_cap(false, 9 * G, 0)); // 0 = pas de plafond
        assert!(!over_cap(false, 4 * G, 4 * G));
        assert!(over_cap(false, 5 * G, 4 * G));
        assert!(over_cap(true, 4_200_000_000, 4 * G)); // reste ralenti près du plafond
        assert!(!over_cap(true, 3 * G, 4 * G));
    }
    #[test]
    fn normal_use_is_never_slowed() {
        assert!(!decide(false, 4 * G, 16 * G, 8 * G));
        assert!(!decide(false, 0, 0, 0));
    }

    #[test]
    fn slows_when_engine_eats_everything() {
        assert!(decide(false, 14 * G, 16 * G, 1 * G)); // 87 % de la RAM
        assert!(decide(false, 6 * G, 16 * G, G / 2)); // PC à bout de RAM et c'est le moteur
        assert!(!decide(false, G, 16 * G, G / 2)); // PC à bout de RAM mais ce n'est pas le moteur
    }

    #[test]
    fn does_not_flicker() {
        // Déjà ralenti : un léger mieux ne suffit pas à repartir à pleine vitesse.
        assert!(decide(true, 6 * G, 16 * G, 1 * G)); // 6 % libre
        assert!(decide(true, 6 * G, 16 * G, G + G / 2)); // 9 % libre : on reste lent
        assert!(!decide(true, 6 * G, 16 * G, 3 * G)); // 19 % libre : on repart
        assert!(!decide(true, 2 * G, 16 * G, G / 2)); // le moteur a rendu sa RAM
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn really_pauses_and_resumes_a_process() {
        let mut child = std::process::Command::new("sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        let state = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap()
            .rsplit(')').next().unwrap().trim().chars().next().unwrap();
        let pid = child.id();
        set_paused(pid, true);
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!(state(pid), 'T', "le processus doit être en pause");
        set_paused(pid, false);
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_ne!(state(pid), 'T', "le processus doit être repris");
        let _ = child.kill();
        let _ = child.wait();
    }
}
