//! Voix : lecture des réponses à voix haute et dictée au micro, sans rien envoyer sur Internet.
//!
//! - Lecture : espeak-ng (ou spd-say) sous Linux, la voix du système (System.Speech) sous Windows.
//! - Dictée : enregistrement du micro (parecord / ffmpeg / arecord), puis transcription par
//!   whisper.cpp (`whisper-cli`) dans ./engines/whisper/ avec un modèle « .bin » à côté.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

static SPEAKING: Mutex<Option<Child>> = Mutex::new(None);
static RECORDING: Mutex<Option<(Child, PathBuf)>> = Mutex::new(None);

/// Texte lisible à voix haute : sans blocs de code, sans symboles Markdown, sans adresses web.
pub fn speakable(text: &str) -> String {
    let mut out = String::new();
    for (i, piece) in text.split("```").enumerate() {
        if i % 2 == 1 { out.push_str(" Bloc de code. "); continue; }
        out.push_str(piece);
    }
    let mut cleaned = String::new();
    for word in out.split_whitespace() {
        if word.starts_with("http://") || word.starts_with("https://") { cleaned.push_str("lien "); continue; }
        let w: String = word.chars().filter(|c| !matches!(c, '*' | '`' | '#' | '_' | '|' | '~' | '>')).collect();
        if !w.is_empty() { cleaned.push_str(&w); cleaned.push(' '); }
    }
    cleaned.trim().chars().take(6000).collect()
}

/// Code de langue pour la synthèse : « fr », « en »… (2 lettres, sinon français).
fn lang_code(lang: &str) -> String {
    let l: String = lang.chars().take(2).collect::<String>().to_lowercase();
    if l.len() == 2 && l.chars().all(|c| c.is_ascii_lowercase()) { l } else { "fr".into() }
}

pub fn stop_speaking() {
    if let Some(mut c) = SPEAKING.lock().unwrap_or_else(|e| e.into_inner()).take() { let _ = c.kill(); let _ = c.wait(); }
}

pub fn is_speaking() -> bool {
    let mut g = SPEAKING.lock().unwrap_or_else(|e| e.into_inner());
    match g.as_mut().map(|c| c.try_wait()) {
        Some(Ok(None)) => true,
        Some(_) => { *g = None; false }
        None => false,
    }
}

fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()))
}

/// Lit `text` à voix haute (remplace la lecture en cours).
pub fn speak(text: &str, lang: &str) -> Result<(), String> {
    let text = speakable(text);
    if text.is_empty() { return Err("Rien à lire.".into()); }
    stop_speaking();
    let lang = lang_code(lang);
    let mut child = if cfg!(windows) {
        Command::new("powershell").args(["-NoProfile", "-Command",
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.Speak([Console]::In.ReadToEnd())"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("Voix indisponible : {e}"))?
    } else if let Some(p) = which("espeak-ng").or_else(|| which("espeak")) {
        Command::new(p).args(["-v", &lang, "-s", "165", "--stdin"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("Voix indisponible : {e}"))?
    } else {
        return Err("Aucune voix installée. Sous Arch : sudo pacman -S espeak-ng".into());
    };
    if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(text.as_bytes()); }
    *SPEAKING.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);
    Ok(())
}

// ---------------------------------------------------------------- dictée

fn whisper_dir() -> PathBuf { PathBuf::from("./engines/whisper") }

/// (programme, modèle) de reconnaissance vocale, s'ils sont installés.
pub fn whisper() -> Option<(PathBuf, PathBuf)> {
    let dir = whisper_dir();
    let exe = ["whisper-cli", "main"].iter().map(|n| dir.join(n)).find(|p| p.is_file())
        .or_else(|| which("whisper-cli")).or_else(|| which("whisper-cpp"))?;
    let model = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "bin") && std::fs::metadata(p).is_ok_and(|m| m.len() > 10_000_000))
        .min_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX))?;
    Some((exe, model))
}

