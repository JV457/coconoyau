//! Un seul moteur à la fois : llama.cpp (texte) OU stable-diffusion.cpp (image).
//! Les options mémoire sont choisies d'après le `--help` du moteur installé,
//! car leurs noms changent d'une version à l'autre.
use crate::compat::{self, Family, Ram};
use crate::image_post::{self, Compression};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const LLM_PORT: u16 = 8081;
const LOG: &str = "moteur.log";
pub const OUTPUTS: &str = "./outputs/images";
pub const OUTPUTS_AUDIO: &str = "./outputs/musique";

fn strings(list: &[&str]) -> Vec<String> { list.iter().map(|s| s.to_string()).collect() }

/// Options d'économie de RAM pour llama-server.
pub fn llama_ram_flags(help: &str, ram: Ram) -> Vec<String> {
    let mut f = Vec::new();
    if ram == Ram::Normal { return f; }
    let cache = if ram == Ram::Ultra { "q4_0" } else { "q8_0" };
    // 1. Lecture du modèle directement depuis le disque (mmap).
    if help.contains("--load-mode") { f.extend(strings(&["--load-mode", "mmap"])); }
    else if help.contains(" --mmap") { f.push("--mmap".into()); }
    // (anciennes versions sans ces options : mmap est déjà actif par défaut)

    // 2. Flash Attention, puis cache KV en q8_0 (qui en a besoin).
    if help.contains("--flash-attn") {
        let takes_value = help.lines().any(|l| l.contains("--flash-attn") && l.contains("on|off"));
        f.extend(strings(if takes_value { &["--flash-attn", "on"] } else { &["--flash-attn"] }));
        if help.contains("--cache-type-k") && help.contains("--cache-type-v") {
            f.extend(strings(&["--cache-type-k", cache, "--cache-type-v", cache]));
        }
    }
    // 3. Un seul utilisateur, et pas de cache de requêtes gardé en RAM.
    if help.contains("--parallel") { f.extend(strings(&["--parallel", "1"])); }
    if help.contains("--cache-ram") { f.extend(strings(&["--cache-ram", "0"])); }
    // 4. Mode minimal : le texte est traité par petits lots (tampons plus petits, lecture plus lente).
    if ram == Ram::Ultra && help.contains("--ubatch-size") { f.extend(strings(&["--batch-size", "256", "--ubatch-size", "64"])); }
    f
}

/// Options d'économie de RAM pour stable-diffusion.cpp.
pub fn sd_ram_flags(help: &str, ram: Ram, model: &str) -> Vec<String> {
    let mut f = Vec::new();
    if ram == Ram::Normal { return f; }
    // Mode minimal : les poids non quantifiés sont convertis en 4 bits au chargement.
    if ram == Ram::Ultra && help.contains("--type") && !model.to_lowercase().ends_with(".gguf") {
        f.extend(strings(&["--type", "q4_0"]));
    }
    if help.contains("--mmap") { f.push("--mmap".into()); }
    if help.contains("--flash-attn") { f.extend(strings(&["--flash-attn", "on"])); }
    else if help.contains("--diffusion-fa") { f.push("--diffusion-fa".into()); }
    // Décodage de l'image par petites tuiles : gros gain au moment le plus gourmand.
    if help.contains("--vae-tiling") { f.push("--vae-tiling".into()); }
    f
}

/// Modèles distillés qui supportent une passe unique (CFG = 1.0) sans perdre la cohérence du prompt :
/// variantes Turbo / Lightning / LCM / Hyper / Schnell / Z-Image.
/// ATTENTION : Qwen Image 2.1, Flux Dev, SDXL et SD 1.5 standard ne sont PAS distillés — à CFG 1.0
/// ils ignorent quasiment la description et produisent des images floues/hors-sujet.
pub fn supports_single_pass_cfg(model: &str) -> bool {
    let low = model.to_ascii_lowercase();
    ["turbo", "lightning", "lcm", "hyper", "schnell", "distill", "z-image", "z_image"]
        .iter().any(|k| low.contains(k))
}

