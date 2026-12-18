//! Lance la compression (double compression Q2_K, 3 bits Q3_K, 4 bits Q4_K/Q4_0) ou le test
//! de streaming en arrière-plan, avec suivi de progression, annulation propre et temps restant.
//!
//! Stratégie intelligente :
//! - Modèles texte (.gguf) : utilise `llama-quantize --allow-requantize --leave-output-tensor`
//!   (fourni avec llama.cpp) qui sait compresser MÊME les modèles déjà quantifiés (Q8_0, Q4_K_M…)
//!   tout en préservant les tenseurs critiques (output/embeddings) pour garder la compréhension.
//!   Repli automatique sur le compresseur Rust pur (`Q2_K` ou `Q4_0`) si `llama-quantize` est absent.
//! - Modèles image/diffusion (.gguf, .safetensors) : utilise `sd-cli -M convert --type …`
//!   (fourni avec stable-diffusion.cpp) pour produire un vrai `.gguf` compressé lisible par `sd-cli`.
use crate::compat::DISK_RESERVE;
use crate::hardware::{disk_for, process_memory};
use crate::memory_compressor::{self as mc, Format};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Default)]
pub struct State {
    pub active: bool,
    pub model: String,
    /// "double", "q3k", "q4", "ternary" ou "stream"
    pub mode: String,
    pub percent: f64,
    pub eta_secs: Option<f64>,
    pub message: String,
    pub result: Option<Value>,
}

#[derive(Clone, Default)]
pub struct EngineTools {
    pub llama_exe: String,
    pub sd_exe: String,
    pub is_image: bool,
    pub threads: usize,
}

#[derive(Default)]
pub struct Compressor {
    pub state: Mutex<State>,
    cancel: AtomicBool,
}

/// Trouve `llama-quantize` (ou `.exe` sous Windows) dans le même dossier que `llama-server`.
pub fn find_llama_quantize(llama_exe: &str) -> Option<PathBuf> {
    if llama_exe.trim().is_empty() { return None; }
    let dir = Path::new(llama_exe).parent()?;
    let bin = if cfg!(windows) { "llama-quantize.exe" } else { "llama-quantize" };
    let cand = dir.join(bin);
    cand.is_file().then_some(cand)
}

/// Extrait `(courant, total, libellé)` d'une ligne de progression de `llama-quantize` ou `sd-cli`,
/// ex. `[  12/ 291] blk.0.attn_q.weight ...` ou `|####   | 1072/1130 -  36.17MB/s`.
pub fn parse_quant_progress(line: &str) -> Option<(u64, u64, String)> {
    // Nettoie les éventuelles séquences ANSI (ex. \x1b[K).
    let clean: String = {
        let mut s = String::with_capacity(line.len());
        let mut it = line.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\x1b' {
                if it.peek() == Some(&'[') {
                    it.next();
                    while let Some(&n) = it.peek() {
                        it.next();
                        if n.is_ascii_alphabetic() { break; }
                    }
                }
            } else {
                s.push(c);
            }
        }
        s
    };
    let line = clean.trim();

    // Format 1 : llama-quantize -> "[  12/ 291] blk.0.attn_q.weight ..."
    if let Some(open) = line.find('[') {
        if let Some(rel_close) = line[open + 1..].find(']') {
            let inside = &line[open + 1..open + 1 + rel_close];
            if let Some((a, b)) = inside.split_once('/') {
                if let (Ok(cur), Ok(tot)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                    if tot > 0 && cur <= tot {
                        let rest = line[open + 1 + rel_close + 1..].trim();
                        let label = rest.split_whitespace().next().unwrap_or("").to_string();
                        return Some((cur, tot, label));
                    }
                }
            }
        }
    }

    // Format 2 : sd-cli -M convert -> "|####   | 1072/1130 -  36.17MB/s"
    if let Some((_, after_bar)) = line.rsplit_once('|') {
        let after_bar = after_bar.trim();
        let (frac, tail) = match after_bar.split_once(" - ") {
            Some((l, r)) => (l.trim(), r.trim()),
            None => (after_bar.split_whitespace().next().unwrap_or(""), ""),
        };
        if let Some((a, b)) = frac.split_once('/') {
            if let (Ok(cur), Ok(tot)) = (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
                if tot > 0 && cur <= tot {
                    let label = if tail.is_empty() {
                        format!("tenseur {cur}/{tot}")
                    } else {
                        format!("tenseur {cur}/{tot} · {tail}")
                    };
                    return Some((cur, tot, label));
                }
            }
        }
    }
    None
}

