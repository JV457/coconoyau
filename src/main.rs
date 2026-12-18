//! CocoNoyau : application à fenêtre. L'interface est dessinée dans la fenêtre et parle
//! au programme par un canal interne : aucun port réseau n'est ouvert pour elle.
// Pas de fenêtre noire (console) sous Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod chat;
mod dialog;
mod compat;
mod hardware;
mod hf;
mod image_post;
mod jobs;
mod memory_compressor;
mod music;
mod runner;
mod storage;
mod engines;
mod update;
mod versions;
mod guard;
mod prompt;
mod project;
mod voice;
mod web;
mod weights;
mod import;
#[cfg(not(feature = "dev-server"))]
mod window;
#[cfg(feature = "dev-server")]
mod dev_server;

use compat::{Kind, Machine, Ram};
use runner::Mode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

const UI: &str = include_str!("../ui/index.html");
const CONFIG_FILE: &str = "modelhub.json";
/// Liste des images créées (elles peuvent être dans des dossiers différents).
const IMAGES_FILE: &str = "images.json";
/// Liste des musiques créées (même principe que les images).
const AUDIOS_FILE: &str = "audios.json";

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Config {
    models_dir: String,
    llama_exe: String,
    sd_exe: String,
    /// Moteur de musique (audio.cpp) : installé à part, seulement si demandé (voir engines::install_audio).
    audio_exe: String,
    /// Jeton personnel Hugging Face (musique uniquement : l'encodeur de texte demande un compte).
    /// Jamais affiché en entier une fois enregistré (voir la route « config »).
    hf_token: String,
    /// Où chercher les nouvelles versions : « proprietaire/depot » (GitHub) ou adresse d'un fichier JSON.
    update_source: String,
    /// RAM maximale que l'appli et ses moteurs peuvent utiliser, en Go (0 = pas de plafond).
    max_ram_gb: f64,
}
impl Default for Config {
    fn default() -> Self { Config { models_dir: "./models".into(), llama_exe: String::new(), sd_exe: String::new(), audio_exe: String::new(), hf_token: String::new(), update_source: String::new(), max_ram_gb: 0.0 } }
}

struct App {
    hw: hardware::Shared,
    hf: Arc<hf::Hf>,
    downloads: Arc<storage::Downloader>,
    runner: Mutex<runner::Runner>,
    chat: Arc<chat::Chat>,
    config: Arc<RwLock<Config>>,
    images: Mutex<Vec<PathBuf>>,
    /// Musiques créées (même principe que `images`).
    audios: Mutex<Vec<PathBuf>>,
    compressor: Arc<jobs::Compressor>,
    /// Vrai quand le garde-fou mémoire ralentit le moteur ×5.
    slowed: std::sync::atomic::AtomicBool,
    /// Avancement de l'installation automatique des moteurs.
    engines: Arc<Mutex<engines::EngineJob>>,
    update: Arc<Mutex<update::UpdateJob>>,
    import: import::Shared,
    /// Avancement du téléchargement du modèle de musique (voir le module `music`).
    music: Arc<Mutex<music::MusicJob>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Params {
    q: String,
    kind: String,
    sort: String,
    repo: String,
    file: String,
    ctx: u32,
    name: String,
    prompt: String,
    size: u32,
    steps: u32,
    /// "square" (défaut), "portrait", "landscape", "hd1080" ou "hd720".
    ratio: String,
    /// Compression d'image : "none", "single" ou "double".
    compression: String,
    /// Graine de l'image : absente = au hasard.
    seed: Option<i64>,
    /// Créativité du texte (0 à 2) : absente = réglage du moteur.
    temperature: Option<f32>,
    force: bool,
    /// Autoriser la RAM virtuelle (fichier d'échange) pour un modèle plus gros que la RAM libre.
    virt: bool,
    ram: String,
    negative: String,
    output_dir: String,
    target: String,
    id: u64,
    max_tokens: u32,
    messages: Vec<Value>,
    folder: String,
    mode: String,
    models_dir: String,
    llama_exe: String,
    sd_exe: String,
    update_source: String,
    max_ram_gb: f64,
    /// Jeton personnel Hugging Face : vide = ne pas changer celui déjà enregistré (voir "config").
    hf_token: String,
    /// Durée demandée pour la musique, en secondes.
    duration: u32,
    /// Langue de la voix et de la dictée (« fr », « en »…).
    lang: String,
}

fn kind_of(k: &str) -> Kind { if k.starts_with("image") || k.starts_with("video") { Kind::Image } else { Kind::Text } }

impl App {
    /// Plafond de RAM choisi, en octets (0 = aucun).
    fn ram_cap(&self) -> u64 { (self.config.read().unwrap().max_ram_gb.max(0.0) * (1u64 << 30) as f64) as u64 }

    fn root(&self) -> PathBuf { PathBuf::from(&self.config.read().unwrap().models_dir) }

    fn machine(&self, ram: Ram, virt: bool) -> Machine {
        let s = self.hw.read().unwrap();
        let ssd = hardware::disk_for(&self.root()).and_then(|d| d.ssd) == Some(true);
        Machine {
            // Avec un plafond, la RAM « disponible » pour un modèle ne dépasse jamais ce plafond.
            ram_available: match self.ram_cap() { 0 => s.ram_available, cap => s.ram_available.min(cap) },
            swap_free: s.swap_free,
            virt,
            disk_rate: if ssd { 450e6 } else { 100e6 },
            vram_free: s.gpu.as_ref().map(|g| g.vram_free),
            disk_free: hardware::disk_for(&self.root()).map(|d| d.free),
            cores: s.cores,
            avx: s.avx,
            avx2: s.avx2,
            mem_gbs: s.mem_gbs,
            ram,
        }
    }

    fn find_file(&self, p: &Params) -> Result<hf::ModelFile, String> {
        // Les tailles viennent toujours de Hugging Face, jamais du navigateur.
        self.hf.files(&p.repo)?.into_iter().find(|f| f.name == p.file).ok_or_else(|| "Fichier introuvable.".into())
    }

    fn status(&self) -> Value {
        let root = self.root();
        let snapshot = self.hw.read().unwrap().clone();
        let engine = self.engine_status();
        json!({
            "hw": snapshot,
            "disk": hardware::disk_for(&root),
            "music_installed": music::installed(&root),
            "folder": std::path::absolute(&root).unwrap_or(root).display().to_string(),
            "download": self.downloads.job.lock().unwrap().clone(),
            "speed": *self.downloads.last_speed.lock().unwrap(),
            "engine": engine,
            "compress": self.compressor.state.lock().unwrap().clone(),
            "reply": self.chat.reply.lock().unwrap().clone(),
            "engines": self.engines.lock().unwrap().clone(),
            "update": self.update.lock().unwrap().clone(),
            "music": self.music.lock().unwrap().clone(),
            "audio_exe": !self.config.read().unwrap().audio_exe.trim().is_empty() && std::path::Path::new(&self.config.read().unwrap().audio_exe).is_file(),
            // audio.cpp (moteur de la Musique) n'a pas de version Linux : l'onglet se masque côté UI.
            "music_available": !cfg!(target_os = "linux"),
            "dictation": voice::whisper().is_some(),
        })
    }