/// Options d'accélération et d'optimisation pour `sd-cli` (compression simple ou double).
pub fn sd_speed_flags(help: &str, model: &str, gen_w: u32, gen_h: u32, compression: Compression) -> Vec<String> {
    let mut f = Vec::new();
    if compression == Compression::None { return f; }
    // Cache des étapes intermédiaires (DiT = easycache, UNet = ucache) : saute les passes redondantes
    // avec un seuil conservateur (0.15) pour ne pas détruire les détails ni sauter la moitié des étapes.
    if help.contains("--cache-mode") {
        let heavy = compat::image_family(model) == Family::Heavy;
        if heavy && help.contains("easycache") {
            f.extend(strings(&["--cache-mode", "easycache"]));
            if compression == Compression::Double && help.contains("--cache-option") {
                f.extend(strings(&["--cache-option", "threshold=0.15"]));
            }
        } else if !heavy && help.contains("ucache") {
            f.extend(strings(&["--cache-mode", "ucache"]));
        }
    }
    // En double compression : CFG = 1.0 (1 passe) uniquement pour les modèles distillés (Turbo/Z-Image/Schnell).
    // Pour Qwen Image / Flux Dev : CFG 3.5 ; pour SD 1.5 / SDXL classique : CFG 5.0 (fidélité au prompt préservée).
    if compression == Compression::Double && help.contains("--cfg-scale") {
        let cfg = if supports_single_pass_cfg(model) {
            "1.0"
        } else if compat::image_family(model) == Family::Heavy {
            "3.5"
        } else {
            "5.0"
        };
        f.extend(strings(&["--cfg-scale", cfg]));
    }
    // Sur les grandes images, des tuiles VAE plus larges (512×512, recouvrement réduit) évitent de recalculer 3× les bords.
    if (gen_w > 640 || gen_h > 640) && help.contains("--vae-tiling") {
        if help.contains("--vae-tile-size") { f.extend(strings(&["--vae-tile-size", "512x512"])); }
        if help.contains("--vae-tile-overlap") { f.extend(strings(&["--vae-tile-overlap", "0.125"])); }
    }
    f
}

/// Prépare un moteur sans qu'une fenêtre noire n'apparaisse sous Windows.
fn hidden(exe: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Lit l'aide du moteur (10 s maximum).
pub(crate) fn help_text(exe: &str) -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("coconoyau_help_{}.txt", std::process::id()));
    let out = File::create(&path).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut child = hidden(exe).arg("--help").stdin(Stdio::null()).stdout(out).stderr(err)
        .spawn().map_err(|e| format!("Ce moteur ne démarre pas : {e}"))?;
    let start = Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if start.elapsed() > Duration::from_secs(10) { let _ = child.kill(); break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.wait();
    let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
    let _ = std::fs::remove_file(path);
    Ok(text)
}

