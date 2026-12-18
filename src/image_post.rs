//! Post-traitement des images : mise à l'échelle HD (ex. 1920×1080) et compression
//! en Rust pur (aucune bibliothèque C/C++).
//!
//! Trois niveaux :
//! - `None`   : calcul à la résolution demandée, sortie PNG compressé.
//! - `Single` : calcul en demi-résolution (÷2 par côté = 4× moins de pixels) + EasyCache,
//!              agrandissement Lanczos3 + netteté, sortie JPEG compressé (qualité 86).
//! - `Double` : double compression du calcul (÷4 par côté = 16× moins de pixels,
//!              ex. 512×288 pour 1920×1080) + EasyCache + 1 passe CFG, agrandissement
//!              progressif en deux étapes (×2 puis ×2) vers la taille exacte, puis
//!              compression fichier JPEG optimisé (qualité 74).

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageEncoder, RgbImage};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Compression {
    #[default]
    None,
    Single,
    Double,
}

impl Compression {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "single" | "simple" | "1" => Self::Single,
            "double" | "2" => Self::Double,
            _ => Self::None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::None => "png",
            Self::Single | Self::Double => "jpg",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "aucune",
            Self::Single => "compression simple",
            Self::Double => "double compression",
        }
    }
}

/// Arrondit au multiple de `step` le plus proche, au moins `min`.
fn round_step(v: u32, step: u32, min: u32) -> u32 {
    ((v + step / 2) / step * step).max(min)
}

/// Dimensions réellement calculées par `sd-cli` avant reconstruction vers `(target_w, target_h)`.
/// Toujours multiples de 32 (ou 64 en natif) pour rester compatibles avec tous les VAE
/// (SD 1.5, SDXL, Flux, Qwen Image).
pub fn generation_dimensions(target_w: u32, target_h: u32, mode: Compression) -> (u32, u32) {
    match mode {
        Compression::None => {
            // En natif, sd-cli préfère les multiples de 64 (1920×1080 -> 1920×1088 puis ajusté à 1920×1080).
            let w = round_step(target_w, 64, 256).min(1920);
            let h = round_step(target_h, 64, 256).min(1920);
            (w, h)
        }
        Compression::Single => {
            // Compression simple : ÷2 par côté (4× moins de pixels).
            if (target_w, target_h) == (1920, 1080) { return (960, 544); }
            if (target_w, target_h) == (1080, 1920) { return (544, 960); }
            let w = round_step(target_w / 2, 32, 256);
            let h = round_step(target_h / 2, 32, 256);
            (w, h)
        }
        Compression::Double => {
            // Double compression : ÷4 par côté (16× moins de pixels).
            // 512×288 est exactement 16:9 et multiple de 32.
            if (target_w, target_h) == (1920, 1080) { return (512, 288); }
            if (target_w, target_h) == (1080, 1920) { return (288, 512); }
            let w = round_step(target_w / 4, 32, 256);
            let h = round_step(target_h / 4, 32, 256);
            (w, h)
        }
    }
}