/// Lit un flux en découpant sur `\r` ET `\n` : indispensable pour les barres de progression
/// qui se mettent à jour sur la même ligne avec `\r` (comme `sd-cli -M convert`).
fn read_progress_stream<R: Read>(mut reader: R, mut on_chunk: impl FnMut(String)) {
    let mut buf = [0u8; 1024];
    let mut acc = Vec::<u8>::new();
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\r' || b == b'\n' {
                        if !acc.is_empty() {
                            let s = String::from_utf8_lossy(&acc).into_owned();
                            acc.clear();
                            on_chunk(s);
                        }
                    } else if acc.len() < 4096 {
                        acc.push(b);
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !acc.is_empty() {
        on_chunk(String::from_utf8_lossy(&acc).into_owned());
    }
}

fn fmt_size_short(bytes: u64) -> String {
    const GB: f64 = 1_073_741_824.0;
    const MB: f64 = 1_048_576.0;
    if bytes as f64 >= GB { format!("{:.2} Go", bytes as f64 / GB) }
    else { format!("{:.0} Mo", bytes as f64 / MB) }
}

fn hidden_cmd(exe: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Exécute un compresseur externe (`llama-quantize` ou `sd-cli -M convert`) avec fichier `.part`,
/// suivi de progression en direct et annulation propre.
fn run_external_quant(
    exe: &Path,
    args: &[String],
    src: &Path,
    output: &Path,
    part: &Path,
    est_bytes: u64,
    engine_label: &str,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f64, Option<f64>, String),
) -> Result<Value, String> {
    let start = Instant::now();
    let input_bytes = fs::metadata(src).map_err(|e| format!("Lecture impossible : {e}"))?.len();
    let _ = fs::remove_file(part);

    let mut child = hidden_cmd(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Impossible de lancer {engine_label} : {e}"))?;

    // Lit stderr et stdout en découpant sur \r ET \n pour capter en direct les barres de `sd-cli` et `llama-quantize`.
    let shared_progress = Arc::new(Mutex::new((0.0f64, String::new(), Vec::<String>::new())));
    let mut readers = Vec::new();
    if let Some(stderr) = child.stderr.take() {
        let sp = shared_progress.clone();
        readers.push(std::thread::spawn(move || {
            read_progress_stream(stderr, |line| {
                let mut g = sp.lock().unwrap();
                if let Some((cur, tot, label)) = parse_quant_progress(&line) {
                    g.0 = (cur as f64 / tot as f64 * 100.0).clamp(0.0, 99.5);
                    if !label.is_empty() { g.1 = label; }
                }
                if g.2.len() >= 25 { g.2.remove(0); }
                g.2.push(line);
            });
        }));
    }
    if let Some(stdout) = child.stdout.take() {
        let sp = shared_progress.clone();
        readers.push(std::thread::spawn(move || {
            read_progress_stream(stdout, |line| {
                let mut g = sp.lock().unwrap();
                if let Some((cur, tot, label)) = parse_quant_progress(&line) {
                    g.0 = (cur as f64 / tot as f64 * 100.0).clamp(0.0, 99.5);
                    if !label.is_empty() { g.1 = label; }
                }
                if g.2.len() >= 25 { g.2.remove(0); }
                g.2.push(line);
            });
        }));
    }

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            for r in readers { let _ = r.join(); }
            let _ = fs::remove_file(part);
            return Err("Compression annulée.".into());
        }
        let (mut pct, mut msg) = {
            let g = shared_progress.lock().unwrap();
            (g.0, g.1.clone())
        };
        let written = fs::metadata(part).map_or(0, |m| m.len());
        let elapsed = start.elapsed().as_secs_f64();

        // Secours si le moteur tamponne sa sortie : on suit l'avancement réel via la taille du fichier .part sur le disque.
        if pct <= 0.1 && written > 0 && est_bytes > 0 {
            pct = (written as f64 / est_bytes as f64 * 100.0).clamp(1.0, 95.0);
        }
        if msg.is_empty() {
            if written > 0 {
                let speed = if elapsed > 0.5 { format!(" · {:.1} Mo/s", written as f64 / 1_048_576.0 / elapsed) } else { String::new() };
                msg = format!("{} écrits{}", fmt_size_short(written), speed);
            } else {
                msg = "Initialisation du moteur…".into();
            }
        } else if written > 0 {
            msg = format!("{msg} · {} écrits", fmt_size_short(written));
        }

        let eta = (pct > 2.0 && pct < 99.5).then(|| elapsed * (100.0 - pct) / pct);
        on_progress(pct, eta, msg);

        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(e) => {
                let _ = child.kill();
                let _ = fs::remove_file(part);
                return Err(format!("Erreur pendant la compression : {e}"));
            }
        }
    };
    for r in readers { let _ = r.join(); }

    if !status.success() {
        let _ = fs::remove_file(part);
        let tail = shared_progress.lock().unwrap().2.iter().rev().take(4).cloned().collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(if tail.is_empty() {
            format!("{engine_label} a échoué (code {}).", status.code().unwrap_or(-1))
        } else {
            format!("{engine_label} a refusé ce modèle : {tail}")
        });
    }

    let output_bytes = fs::metadata(part).map_err(|_| "Fichier compressé introuvable après conversion.".to_string())?.len();
    if output_bytes < 1024 {
        let _ = fs::remove_file(part);
        return Err("Le fichier compressé généré est vide : compression annulée.".into());
    }
    fs::rename(part, output).map_err(|e| {
        let _ = fs::remove_file(part);
        format!("Finalisation impossible : {e}")
    })?;

    Ok(json!({
        "output": output.display().to_string(),
        "input_bytes": input_bytes,
        "output_bytes": output_bytes,
        "seconds": start.elapsed().as_secs_f64(),
        "engine": engine_label,
    }))
}