/// Progression de l'image : dernière ligne "|===>  | 5/20 - 12.34s/it".
/// Renvoie (étape, secondes par étape).
pub fn parse_progress(log: &str, steps: u32) -> Option<(u32, f64)> {
    log.split(['\r', '\n']).rev().find_map(|line| {
        let (left, right) = line.split_once(" - ")?;
        let (step, total) = left.rsplit('|').next()?.trim().split_once('/')?;
        // Seule la barre d'échantillonnage a ce nombre d'étapes et une unité en "it".
        if total.trim().parse::<u32>().ok()? != steps { return None; }
        let speed = right.trim_start();
        let end = speed.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let value: f64 = speed[..end].parse().ok()?;
        let unit = &speed[end..];
        let secs = if unit.starts_with("s/it") { value }
            else if unit.starts_with("it/s") && value > 0.0 { 1.0 / value }
            else { return None };
        Some((step.trim().parse().ok()?, secs))
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode { Chat, Image, Audio }

pub struct Task {
    pub mode: Mode,
    pub model: String,
    pub started: Instant,
    /// Durée estimée : chargement (chat) ou génération complète (image).
    pub estimate: f64,
    pub steps: u32,
    pub output: Option<PathBuf>,
    pub ready: bool,
    pub options: String,
    /// Taille du contexte du chat en cours.
    pub ctx: u32,
    /// Taille du modèle sur le disque, et plus forte RAM mesurée pour le moteur.
    pub model_bytes: u64,
    pub peak_ram: u64,
    pub finished_secs: Option<f64>,
    /// Vrai si cette tâche est elle-même une nouvelle tentative automatique
    /// sans options d'économie de RAM (voir `retry`).
    pub retried: bool,
    /// Permet de relancer le même modèle sans les options d'économie de RAM si le moteur
    /// plante avant d'être prêt : certains modèles sont incompatibles avec ces options
    /// (vu en pratique avec l'erreur « dflash requires ctx_other »), pas avec le moteur
    /// lui-même. `None` si la tâche a été lancée en RAM normale (rien à essayer de moins).
    pub retry: Option<RetrySpec>,
    /// Post-traitement asynchrone d'une image (agrandissement HD + compression fichier).
    pub post: Option<PostImage>,
}

#[derive(Clone, Default)]
pub enum PostState {
    #[default]
    Pending,
    Working,
    Done,
    Failed(String),
}

#[derive(Clone)]
pub struct PostImage {
    pub raw: PathBuf,
    pub final_path: PathBuf,
    pub target_w: u32,
    pub target_h: u32,
    pub mode: Compression,
    pub state: Arc<Mutex<PostState>>,
}

/// Tout ce qu'il faut pour relancer un chat identique, en RAM normale, si le moteur
/// plante avec les options d'économie de RAM.
#[derive(Clone)]
pub struct RetrySpec {
    pub exe: String,
    pub model: PathBuf,
    pub mmproj: Option<PathBuf>,
    pub ctx: u32,
    pub threads: usize,
    pub gpu: bool,
    pub load_secs: f64,
}

#[derive(Default)]
pub struct Runner {
    child: Option<Child>,
    pub task: Option<Task>,
}

pub struct ImageRequest<'a> {
    pub prompt: &'a str,
    pub negative: &'a str,
    pub folder: &'a Path,
    /// Largeur et hauteur en pixels (multiples de 64).
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    /// None = graine au hasard ; un nombre = même image à chaque fois pour la même description.
    pub seed: Option<i64>,
    /// Encodeur de texte (--llm) et VAE (--vae) pour les modèles Qwen Image, dont le fichier
    /// du modèle ne contient que le transformeur de diffusion.
    pub qwen_parts: Option<(PathBuf, PathBuf)>,
    /// Niveau de compression (aucune, simple ou double).
    pub compression: Compression,
}

pub struct AudioRequest<'a> {
    pub prompt: &'a str,
    pub folder: &'a Path,
    /// Durée demandée, en secondes.
    pub duration: u32,
    /// None = graine au hasard ; un nombre = même musique à chaque fois pour la même description.
    pub seed: Option<i64>,
}

/// Format de l'image : carré, portrait, paysage ou Full HD 16:9 (1920×1080).
pub fn dimensions(size: u32, ratio: &str) -> (u32, u32) {
    if ratio == "hd1080" { return (1920, 1080); }
    if ratio == "hd720" { return (1280, 720); }
    let size = size.clamp(256, 1536) / 64 * 64;
    let long = ((size as f64 * 1.5) as u32 / 64 * 64).min(1536);
    match ratio { "portrait" => (size, long), "landscape" => (long, size), _ => (size, size) }
}

impl Runner {
    /// Détecte la fin du processus. Un processus terminé rend toute sa mémoire à Windows.
    pub fn running(&mut self) -> bool {
        let Some(c) = &mut self.child else { return false };
        if matches!(c.try_wait(), Ok(None)) { return true; }
        self.child = None;
        if let Some(t) = &mut self.task { t.finished_secs = Some(t.started.elapsed().as_secs_f64()); }
        false
    }

    pub fn pid(&self) -> Option<u32> { self.child.as_ref().map(Child::id) }

    pub fn set_model_bytes(&mut self, bytes: u64) {
        if let Some(t) = &mut self.task { t.model_bytes = bytes; }
    }

    pub fn is_running(&mut self, mode: Mode) -> bool {
        self.running() && self.task.as_ref().is_some_and(|t| t.mode == mode)
    }

    /// Arrête le moteur et attend sa fin : la RAM est libérée au retour de la fonction.
    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(post) = self.task.as_ref().and_then(|t| t.post.as_ref()) {
            if post.raw != post.final_path { let _ = std::fs::remove_file(&post.raw); }
        }
        self.task = None;
    }

    fn spawn(&mut self, exe: &str, args: &[String]) -> Result<(), String> {
        let log = File::create(LOG).map_err(|e| e.to_string())?;
        let err = log.try_clone().map_err(|e| e.to_string())?;
        // Arguments passés un par un : aucun interpréteur de commandes.
        let child = hidden(exe).args(args).stdin(Stdio::null()).stdout(log).stderr(err)
            .spawn().map_err(|e| format!("Lancement impossible : {e}"))?;
        self.child = Some(child);
        Ok(())
    }

    fn check(exe: &str) -> Result<(), String> {
        if Path::new(exe).is_file() { Ok(()) }
        else { Err("Moteur introuvable : indique le chemin du .exe dans l'onglet Réglages.".into()) }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn chat(&mut self, exe: &str, name: &str, model: &Path, mmproj: Option<&Path>, ctx: u32, threads: usize, gpu: bool, ram: Ram, load_secs: f64) -> Result<(), String> {
        Self::check(exe)?;
        self.stop(); // un seul moteur à la fois
        std::net::TcpListener::bind(("127.0.0.1", LLM_PORT))
            .map_err(|_| format!("Le port {LLM_PORT} est déjà utilisé (un autre llama-server tourne ?)."))?;
        let mut args: Vec<String> = vec![
            "-m".into(), model.display().to_string(),
            "-c".into(), ctx.to_string(),
            "-t".into(), threads.to_string(),
            "-ngl".into(), if gpu { "99" } else { "0" }.into(),
            "--host".into(), "127.0.0.1".into(),
            "--port".into(), LLM_PORT.to_string(),
        ];
        // Vision : le fichier mmproj apprend au moteur à lire les images.
        if let Some(p) = mmproj { args.extend(["--mmproj".into(), p.display().to_string()]); }
        let extra = if ram == Ram::Normal { Vec::new() } else { llama_ram_flags(&help_text(exe)?, ram) };
        args.extend(extra.clone());
        self.spawn(exe, &args)?;
        // Si des options d'économie de RAM sont utilisées, on garde de quoi relancer sans elles
        // au cas où le moteur planterait avant d'être prêt (voir `RetrySpec`).
        let retry = (ram != Ram::Normal).then(|| RetrySpec {
            exe: exe.to_string(), model: model.to_path_buf(), mmproj: mmproj.map(Path::to_path_buf),
            ctx, threads, gpu, load_secs,
        });
        self.task = Some(Task { mode: Mode::Chat, model: name.into(), started: Instant::now(), estimate: load_secs, steps: 0, output: None, ready: false, options: extra.join(" "), ctx, model_bytes: 0, peak_ram: 0, finished_secs: None, retried: false, retry, post: None });
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn image(&mut self, exe: &str, name: &str, model: &Path, req: ImageRequest, threads: usize, ram: Ram, estimate: f64) -> Result<PathBuf, String> {
        Self::check(exe)?;
        self.stop(); // ferme le modèle texte AVANT de charger le modèle d'image
        std::fs::create_dir_all(req.folder).map_err(|e| format!("Dossier de sauvegarde inutilisable : {e}"))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let folder = std::path::absolute(req.folder).map_err(|e| e.to_string())?;
        let ext = req.compression.extension();
        let output = folder.join(format!("image_{stamp}.{ext}"));
        let (gen_w, gen_h) = image_post::generation_dimensions(req.width, req.height, req.compression);
        let needs_post = req.compression != Compression::None || (gen_w, gen_h) != (req.width, req.height);
        let sd_output = if needs_post { folder.join(format!(".image_{stamp}.raw.png")) } else { output.clone() };
        let help = help_text(exe)?;
        let mut args: Vec<String> = Vec::new();
        match &req.qwen_parts {
            // Qwen Image : le .gguf est le transformeur seul ; l'encodeur de texte et le VAE sont à côté.
            Some((llm, vae)) => args.extend([
                "--diffusion-model".into(), model.display().to_string(),
                "--llm".into(), llm.display().to_string(),
                "--vae".into(), vae.display().to_string(),
                "--offload-to-cpu".into(),
            ]),
            None => args.extend(["-m".into(), model.display().to_string()]),
        }
        args.extend([
            "-p".into(), req.prompt.to_string(),
            "-o".into(), sd_output.display().to_string(),
            "-W".into(), gen_w.to_string(), "-H".into(), gen_h.to_string(),
            "--steps".into(), req.steps.to_string(),
            "-t".into(), threads.to_string(),
        ]);
        // En double compression, CFG = 1.0 (1 passe) uniquement pour les modèles compatibles (Flow/DiT/Turbo) :
        // dans ce cas le prompt négatif est ignoré ; pour SD 1.5 / SDXL classique on le conserve.
        let model_str = model.display().to_string();
        let single_pass = req.compression == Compression::Double && supports_single_pass_cfg(&model_str);
        if !single_pass && !req.negative.is_empty() {
            args.extend(["--negative-prompt".into(), req.negative.to_string()]);
        }
        if let Some(seed) = req.seed { args.extend(["-s".into(), seed.to_string()]); }
        let mut extra = if ram == Ram::Normal { Vec::new() } else { sd_ram_flags(&help, ram, &model_str) };
        // Sur une petite image générée (<= 640×640), --vae-tiling découpe inutilement en plusieurs tuiles (~4-6× plus lent).
        if gen_w <= 640 && gen_h <= 640 {
            extra.retain(|f| f != "--vae-tiling");
        }
        let speed = sd_speed_flags(&help, &model_str, gen_w, gen_h, req.compression);
        extra.extend(speed);
        args.extend(extra.clone());
        let mut opts_desc = extra.join(" ");
        if needs_post {
            let tag = format!("{} ({gen_w}×{gen_h} → {}×{})", req.compression.label(), req.width, req.height);
            opts_desc = if opts_desc.is_empty() { tag } else { format!("{tag} · {opts_desc}") };
        }
        let post = needs_post.then(|| PostImage {
            raw: sd_output,
            final_path: output.clone(),
            target_w: req.width,
            target_h: req.height,
            mode: req.compression,
            state: Arc::new(Mutex::new(PostState::Pending)),
        });
        self.spawn(exe, &args)?;
        self.task = Some(Task { mode: Mode::Image, model: name.into(), started: Instant::now(), estimate, steps: req.steps, output: Some(output.clone()), ready: false, options: opts_desc, ctx: 0, model_bytes: 0, peak_ram: 0, finished_secs: None, retried: false, retry: None, post });
        Ok(output)
    }

    /// Lance `sd-cli -M vid_gen` pour un modèle vidéo Wan (fichier .gguf) et écrit un .webm.
    #[allow(clippy::too_many_arguments)]
    pub fn video(&mut self, exe: &str, name: &str, model: &Path, root: &Path, prompt: &str, negative: &str, folder: &Path,
                 (width, height): (u32, u32), steps: u32, seed: Option<i64>, threads: usize, estimate: f64) -> Result<PathBuf, String> {
        Self::check(exe)?;
        let (vae, t5) = wan_parts(model, root);
        let vae = vae.ok_or("Il manque le VAE de Wan (wan_2.1_vae… pour Wan 2.1, Wan2.2_VAE… pour Wan 2.2) : télécharge-le dans le même dossier que le modèle.")?;
        let t5 = t5.ok_or("Il manque l'encodeur de texte umt5-xxl (umt5-xxl-encoder-….gguf) : télécharge-le dans le même dossier que le modèle.")?;
        self.stop();
        std::fs::create_dir_all(folder).map_err(|e| format!("Dossier de sauvegarde inutilisable : {e}"))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let folder = std::path::absolute(folder).map_err(|e| e.to_string())?;
        let output = folder.join(format!("video_{stamp}.webm"));
        let mut args: Vec<String> = vec![
            "-M".into(), "vid_gen".into(),
            "--diffusion-model".into(), model.display().to_string(),
            "--vae".into(), vae.display().to_string(),
            "--t5xxl".into(), t5.display().to_string(),
            "-p".into(), prompt.to_string(),
            "-o".into(), output.display().to_string(),
            "-W".into(), width.to_string(), "-H".into(), height.to_string(),
            "--video-frames".into(), "17".into(), "--fps".into(), "16".into(),
            "--steps".into(), steps.to_string(),
            "--cfg-scale".into(), "6".into(),
            "-t".into(), threads.to_string(),
            "--offload-to-cpu".into(), "--vae-tiling".into(),
        ];
        if !negative.is_empty() { args.extend(["--negative-prompt".into(), negative.to_string()]); }
        if let Some(seed) = seed { args.extend(["-s".into(), seed.to_string()]); }
        self.spawn(exe, &args)?;
        self.task = Some(Task { mode: Mode::Image, model: name.into(), started: Instant::now(), estimate, steps, output: Some(output.clone()), ready: false, options: "--offload-to-cpu --vae-tiling".into(), ctx: 0, model_bytes: 0, peak_ram: 0, finished_secs: None, retried: false, retry: None, post: None });
        Ok(output)
    }

    /// Lance `audiocpp_cli` (voir `engines::install`) pour écrire un fichier .wav.
    /// `model` pointe directement sur le fichier .gguf ; audio.cpp trouve tout seul, dans le
    /// même dossier, les petits fichiers d'accompagnement (encodeur de texte) installés à côté.
    pub fn audio(&mut self, exe: &str, name: &str, model: &Path, req: AudioRequest, threads: usize, estimate: f64) -> Result<PathBuf, String> {
        Self::check(exe)?;
        self.stop(); // un seul moteur à la fois
        std::fs::create_dir_all(req.folder).map_err(|e| format!("Dossier de sauvegarde inutilisable : {e}"))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let folder = std::path::absolute(req.folder).map_err(|e| e.to_string())?;
        let output = folder.join(format!("musique_{stamp}.wav"));
        let mut args: Vec<String> = vec![
            "--task".into(), "gen".into(),
            "--family".into(), "stable_audio".into(),
            "--model".into(), model.display().to_string(),
            "--backend".into(), "cpu".into(),
            "--text".into(), req.prompt.to_string(),
            "--duration-seconds".into(), req.duration.to_string(),
            "--out".into(), output.display().to_string(),
            "--threads".into(), threads.to_string(),
            // Libère la mémoire des étapes internes au fur et à mesure (voir compat::memory_needed) :
            // sur un PC faible, c'est ce qui permet au modèle de tenir en mémoire.
            "--session-option".into(), "stable_audio.mem_saver=true".into(),
        ];
        if let Some(seed) = req.seed { args.extend(["--request-option".into(), format!("seed={seed}")]); }
        self.spawn(exe, &args)?;
        self.task = Some(Task { mode: Mode::Audio, model: name.into(), started: Instant::now(), estimate, steps: 8, output: Some(output.clone()), ready: false, options: String::new(), ctx: req.duration, model_bytes: 0, peak_ram: 0, finished_secs: None, retried: false, retry: None, post: None });
        Ok(output)
    }

    pub fn log_tail(max: u64) -> String {
        let Ok(mut f) = File::open(LOG) else { return String::new() };
        let len = f.metadata().map_or(0, |m| m.len());
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(max)));
        let mut bytes = Vec::new();
        let _ = f.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

/// "a ,b,, a\n c " -> "a, b, c" : espaces nettoyés, doublons retirés.
/// Les virgules DANS une parenthèse de poids `(a, b:1.2)` ne coupent pas le tag ; les poids sont ensuite écrits
/// sous forme explicite (voir `weights`). Aucun mot n'est filtré.
pub fn clean_tags(raw: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    let joined = crate::weights::split_tags(raw).into_iter()
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|t| !t.is_empty() && seen.insert(t.to_lowercase()))
        .collect::<Vec<_>>()
        .join(", ");
    crate::weights::normalize(&joined)
}

/// Nom d'image généré par l'application, et rien d'autre (.png, .jpg ou .webp).
pub fn valid_image_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("image_") else { return false };
    let stem = rest.strip_suffix(".png")
        .or_else(|| rest.strip_suffix(".jpg"))
        .or_else(|| rest.strip_suffix(".webp"));
    stem.is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Nom de vidéo généré par l'application, et rien d'autre.
pub fn valid_video_name(name: &str) -> bool {
    name.strip_prefix("video_").and_then(|n| n.strip_suffix(".webm"))
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Image ou vidéo créée par l'application.
pub fn valid_output_name(name: &str) -> bool { valid_image_name(name) || valid_video_name(name) }

/// Pièces d'un modèle vidéo Wan : le VAE et l'encodeur de texte (umt5), cherchés d'abord à côté du
/// modèle, puis dans tout le dossier des modèles. Pour Wan 2.2 on prend le VAE « 2.2 », sinon le « 2.1 ».
pub fn wan_parts(model: &Path, root: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() { if depth > 0 { walk(&p, depth - 1, out); } } else { out.push(p); }
        }
    }
    let mut files = Vec::new();
    if let Some(d) = model.parent() { walk(d, 0, &mut files); }
    walk(root, 2, &mut files);
    let name = model.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let v22 = name.contains("2.2") || name.contains("2_2");
    let lower = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let is_gguf_or_st = |n: &str| n.ends_with(".gguf") || n.ends_with(".safetensors");
    let vae = files.iter().find(|p| { let n = lower(p); is_gguf_or_st(&n) && n.contains("vae") && (n.contains("2.2") || n.contains("2_2")) == v22 }).cloned();
    let t5 = files.iter().find(|p| { let n = lower(p); n.ends_with(".gguf") && n.contains("umt5") }).cloned()
        .or_else(|| files.iter().find(|p| { let n = lower(p); is_gguf_or_st(&n) && n.contains("umt5") }).cloned());
    (vae, t5)
}

