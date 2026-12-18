//! Chat intégré : la réponse de llama-server arrive mot par mot en arrière-plan.
use crate::runner::LLM_PORT;
use serde::Serialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Serialize, Clone, Default)]
pub struct Reply {
    /// Numéro de la réponse, pour ne pas confondre avec la précédente.
    pub id: u64,
    pub text: String,
    pub thinking: String,
    pub active: bool,
    pub tokens: u32,
    pub max_tokens: u32,
    pub tps: f64,
    pub elapsed: f64,
    /// Temps restant au maximum (la réponse peut finir avant).
    pub eta_max: Option<f64>,
    pub error: String,
    /// Lecture de la question : pourcentage et temps restant, donnés par le moteur.
    pub read_pct: Option<f64>,
    pub eta_read: Option<f64>,
    /// Estimations d'après les réponses précédentes de ce modèle.
    pub usual_tokens: Option<u32>,
    pub usual_wait: Option<f64>,
    /// true si la réponse a été coupée par la limite de longueur.
    pub truncated: bool,
}

/// Les dernières réponses terminées, pour estimer la durée de la suivante.
#[derive(Default)]
pub struct History {
    lengths: Vec<u32>,
    waits: Vec<f64>,
}

impl History {
    pub fn add(&mut self, tokens: u32, wait: f64) {
        self.lengths.push(tokens);
        self.waits.push(wait);
        if self.lengths.len() > 9 { self.lengths.remove(0); self.waits.remove(0); }
    }
    /// Valeur du milieu : une réponse exceptionnellement longue ne fausse pas tout.
    pub fn usual_tokens(&self) -> Option<u32> {
        let mut v = self.lengths.clone();
        v.sort_unstable();
        v.get(v.len() / 2).copied()
    }
    pub fn usual_wait(&self) -> Option<f64> {
        let mut v = self.waits.clone();
        v.sort_by(f64::total_cmp);
        v.get(v.len() / 2).copied()
    }
}

/// Progression de la lecture : (pourcentage, secondes restantes).
pub fn parse_progress(line: &str) -> Option<(f64, Option<f64>)> {
    let v: Value = serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()?;
    let p = &v["prompt_progress"];
    let (total, done) = (p["total"].as_f64()?, p["processed"].as_f64()?);
    let cache = p["cache"].as_f64().unwrap_or(0.0);
    let ms = p["time_ms"].as_f64().unwrap_or(0.0);
    let todo = total - cache;
    if todo <= 0.0 { return None; }
    let read = (done - cache).clamp(0.0, todo);
    // Pas de temps restant tant qu'aucun morceau n'a été mesuré.
    let eta = (read > 0.0 && ms > 0.0).then(|| (todo - read) * ms / read / 1000.0);
    Some((100.0 * read / todo, eta))
}

pub struct Chat {
    pub history: Mutex<History>,
    pub reply: Mutex<Reply>,
    cancel: AtomicBool,
    agent: ureq::Agent,
}

impl Default for Chat {
    fn default() -> Self {
        // Connexion locale : jamais de proxy.
        let config = ureq::Agent::config_builder().proxy(None).http_status_as_error(false).build();
        Chat { history: Mutex::default(), reply: Mutex::default(), cancel: AtomicBool::new(false), agent: config.into() }
    }
}

/// Extrait (texte, réflexion) d'une ligne "data: {...}".
pub fn parse_chunk(line: &str) -> Option<(String, String, Option<f64>)> {
    let v: Value = serde_json::from_str(line.strip_prefix("data:")?.trim()).ok()?;
    let delta = &v["choices"][0]["delta"];
    let get = |k: &str| delta[k].as_str().unwrap_or("").to_string();
    Some((get("content"), get("reasoning_content"), v["timings"]["predicted_per_second"].as_f64()))
}