enum JobKind {
    External {
        exe: PathBuf,
        args: Vec<String>,
        src: PathBuf,
        output: PathBuf,
        part: PathBuf,
        est_bytes: u64,
        engine_label: String,
    },
    Rust(mc::Plan),
    Stream(PathBuf),
}

impl Compressor {
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    pub fn start(self: &Arc<Self>, path: PathBuf, model: String, mode: &str, tools: EngineTools) -> Result<(), String> {
        let stem = path.file_stem().and_then(|s| s.to_str()).ok_or("Nom de fichier invalide.")?;
        if stem.contains("-of-") {
            return Err("Les modèles en plusieurs parties ne sont pas pris en charge ici.".into());
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let parent = path.parent().ok_or("Chemin invalide.")?;
        let free = disk_for(parent).ok_or("Espace libre illisible.")?.free;
        let src_bytes = fs::metadata(&path).map_err(|e| format!("Lecture impossible : {e}"))?.len();

        let job = match mode {
            "stream" => {
                if ext != "gguf" && ext != "mcz" {
                    return Err("Le test couche par couche fonctionne uniquement sur les fichiers .gguf ou .mcz.".into());
                }
                JobKind::Stream(path.clone())
            }
            "double" | "q3k" | "q4" => {
                // Suffixe et types GGML cibles (100 % lisibles par llama.cpp et stable-diffusion.cpp).
                let (suffix, llama_type, sd_type, rust_fmt, est_ratio) = match mode {
                    "double" => ("CN-Q2_K", "Q2_K", "q2_K", Some(Format::Q2K), 0.65),
                    "q3k" => ("CN-Q3_K_S", "Q3_K_S", "q3_K", None, 0.80),
                    "q4" => ("CN-Q4_K_M", "Q4_K_M", "q4_K", Some(Format::Q4), 0.95),
                    _ => unreachable!(),
                };
                let output = path.with_file_name(format!("{stem}-{suffix}.gguf"));
                if output.exists() {
                    return Err(format!("Le fichier compressé « {} » existe déjà.", output.file_name().unwrap_or_default().to_string_lossy()));
                }
                let mut part_os = output.as_os_str().to_owned();
                part_os.push(".part");
                let part = PathBuf::from(part_os);

                let sd_exe = (!tools.sd_exe.trim().is_empty() && Path::new(&tools.sd_exe).is_file())
                    .then(|| PathBuf::from(&tools.sd_exe));
                let llama_q = find_llama_quantize(&tools.llama_exe);

                if (tools.is_image || ext == "safetensors" || ext == "ckpt") && sd_exe.is_some() {
                    let need = (src_bytes as f64 * est_ratio) as u64;
                    if need.saturating_add(DISK_RESERVE) > free {
                        return Err("Espace disque insuffisant pour la version compressée.".into());
                    }
                    let exe = sd_exe.unwrap();
                    let args = vec![
                        "-M".into(), "convert".into(),
                        "-m".into(), path.display().to_string(),
                        "-o".into(), part.display().to_string(),
                        "--type".into(), sd_type.into(),
                    ];
                    JobKind::External { exe, args, src: path, output, part, est_bytes: need, engine_label: format!("sd-cli ({sd_type})") }
                } else if ext == "gguf" && llama_q.is_some() {
                    let need = (src_bytes as f64 * est_ratio) as u64;
                    if need.saturating_add(DISK_RESERVE) > free {
                        return Err("Espace disque insuffisant pour la version compressée.".into());
                    }
                    let exe = llama_q.unwrap();
                    let threads = tools.threads.max(1).to_string();
                    // --allow-requantize : permet de re-compresser un modèle déjà quantifié (Q8_0, Q4_K_M…).
                    // --leave-output-tensor : garde output.weight intact pour préserver l'intelligence du modèle.
                    // --max-buffer-size 512 : limite la RAM pendant la conversion.
                    let args = vec![
                        "--allow-requantize".into(),
                        "--leave-output-tensor".into(),
                        "--max-buffer-size".into(), "512".into(),
                        path.display().to_string(),
                        part.display().to_string(),
                        llama_type.into(),
                        threads,
                    ];
                    JobKind::External { exe, args, src: path, output, part, est_bytes: need, engine_label: format!("llama-quantize ({llama_type})") }
                } else if ext == "gguf" {
                    let fmt = rust_fmt.ok_or("Le mode 3 bits (Q3_K_S) nécessite le moteur llama.cpp installé (Réglages → Fichiers et moteurs).")?;
                    let plan = mc::plan(&path, fmt)?;
                    if plan.output.exists() { return Err("Le fichier compressé existe déjà.".into()); }
                    if plan.output_bytes.saturating_add(DISK_RESERVE) > free {
                        return Err("Espace disque insuffisant pour la version compressée.".into());
                    }
                    JobKind::Rust(plan)
                } else {
                    return Err("Pour compresser un modèle .safetensors, installe d'abord les moteurs dans Réglages → Fichiers et moteurs.".into());
                }
            }
            "ternary" => {
                let plan = mc::plan(&path, Format::Ternary)?;
                if plan.output.exists() { return Err("Le fichier compressé existe déjà.".into()); }
                if plan.output_bytes.saturating_add(DISK_RESERVE) > free {
                    return Err("Espace disque insuffisant pour la version compressée.".into());
                }
                JobKind::Rust(plan)
            }
            _ => return Err("Mode de compression inconnu.".into()),
        };

        {
            let mut s = self.state.lock().unwrap();
            if s.active { return Err("Une compression est déjà en cours.".into()); }
            *s = State { active: true, model, mode: mode.into(), message: "Préparation…".into(), ..State::default() };
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let pid = std::process::id();
            let before = process_memory(pid).unwrap_or(0);
            let (mut peak, mut last) = (before, Instant::now());
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &job {
                JobKind::External { exe, args, src, output, part, est_bytes, engine_label } => {
                    run_external_quant(exe, args, src, output, part, *est_bytes, engine_label, &me.cancel, |pct, eta, msg| {
                        peak = peak.max(process_memory(pid).unwrap_or(0));
                        let mut s = me.state.lock().unwrap();
                        s.percent = pct;
                        s.eta_secs = eta;
                        s.message = msg;
                    })
                }
                JobKind::Rust(p) => {
                    let progress = |done: u64, total: u64, name: &str| {
                        let finished = done >= total;
                        if last.elapsed().as_millis() < 300 && !finished { return; }
                        last = Instant::now();
                        peak = peak.max(process_memory(pid).unwrap_or(0));
                        let mut s = me.state.lock().unwrap();
                        s.percent = 100.0 * done as f64 / total.max(1) as f64;
                        s.eta_secs = (done > 0).then(|| started.elapsed().as_secs_f64() * (total - done) as f64 / done as f64);
                        s.message = name.to_string();
                    };
                    mc::convert(p, &me.cancel, progress).map(|r| json!(r))
                }
                JobKind::Stream(src) => {
                    let progress = |done: u64, total: u64, name: &str| {
                        let finished = done >= total;
                        if last.elapsed().as_millis() < 300 && !finished { return; }
                        last = Instant::now();
                        peak = peak.max(process_memory(pid).unwrap_or(0));
                        let mut s = me.state.lock().unwrap();
                        s.percent = 100.0 * done as f64 / total.max(1) as f64;
                        s.eta_secs = (done > 0).then(|| started.elapsed().as_secs_f64() * (total - done) as f64 / done as f64);
                        s.message = name.to_string();
                    };
                    mc::stream_layers(src, &me.cancel, progress).map(|r| json!(r))
                }
            })).unwrap_or_else(|_| Err("Erreur interne pendant le travail.".into()));

            let mut s = me.state.lock().unwrap();
            s.active = false;
            s.eta_secs = None;
            match outcome {
                Ok(mut report) => {
                    report["ram_increase"] = json!(peak.saturating_sub(before));
                    s.percent = 100.0;
                    s.message = "Terminé ✔".into();
                    s.result = Some(report);
                }
                Err(e) => s.message = e,
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_llama_quantize_and_sd_cli_progress_lines() {
        assert_eq!(
            parse_quant_progress("[  12/ 291] blk.0.attn_q.weight - [4096, 4096, 1, 1]"),
            Some((12, 291, "blk.0.attn_q.weight".into()))
        );
        assert_eq!(
            parse_quant_progress("  |################################################  | 1072/1130 -  36.17MB/s\x1b[K"),
            Some((1072, 1130, "tenseur 1072/1130 · 36.17MB/s".into()))
        );
        assert_eq!(parse_quant_progress("llama_model_quantize: done"), None);

        // Vérifie le découpage sur \r ET \n (format sd-cli).
        let sample = b"init\n\r  |#   | 1/10 - 10MB/s\r  |#####| 5/10 - 20MB/s\r\n";
        let mut seen = Vec::new();
        read_progress_stream(&sample[..], |s| {
            if let Some((c, t, _)) = parse_quant_progress(&s) { seen.push((c, t)); }
        });
        assert_eq!(seen, vec![(1, 10), (5, 10)]);
    }
}