/// Pièces dont un modèle Qwen Image a besoin en plus de son fichier : (dépôt, fichier, taille, SHA256).
/// Les tailles et empreintes sont celles publiées par Hugging Face : elles servent à refuser
/// tout fichier tronqué ou corrompu.
pub const QWEN_PARTS: [(&str, &str, u64, &str); 2] = [
    ("Comfy-Org/Qwen-Image-2.1", "vae/qwen_image_2.1_vae_bf16.safetensors", 675_509_688,
     "bb21f7473051e1ac368515dd3f2e15cd44d7a11748ee8823e1ddca3e4876b7c9"),
    ("Qwen/Qwen3-VL-8B-Instruct-GGUF", "Qwen3VL-8B-Instruct-Q4_K_M.gguf", 5_027_784_800,
     "67d1659bfe71b89d50b45a4ad1a9e5b997e5bb16ce5da66a6a6167abd569e9e2"),
];

/// Vrai pour un modèle Qwen Image au format GGUF (transformeur seul, sans encodeur de texte).
pub fn is_qwen_image_gguf(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("qwen-image") && n.ends_with(".gguf")
}

/// Chemins (encodeur de texte, VAE) déjà téléchargés dans le dossier des modèles, avec la
/// bonne taille ; `None` pour ce qui manque ou est incomplet.
pub fn qwen_parts(root: &Path) -> (Option<PathBuf>, Option<PathBuf>) {
    let find = |i: usize| {
        let (repo, file, size, _) = QWEN_PARTS[i];
        crate::storage::local_path(root, repo, file).filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == size))
    };
    (find(1), find(0))
}