    /// État du moteur avec le temps restant.
    fn engine_status(&self) -> Value {
        // Le test /health se fait sans bloquer les autres requêtes.
        let need_check = {
            let mut r = self.runner.lock().unwrap();
            r.is_running(Mode::Chat) && r.task.as_ref().is_some_and(|t| !t.ready)
        };
        let healthy = need_check && self.chat.ready();
        let mut r = self.runner.lock().unwrap();
        let mut running = r.running();
        let mut pid = r.pid();
        // Vérification de compatibilité : si le moteur llama-server a planté avant d'être prêt
        // ET que des options d'économie de RAM étaient utilisées, on relance UNE fois sans elles.
        // Certains modèles ne sont pas compatibles avec ces options (vu en pratique avec l'erreur
        // « dflash requires ctx_other »), sans que le moteur ni le modèle soient en cause seuls.
        if !running {
            let retry = r.task.as_ref()
                .filter(|t| t.mode == Mode::Chat && !t.ready && !t.retried)
                .and_then(|t| t.retry.clone().map(|rt| (t.model.clone(), rt)));
            if let Some((name, rt)) = retry {
                let _ = r.chat(&rt.exe, &name, &rt.model, rt.mmproj.as_deref(), rt.ctx, rt.threads, rt.gpu, Ram::Normal, rt.load_secs);
                if let Some(t) = &mut r.task { t.retried = true; } // jamais plus d'une tentative automatique
                running = r.running();
                pid = r.pid();
            }
        }
        let Some(t) = &mut r.task else { return Value::Null };
        if healthy { t.ready = true; }
        let elapsed = t.finished_secs.unwrap_or_else(|| t.started.elapsed().as_secs_f64());
        let (mut percent, mut remaining, mut image, mut song, mut measured) = (None, None, None, None, false);
        let file = t.output.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        // RAM réellement occupée par le moteur, mesurée par le système.
        let full = pid.filter(|_| running).and_then(hardware::process_memory_full);
        let (ram, reserved) = (full.map(|f| f.0), full.map(|f| f.1));
        if let Some(ram) = ram { t.peak_ram = t.peak_ram.max(ram); }
        let mut running_ui = running;
        let phase: String;
        match t.mode {
            Mode::Chat => {
                if !running {
                    phase = if t.retried { "Le moteur s'est arrêté même sans les options d'économie de RAM : ouvre le journal.".into() }
                             else { "Le moteur s'est arrêté : ouvre le journal.".into() };
                }
                else if t.ready { phase = "Modèle prêt".into(); }
                else {
                    phase = if t.retried { "Options d'économie de RAM incompatibles avec ce modèle : nouvelle tentative sans elles…".into() }
                             else { "Chargement du modèle".into() };
                    remaining = Some((t.estimate - elapsed).max(0.0));
                    percent = Some((100.0 * elapsed / t.estimate.max(1.0)).min(95.0));
                }
            }
            Mode::Image => {
                if !running {
                    if let Some(post) = t.post.clone() {
                        let mut st = post.state.lock().unwrap();
                        match st.clone() {
                            runner::PostState::Pending => {
                                if post.raw.metadata().is_ok_and(|m| m.len() > 0) {
                                    *st = runner::PostState::Working;
                                    drop(st);
                                    let p_clone = post.clone();
                                    std::thread::spawn(move || {
                                        let res = image_post::finalize_image(
                                            &p_clone.raw, &p_clone.final_path,
                                            p_clone.target_w, p_clone.target_h, p_clone.mode,
                                        );
                                        let mut s = p_clone.state.lock().unwrap();
                                        *s = match res {
                                            Ok(()) => runner::PostState::Done,
                                            Err(e) => runner::PostState::Failed(e),
                                        };
                                    });
                                    running_ui = true;
                                    percent = Some(97.0);
                                    phase = format!("Reconstruction {}×{} et {}…", post.target_w, post.target_h, post.mode.label());
                                } else {
                                    phase = "La génération a échoué : ouvre le journal.".into();
                                }
                            }
                            runner::PostState::Working => {
                                running_ui = true;
                                percent = Some(97.0);
                                phase = format!("Reconstruction {}×{} et {}…", post.target_w, post.target_h, post.mode.label());
                            }
                            runner::PostState::Done => {
                                phase = format!("Image {}×{} terminée ({}), mémoire libérée", post.target_w, post.target_h, post.mode.label());
                                percent = Some(100.0);
                                image = file.as_ref().map(|n| format!("/output/{n}"));
                            }
                            runner::PostState::Failed(err) => {
                                phase = format!("Erreur de post-traitement : {err}");
                            }
                        }
                    } else if t.output.as_ref().is_some_and(|p| p.metadata().is_ok_and(|m| m.len() > 0)) {
                        phase = if file.as_deref().is_some_and(|n| n.ends_with(".webm")) { "Vidéo terminée, mémoire libérée" } else { "Image terminée, mémoire libérée" }.into();
                        percent = Some(100.0);
                        image = file.as_ref().map(|n| format!("/output/{n}"));
                    } else {
                        phase = "La génération a échoué : ouvre le journal.".into();
                    }
                } else if let Some((step, per_step)) = runner::parse_progress(&runner::Runner::log_tail(8000), t.steps) {
                    measured = true;
                    percent = Some((95.0 * step as f64 / t.steps.max(1) as f64).min(95.0));
                    if step >= t.steps { phase = "Décodage de l'image (dernière phase)".into(); }
                    else {
                        phase = format!("Étape {step} / {}", t.steps);
                        remaining = Some((t.steps - step) as f64 * per_step);
                    }
                } else {
                    phase = "Chargement du modèle".into();
                    remaining = Some((t.estimate - elapsed).max(0.0));
                }
            }
            Mode::Audio => {
                // audio.cpp n'a pas (encore) de barre de progression connue à lire dans son journal :
                // on ne montre donc qu'un temps estimé, sans étape précise (contrairement à l'image).
                let done = !running && t.output.as_ref().is_some_and(|p| p.metadata().is_ok_and(|m| m.len() > 0));
                if done {
                    phase = "Musique terminée, mémoire libérée".into();
                    percent = Some(100.0);
                    song = file.as_ref().map(|n| format!("/song/{n}"));
                } else if !running {
                    phase = "La génération a échoué : ouvre le journal.".into();
                } else {
                    phase = "Génération de la musique".into();
                    remaining = Some((t.estimate - elapsed).max(0.0));
                    percent = Some((100.0 * elapsed / t.estimate.max(1.0)).min(95.0));
                }
            }
        }
        json!({
            "mode": match t.mode { Mode::Chat => "chat", Mode::Image => "image", Mode::Audio => "audio" },
            "model": t.model, "running": running_ui, "ready": t.ready && running, "elapsed": elapsed,
            "remaining": remaining, "measured": measured, "percent": percent, "phase": phase,
            "image": image, "song": song, "options": t.options, "file": file, "ctx": t.ctx,
            "model_bytes": t.model_bytes, "ram": ram, "reserved": reserved, "peak_ram": t.peak_ram,
            "slowed": running && self.slowed.load(std::sync::atomic::Ordering::Relaxed),
        })
    }

