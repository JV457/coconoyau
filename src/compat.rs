//! Calculateur "Puis-je le faire tourner ?" + estimations de temps.
//! Module sans aucune entrée/sortie : facile à tester et à ajuster.
use serde::Serialize;

pub const GB: f64 = 1_073_741_824.0;
/// Marge laissée à Windows en RAM.
const RAM_RESERVE: f64 = 0.8 * GB;
/// Marge laissée sur le disque.
pub const DISK_RESERVE: u64 = 1_073_741_824;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind { Text, Image, Audio }

/// Niveau d'économie de RAM choisi dans les réglages.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Ram {
    Normal,
    #[default]
    Eco,
    Ultra,
}

impl Ram {
    pub fn parse(s: &str) -> Ram {
        match s { "normal" => Ram::Normal, "ultra" => Ram::Ultra, _ => Ram::Eco }
    }
    /// Taille du cache KV par rapport au f16 : q8_0 ≈ 1/2, q4_0 ≈ 0,28.
    fn kv_factor(self) -> f64 {
        match self { Ram::Normal => 1.0, Ram::Eco => 0.5, Ram::Ultra => 0.28 }
    }
}

#[derive(Clone, Debug)]
pub struct Machine {
    pub ram_available: u64,
    /// RAM virtuelle (fichier d'échange) encore libre.
    pub swap_free: u64,
    /// Autoriser un modèle plus gros que la RAM libre, en s'appuyant sur la RAM virtuelle et le disque.
    pub virt: bool,
    /// Débit de lecture du disque, en octets par seconde.
    pub disk_rate: f64,
    /// VRAM libre d'un GPU dédié (None = mode CPU uniquement).
    pub vram_free: Option<u64>,
    pub disk_free: Option<u64>,
    pub cores: usize,
    pub avx: bool,
    pub avx2: bool,
    /// Débit mémoire mesuré au démarrage, en Go/s.
    pub mem_gbs: f64,
    pub ram: Ram,
}

#[derive(Serialize, Debug, Clone)]
pub struct Verdict {
    /// "green", "yellow" ou "red"
    pub level: &'static str,
    pub label: &'static str,
    pub reason: String,
    pub need_bytes: u64,
    pub mode: &'static str,
    pub tps: Option<(f64, f64)>,
    pub image_secs: Option<(f64, f64)>,
    /// Texte : durée d'une réponse d'environ 300 mots-tokens.
    pub answer_secs: Option<(f64, f64)>,
    /// Musique : durée de génération estimée (secondes), bornes basse/haute.
    pub audio_secs: Option<(f64, f64)>,
}

pub fn is_thinking(name: &str) -> bool {
    let n = name.to_lowercase();
    let words: Vec<&str> = n.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    words.iter().any(|w| matches!(*w, "r1" | "qwq" | "think" | "thinking" | "reasoning" | "reasoner"))
}

/// Part ajoutée pour le cache KV selon la taille du contexte.
pub fn kv_ratio(ctx: u32) -> f64 {
    match ctx { 0..=2048 => 0.15, 2049..=4096 => 0.20, _ => 0.25 }
}