/// Nom de musique généré par l'application, et rien d'autre.
pub fn valid_audio_name(name: &str) -> bool {
    name.strip_prefix("musique_").and_then(|n| n.strip_suffix(".wav"))
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qwen_image_gguf_needs_its_own_encoder_and_vae() {
        assert!(is_qwen_image_gguf("qwen-image-2.1-step90000-Q4_K_M.gguf"));
        assert!(!is_qwen_image_gguf("qwen-image-2.1-step90000-FP8-comfy.safetensors"));
        assert!(!is_qwen_image_gguf("flux1-dev-Q4_K_M.gguf"));
        let d = std::env::temp_dir().join(format!("qwen_parts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(qwen_parts(&d), (None, None));
        // Un fichier de la bonne taille est reconnu ; un fichier tronqué ne l'est pas.
        let (repo, file, size, _) = QWEN_PARTS[0];
        let path = crate::storage::local_path(&d, repo, file).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"tronque").unwrap();
        assert_eq!(qwen_parts(&d).1, None);
        std::fs::File::create(&path).unwrap().set_len(size).unwrap();
        assert_eq!(qwen_parts(&d).1, Some(path));
        assert_eq!(qwen_parts(&d).0, None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn wan_parts_pick_the_right_vae_and_encoder() {
        let d = std::env::temp_dir().join(format!("wan_parts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["wan2.1_t2v_1.3b-q4_0.gguf", "Wan2.2-TI2V-5B-Q3_K_S.gguf", "wan_2.1_vae_fp32-f16.gguf", "Wan2.2_VAE.safetensors", "umt5-xxl-encoder-q4_k_m.gguf"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        let name = |p: Option<PathBuf>| p.and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
        let (v, t) = wan_parts(&d.join("wan2.1_t2v_1.3b-q4_0.gguf"), &d);
        assert_eq!(name(v), "wan_2.1_vae_fp32-f16.gguf"); assert_eq!(name(t), "umt5-xxl-encoder-q4_k_m.gguf");
        let (v, _) = wan_parts(&d.join("Wan2.2-TI2V-5B-Q3_K_S.gguf"), &d);
        assert_eq!(name(v), "Wan2.2_VAE.safetensors");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn new_llama_syntax() {
        let help = "-fa, --flash-attn [on|off|auto]\n-ctk, --cache-type-k T\n-ctv, --cache-type-v T\n-lm, --load-mode MODE\n-np, --parallel N\n-cram, --cache-ram N\n-ub, --ubatch-size N";
        assert_eq!(llama_ram_flags(help, Ram::Eco).join(" "), "--load-mode mmap --flash-attn on --cache-type-k q8_0 --cache-type-v q8_0 --parallel 1 --cache-ram 0");
        let ultra = llama_ram_flags(help, Ram::Ultra).join(" ");
        assert!(ultra.contains("--cache-type-v q4_0") && ultra.ends_with("--batch-size 256 --ubatch-size 64"));
        assert!(llama_ram_flags(help, Ram::Normal).is_empty());
    }
    #[test]
    fn old_llama_syntax_and_no_flash_attention() {
        let old = "-fa, --flash-attn    enable Flash Attention\n--cache-type-k T\n--cache-type-v T\n--no-mmap";
        assert_eq!(llama_ram_flags(old, Ram::Eco).join(" "), "--flash-attn --cache-type-k q8_0 --cache-type-v q8_0");
        // Sans Flash Attention, on ne compresse pas le cache (le moteur refuserait).
        assert!(llama_ram_flags("--cache-type-k T --cache-type-v T", Ram::Eco).is_empty());
    }
    #[test]
    fn sd_flags() {
        assert_eq!(sd_ram_flags("--mmap --flash-attn --vae-tiling", Ram::Eco, "a.safetensors").join(" "), "--mmap --flash-attn on --vae-tiling");
        assert_eq!(sd_ram_flags("--diffusion-fa --type", Ram::Ultra, "a.safetensors").join(" "), "--type q4_0 --diffusion-fa");
        assert!(!sd_ram_flags("--type", Ram::Ultra, "a.gguf").contains(&"--type".to_string()));
    }
    #[test]
    fn tags_are_cleaned() {
        assert_eq!(clean_tags("  red   fox ,snow,, Snow\n, 4k , "), "red fox, snow, 4k");
        assert_eq!(clean_tags(" , "), "");
    }
    #[test]
    fn image_progress() {
        let log = "|####| 9/20 - 512.00MB/s\n\r|====>     |  3/20 - 12.50s/it - ETA 03:32\x1b[K\r|=====>    |  4/20 - 2.00it/s\x1b[K";
        assert_eq!(parse_progress(log, 20), Some((4, 0.5)));
        assert_eq!(parse_progress("| 3/20 - 12.50s/it", 20), Some((3, 12.5)));
        assert_eq!(parse_progress("| 3/8 - 1.00s/it", 20), None);
    }
    #[test]
    fn image_formats() {
        assert_eq!(dimensions(512, "square"), (512, 512));
        assert_eq!(dimensions(512, "portrait"), (512, 768));
        assert_eq!(dimensions(512, "landscape"), (768, 512));
        assert_eq!(dimensions(1024, "portrait"), (1024, 1536));
        assert_eq!(dimensions(1500, "portrait"), (1472, 1536)); // plafonné à 1536
        assert_eq!(dimensions(100, "carré"), (256, 256));
        assert_eq!(dimensions(512, "hd1080"), (1920, 1080));
        assert_eq!(dimensions(1024, "hd720"), (1280, 720));
    }

    #[test]
    fn speed_flags_for_compression() {
        let help = "--cache-mode easycache ucache --cache-option --cfg-scale --vae-tiling --vae-tile-size --vae-tile-overlap";
        assert!(sd_speed_flags(help, "qwen-image.gguf", 1920, 1088, Compression::None).is_empty());
        let s = sd_speed_flags(help, "qwen-image.gguf", 960, 544, Compression::Single).join(" ");
        assert!(s.contains("--cache-mode easycache") && !s.contains("--cfg-scale") && s.contains("--vae-tile-size 512x512"));
        // Qwen Image 2.1 n'est pas distillé : CFG 3.5 + EasyCache 0.15 pour garder une vraie compréhension du prompt.
        let d = sd_speed_flags(help, "qwen-image.gguf", 640, 352, Compression::Double).join(" ");
        assert!(d.contains("--cache-mode easycache") && d.contains("--cache-option threshold=0.15") && d.contains("--cfg-scale 3.5") && !d.contains("--vae-tile-size"));
        // Un modèle Turbo / Z-Image distillé passe bien en CFG 1.0 (1 passe).
        let turbo = sd_speed_flags(help, "z_image_turbo.gguf", 640, 352, Compression::Double).join(" ");
        assert!(turbo.contains("--cfg-scale 1.0"));
        // Un SDXL classique garde CFG 5.0 pour préserver la compréhension du prompt.
        let sdxl = sd_speed_flags(help, "lustify_v20_sdxl.gguf", 640, 352, Compression::Double).join(" ");
        assert!(sdxl.contains("--cache-mode ucache") && sdxl.contains("--cfg-scale 5.0"));
    }

    #[test]
    fn image_names() {
        assert!(valid_video_name("video_123.webm") && !valid_video_name("video_1.png") && !valid_video_name("../video_1.webm"));
        assert!(valid_output_name("image_1.png") && valid_output_name("image_2.jpg") && valid_output_name("image_3.webp") && valid_output_name("video_1.webm"));
        assert!(valid_image_name("image_123.png") && valid_image_name("image_456.jpg") && valid_image_name("image_789.webp"));
        for bad in ["../image_1.png", "image_.png", "image_1/../x.png", "a.png", "image_1.gif"] { assert!(!valid_image_name(bad)); }
    }
}