    fn files(&self, p: &Params) -> Result<Value, String> {
        let machine = self.machine(Ram::parse(&p.ram), p.virt);
        let root = self.root();
        let kind = kind_of(&p.kind);
        let ssd = hardware::disk_for(&root).and_then(|d| d.ssd);
        let speed = *self.downloads.last_speed.lock().unwrap();
        let mut files = self.hf.files(&p.repo)?;
        // Pour les images, on ne montre que les vrais modèles : les encodeurs de texte et autres pièces sont cachés.
        if kind == Kind::Image && files.iter().any(|f| !f.companion) { files.retain(|f| !f.companion); }
        // Ordre : fichiers annexes à la fin, puis Q4_K_M, IQ4_XS, Q3_K_M, puis par taille.
        files.sort_by_key(|f| (f.companion, compat::quant_priority(&f.name).map_or(9, |q| q.0), f.size));
        let mut recommended = false;
        let list: Vec<Value> = files.into_iter().map(|f| {
            let downloaded = f.parts.iter().all(|(n, s)| storage::local_path(&root, &p.repo, n)
                .and_then(|path| path.metadata().ok()).is_some_and(|m| m.len() == *s));
            let full = format!("{}/{}", p.repo, f.name);
            let verdict = (!f.companion).then(|| compat::evaluate(&machine, kind, f.size, p.ctx.max(512), &full, downloaded));
            let quant = compat::quant_priority(&f.name).filter(|_| !f.companion);
            // Un seul "recommandé" : le premier de la liste de priorité qui tient sur ce PC.
            let best = !recommended && quant.is_some() && verdict.as_ref().is_some_and(|v| v.level != "red");
            recommended |= best;
            // Lecture disque : environ 450 Mo/s sur SSD, 100 Mo/s sur disque dur.
            let rate = if ssd == Some(true) { 450e6 } else { 100e6 };
            json!({
                "name": f.name, "size": f.size, "parts": f.parts.len(), "companion": f.companion,
                "downloaded": downloaded, "verdict": verdict,
                "recommended": best, "light": quant.map(|q| q.1),
                "download_secs": speed.map(|s| f.size as f64 / s.max(1.0)),
                "load_secs": f.size as f64 / rate,
            })
        }).collect();
        Ok(json!({ "files": list }))
    }

    /// Télécharge au maximum 4 Mo (ou 8 s) pour mesurer la connexion.
    fn speed_test(&self, p: &Params) -> Result<Value, String> {
        let file = self.find_file(p)?;
        let url = self.hf.file_url(&p.repo, &file.parts[0].0);
        let mut res = self.hf.get(&url, Some("bytes=0-4194303".into()))?;
        let mut reader = res.body_mut().as_reader();
        let (start, mut total, mut buf) = (Instant::now(), 0usize, vec![0u8; 64 * 1024]);
        while total < 4 << 20 && start.elapsed().as_secs() < 8 {
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 { break; }
            total += n;
        }
        let speed = total as f64 / start.elapsed().as_secs_f64().max(0.001);
        *self.downloads.last_speed.lock().unwrap() = Some(speed);
        Ok(json!({ "speed": speed }))
    }

    fn run_model(&self, p: &Params) -> Result<Value, String> {
        let root = self.root();
        let model = storage::scan(&root).into_iter().find(|m| m.name == p.name).ok_or("Modèle introuvable.")?;
        if model.name.ends_with(".mcz") { return Err("Le format ternaire .mcz n'est lisible par aucun moteur de discussion : il sert aux tests de compression.".into()); }
        if model.partial { return Err("Téléchargement incomplet.".into()); }
        if model.helper {
            return Err("Ce fichier est une pièce (LoRA, VAE ou encodeur de texte), pas un modèle complet : il ne se lance pas seul. Choisis le modèle principal du dépôt (le gros fichier du checkpoint).".into());
        }
        let first = root.join(&model.files[0]);
        let mmproj = model.mmproj.as_ref().map(|m| root.join(m));
        let kind = kind_of(&p.kind);
        // Un Qwen Image en .gguf ne contient que le transformeur : il faut aussi l'encodeur de
        // texte et le VAE. S'ils manquent, on les télécharge (vérifiés par SHA256) au lieu de
        // laisser le moteur échouer avec « tensor … not in model metadata ».
        let qwen_parts = if kind == Kind::Image && !p.kind.starts_with("video") && runner::is_qwen_image_gguf(&model.name) {
            match runner::qwen_parts(&root) {
                (Some(llm), Some(vae)) => Some((llm, vae)),
                _ => return self.fetch_qwen_parts(&root),
            }
        } else { None };
        // La vision ajoute le poids du fichier mmproj (et l'encodeur de texte de Qwen Image) à la mémoire nécessaire.
        let projector_bytes = mmproj.as_ref().and_then(|m| std::fs::metadata(m).ok()).map_or(0, |m| m.len())
            + qwen_parts.as_ref().map_or(0, |(llm, _)| std::fs::metadata(llm).map_or(0, |m| m.len()));
        let tags = runner::clean_tags(&p.prompt);
        if kind == Kind::Image && tags.is_empty() { return Err("Ajoute au moins un tag pour décrire l'image.".into()); }
        if kind == Kind::Text && !model.name.to_lowercase().ends_with(".gguf") { return Err("llama.cpp ne lance que les fichiers .gguf.".into()); }
        let config = self.config.read().unwrap().clone();
        let exe = if kind == Kind::Text { &config.llama_exe } else { &config.sd_exe };
        if !std::path::Path::new(exe).is_file() { return Err("Moteur introuvable : indique le chemin du .exe dans l'onglet Réglages.".into()); }
        if !p.force && self.runner.lock().unwrap().is_running(Mode::Image) {
            return Ok(json!({ "confirm": "Une image est en cours de création : la lancer à la place l'annulera." }));
        }
        if !p.force && self.chat.reply.lock().unwrap().active {
            return Ok(json!({ "confirm": "Une réponse est en cours d'écriture : elle sera interrompue." }));
        }
        // On ferme l'ancien moteur AVANT de mesurer la RAM libre.
        let had_engine = self.runner.lock().unwrap().running();
        if had_engine {
            self.chat.cancel();
            self.runner.lock().unwrap().stop();
            std::thread::sleep(std::time::Duration::from_millis(2300)); // prochain relevé matériel
        }
        let ctx = p.ctx.clamp(512, 131_072);
        let ram = Ram::parse(&p.ram);
        let machine = self.machine(ram, p.virt);
        let verdict = compat::evaluate(&machine, kind, model.size + projector_bytes, ctx, &model.name, true);
        if verdict.level == "red" && !p.force { return Ok(json!({ "confirm": verdict.reason })); }
        let rate = if hardware::disk_for(&root).and_then(|d| d.ssd) == Some(true) { 450e6 } else { 100e6 };
        let load = model.size as f64 / rate + 3.0;
        let cores = machine.cores;
        let mut r = self.runner.lock().unwrap();
        let gpu = verdict.mode != "CPU uniquement";
        match kind {
            Kind::Text => {
                r.chat(exe, &model.name, &first, mmproj.as_deref(), ctx, cores, gpu, ram, load)?;
                // Nouveau modèle ou nouveaux réglages : les anciennes durées ne valent plus.
                *self.chat.history.lock().unwrap() = Default::default();
                r.set_model_bytes(model.size + projector_bytes);
            }
            Kind::Image if p.kind.starts_with("video") => {
                // Petites dimensions (multiples de 32) : la vidéo se calcule sur le processeur.
                let dims = match p.ratio.as_str() { "portrait" => (256, 448), "landscape" => (448, 256), _ => (384, 384) };
                let steps = p.steps.clamp(1, 80);
                let folder = p.output_dir.trim().trim_matches('"');
                let folder = PathBuf::from(if folder.is_empty() { runner::OUTPUTS } else { folder });
                let negative = runner::clean_tags(&p.negative);
                let estimate = load + steps as f64 * 60.0;
                let output = r.video(exe, &model.name, &first, &root, &tags, &negative, &folder, dims, steps, p.seed, cores, estimate)?;
                r.set_model_bytes(model.size);
                drop(r);
                let file = output.file_name().map(|n| n.to_string_lossy().into_owned());
                self.remember_image(output);
                return Ok(json!({ "ok": true, "file": file, "prompt": tags, "negative": negative }));
            }
            Kind::Image => {
                let (width, height) = runner::dimensions(p.size, &p.ratio);
                let compression = image_post::Compression::parse(&p.compression);
                let (gen_w, gen_h) = image_post::generation_dimensions(width, height, compression);
                let steps = p.steps.clamp(1, 80);
                let (lo, hi) = compat::image_time(&machine, &model.name, verdict.mode == "GPU", steps);
                // Le temps de calcul dépend du nombre de pixels réellement calculés et de la compression.
                let base = if compat::image_family(&model.name) == compat::Family::Sd15 { 512.0 } else { 1024.0 };
                let scale = (gen_w as f64 * gen_h as f64) / (base * base);
                let speed_factor = match compression {
                    image_post::Compression::None => 1.0,
                    image_post::Compression::Single => 0.7,
                    image_post::Compression::Double => 0.35,
                };
                let estimate = load + (lo + hi) / 2.0 * scale * speed_factor;
                let folder = p.output_dir.trim().trim_matches('"');
                let folder = PathBuf::from(if folder.is_empty() { runner::OUTPUTS } else { folder });
                let negative = runner::clean_tags(&p.negative);
                let request = runner::ImageRequest { prompt: &tags, negative: &negative, folder: &folder, width, height, steps, seed: p.seed, qwen_parts, compression };
                let output = r.image(exe, &model.name, &first, request, cores, ram, estimate)?;
                r.set_model_bytes(model.size);
                drop(r);
                let file = output.file_name().map(|n| n.to_string_lossy().into_owned());
                self.remember_image(output);
                return Ok(json!({ "ok": true, "file": file, "prompt": tags, "negative": negative }));
            }
            // La musique a sa propre route ("music_run") : storage::scan ne la liste jamais
            // (voir le module `music`), donc ce cas n'arrive jamais en pratique.
            Kind::Audio => return Err("La musique se lance depuis l'onglet Musique.".into()),
        }
        Ok(json!({ "ok": true }))
    }