/// Démarre l'enregistrement du micro (WAV 16 kHz mono, le format attendu par whisper).
pub fn record_start() -> Result<(), String> {
    if whisper().is_none() {
        return Err("La dictée n'est pas installée : il manque whisper.cpp et son modèle dans engines/whisper (voir le LISEZMOI).".into());
    }
    let mut g = RECORDING.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_some() { return Err("L'enregistrement est déjà en cours.".into()); }
    let file = std::env::temp_dir().join(format!("coco-dictee-{}.wav", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let f = file.to_string_lossy().into_owned();
    let child = if let Some(p) = which("parecord") {
        Command::new(p).args(["--file-format=wav", "--rate=16000", "--channels=1", &f]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    } else if let Some(p) = which("ffmpeg") {
        Command::new(p).args(["-loglevel", "quiet", "-f", "pulse", "-i", "default", "-ar", "16000", "-ac", "1", "-y", &f]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    } else if let Some(p) = which("arecord") {
        Command::new(p).args(["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", &f]).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
    } else {
        return Err("Aucun outil d'enregistrement (parecord, ffmpeg ou arecord) : installe pulseaudio-utils ou alsa-utils.".into());
    }.map_err(|e| format!("Micro indisponible : {e}"))?;
    *g = Some((child, file));
    Ok(())
}

/// Arrête l'enregistrement et renvoie le texte dicté.
pub fn record_stop(lang: &str) -> Result<String, String> {
    let (mut child, file) = RECORDING.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or("Aucun enregistrement en cours.")?;
    #[cfg(unix)]
    unsafe { libc::kill(child.id() as i32, libc::SIGINT); } // SIGINT : l'outil termine proprement l'en-tête du fichier WAV
    #[cfg(not(unix))]
    let _ = child.kill();
    let _ = child.wait();
    let text = transcribe(&file, lang);
    let _ = std::fs::remove_file(&file);
    text
}

pub fn transcribe(wav: &Path, lang: &str) -> Result<String, String> {
    let (exe, model) = whisper().ok_or("whisper.cpp n'est pas installé.")?;
    let meta = std::fs::metadata(wav).map_err(|_| "Aucun son enregistré : le micro est-il branché et autorisé ?")?;
    if meta.len() < 4000 { return Err("Aucun son enregistré : le micro est-il branché et autorisé ?".into()); }
    let l = lang_code(lang);
    let out = Command::new(&exe)
        .args(["-m", &model.to_string_lossy(), "-f", &wav.to_string_lossy(), "-l", &l, "-nt", "-np", "-t", "4"])
        .stdin(Stdio::null()).output().map_err(|e| format!("Transcription impossible : {e}"))?;
    if !out.status.success() { return Err("La transcription a échoué.".into()); }
    Ok(clean_transcript(&String::from_utf8_lossy(&out.stdout)))
}

/// Retire les marqueurs de whisper ([BLANK_AUDIO], [Musique]…) et les espaces en trop.
pub fn clean_transcript(raw: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in raw.chars() {
        match c { '[' | '(' => depth += 1, ']' | ')' => depth = (depth - 1).max(0), _ if depth == 0 => out.push(c), _ => {} }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_text_has_no_code_markdown_or_links() {
        let t = speakable("# Titre\nVoici **du gras** et `du code`.\n```python\nprint(1)\n```\nVoir https://exemple.com/x maintenant.");
        assert!(!t.contains("print") && !t.contains("```") && !t.contains("**") && !t.contains('#') && !t.contains("exemple.com"));
        assert!(t.contains("Bloc de code") && t.contains("lien") && t.contains("Titre") && t.contains("du gras"));
        assert_eq!(speakable("   "), "");
    }

    #[test]
    fn language_codes_fall_back_to_french() {
        assert_eq!(lang_code("fr-FR"), "fr");
        assert_eq!(lang_code("EN"), "en");
        assert_eq!(lang_code(""), "fr");
        assert_eq!(lang_code("x; rm -rf"), "fr", "rien d'autre que deux lettres ne passe à la commande");
    }

    #[test]
    fn transcript_markers_are_removed() {
        assert_eq!(clean_transcript(" [BLANK_AUDIO]\n Bonjour   le monde (musique) \n"), "Bonjour le monde");
        assert_eq!(clean_transcript("[Musique]"), "");
    }

    #[test]
    fn dictation_refuses_clearly_when_nothing_was_recorded() {
        let e = transcribe(Path::new("/chemin/qui/n/existe/pas.wav"), "fr").unwrap_err();
        assert!(!e.is_empty());
        assert!(record_stop("fr").is_err(), "pas d'enregistrement en cours");
    }
}
