//! Lance la compression ou le test de streaming en arrière-plan, avec temps restant.
use crate::compat::DISK_RESERVE;
use crate::hardware::{disk_for, process_memory};
use crate::memory_compressor::{self as mc, Format};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Serialize, Clone, Default)]
pub struct State {
    pub active: bool,
    pub model: String,
    /// "q4", "ternary" ou "stream"
    pub mode: String,
    pub percent: f64,
    pub eta_secs: Option<f64>,
    pub message: String,
    pub result: Option<Value>,
}

#[derive(Default)]
pub struct Compressor {
    pub state: Mutex<State>,
    cancel: AtomicBool,
}

impl Compressor {
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    pub fn start(self: &Arc<Self>, path: PathBuf, model: String, mode: &str) -> Result<(), String> {
        let format = match mode { "q4" => Some(Format::Q4), "ternary" => Some(Format::Ternary), "stream" => None, _ => return Err("Mode inconnu.".into()) };
        let plan = match format {
            Some(f) => {
                let plan = mc::plan(&path, f)?;
                if plan.output.exists() { return Err("Le fichier compressé existe déjà.".into()); }
                let free = disk_for(path.parent().ok_or("Chemin invalide.")?).ok_or("Espace libre illisible.")?.free;
                if plan.output_bytes.saturating_add(DISK_RESERVE) > free { return Err("Espace disque insuffisant pour la version compressée.".into()); }
                Some(plan)
            }
            None => None,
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
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &plan {
                Some(p) => mc::convert(p, &me.cancel, progress).map(|r| json!(r)),
                None => mc::stream_layers(&path, &me.cancel, progress).map(|r| json!(r)),
            })).unwrap_or_else(|_| Err("Erreur interne pendant le travail.".into()));
            let mut s = me.state.lock().unwrap();
            s.active = false;
            s.eta_secs = None;
            match outcome {
                Ok(mut report) => {
                    // Hausse de RAM de l'application, relevée pendant le travail (échantillons).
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