    /// Télécharge l'encodeur de texte et le VAE qui manquent à un modèle Qwen Image.
    /// Les fichiers arrivent l'un après l'autre, chacun vérifié par SHA256 avant d'être gardé.
    fn fetch_qwen_parts(&self, root: &std::path::Path) -> Result<Value, String> {
        if self.downloads.job.lock().unwrap().active {
            return Err("Ce modèle Qwen Image a besoin d'un encodeur de texte et d'un VAE : un téléchargement est déjà en cours, relance l'image quand il est terminé.".into());
        }
        let present = |i: usize| {
            let (repo, file, size, _) = runner::QWEN_PARTS[i];
            storage::local_path(root, repo, file).is_some_and(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == size))
        };
        let missing: Vec<usize> = (0..runner::QWEN_PARTS.len()).filter(|&i| !present(i)).collect();
        let (downloads, hf, root) = (self.downloads.clone(), self.hf.clone(), root.to_path_buf());
        let start = move |i: usize| -> Result<(), String> {
            let (repo, file, size, sha) = runner::QWEN_PARTS[i];
            let dest = storage::local_path(&root, repo, file).ok_or("Nom de fichier refusé.")?;
            downloads.expected.lock().unwrap().insert(dest, sha.to_string());
            let what = if i == 0 { "VAE" } else { "encodeur de texte" };
            downloads.start(hf.clone(), root.clone(), repo.to_string(), format!("Qwen Image : {what} ({repo})"), vec![(file.to_string(), size)], false, None)
        };
        let first = *missing.first().ok_or("Les pièces de Qwen Image sont déjà là : relance l'image.")?;
        start(first)?;
        let gb = missing.iter().map(|&i| runner::QWEN_PARTS[i].2).sum::<u64>() as f64 / 1e9;
        let rest: Vec<usize> = missing[1..].to_vec();
        let downloads = self.downloads.clone();
        std::thread::spawn(move || {
            for i in rest {
                // On attend la fin du fichier précédent ; une pause ou une erreur arrête la suite.
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let job = downloads.job.lock().unwrap();
                    if !job.active { if job.message != "Terminé ✔" { return; } break; }
                }
                if start(i).is_err() { return; }
            }
        });
        Err(format!("Ce modèle Qwen Image ne contient que le transformeur : il faut aussi son encodeur de texte et son VAE. Je les télécharge ({gb:.1} Go, vérifiés par SHA256). Relance l'image quand le téléchargement est terminé."))
    }

    /// Dossier où sont rangés les moteurs téléchargés (à côté de l'application).
    fn update_model(&self, p: &Params) -> Result<Value, String> {
        if self.downloads.job.lock().unwrap().active { return Err("Un téléchargement est déjà en cours.".into()); }
        if self.compressor.state.lock().unwrap().active { return Err("Attends la fin de la compression.".into()); }
        let root = self.root();
        let model = storage::scan(&root).into_iter().find(|m| m.name == p.name && !m.partial).ok_or("Modèle introuvable.")?;
        let (repo, dir) = versions::split_repo(&model.name).ok_or("Ce modèle n'a pas été téléchargé depuis Hugging Face : pas de mise à jour possible.")?;
        let (files, oids) = self.hf.remote(&repo)?;
        let f = versions::find_remote(&files, &dir, &model).ok_or("Ce fichier n'existe plus sur Hugging Face.")?.clone();
        let oid = f.parts.first().and_then(|p| oids.get(&p.0)).cloned();
        let key = versions::key(&repo, &f);
        // Un téléchargement interrompu de CETTE version reprend ; celui d'une version plus ancienne repart de zéro (il serait corrompu).
        let pending_key = format!("pending:{key}");
        if oid.is_some() && versions::load(&root).get(&pending_key) != oid.as_ref() {
            for (part, _) in &f.parts {
                if let Some(path) = storage::local_path(&root, &repo, part) {
                    let mut s = path.into_os_string();
                    s.push(".part");
                    let _ = std::fs::remove_file(s);
                }
            }
            versions::set(&root, &pending_key, oid.as_deref());
        }
        // Le modèle ne doit pas être ouvert par le moteur pendant qu'on le remplace (Windows verrouille le fichier).
        self.runner.lock().unwrap().stop();
        let record = oid.map(|o| (key, o));
        self.downloads.start(self.hf.clone(), root, repo.clone(), format!("{repo}/{}", f.name), f.parts, true, record)?;
        Ok(json!({ "ok": true }))
    }

    /// Télécharge puis lance l'installateur de la dernière version. L'adresse vient de la source réglée, jamais de la fenêtre.
    fn install_update(&self) -> Result<Value, String> {
        if self.update.lock().unwrap().active { return Ok(json!({ "ok": true, "already": true })); }
        let source = self.update_source();
        let info = update::check(&self.hf, &source)?.ok_or("Aucune source de mise à jour réglée.")?;
        if !info.available { return Err("Tu as déjà la dernière version.".into()); }
        if info.url.is_empty() { return Err("Cette version n'a pas d'installateur à télécharger : ouvre la page de la version.".into()); }
        let (hf, state) = (self.hf.clone(), self.update.clone());
        *state.lock().unwrap() = update::UpdateJob { active: true, message: "Démarrage…".into(), ..Default::default() };
        std::thread::spawn(move || { let _ = update::download_and_launch(&hf, &info.url, &state); });
        Ok(json!({ "ok": true }))
    }

    /// Source des mises à jour : toujours le dépôt officiel (plus de champ à remplir).
    /// Seule la variable d'environnement COCONOYAU_UPDATE_SOURCE (essais du développeur) peut la remplacer.
    fn update_source(&self) -> String {
        match std::env::var("COCONOYAU_UPDATE_SOURCE") { Ok(s) if !s.trim().is_empty() => s.trim().to_string(), _ => update::DEFAULT_SOURCE.into() }
    }

    fn engines_dir() -> PathBuf { PathBuf::from("./engines") }

    /// Au démarrage : si un moteur déjà installé dans « engines » n'est pas encore connu, on le retient.
    fn adopt_engines(&self) {
        let found = engines::detect(&Self::engines_dir());
        self.apply_engines(found);
        if let Some(a) = engines::detect_audio(&Self::engines_dir()) {
            let mut c = self.config.write().unwrap();
            if !std::path::Path::new(&c.audio_exe).is_file() {
                c.audio_exe = a.display().to_string();
                let _ = std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&*c).unwrap_or_default());
            }
        }
    }

    /// Au démarrage : cherche une version plus récente de llama.cpp (texte) et de stable-diffusion.cpp
    /// (images) et les installe en tâche de fond, sans toucher au moteur actuel tant que le nouveau
    /// n'est pas téléchargé et vérifié. Les nouveaux modèles demandent souvent un moteur récent.
    fn update_engines_in_background(&self) {
        if self.engines.lock().unwrap().active || self.runner.lock().unwrap().running() { return; }
        let (llama, sd) = {
            let c = self.config.read().unwrap();
            (PathBuf::from(&c.llama_exe), PathBuf::from(&c.sd_exe))
        };
        let (hf, state, config) = (self.hf.clone(), self.engines.clone(), self.config.clone());
        let _ = std::thread::Builder::new().name("maj-moteurs".into()).spawn(move || {
            let dir = Self::engines_dir();
            let mut done = Vec::new();
            let mut errors = Vec::new();
            if llama.is_file() {
                match engines::update_llama(&hf, &dir, Some(&llama), &state) {
                    Ok(Some(exe)) => { config.write().unwrap().llama_exe = exe.display().to_string(); done.push("llama.cpp"); }
                    Ok(None) => {}
                    Err(e) => errors.push(format!("llama.cpp : {e}")),
                }
            }
            if sd.is_file() {
                match engines::update_sd(&hf, &dir, Some(&sd), &state) {
                    Ok(Some(exe)) => { config.write().unwrap().sd_exe = exe.display().to_string(); done.push("stable-diffusion.cpp"); }
                    Ok(None) => {}
                    Err(e) => errors.push(format!("stable-diffusion.cpp : {e}")),
                }
            }
            if !done.is_empty() {
                let c = config.read().unwrap();
                let _ = std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&*c).unwrap_or_default());
            }
            // Rien à signaler si tout est déjà à jour ; sinon on le dit (l'ancienne version est conservée en cas d'échec).
            if !done.is_empty() || !errors.is_empty() {
                let message = if errors.is_empty() { format!("Moteurs mis à jour : {}.", done.join(", ")) }
                    else { format!("Mise à jour impossible (anciennes versions conservées) : {}", errors.join(" ; ")) };
                *state.lock().unwrap() = engines::EngineJob { finished: errors.is_empty(), error: (!errors.is_empty()).then(|| message.clone()), message, ..Default::default() };
            } else {
                *state.lock().unwrap() = engines::EngineJob::default();
            }
        });
    }

    /// Retient les chemins trouvés (sans toucher à un chemin déjà valide).
    fn apply_engines(&self, found: engines::Found) {
        let mut c = self.config.write().unwrap();
        let ok = |p: &str| std::path::Path::new(p).is_file();
        let mut changed = false;
        if let Some(l) = found.llama { if !ok(&c.llama_exe) { c.llama_exe = l.display().to_string(); changed = true; } }
        if let Some(s) = found.sd { if !ok(&c.sd_exe) { c.sd_exe = s.display().to_string(); changed = true; } }
        if changed { let _ = std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&*c).unwrap_or_default()); }
    }

    /// Télécharge et installe les moteurs manquants (tous, si `all`), en tâche de fond.
    fn install_engines(&self, all: bool) -> Result<Value, String> {
        if self.engines.lock().unwrap().active { return Ok(json!({ "ok": true, "already": true })); }
        let (want_llama, want_sd) = {
            let c = self.config.read().unwrap();
            let ok = |p: &str| std::path::Path::new(p).is_file();
            (all || !ok(&c.llama_exe), all || !ok(&c.sd_exe))
        };
        if !want_llama && !want_sd { return Ok(json!({ "ok": true, "nothing": true })); }
        let (hf, state, config) = (self.hf.clone(), self.engines.clone(), self.config.clone());
        *state.lock().unwrap() = engines::EngineJob { active: true, message: "Démarrage…".into(), ..Default::default() };
        std::thread::Builder::new().name("moteurs".into()).spawn(move || {
            let result = engines::install(&hf, &Self::engines_dir(), want_llama, want_sd, &state);
            let mut s = state.lock().unwrap();
            s.active = false;
            match result {
                Ok(found) => {
                    let mut c = config.write().unwrap();
                    if let Some(l) = found.llama { c.llama_exe = l.display().to_string(); }
                    if let Some(i) = found.sd { c.sd_exe = i.display().to_string(); }
                    let _ = std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&*c).unwrap_or_default());
                    s.finished = true;
                    s.message = "Moteurs installés : tu peux lancer un modèle.".into();
                }
                Err(e) => { s.error = Some(e.clone()); s.message = format!("Échec : {e}"); }
            }
        }).map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }

    fn remember_image(&self, path: PathBuf) {
        let mut list = self.images.lock().unwrap();
        list.push(path);
        let extra = list.len().saturating_sub(200);
        list.drain(..extra);
        if let Ok(json) = serde_json::to_vec(&*list) { let _ = std::fs::write(IMAGES_FILE, json); }
    }

    /// Chemin d'une image créée par l'application (jamais un chemin fourni par le navigateur).
    fn image_path(&self, name: &str) -> Option<PathBuf> {
        if !runner::valid_output_name(name) { return None; }
        self.images.lock().unwrap().iter().rev().find(|p| p.file_name().is_some_and(|n| n == name)).cloned()
    }

    fn gallery(&self) -> Value {
        let names: Vec<String> = self.images.lock().unwrap().iter().rev()
            .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "png" | "jpg" | "webp"))).take(12)
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        json!({ "images": names })
    }

    fn remember_audio(&self, path: PathBuf) {
        let mut list = self.audios.lock().unwrap();
        list.push(path);
        let extra = list.len().saturating_sub(200);
        list.drain(..extra);
        if let Ok(json) = serde_json::to_vec(&*list) { let _ = std::fs::write(AUDIOS_FILE, json); }
    }

    /// Chemin d'une musique créée par l'application (jamais un chemin fourni par le navigateur).
    fn audio_path(&self, name: &str) -> Option<PathBuf> {
        if !runner::valid_audio_name(name) { return None; }
        self.audios.lock().unwrap().iter().rev().find(|p| p.file_name().is_some_and(|n| n == name)).cloned()
    }

    fn audio_gallery(&self) -> Value {
        let names: Vec<String> = self.audios.lock().unwrap().iter().rev()
            .filter(|p| p.is_file()).take(12)
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        json!({ "songs": names })
    }

    /// Télécharge le moteur de musique (audio.cpp) : à part des deux autres, il n'est utile
    /// qu'à qui veut la musique (voir engines::install_audio).
    fn install_music_engine(&self) -> Result<Value, String> {
        if self.engines.lock().unwrap().active { return Ok(json!({ "ok": true, "already": true })); }
        let (hf, state, config) = (self.hf.clone(), self.engines.clone(), self.config.clone());
        *state.lock().unwrap() = engines::EngineJob { active: true, message: "Démarrage…".into(), ..Default::default() };
        std::thread::Builder::new().name("moteur-musique".into()).spawn(move || {
            let result = engines::install_audio(&hf, &Self::engines_dir(), &state);
            let mut s = state.lock().unwrap();
            s.active = false;
            match result {
                Ok(exe) => {
                    let mut c = config.write().unwrap();
                    c.audio_exe = exe.display().to_string();
                    let _ = std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&*c).unwrap_or_default());
                    s.finished = true;
                    s.message = "Moteur de musique installé.".into();
                }
                Err(e) => { s.error = Some(e.clone()); s.message = format!("Échec : {e}"); }
            }
        }).map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }

    /// Télécharge le modèle de musique (voir le module `music`).
    fn install_music_model(&self) -> Result<Value, String> {
        if self.music.lock().unwrap().active { return Ok(json!({ "ok": true, "already": true })); }
        let (hf, state, root, has_token) = (self.hf.clone(), self.music.clone(), self.root(), self.hf.has_token());
        std::thread::Builder::new().name("musique".into()).spawn(move || {
            let _ = music::install(&hf, &root, has_token, &state);
        }).map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }

    fn run_music(&self, p: &Params) -> Result<Value, String> {
        let root = self.root();
        if !music::installed(&root) { return Err("Le modèle de musique n'est pas encore installé : va dans l'onglet Musique.".into()); }
        let exe = self.config.read().unwrap().audio_exe.clone();
        if !std::path::Path::new(&exe).is_file() { return Err("Le moteur de musique n'est pas installé : va dans l'onglet Musique.".into()); }
        let tags = runner::clean_tags(&p.prompt);
        if tags.is_empty() { return Err("Décris la musique que tu veux (ambiance, instruments, style…).".into()); }
        if !p.force && self.runner.lock().unwrap().is_running(Mode::Image) {
            return Ok(json!({ "confirm": "Une image est en cours de création : la lancer à la place l'annulera." }));
        }
        if !p.force && self.chat.reply.lock().unwrap().active {
            return Ok(json!({ "confirm": "Une réponse est en cours d'écriture : elle sera interrompue." }));
        }
        let had_engine = self.runner.lock().unwrap().running();
        if had_engine {
            self.chat.cancel();
            self.runner.lock().unwrap().stop();
            std::thread::sleep(std::time::Duration::from_millis(2300)); // prochain relevé matériel
        }
        let duration = p.duration.clamp(5, 120);
        // audio.cpp (musique) ne tourne ici qu'en version processeur, et « mem_saver » est toujours
        // activé (voir runner::Runner::audio) : on évalue donc toujours en mode Eco, sans RAM virtuelle.
        let machine = self.machine(Ram::Eco, false);
        let gguf = music::gguf_path(&root);
        let size = std::fs::metadata(&gguf).map(|m| m.len()).unwrap_or(music::WEIGHTS_SIZE);
        let verdict = compat::evaluate(&machine, Kind::Audio, size, duration, music::DISPLAY_NAME, true);
        if verdict.level == "red" && !p.force { return Ok(json!({ "confirm": verdict.reason })); }
        let estimate = verdict.audio_secs.map_or(60.0, |(lo, hi)| (lo + hi) / 2.0);
        let folder = p.output_dir.trim().trim_matches('"');
        let folder = PathBuf::from(if folder.is_empty() { runner::OUTPUTS_AUDIO } else { folder });
        let request = runner::AudioRequest { prompt: &tags, folder: &folder, duration, seed: p.seed };
        let output = {
            let mut r = self.runner.lock().unwrap();
            r.audio(&exe, music::DISPLAY_NAME, &gguf, request, machine.cores, estimate)?
        };
        let file = output.file_name().map(|n| n.to_string_lossy().into_owned());
        self.remember_audio(output);
        Ok(json!({ "ok": true, "file": file, "prompt": tags }))
    }


    /// Reformule ou détaille une description d'image avec le modèle de texte déjà chargé.
    fn start_rewrite(&self, p: &Params) -> Result<Value, String> {
        let mode = prompt::Mode::parse(&p.mode).ok_or("Mode inconnu.")?;
        let (messages, max_tokens) = prompt::build_messages(mode, &p.prompt)?;
        {
            let mut r = self.runner.lock().unwrap();
            if !r.is_running(Mode::Chat) || !r.task.as_ref().is_some_and(|t| t.ready) {
                return Err("Le modèle de texte n'est pas prêt : réessaie dans un instant.".into());
            }
        }
        let id = self.chat.send(messages, max_tokens, Some(0.7))?;
        Ok(json!({ "id": id, "max_tokens": max_tokens }))
    }

    fn open_folder(&self, p: &Params) -> Result<Value, String> {
        let dir = match p.folder.as_str() {
            "image" => self.image_path(&p.name).and_then(|f| f.parent().map(PathBuf::from)).ok_or("Image introuvable.")?,
            "audio" => self.audio_path(&p.name).and_then(|f| f.parent().map(PathBuf::from)).ok_or("Musique introuvable.")?,
            "outputs" => PathBuf::from(runner::OUTPUTS),
            "outputs_audio" => PathBuf::from(runner::OUTPUTS_AUDIO),
            _ => self.root(),
        };
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dir: PathBuf = std::path::absolute(dir).map_err(|e| e.to_string())?.components().collect();
        let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
        std::process::Command::new(program).arg(dir).spawn().map_err(|e| e.to_string())?;
        Ok(json!({ "ok": true }))
    }

    fn api(&self, route: &str, p: Params) -> Result<Value, String> {
        match route {
            "status" => Ok(self.status()),
            "search" => Ok(json!({ "models": self.hf.search(&p.q, &p.kind, &p.sort)? })),
            "files" => self.files(&p),
            "speedtest" => self.speed_test(&p),
            "download" => {
                let file = self.find_file(&p)?;
                // On garde l'empreinte du fichier publié : elle permettra de voir plus tard s'il a changé.
                let record = self.hf.remote(&p.repo).ok().and_then(|(_, oids)| {
                    let oid = file.parts.first().and_then(|f| oids.get(&f.0)).cloned()?;
                    Some((versions::key(&p.repo, &file), oid))
                });
                self.downloads.start(self.hf.clone(), self.root(), p.repo.clone(), format!("{}/{}", p.repo, file.name), file.parts, false, record)?;
                Ok(json!({ "ok": true }))
            }
            // Compare les IA téléchargées à Hugging Face (une requête par dépôt).
            "models_check" => Ok(json!({ "models": versions::check(&self.hf, &self.root()) })),
            // Télécharge la nouvelle version d'un modèle ; l'ancien fichier n'est remplacé qu'une fois le nouveau complet.
            "model_update" => self.update_model(&p),
            "cancel" => { self.downloads.cancel(); Ok(json!({ "ok": true })) }
            "local" => {
                let models = storage::scan(&self.root());
                let used: u64 = models.iter().map(|m| m.size).sum();
                Ok(json!({ "models": models, "used": used }))
            }
            "delete" => {
                if self.downloads.job.lock().unwrap().active { return Err("Mets d'abord le téléchargement en pause.".into()); }
                if self.compressor.state.lock().unwrap().active { return Err("Attends la fin de la compression.".into()); }
                Ok(json!({ "freed": storage::delete(&self.root(), &p.name)? }))
            }
            "run" => self.run_model(&p),
            "compress" => {
                // Le fichier vient toujours du scan du dossier, jamais d'un chemin libre.
                let root = self.root();
                let model = storage::scan(&root).into_iter().find(|m| m.name == p.name && !m.partial).ok_or("Modèle introuvable.")?;
                if model.files.len() != 1 { return Err("Les modèles en plusieurs parties ne sont pas pris en charge ici.".into()); }
                let cfg = self.config.read().unwrap().clone();
                let threads = self.hw.read().unwrap().cores.max(1);
                let is_image = p.kind == "image" || p.kind == "video" || {
                    let low = model.name.to_ascii_lowercase();
                    low.ends_with(".safetensors") || low.ends_with(".ckpt")
                        || low.contains("qwen-image") || low.contains("qwen_image")
                        || low.contains("flux") || low.contains("sdxl")
                        || low.contains("stable-diffusion") || low.contains("z-image")
                        || low.contains("z_image") || low.contains("lustify")
                        || low.contains("realistic") || low.contains("dreamshaper")
                        || low.contains("juggernaut") || low.contains("wan2")
                };
                let tools = jobs::EngineTools { llama_exe: cfg.llama_exe, sd_exe: cfg.sd_exe, is_image, threads };
                self.compressor.start(root.join(&model.files[0]), model.name, &p.mode, tools)?;
                Ok(json!({ "ok": true }))
            }
            "compress_cancel" => { self.compressor.cancel(); Ok(json!({ "ok": true })) }
            "stop" => {
                self.chat.cancel();
                self.runner.lock().unwrap().stop();
                Ok(json!({ "ok": true }))
            }
            "log" => Ok(json!({ "log": runner::Runner::log_tail(4000) })),
            "chat" => {
                if !self.runner.lock().unwrap().is_running(Mode::Chat) { return Err("Lance d'abord un modèle de texte.".into()); }
                if p.messages.is_empty() { return Err("Message vide.".into()); }
                let id = self.chat.send(p.messages, p.max_tokens.clamp(32, 8192), p.temperature.map(|t| (t as f64).clamp(0.0, 2.0)))?;
                Ok(json!({ "id": id }))
            }
            "chat_stop" => { self.chat.cancel(); Ok(json!({ "ok": true })) }
            "gallery" => Ok(self.gallery()),
            "delete_image" => {
                let path = self.image_path(&p.name).ok_or("Image introuvable.")?;
                std::fs::remove_file(path).map_err(|e| e.to_string())?;
                Ok(json!({ "ok": true }))
            }
            "music_engine_install" => self.install_music_engine(),
            "music_install" => self.install_music_model(),
            "music_run" => self.run_music(&p),
            "music_gallery" => Ok(self.audio_gallery()),
            "delete_audio" => {
                let path = self.audio_path(&p.name).ok_or("Musique introuvable.")?;
                std::fs::remove_file(path).map_err(|e| e.to_string())?;
                Ok(json!({ "ok": true }))
            }
            "open_folder" => self.open_folder(&p),
            // Mode projet : écrire / lire dans un dossier choisi (voir project.rs : jamais en dehors de ce dossier).
            // Voix : lecture à voix haute et dictée (voir voice.rs).
            "voice_speak" => { voice::speak(&p.prompt, &p.lang)?; Ok(json!({ "ok": true })) }
            "voice_stop" => { voice::stop_speaking(); Ok(json!({ "ok": true })) }
            "voice_state" => Ok(json!({ "speaking": voice::is_speaking() })),
            "voice_record_start" => { voice::record_start()?; Ok(json!({ "ok": true })) }
            "voice_record_stop" => Ok(json!({ "text": voice::record_stop(&p.lang)? })),
            "project_write" => Ok(json!(project::write_file(&p.folder, &p.name, &p.prompt, p.force)?)),
            "project_tree" => Ok(json!({ "files": project::tree(&p.folder)? })),
            "project_read" => Ok(json!({ "text": project::read_file(&p.folder, &p.name)? })),
            "project_open" => {
                let dir = std::path::absolute(PathBuf::from(p.folder.trim())).map_err(|e| e.to_string())?;
                if !dir.is_dir() { return Err("Ce dossier n'existe pas.".into()); }
                let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
                std::process::Command::new(program).arg(dir).spawn().map_err(|e| e.to_string())?;
                Ok(json!({ "ok": true }))
            }
            // Charge un .safetensors (ou tous ceux d'un dossier) du PC dans « Mes modèles ».
            "import_local" => {
                let path = p.folder.trim().trim_matches('"');
                if path.is_empty() { return Err("Choisis un fichier ou un dossier.".into()); }
                let free = hardware::disk_for(&self.root()).map(|d| d.free);
                import::start(&self.import, self.root(), PathBuf::from(path), free)?;
                Ok(json!({ "ok": true }))
            }
            "import_status" => Ok(json!(*self.import.lock().unwrap())),
            "browse" => Ok(json!({ "path": dialog::pick(p.kind == "file")? })),
            "rewrite" => self.start_rewrite(&p),
            "config" => {
                let c = self.config.read().unwrap().clone();
                // Le jeton n'est jamais renvoyé en entier (il reste affiché comme déjà réglé, sans sa valeur).
                let has_hf_token = !c.hf_token.trim().is_empty();
                let mut v = json!(c);
                v["hf_token"] = json!("");
                v["has_hf_token"] = json!(has_hf_token);
                Ok(v)
            }
            "engines_install" => self.install_engines(p.force),
            "update_check" => {
                let source = self.update_source();
                Ok(match update::check(&self.hf, &source)? { Some(i) => json!(i), None => json!({ "none": true }) })
            }
            "update_install" => self.install_update(),
            // Appelé par la fenêtre une fois l'installateur lancé : on libère les moteurs puis on se ferme.
            "quit" => {
                self.shutdown();
                std::thread::spawn(|| { std::thread::sleep(std::time::Duration::from_millis(300)); std::process::exit(0) });
                Ok(json!({ "ok": true }))
            }
            "save_config" => {
                if self.downloads.job.lock().unwrap().active { return Err("Impossible pendant un téléchargement.".into()); }
                let dir = p.models_dir.trim().trim_matches('"');
                if dir.is_empty() { return Err("Le dossier ne peut pas être vide.".into()); }
                std::fs::create_dir_all(dir).map_err(|e| format!("Dossier inutilisable : {e}"))?;
                // Jeton vide dans la demande = on garde celui déjà enregistré (il n'est jamais renvoyé par "config").
                let hf_token = p.hf_token.trim().to_string();
                let hf_token = if hf_token.is_empty() { self.config.read().unwrap().hf_token.clone() } else { hf_token };
                let new = Config {
                    models_dir: dir.into(),
                    llama_exe: p.llama_exe.trim().trim_matches('"').into(),
                    sd_exe: p.sd_exe.trim().trim_matches('"').into(),
                    audio_exe: self.config.read().unwrap().audio_exe.clone(),
                    hf_token,
                    update_source: String::new(),
                    max_ram_gb: {
                        let total = self.hw.read().unwrap().ram_total as f64 / (1u64 << 30) as f64;
                        if !p.max_ram_gb.is_finite() || p.max_ram_gb < 0.0 { return Err("RAM maximale invalide.".into()); }
                        if p.max_ram_gb > 0.0 && p.max_ram_gb < 1.0 { return Err("RAM maximale : 1 Go au minimum (ou 0 pour ne pas limiter).".into()); }
                        if p.max_ram_gb > total { return Err(format!("Ton PC n'a que {total:.1} Go de RAM : choisis {total:.1} Go au maximum.")); }
                        (p.max_ram_gb * 10.0).round() / 10.0
                    },
                };
                std::fs::write(CONFIG_FILE, serde_json::to_vec_pretty(&new).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                self.hf.set_token(Some(new.hf_token.clone()).filter(|t| !t.is_empty()));
                *self.config.write().unwrap() = new;
                Ok(json!({ "ok": true }))
            }
            _ => Err("Route inconnue.".into()),
        }
    }

    /// Arrête tout proprement à la fermeture : aucun moteur ne reste caché en mémoire.
    pub fn shutdown(&self) {
        self.chat.cancel();
        self.downloads.cancel(); // le fichier partiel permet de reprendre plus tard
        self.compressor.cancel();
        self.runner.lock().unwrap_or_else(|e| e.into_inner()).stop();
    }
}

