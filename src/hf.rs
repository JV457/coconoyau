//! Client de l'API publique Hugging Face (équivalent de HfApi, en Rust).
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub struct Hf {
    agent: ureq::Agent,
    pub base: String,
    /// Jeton Hugging Face : lu une fois au démarrage (variable HF_TOKEN), mais aussi modifiable
    /// ensuite (réglage « Musique ») sans redémarrer l'application, d'où le verrou.
    token: std::sync::RwLock<Option<String>>,
    cache: Mutex<HashMap<String, (Instant, Vec<ModelFile>)>>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all(deserialize = "camelCase"))]
pub struct Model {
    pub id: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub likes: u64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub pipeline_tag: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: String,
    path: String,
    #[serde(default)]
    size: u64,
    lfs: Option<Lfs>,
}
#[derive(Deserialize)]
struct Lfs {
    size: u64,
    /// Empreinte SHA-256 du fichier : change dès que le contenu change.
    #[serde(default)]
    oid: Option<String>,
}

/// Un "modèle téléchargeable" : un fichier, ou toutes les parties d'un GGUF découpé.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ModelFile {
    pub name: String,
    pub parts: Vec<(String, u64)>,
    pub size: u64,
    /// Fichier annexe (vision, composant diffusers...) qui ne se lance pas seul.
    pub companion: bool,
}

/// Types de modèles que le chat ne sait pas lancer (voix, image, vidéo, recherche).
/// Pièce détachée d'un modèle d'image (encodeur de texte, LoRA) : inutilisable seule avec stable-diffusion.cpp.
pub fn is_image_addon(m: &Model) -> bool {
    let id = m.id.to_lowercase();
    m.tags.iter().any(|t| matches!(t.to_lowercase().as_str(), "text-encoder" | "lora" | "adapter"))
        || id.contains("text-encoder") || id.contains("lora") || id.contains("prompt-upsampler")
}

/// Modèle de programmation : « code » dans son nom ou ses étiquettes (Qwen2.5-Coder, Codestral, StarCoder…).
pub fn is_code_model(m: &Model) -> bool {
    m.id.to_lowercase().contains("code") || m.tags.iter().any(|t| t.to_lowercase().contains("code"))
}

/// Le modèle appartient-il à la famille demandée ? « abliterated » : le mot est dans son nom ou ses étiquettes.
/// « uncensored » : idem, mais sans « abliterated » (un modèle abliterated n'apparaît que dans sa propre liste).
pub fn flavor_matches(m: &Model, flavor: &str) -> bool {
    let has = |w: &str| m.id.to_lowercase().contains(w) || m.tags.iter().any(|t| t.to_lowercase().contains(w));
    match flavor {
        "abliterated" => has("abliterated"),
        "uncensored" => has("uncensored") && !has("abliterated"),
        _ => true,
    }
}

pub fn chat_capable(pipeline: Option<&str>) -> bool {
    !pipeline.is_some_and(|p| [
        "text-to-speech", "automatic-speech-recognition", "text-to-audio", "audio-to-audio", "audio-classification",
        "voice-activity-detection", "text-to-image", "image-to-image", "text-to-video", "image-to-video",
        "feature-extraction", "sentence-similarity", "text-ranking",
    ].contains(&p))
}

/// "x-00001-of-00003.gguf" -> Some(("x.gguf", 3))
pub fn split_part(path: &str) -> Option<(String, u32)> {
    let stem = path.strip_suffix(".gguf")?;
    let (rest, total) = stem.rsplit_once("-of-")?;
    let (prefix, index) = rest.rsplit_once('-')?;
    let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(total) || !digits(index) { return None; }
    Some((format!("{prefix}.gguf"), total.parse().ok()?))
}