fn hit_limit(line: &str) -> bool {
    line.strip_prefix("data:").and_then(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .is_some_and(|v| v["choices"][0]["finish_reason"] == "length")
}

impl Chat {
    pub fn cancel(&self) { self.cancel.store(true, Ordering::Relaxed); }

    /// Le serveur répond 200 sur /health quand le modèle est chargé.
    pub fn ready(&self) -> bool {
        self.agent.get(&format!("http://127.0.0.1:{LLM_PORT}/health"))
            .config().timeout_global(Some(Duration::from_millis(800))).build()
            .call().is_ok_and(|r| r.status().as_u16() == 200)
    }

    pub fn send(self: &Arc<Self>, messages: Vec<Value>, max_tokens: u32, temperature: Option<f64>) -> Result<u64, String> {
        let id;
        {
            let mut r = self.reply.lock().unwrap();
            if r.active { return Err("Attends la fin de la réponse en cours.".into()); }
            id = r.id + 1;
            *r = Reply { id, active: true, max_tokens, ..Reply::default() };
            // temperature = None : discussion normale (le mode code a son propre rythme).
            if temperature.is_none() {
                let h = self.history.lock().unwrap();
                r.usual_tokens = h.usual_tokens();
                r.usual_wait = h.usual_wait();
            }
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        std::thread::spawn(move || {
            let chat_mode = temperature.is_none();
            let result = me.stream(messages, max_tokens, temperature);
            let mut r = me.reply.lock().unwrap();
            r.active = false;
            r.eta_max = None;
            r.eta_read = None;
            match result {
                Ok(wait) => if let (true, Some(w)) = (chat_mode && r.tokens > 0, wait) { me.history.lock().unwrap().add(r.tokens, w) },
                Err(e) => r.error = e,
            }
        });
        Ok(id)
    }

    fn stream(&self, messages: Vec<Value>, max_tokens: u32, temperature: Option<f64>) -> Result<Option<f64>, String> {
        let start = Instant::now();
        let mut body = json!({ "messages": messages, "max_tokens": max_tokens, "stream": true,
            // Évite les boucles de répétition sur les petits modèles (ex. 1.5B) tout en restant naturel.
            "repeat_penalty": if temperature.is_some() { 1.18 } else { 1.08 },
            // Options de llama-server : progression de la lecture et vitesse en direct.
            "return_progress": true, "timings_per_token": true });
        if let Some(t) = temperature { body["temperature"] = json!(t); }
        let mut res = self.agent.post(&format!("http://127.0.0.1:{LLM_PORT}/v1/chat/completions"))
            .send_json(&body).map_err(|e| format!("Le moteur ne répond pas : {e}"))?;
        if res.status().as_u16() != 200 {
            let detail = res.body_mut().read_to_string().unwrap_or_default();
            return Err(format!("Erreur du moteur ({}) : {}", res.status(), detail.chars().take(300).collect::<String>()));
        }
        let mut first: Option<Instant> = None;
        let mut wait: Option<f64> = None;
        for line in BufReader::new(res.body_mut().as_reader()).lines() {
            if self.cancel.load(Ordering::Relaxed) { return Err("Génération arrêtée.".into()); } // fermer la connexion l'arrête
            let line = line.map_err(|e| format!("Réponse interrompue : {e}"))?;
            if line.trim() == "data: [DONE]" { break; }
            if hit_limit(&line) { self.reply.lock().unwrap().truncated = true; }
            if let Some((pct, eta)) = parse_progress(&line) {
                let mut r = self.reply.lock().unwrap();
                if r.tokens == 0 { r.read_pct = Some(pct); r.eta_read = eta; }
            }
            let Some((text, thinking, timing)) = parse_chunk(&line) else { continue };
            let mut r = self.reply.lock().unwrap();
            let written = !text.is_empty() || !thinking.is_empty();
            if written {
                wait.get_or_insert_with(|| start.elapsed().as_secs_f64());
                r.read_pct = None;
                r.eta_read = None;
                let since = first.get_or_insert_with(Instant::now).elapsed().as_secs_f64();
                r.tokens += 1;
                if since > 0.5 { r.tps = (r.tokens - 1) as f64 / since; }
                r.text.push_str(&text);
                r.thinking.push_str(&thinking);
            }
            // La vitesse du moteur n'a de sens que lorsqu'il écrit.
            if let Some(t) = timing.filter(|t| written && t.is_finite() && *t > 0.0) { r.tps = t; }
            r.elapsed = start.elapsed().as_secs_f64();
            r.eta_max = (r.tps > 0.0).then(|| r.max_tokens.saturating_sub(r.tokens) as f64 / r.tps);
        }
        Ok(wait)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reading_progress_and_history() {
        let l = r#"data: {"choices":[],"prompt_progress":{"total":1100,"cache":100,"processed":600,"time_ms":2000}}"#;
        assert_eq!(super::parse_progress(l), Some((50.0, Some(2.0))));
        let start = r#"data: {"prompt_progress":{"total":20,"cache":0,"processed":0,"time_ms":0}}"#;
        assert_eq!(super::parse_progress(start), Some((0.0, None)));
        assert_eq!(super::parse_progress("data: {}"), None);
        let mut h = super::History::default();
        assert_eq!(h.usual_tokens(), None);
        for (t, w) in [(40, 1.0), (4000, 9.0), (60, 2.0)] { h.add(t, w); }
        assert_eq!((h.usual_tokens(), h.usual_wait()), (Some(60), Some(2.0)));
        for _ in 0..20 { h.add(10, 1.0); }
        assert_eq!(h.usual_tokens(), Some(10));
    }
    #[test]
    fn sse_line() {
        let l = r#"data: {"choices":[{"delta":{"content":"Salut"}}]}"#;
        assert_eq!(super::parse_chunk(l).unwrap().0, "Salut");
        assert!(super::parse_chunk(": ping").is_none());
    }
}