pub(crate) fn open_browser(url: &str) {
    let result = if cfg!(windows) {
        std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() { eprintln!("Impossible d'ouvrir : {url}"); }
}

/// Surveille la RAM du moteur une fois par seconde et le ralentit ×5 s'il devient dangereux (voir guard.rs).
fn start_guard(app: &Arc<App>) {
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let app = app.clone();
    std::thread::Builder::new().name("garde-ram".into()).spawn(move || {
        let (mut slowed, mut paused, mut last_pid, mut last_check) = (false, false, 0u32, Instant::now() - Duration::from_secs(5));
        loop {
            let pid = { let mut r = app.runner.lock().unwrap(); if r.running() { r.pid() } else { None } };
            let Some(pid) = pid else {
                paused = false; last_pid = 0;
                if slowed { slowed = false; app.slowed.store(false, Relaxed); }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            if pid != last_pid { last_pid = pid; paused = false; } // nouveau moteur : il n'est pas en pause
            if last_check.elapsed() >= Duration::from_secs(1) {
                last_check = Instant::now();
                let engine = hardware::process_memory(pid).unwrap_or(0);
                let (total, available) = { let h = app.hw.read().unwrap(); (h.ram_total, h.ram_available) };
                let cap = app.ram_cap();
                slowed = guard::decide(slowed, engine, total, available) || guard::over_cap(slowed, engine, cap);
                app.slowed.store(slowed, Relaxed);
            }
            if slowed {
                // 50 ms de travail, 200 ms de pause : 5 fois plus lent.
                if paused { guard::set_paused(pid, false); paused = false; std::thread::sleep(Duration::from_millis(guard::RUN_MS)); }
                else { guard::set_paused(pid, true); paused = true; std::thread::sleep(Duration::from_millis(guard::PAUSE_MS)); }
            } else {
                if paused { guard::set_paused(pid, false); paused = false; }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }).ok();
}

fn new_app() -> Arc<App> {
    let config: Config = std::fs::read(CONFIG_FILE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let hf = hf::Hf::new();
    // Jeton enregistré depuis une session précédente (voir Config.hf_token et "save_config").
    if !config.hf_token.trim().is_empty() { hf.set_token(Some(config.hf_token.clone())); }
    let app = Arc::new(App {
        hw: hardware::start(),
        hf: Arc::new(hf),
        downloads: Arc::default(),
        runner: Mutex::default(),
        chat: Arc::default(),
        config: Arc::new(RwLock::new(config)),
        images: Mutex::new(std::fs::read(IMAGES_FILE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()),
        audios: Mutex::new(std::fs::read(AUDIOS_FILE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()),
        compressor: Arc::default(),
        slowed: Default::default(),
        engines: Default::default(),
        update: Default::default(),
        import: Default::default(),
        music: Default::default(),
    });
    app.adopt_engines();
    app.update_engines_in_background();
    start_guard(&app);
    app
}

fn main() {
    #[cfg(not(feature = "dev-server"))]
    window::run();
    // Réservé aux tests automatiques : jamais compilé dans l'application livrée.
    #[cfg(feature = "dev-server")]
    dev_server::run(new_app());
}