pub fn is_companion(path: &str) -> bool {
    let p = path.to_lowercase();
    let file = p.rsplit('/').next().unwrap_or(&p);
    const DIRS: [&str; 10] = ["unet/", "vae/", "text_encoder", "transformer/", "safety_checker/", "controlnet/", "loras/", "lora/", "embeddings/", "embedding/"];
    // Encodeurs de texte (T5, CLIP, Qwen-VL…) : des pièces d'un modèle d'image, pas une image à elles seules.
    file.contains("textencoder") || file.contains("text-encoder") || file.contains("text_encoder") || file.contains("t5xxl") || file.contains("clip_l") || file.contains("clip_g")
        || file.contains("mmproj") || file.starts_with("ae.") || file.contains("vae") || file.contains("lora")
        || file.contains("imatrix")
        // Embeddings textuelles ("textual inversion") : de petits fichiers (souvent en lot
        // "embeddings/", comme les négatifs qu'ajoutent certains dépôts de génération d'image)
        // qui ne contiennent pas un modèle complet et font donc échouer stable-diffusion.cpp
        // avec « cannot identify model family » s'ils sont pris pour le modèle principal.
        || file.contains("embedding")
        // "mtp-" : petit modèle d'accélération, inutilisable tout seul.
        || file.starts_with("mtp-") || p.starts_with("mtp/") || p.contains("/mtp/") || DIRS.iter().any(|d| p.contains(d))
}

/// Parties d'un modèle (nom, taille) et nombre de parties attendu.
type Group = (Vec<(String, u64)>, Option<u32>);

pub fn group_files(files: Vec<(String, u64)>) -> Vec<ModelFile> {
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for (path, size) in files {
        let lower = path.to_lowercase();
        if !(lower.ends_with(".gguf") || lower.ends_with(".safetensors") || lower.ends_with(".ckpt")) { continue; }
        let (key, expected) = match split_part(&path) {
            Some((k, n)) => (k, Some(n)),
            None => (path.clone(), None),
        };
        let g = groups.entry(key).or_insert((Vec::new(), expected));
        g.0.push((path, size));
    }
    let mut out: Vec<ModelFile> = groups
        .into_iter()
        .map(|(name, (mut parts, expected))| {
            parts.sort();
            let incomplete = expected.is_some_and(|n| parts.len() != n as usize);
            // Un safetensors découpé ("-of-") ne se charge pas seul avec stable-diffusion.cpp.
            let sharded_st = name.ends_with(".safetensors") && name.contains("-of-");
            ModelFile {
                companion: incomplete || sharded_st || is_companion(&name),
                size: parts.iter().map(|p| p.1).sum(),
                name,
                parts,
            }
        })
        .collect();
    out.sort_by_key(|f| (f.companion, f.size));
    out
}

pub fn valid_repo(id: &str) -> bool {
    let mut it = id.split('/');
    let ok = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b));
    let count = id.split('/').count();
    count <= 2 && it.all(ok)
}

pub fn encode(s: &str, keep_slash: bool) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (keep_slash && b == b'/') { (b as char).to_string() }
            else { format!("%{b:02X}") }
        })
        .collect()
}

/// Extrait l'URL `rel="next"` de l'en-tête Link (pagination).
fn next_link(header: &str) -> Option<String> {
    header.split(',').find(|p| p.contains("rel=\"next\"")).and_then(|p| {
        let start = p.find('<')? + 1;
        let end = p.find('>')?;
        p.get(start..end).map(str::to_string)
    })
}