/// Mémoire nécessaire. Au-delà de 8192 tokens, le cache grandit avec le contexte.
/// `ctx` sert aussi de durée demandée (en secondes) pour la musique (`Kind::Audio`) : paramètre
/// réutilisé plutôt qu'ajouté, pour ne pas changer la signature utilisée partout ailleurs.
pub fn memory_needed(kind: Kind, size: u64, ctx: u32, name: &str, ram: Ram) -> u64 {
    let s = size as f64;
    let total = match kind {
        Kind::Text => {
            let scale = (ctx as f64 / 8192.0).max(1.0);
            // Seul le cache est compressé : les poids gardent la taille du fichier.
            let kv = kv_ratio(ctx) * scale * ram.kv_factor();
            // En mode minimal, les petits lots réduisent aussi les tampons de calcul.
            let overhead = if ram == Ram::Ultra { 0.22 } else { 0.3 };
            s * (1.0 + kv) + overhead * GB
        }
        Kind::Image => {
            let work = match image_family(name) { Family::Sd15 => 1.2, Family::Sdxl => 2.8, Family::Heavy => 4.0 };
            s * 1.15 + work * GB
        }
        Kind::Audio => {
            // Mesure réelle (rapport interne de audio.cpp, Stable Audio 3 Small Music) : environ 3 Go de
            // RAM de travail (poids + calcul) avec l'option « mem_saver » activée, pour 120 secondes générées.
            // On suppose que ça grandit avec la durée demandée, et on garde une marge de sécurité
            // (jamais en dessous de ce qui serait nécessaire pour 15 secondes), car le but est de ne
            // jamais faire planter un PC déjà très juste en mémoire.
            let duration = (ctx as f64).max(15.0);
            let work = 1.0 + duration / 120.0 * 2.0;
            s * 1.1 + work * GB
        }
    };
    total as u64
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Family { Sd15, Sdxl, Heavy }

/// Quantifications légères conseillées, de la meilleure à la plus petite.
/// Renvoie (priorité, nom) : 0 = Q4_K_M, 1 = IQ4_XS, 2 = Q3_K_M.
pub fn quant_priority(name: &str) -> Option<(u8, &'static str)> {
    let n = name.to_uppercase();
    ["Q4_K_M", "IQ4_XS", "Q3_K_M"].iter().enumerate().find(|(_, q)| n.contains(*q)).map(|(i, q)| (i as u8, *q))
}

pub fn image_family(name: &str) -> Family {
    let n = name.to_lowercase();
    if ["flux", "sd3", "stable-diffusion-3", "qwen-image", "z-image", "chroma", "hidream"].iter().any(|k| n.contains(k)) {
        Family::Heavy
    } else if n.contains("xl") || n.contains("pony") || n.contains("illustrious") {
        Family::Sdxl
    } else {
        Family::Sd15
    }
}

pub fn image_steps(name: &str) -> u32 {
    let n = name.to_lowercase();
    if ["turbo", "schnell", "lightning", "lcm", "hyper"].iter().any(|k| n.contains(k)) { 4 } else { 20 }
}

fn cpu_tps(m: &Machine, size: u64) -> f64 {
    let size_gb = (size as f64 / GB).max(0.05);
    // La génération est limitée par la mémoire (gros modèle) ou par le calcul (petit modèle).
    let mut by_memory = m.mem_gbs.clamp(2.0, 120.0) * 0.6 / size_gb;
    let mut by_compute = (m.cores.max(1) as f64 * 8.0).min(60.0);
    if !m.avx2 { by_memory *= 0.7; by_compute *= 0.4; }
    if !m.avx { by_memory *= 0.7; by_compute *= 0.5; }
    by_memory.min(by_compute)
}

fn gpu_tps(size: u64) -> f64 {
    // Débit VRAM inconnu sans test réel : hypothèse prudente d'un GPU de milieu de gamme.
    (150.0 * 0.6 / (size as f64 / GB).max(0.05)).min(150.0)
}

/// Estimation prudente (aucune mesure CPU réelle disponible pour l'instant, contrairement au
/// texte et à l'image) : un modèle de diffusion pour la musique refait son calcul à chaque étape
/// sur toute la durée demandée. On part d'un coût par seconde de musique et par étape, calé sur
/// un processeur 4 cœurs AVX2, avec une fourchette large pour rester honnête sur l'incertitude.
pub fn audio_time(m: &Machine, duration: f64, steps: u32) -> (f64, f64) {
    let steps = (steps.max(1)) as f64;
    let base_per_step_per_sec = 0.8;
    let mut t = base_per_step_per_sec * steps * duration.max(1.0) * 4.0 / (m.cores.clamp(1, 16) as f64);
    if !m.avx2 { t *= 2.5; }
    if !m.avx { t *= 2.0; }
    (t * 0.6, t * 2.0)
}

pub fn image_time(m: &Machine, name: &str, gpu: bool, steps: u32) -> (f64, f64) {
    let steps = steps as f64;
    let family = image_family(name);
    let per_step = if gpu {
        match family { Family::Sd15 => 0.3, Family::Sdxl => 1.0, Family::Heavy => 4.0 }
    } else {
        // Référence : 4 cœurs avec AVX2.
        let base = match family { Family::Sd15 => 18.0, Family::Sdxl => 90.0, Family::Heavy => 300.0 };
        let mut t = base * 4.0 / (m.cores.clamp(1, 16) as f64);
        if !m.avx2 { t *= 2.5; }
        if !m.avx { t *= 2.0; }
        t
    };
    (per_step * steps * 0.6, per_step * steps * 2.0)
}

pub fn evaluate(m: &Machine, kind: Kind, size: u64, ctx: u32, name: &str, downloaded: bool) -> Verdict {
    let need = memory_needed(kind, size, ctx, name, m.ram);
    let ram_budget = (m.ram_available as f64 - RAM_RESERVE).max(0.0) as u64;
    let vram = m.vram_free.unwrap_or(0);
    let vram_budget = (vram as f64 * 0.95) as u64;

    // Où le modèle va-t-il être chargé ? La musique (audio.cpp) ne tourne ici qu'en version
    // processeur : même avec une carte graphique, on reste en « CPU uniquement ».
    let (mode, budget) = if kind != Kind::Audio && vram > 0 && need <= vram_budget {
        ("GPU", vram_budget)
    } else if kind != Kind::Audio && vram >= GB as u64 {
        ("GPU + CPU", ram_budget.saturating_add(vram_budget))
    } else {
        ("CPU uniquement", ram_budget)
    };

    // RAM virtuelle : la part qui ne tient pas en RAM est relue sur le disque pour chaque mot produit.
    // Seul le mode « CPU uniquement » est géré ; on garde 20 % du fichier d'échange en réserve.
    let swap_budget = (m.swap_free as f64 * 0.8) as u64;
    let virtual_ok = m.virt && mode == "CPU uniquement" && need > budget && need <= budget.saturating_add(swap_budget);
    let spill_secs = if virtual_ok { (need - budget) as f64 / m.disk_rate.max(20e6) } else { 0.0 };

    let (mut tps, mut image_secs, mut answer_secs, mut audio_secs) = (None, None, None, None);
    let thinking = kind == Kind::Text && is_thinking(name);
    match kind {
        Kind::Text => {
            let (mid, lo_f, hi_f) = match mode {
                "GPU" => (gpu_tps(size), 0.5, 1.8),
                "GPU + CPU" => {
                    let share = (vram_budget as f64 / need as f64).clamp(0.0, 1.0);
                    (1.0 / (share / gpu_tps(size) + (1.0 - share) / cpu_tps(m, size)), 0.6, 1.4)
                }
                _ => (cpu_tps(m, size), 0.7, 1.3),
            };
            // Une seconde de lecture disque par mot s'ajoute au calcul : 1 / (1/vitesse + temps de lecture).
            let mid = if spill_secs > 0.0 { 1.0 / (1.0 / mid + spill_secs) } else { mid };
            let (lo, hi) = (mid * lo_f, mid * hi_f);
            let tokens = if thinking { 1500.0 } else { 300.0 };
            tps = Some((lo, hi));
            answer_secs = Some((tokens / hi, tokens / lo));
        }
        Kind::Image => {
            let (lo, hi) = image_time(m, name, mode == "GPU", image_steps(name));
            // En mode mixte, on reste entre le GPU et le CPU : la borne basse est abaissée.
            let (lo, hi) = if virtual_ok { (lo * 3.0, hi * 6.0) } else { (lo, hi) }; // lecture disque en plus
            image_secs = Some(if mode == "GPU + CPU" { (lo * 0.4, hi) } else { (lo, hi) });
        }
        Kind::Audio => {
            // `ctx` sert de durée demandée en secondes (voir `memory_needed`) ; 8 étapes = réglage par défaut de Stable Audio 3.
            audio_secs = Some(audio_time(m, ctx as f64, 8));
        }
    }

    let disk_short = !downloaded && m.disk_free.is_some_and(|f| size.saturating_add(DISK_RESERVE) > f);
    let gib = |b: u64| b as f64 / GB;

    let (level, label, reason) = if disk_short {
        ("red", "Incompatible", format!("Disque insuffisant : {:.2} Go à stocker (+1 Go de marge), {:.2} Go libres.", gib(size), gib(m.disk_free.unwrap_or(0))))
    } else if need > budget && virtual_ok {
        let spill = need - budget;
        ("yellow", "Très lent (RAM virtuelle)", format!("Il faut environ {:.2} Go pour {:.2} Go de RAM libre : environ {:.2} Go seront lus sur le disque à chaque mot (RAM virtuelle). Ça marche, mais c'est lent et le disque travaille beaucoup.", gib(need), gib(budget), gib(spill)))
    } else if need > budget {
        ("red", "Risque de crash (mémoire)", format!("Il faut environ {:.2} Go, seulement {:.2} Go utilisables en ce moment. Ferme des programmes ou prends un fichier plus petit.", gib(need), gib(budget)))
    } else {
        let comfortable = need as f64 <= budget as f64 * 0.7;
        let fast = match kind {
            Kind::Text => tps.is_some_and(|(lo, _)| lo >= 5.0),
            Kind::Image => image_secs.is_some_and(|(_, hi)| hi <= 120.0),
            Kind::Audio => audio_secs.is_some_and(|(_, hi)| hi <= 60.0),
        };
        if comfortable && fast && !thinking && mode != "GPU + CPU" {
            ("green", "Compatible & rapide", "Tient largement en mémoire libre et reste léger pour ton processeur ou GPU.".to_string())
        } else {
            let why = if thinking { "Modèle « thinking » : il réfléchit longtemps avant de répondre." }
                else if mode == "GPU + CPU" { "Ne tient pas entièrement dans la VRAM : une partie tourne sur le processeur." }
                else if !comfortable { "Tient, mais avec peu de marge mémoire." }
                else { "Tient en mémoire, mais lourd pour ton matériel." };
            ("yellow", "Compatible mais lent", why.to_string())
        }
    };

    Verdict { level, label, reason, need_bytes: need, mode, tps, image_secs, answer_secs, audio_secs }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pc() -> Machine {
        Machine { ram_available: 5 * GB as u64, swap_free: 8 * GB as u64, virt: false, disk_rate: 450e6, vram_free: None, disk_free: Some(100 * GB as u64), cores: 4, avx: true, avx2: true, mem_gbs: 20.0, ram: Ram::Normal }
    }
    const G: u64 = 1_073_741_824;

    #[test]
    fn small_model_is_green() {
        let v = evaluate(&pc(), Kind::Text, G / 2, 2048, "qwen-0.5b-q4_k_m.gguf", false);
        assert_eq!(v.level, "green", "{v:?}");
    }
    #[test]
    fn too_big_is_red() {
        let v = evaluate(&pc(), Kind::Text, 8 * G, 2048, "big.gguf", false);
        assert_eq!(v.level, "red");
    }
    #[test]
    fn full_disk_is_red_unless_already_downloaded() {
        let mut m = pc();
        m.disk_free = Some(G);
        assert_eq!(evaluate(&m, Kind::Text, G / 2, 2048, "a.gguf", false).level, "red");
        assert_ne!(evaluate(&m, Kind::Text, G / 2, 2048, "a.gguf", true).level, "red");
    }
    #[test]
    fn thinking_is_never_green() {
        let v = evaluate(&pc(), Kind::Text, G / 2, 2048, "DeepSeek-R1-distill.gguf", false);
        assert_eq!(v.level, "yellow");
        assert!(!is_thinking("llama-3-r12.gguf"));
    }
    #[test]
    fn kv_cache_is_between_15_and_25_percent() {
        for ctx in [2048, 4096, 8192] {
            let extra = (memory_needed(Kind::Text, 10 * G, ctx, "x", Ram::Normal) as f64 - 0.3 * GB) / (10.0 * GB) - 1.0;
            assert!((0.149..=0.251).contains(&extra));
        }
        assert!(memory_needed(Kind::Text, G, 32768, "x", Ram::Normal) > memory_needed(Kind::Text, G, 8192, "x", Ram::Normal));
    }
    #[test]
    fn old_cpu_is_slower_and_gpu_is_used_when_it_fits() {
        let mut old = pc();
        old.avx = false;
        old.avx2 = false;
        assert!(cpu_tps(&old, 4 * G) < cpu_tps(&pc(), 4 * G));
        let mut gpu = pc();
        gpu.vram_free = Some(8 * G);
        assert_eq!(evaluate(&gpu, Kind::Text, 4 * G, 2048, "a.gguf", false).mode, "GPU");
    }
    #[test]
    fn eco_halves_the_context_cache_and_quants_are_ranked() {
        let base = 0.3 * GB + 10.0 * GB;
        let normal = memory_needed(Kind::Text, 10 * G, 4096, "x", Ram::Normal) as f64 - base;
        let eco = memory_needed(Kind::Text, 10 * G, 4096, "x", Ram::Eco) as f64 - base;
        assert!((eco * 2.0 - normal).abs() < 16.0);
        assert!(memory_needed(Kind::Text, 10 * G, 4096, "x", Ram::Ultra) < memory_needed(Kind::Text, 10 * G, 4096, "x", Ram::Eco));
        assert_eq!(quant_priority("a-q4_k_m.gguf"), Some((0, "Q4_K_M")));
        assert_eq!(quant_priority("a.IQ4_XS.gguf"), Some((1, "IQ4_XS")));
        assert_eq!(quant_priority("a-Q8_0.gguf"), None);
    }

    #[test]
    fn virtual_ram_lets_a_bigger_model_run_but_slowly() {
        let mut m = pc();
        m.ram_available = 2 * GB as u64; // 1,2 Go utilisables après la marge
        m.swap_free = 8 * GB as u64;
        let size = 4 * GB as u64;
        assert_eq!(evaluate(&m, Kind::Text, size, 2048, "big.gguf", true).level, "red");
        m.virt = true;
        let v = evaluate(&m, Kind::Text, size, 2048, "big.gguf", true);
        assert_eq!((v.level, v.label), ("yellow", "Très lent (RAM virtuelle)"));
        let (lo, hi) = v.tps.unwrap();
        assert!(hi < 1.0 && lo > 0.0, "la lecture disque doit rendre le modèle très lent : {lo}..{hi}");
        // Pas assez de fichier d'échange : toujours refusé.
        m.swap_free = GB as u64 / 2;
        assert_eq!(evaluate(&m, Kind::Text, size, 2048, "big.gguf", true).level, "red");
    }
}