/// Agrandit (ou ajuste) l'image générée vers `(target_w, target_h)` et écrit le fichier final
/// compressé de façon atomique (via `.tmp` puis renommage). Supprime `raw_path` si différent.
pub fn finalize_image(raw_path: &Path, final_path: &Path, target_w: u32, target_h: u32, mode: Compression) -> Result<(), String> {
    let img = image::open(raw_path).map_err(|e| format!("Lecture de l'image générée impossible : {e}"))?;
    let mut rgb: RgbImage = img.to_rgb8();
    let (cur_w, cur_h) = rgb.dimensions();

    if (cur_w, cur_h) != (target_w, target_h) {
        let ratio = (target_w as f32 / cur_w.max(1) as f32).max(target_h as f32 / cur_h.max(1) as f32);
        if mode == Compression::Double && ratio > 2.2 {
            // Agrandissement progressif en deux étapes (×2 puis taille finale) pour limiter le flou.
            let mid_w = (target_w / 2).max(cur_w);
            let mid_h = (target_h / 2).max(cur_h);
            let mid = imageops::resize(&rgb, mid_w, mid_h, FilterType::Lanczos3);
            let mid = DynamicImage::ImageRgb8(mid).unsharpen(0.8, 3).to_rgb8();
            let full = imageops::resize(&mid, target_w, target_h, FilterType::Lanczos3);
            rgb = DynamicImage::ImageRgb8(full).unsharpen(0.7, 4).to_rgb8();
        } else {
            let full = imageops::resize(&rgb, target_w, target_h, FilterType::Lanczos3);
            rgb = if mode == Compression::None {
                full
            } else {
                DynamicImage::ImageRgb8(full).unsharpen(0.7, 3).to_rgb8()
            };
        }
    }

    let mut tmp = final_path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp_path = std::path::PathBuf::from(tmp);

    let write_res = (|| -> Result<(), String> {
        let f = File::create(&tmp_path).map_err(|e| format!("Écriture impossible : {e}"))?;
        let mut w = BufWriter::new(f);
        match mode {
            Compression::None => {
                let enc = PngEncoder::new_with_quality(&mut w, CompressionType::Best, PngFilter::Adaptive);
                enc.write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                    .map_err(|e| format!("Encodage PNG impossible : {e}"))?;
            }
            Compression::Single => {
                let mut enc = JpegEncoder::new_with_quality(&mut w, 86);
                enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                    .map_err(|e| format!("Encodage JPEG impossible : {e}"))?;
            }
            Compression::Double => {
                let mut enc = JpegEncoder::new_with_quality(&mut w, 74);
                enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                    .map_err(|e| format!("Encodage JPEG impossible : {e}"))?;
            }
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    fs::rename(&tmp_path, final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("Finalisation de l'image impossible : {e}")
    })?;
    if raw_path != final_path {
        let _ = fs::remove_file(raw_path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hd1080_generation_sizes() {
        assert_eq!(generation_dimensions(1920, 1080, Compression::None), (1920, 1088));
        assert_eq!(generation_dimensions(1920, 1080, Compression::Single), (960, 544));
        assert_eq!(generation_dimensions(1920, 1080, Compression::Double), (512, 288));
        assert_eq!(generation_dimensions(1024, 1024, Compression::Single), (512, 512));
        assert_eq!(generation_dimensions(1024, 1024, Compression::Double), (256, 256));
    }

    #[test]
    fn double_compression_reconstructs_exact_1920x1080_and_shrinks_file() {
        let dir = std::env::temp_dir().join(format!("coconoyau_post_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("raw.png");
        let out_double = dir.join("out_double.jpg");
        let out_png = dir.join("out_none.png");

        // Crée une image source 512×288 réaliste (dégradé + motif fin)
        let mut src = RgbImage::new(512, 288);
        for (x, y, p) in src.enumerate_pixels_mut() {
            let r = ((x * 255) / 512) as u8;
            let g = ((y * 255) / 288) as u8;
            let b = (((x ^ y) * 3) & 255) as u8;
            *p = image::Rgb([r, g, b]);
        }
        src.save(&raw).unwrap();

        // Teste la double compression -> 1920×1080 JPEG
        let raw_copy = dir.join("raw_copy.png");
        fs::copy(&raw, &raw_copy).unwrap();
        finalize_image(&raw_copy, &out_double, 1920, 1080, Compression::Double).unwrap();
        assert!(!raw_copy.exists(), "le fichier temporaire doit être supprimé");
        let (w, h) = image::image_dimensions(&out_double).unwrap();
        assert_eq!((w, h), (1920, 1080));

        // Compare le poids avec un PNG 1920×1080
        finalize_image(&raw, &out_png, 1920, 1080, Compression::None).unwrap();
        let (pw, ph) = image::image_dimensions(&out_png).unwrap();
        assert_eq!((pw, ph), (1920, 1080));
        let jpg_len = fs::metadata(&out_double).unwrap().len();
        let png_len = fs::metadata(&out_png).unwrap().len();
        assert!(jpg_len > 1000 && jpg_len < png_len, "JPEG ({jpg_len}) doit être plus léger que PNG ({png_len})");

        let _ = fs::remove_dir_all(&dir);
    }
}