impl Hf {
    pub fn new() -> Self {
        let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .proxy(ureq::Proxy::try_from_env())
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(40)))
            .timeout_recv_body(Some(Duration::from_secs(12 * 3600)))
            // Une connexion laissée au repos est oubliée vite : le serveur finit par la couper (« Peer disconnected »).
            .max_idle_age(Duration::from_secs(5))
            .http_status_as_error(false)
            .user_agent("coconoyau/1.0")
            .build();
        Hf {
            agent: config.into(),
            // HF_ENDPOINT permet d'utiliser un miroir, comme la bibliothèque officielle.
            base: std::env::var("HF_ENDPOINT").unwrap_or_else(|_| "https://huggingface.co".into()).trim_end_matches('/').to_string(),
            token: std::sync::RwLock::new(std::env::var("HF_TOKEN").ok().filter(|t| !t.is_empty())),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Envoie la demande ; si la connexion est coupée en route (coupure du serveur, Wi-Fi, antivirus), on réessaie 2 fois.
    fn send(&self, build: &dyn Fn() -> ureq::RequestBuilder<ureq::typestate::WithoutBody>, url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
        let mut last = String::new();
        for attempt in 0..3u64 {
            if attempt > 0 { std::thread::sleep(Duration::from_millis(500 * attempt * attempt + 300)); }
            match build().call() {
                Ok(res) => return Ok(res),
                Err(ureq::Error::Io(e)) => last = e.to_string(),
                Err(ureq::Error::ConnectionFailed) | Err(ureq::Error::Timeout(_)) | Err(ureq::Error::HostNotFound) => last = "délai dépassé ou serveur injoignable".into(),
                Err(e) => return Err(format!("Connexion impossible : {e}")),
            }
        }
        let host = url.split('/').nth(2).unwrap_or("huggingface.co");
        Err(format!("Connexion impossible avec {host} après 3 essais ({last}). Vérifie ta connexion internet, ton antivirus ou ton VPN, puis relance la recherche."))
    }

    pub fn get(&self, url: &str, range: Option<String>) -> Result<ureq::http::Response<ureq::Body>, String> {
        let build = || {
            let mut req = self.agent.get(url);
            // Le jeton n'est envoyé qu'à Hugging Face (ureq le retire en cas de redirection).
            if let Some(t) = self.token.read().unwrap().clone() {
                if url.starts_with(&format!("{}/", self.base)) { req = req.header("Authorization", &format!("Bearer {t}")); }
            }
            if let Some(r) = &range { req = req.header("Range", r).header("Accept-Encoding", "identity"); }
            req
        };
        let res = self.send(&build, url)?;
        match res.status().as_u16() {
            200 | 206 => Ok(res),
            401 | 403 => Err("Accès refusé ou dépôt introuvable : vérifie le nom (auteur/modèle). Si le modèle est protégé, accepte ses conditions sur huggingface.co et définis HF_TOKEN.".into()),
            404 if url.starts_with(&format!("{}/", self.base)) => Err("Introuvable sur Hugging Face.".into()),
            404 => Err(format!("Introuvable (HTTP 404) sur {}.", url.split('/').nth(2).unwrap_or("le serveur"))),
            429 => Err("Trop de requêtes : attends quelques minutes.".into()),
            c => Err(format!("Hugging Face a répondu HTTP {c}.")),
        }
    }

    pub fn search(&self, query: &str, kind: &str, sort: &str) -> Result<Vec<Model>, String> {
        let sort_key = match sort { "likes" => "likes", "date" => "createdAt", _ => "downloads" };
        let q = query.trim();
        // Famille demandée : « abliterated » et « uncensored » sont deux listes séparées, pour les textes, la vision et les images.
        let flavor = if kind.ends_with("abliterated") { Some("abliterated") } else if kind.ends_with("uncensored") { Some("uncensored") } else { None };
        let base = match kind {
            k if k.starts_with("vision") => "vision",
            k if k.starts_with("code") => "code",
            k if k.starts_with("image-") && flavor.is_some() => "image-all",
            k if k.starts_with("video-") && flavor.is_some() => "video-all",
            "abliterated" | "uncensored" => "text",
            k => k,
        };
        let extra = match base {
            "image-diffusers" => "&pipeline_tag=text-to-image&filter=diffusers",
            "image-gguf" => "&pipeline_tag=text-to-image&filter=gguf",
            "image-all" => "&pipeline_tag=text-to-image",
            "video-gguf" => "&pipeline_tag=text-to-video&filter=gguf",
            "video-all" => "&pipeline_tag=text-to-video",
            // Modèles qui lisent les images (vision) : GGUF « image-text-to-text ».
            "vision" => "&pipeline_tag=image-text-to-text&filter=gguf",
            _ => "&filter=gguf",
        };
        // Modèles de code : le mot « code » est ajouté à la recherche (il trouve coder, codestral, starcoder…).
        let code = if base == "code" { "code " } else { "" };
        let text = match flavor { Some(w) => format!("{q} {code}{w}").trim().to_string(), None => format!("{q} {}", code.trim()).trim().to_string() };
        let mut models = self.query(sort_key, extra, &text)?;
        if let Some(w) = flavor {
            models.retain(|m| flavor_matches(m, w));
        }
        // Un encodeur de texte ou un LoRA seul ne crée pas d'image : on ne les propose pas dans les listes d'images « abliterated / uncensored ».
        // On garde ceux qui contiennent un fichier chargeable (GGUF ou safetensors) : un dépôt « diffusers » seul (dossiers unet/vae…) ne se lance pas.
        if (base.starts_with("image") || base.starts_with("video")) && flavor.is_some() {
            models.retain(|m| !is_image_addon(m) && m.tags.iter().any(|t| matches!(t.to_lowercase().as_str(), "gguf" | "safetensors")));
        }
        // La liste « code » ne garde que les modèles dont le nom ou les étiquettes parlent de code.
        if base == "code" { models.retain(is_code_model); }
        // La liste « texte » ne contient pas d'images.
        if base == "text" && flavor.is_some() { models.retain(|m| m.pipeline_tag.as_deref() != Some("text-to-image")); }
        // Recherche de texte : on retire les modèles que le chat ne peut pas lancer.
        if !kind.starts_with("image") && !kind.starts_with("video") { models.retain(|m| chat_capable(m.pipeline_tag.as_deref())); }
        models.truncate(30);
        Ok(models)
    }

    fn query(&self, sort_key: &str, extra: &str, text: &str) -> Result<Vec<Model>, String> {
        let mut url = format!("{}/api/models?sort={sort_key}&direction=-1&limit=60{extra}", self.base);
        let text = text.trim();
        if !text.is_empty() { url.push_str(&format!("&search={}", encode(text, false))); }
        self.get(&url, None)?.body_mut().read_json().map_err(|e| format!("Réponse illisible : {e}"))
    }

    /// Liste les fichiers d'un dépôt avec leur taille exacte (gardé 5 min en cache).
    /// Liste brute des fichiers du dépôt : (chemin, taille, empreinte SHA-256 si le fichier est un LFS).
    fn tree(&self, repo: &str) -> Result<Vec<(String, u64, Option<String>)>, String> {
        if !valid_repo(repo) { return Err("Nom de dépôt invalide.".into()); }
        let mut url = Some(format!("{}/api/models/{repo}/tree/main?recursive=true", self.base));
        let mut all = Vec::new();
        for _page in 0..20 {
            let Some(u) = url.take() else { break };
            let mut res = self.get(&u, None)?;
            url = res.headers().get("link").and_then(|h| h.to_str().ok()).and_then(next_link)
                .filter(|n| n.starts_with(&format!("{}/", self.base)));
            let page: Vec<Entry> = res.body_mut().read_json().map_err(|e| format!("Réponse illisible : {e}"))?;
            all.extend(page.into_iter().filter(|e| e.kind == "file").map(|e| match e.lfs { Some(l) => (e.path, l.size, l.oid), None => (e.path, e.size, None) }));
        }
        Ok(all)
    }

    /// Fichiers du dépôt tels qu'ils sont MAINTENANT sur Hugging Face (sans cache) avec leurs empreintes : sert à détecter les mises à jour.
    pub fn remote(&self, repo: &str) -> Result<(Vec<ModelFile>, BTreeMap<String, String>), String> {
        let all = self.tree(repo)?;
        let oids = all.iter().filter_map(|(p, _, o)| o.clone().map(|o| (p.clone(), o))).collect();
        Ok((group_files(all.into_iter().map(|(p, s, _)| (p, s)).collect()), oids))
    }

    pub fn files(&self, repo: &str) -> Result<Vec<ModelFile>, String> {
        if !valid_repo(repo) { return Err("Nom de dépôt invalide.".into()); }
        if let Some((t, f)) = self.cache.lock().unwrap().get(repo) {
            if t.elapsed() < Duration::from_secs(300) { return Ok(f.clone()); }
        }
        let all = self.tree(repo)?.into_iter().map(|(p, s, _)| (p, s)).collect();
        let grouped = group_files(all);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() > 40 { cache.clear(); }
        cache.insert(repo.to_string(), (Instant::now(), grouped.clone()));
        Ok(grouped)
    }

    pub fn file_url(&self, repo: &str, path: &str) -> String {
        format!("{}/{repo}/resolve/main/{}", self.base, encode(path, true))
    }

    /// Change le jeton personnel Hugging Face (réglage « Musique ») sans redémarrer l'application.
    pub fn set_token(&self, token: Option<String>) {
        *self.token.write().unwrap() = token.filter(|t| !t.trim().is_empty());
    }

    pub fn has_token(&self) -> bool { self.token.read().unwrap().is_some() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn abliterated_and_uncensored_are_separate_lists() {
        let m = |id: &str, tags: &[&str]| Model { id: id.into(), downloads: 0, likes: 0, created_at: String::new(), pipeline_tag: None, tags: tags.iter().map(|t| t.to_string()).collect() };
        let abl = m("a/Qwen-abliterated-GGUF", &[]);
        let unc = m("a/Llama-Uncensored-GGUF", &[]);
        let both = m("a/Mix-abliterated-uncensored", &[]);
        let tagged = m("a/Plain-name", &["uncensored"]);
        assert!(flavor_matches(&abl, "abliterated") && !flavor_matches(&abl, "uncensored"));
        assert!(flavor_matches(&unc, "uncensored") && !flavor_matches(&unc, "abliterated"));
        assert!(flavor_matches(&both, "abliterated") && !flavor_matches(&both, "uncensored")); // jamais dans les deux listes
        assert!(flavor_matches(&tagged, "uncensored"));
    }
    #[test]
    fn split_gguf_is_grouped_and_summed() {
        let g = group_files(vec![("Q8/m-00002-of-00002.gguf".into(), 3), ("Q8/m-00001-of-00002.gguf".into(), 5), ("README.md".into(), 1)]);
        assert_eq!(g.len(), 1);
        assert_eq!((g[0].size, g[0].parts[0].1, g[0].companion), (8, 5, false));
    }
    #[test]
    fn missing_part_and_mmproj_are_companions() {
        assert!(group_files(vec![("m-00001-of-00002.gguf".into(), 5)])[0].companion);
        assert!(is_companion("mmproj-F16.gguf"));
        assert!(is_companion("unet/diffusion_pytorch_model.safetensors"));
        assert!(is_companion("Sakura-TextEncoder-Qwen3VL-4B-Uncensored-4bit-2.33GiB.gguf"));
        assert!(is_companion("t5xxl_fp16.safetensors"));
        assert!(!is_companion("Sakura-Iris-3B-Q4_K_M-3.14GiB.gguf"));
        assert!(!is_companion("model-Q4_K_M.gguf"));
    }
    #[test]
    fn real_cases_seen_on_hugging_face() {
        let m = |id: &str, tags: &[&str]| Model { id: id.into(), downloads: 0, likes: 0, created_at: String::new(), pipeline_tag: None, tags: tags.iter().map(|t| t.to_string()).collect() };
        assert!(is_image_addon(&m("AtomicChat/Qwen-Image-2.1-Turbo-Uncensored-GGUF", &["gguf", "text-encoder"])));
        assert!(is_image_addon(&m("axiomofmind/Moss-image-nsfw-uncensored-lora-GGUF", &["gguf", "lora"])));
        assert!(is_image_addon(&m("ponpoke/flux2-klein-4b-uncensored-text-encoder", &[])));
        assert!(!is_image_addon(&m("raidenzeke/flux.1dev-abliterated-gguf", &["gguf", "text-to-image"])));
        assert!(!is_image_addon(&m("webmp3/Sakura-Iris-3B-Uncensored-GGUF", &["gguf", "stable-diffusion.cpp"])));
        // Noms relevés sur le vrai site le 01/12/2026.
        assert!(is_companion("MTP/mtp-Qwen3.8-27B-Q4_0.gguf"));
        assert!(is_companion("imatrix_unsloth.gguf"));
        assert!(!is_companion("Qwen3.8-27B-UD-Q4_K_M.gguf"));
        // Vu en vrai chez l'utilisateur : stable-diffusion.cpp plantait avec « cannot identify
        // model family » car ce fichier (une embedding négative, pas un modèle complet) était
        // proposé comme modèle principal à lancer.
        assert!(is_companion("embeddings/ChatrXL_Anatomy_Negatives_V1_PRO.safetensors"));
        assert!(is_companion("chatrlabs__ChatrXL-Uncensored/embeddings/ChatrXL_Anatomy_Negatives_V1_PRO.safetensors"));
        assert!(!chat_capable(Some("text-to-speech")));
        assert!(chat_capable(Some("image-text-to-text")) && chat_capable(Some("text-generation")) && chat_capable(None));
    }
    #[test]
    fn image_flavor_lists_keep_loadable_safetensors_models() {
        let m = |id: &str, tags: &[&str]| Model { id: id.into(), downloads: 0, likes: 0, created_at: String::new(), pipeline_tag: None, tags: tags.iter().map(|t| t.to_string()).collect() };
        // Les modèles .safetensors (Flux, SD…) doivent apparaître, pas seulement les GGUF de Qwen.
        let ok = |m: &Model| !is_image_addon(m) && m.tags.iter().any(|t| matches!(t.to_lowercase().as_str(), "gguf" | "safetensors"));
        assert!(ok(&m("lustlyai/Flux_Lustly.ai_Uncensored_nsfw_v1", &["diffusers", "safetensors"])));
        assert!(ok(&m("abenzerps/Qwen-Image-2.1-Uncensored-GGUF", &["gguf"])));
        assert!(!ok(&m("imagepipeline/flux_uncensored_nsfw_v2", &["diffusers"])));
        assert!(!ok(&m("ponpoke/flux2-klein-9b-uncensored-text-encoder", &["safetensors"])));
    }

    #[test]
    fn code_lists_keep_coding_models_and_flavors() {
        let m = |id: &str, tags: &[&str]| Model { id: id.into(), downloads: 0, likes: 0, created_at: String::new(), pipeline_tag: None, tags: tags.iter().map(|t| t.to_string()).collect() };
        let abl = m("bartowski/Qwen2.5-Coder-7B-Instruct-abliterated-GGUF", &["gguf"]);
        let unc = m("a/DeepSeek-Coder-uncensored-GGUF", &[]);
        let plain = m("a/Llama-abliterated-GGUF", &[]);
        assert!(is_code_model(&abl) && is_code_model(&unc) && !is_code_model(&plain));
        assert!(flavor_matches(&abl, "abliterated") && !flavor_matches(&abl, "uncensored"));
        assert!(flavor_matches(&unc, "uncensored") && !flavor_matches(&unc, "abliterated"));
    }

    #[test]
    fn repo_names_and_links() {
        assert!(valid_repo("unsloth/Qwen-GGUF"));
        for bad in ["../x", "a/b/c", "a/..", "a b", ""] { assert!(!valid_repo(bad), "{bad}"); }
        assert_eq!(next_link("<https://h/x?c=1>; rel=\"next\""), Some("https://h/x?c=1".into()));
        assert_eq!(encode("a b/c#.gguf", true), "a%20b/c%23.gguf");
    }
}
