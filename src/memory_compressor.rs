//! Compression des poids et calcul "couche par couche".
//!
//! - Q4_0 (4 bits) : écrit un vrai GGUF, au format exact de ggml, lisible par llama.cpp.
//! - Q2_K (double quantification 2,625 bits/poids) : super-blocs de 256 poids avec
//!   échelles et minima quantifiés en 4 bits + poids en 2 bits. Vrai GGUF ggml (type 10),
//!   100 % lisible par llama.cpp et stable-diffusion.cpp.
//! - Accepte F32, F16, BF16, mais aussi des modèles déjà quantifiés (Q8_0, et Q4_0 -> Q2_K).
//! - Ternaire (`.mcz`) : conservé pour compatibilité des tests/anciens fichiers.
//! - Les fichiers sont lus par petites fenêtres `memmap2` : chaque fenêtre est
//!   libérée avant de passer à la suivante.

use half::{bf16, f16};
use memmap2::{Mmap, MmapOptions};
use rayon::prelude::*;
use serde::Serialize;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub const BLOCK: usize = 32;
pub const QK_K: usize = 256;
const Q4_BYTES: usize = 18;  // f16 échelle + 16 octets (2 valeurs par octet)
const Q8_BYTES: usize = 34;  // f16 échelle + 32 octets signés (i8)
const Q2K_BYTES: usize = 84; // 16 octets scales/mins (4+4 bits) + 64 octets qs (2 bits) + f16 d + f16 dmin
const T2_BYTES: usize = 10;  // f16 échelle + 32 bits "positifs" + 32 bits "négatifs"
/// Nombre de super-blocs (256 valeurs) convertis par fenêtre : 4096 × 256 = 1 048 576 valeurs (~4 Mo en F32).
const CHUNK_SUPER: usize = 4_096;
const MHT_MAGIC: &[u8; 4] = b"MHT1";
const ALIGN: u64 = 32;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dtype { F32, F16, Bf16, Q4, Q8, Q2K, Ternary, Other(u32) }

impl Dtype {
    fn from_ggml(t: u32) -> Dtype {
        match t {
            0 => Dtype::F32,
            1 => Dtype::F16,
            2 => Dtype::Q4,
            8 => Dtype::Q8,
            10 => Dtype::Q2K,
            30 => Dtype::Bf16,
            o => Dtype::Other(o),
        }
    }
    /// (valeurs par bloc, octets par bloc)
    pub fn layout(self) -> Option<(usize, usize)> {
        match self {
            Dtype::F32 => Some((1, 4)),
            Dtype::F16 | Dtype::Bf16 => Some((1, 2)),
            Dtype::Q4 => Some((BLOCK, Q4_BYTES)),
            Dtype::Q8 => Some((BLOCK, Q8_BYTES)),
            Dtype::Q2K => Some((QK_K, Q2K_BYTES)),
            Dtype::Ternary => Some((BLOCK, T2_BYTES)),
            Dtype::Other(_) => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tensor {
    pub name: String,
    /// Dimensions au format ggml : dims[0] = largeur d'une ligne.
    pub dims: Vec<u64>,
    pub dtype: Dtype,
    /// Position absolue dans le fichier.
    pub offset: u64,
    pub bytes: u64,
}

impl Tensor {
    fn values(&self) -> u64 { self.dims.iter().product() }
}

// ───────────────────────── Quantification ─────────────────────────

/// Identique à `quantize_row_q4_0_ref` de ggml.
pub fn q4_encode(x: &[f32; BLOCK], out: &mut [u8]) {
    let max = x.iter().fold(0.0f32, |m, &v| if v.abs() > m.abs() { v } else { m });
    let d = max / -8.0;
    let inv = if d != 0.0 { 1.0 / d } else { 0.0 };
    out[..2].copy_from_slice(&f16::from_f32(d).to_le_bytes());
    for j in 0..BLOCK / 2 {
        let a = ((x[j] * inv + 8.5) as i8).min(15) as u8;
        let b = ((x[j + BLOCK / 2] * inv + 8.5) as i8).min(15) as u8;
        out[2 + j] = a | (b << 4);
    }
}

/// Ternaire optimal au sens des moindres carrés : on garde les k plus grandes
/// valeurs, avec pour échelle leur moyenne, et k maximise (somme)² / k.
pub fn t2_encode(x: &[f32; BLOCK], out: &mut [u8]) {
    let mut order: [usize; BLOCK] = std::array::from_fn(|i| i);
    order.sort_unstable_by(|&a, &b| x[b].abs().total_cmp(&x[a].abs()));
    let (mut sum, mut best_score, mut best_k, mut best_scale) = (0.0f32, 0.0f32, 0, 0.0f32);
    for (k, &i) in order.iter().enumerate() {
        sum += x[i].abs();
        let score = sum * sum / (k + 1) as f32;
        if score > best_score { (best_score, best_k, best_scale) = (score, k + 1, sum / (k + 1) as f32); }
    }
    let (mut pos, mut neg) = (0u32, 0u32);
    for &i in &order[..best_k] {
        if x[i] > 0.0 { pos |= 1 << i } else { neg |= 1 << i }
    }
    out[..2].copy_from_slice(&f16::from_f32(best_scale).to_le_bytes());
    out[2..6].copy_from_slice(&pos.to_le_bytes());
    out[6..10].copy_from_slice(&neg.to_le_bytes());
}

#[inline]
fn scale_of(b: &[u8]) -> f32 { f16::from_le_bytes([b[0], b[1]]).to_f32() }

/// Double quantification ggml `Q2_K` (type 10) : super-bloc de 256 poids en 84 octets (2,625 bits/poids).
/// Niveau 1 : 16 sous-blocs de 16 poids quantifiés en 2 bits (valeurs 0..3) avec échelle + minimum.
/// Niveau 2 : les 16 échelles et 16 minima sont eux-mêmes quantifiés en 4 bits (double quantification)
///            avec une super-échelle `d` et un super-minimum `dmin` en f16.
/// Disposition binaire strictement identique à `block_q2_K` de ggml / llama.cpp.
pub fn q2k_encode(x: &[f32; QK_K], out: &mut [u8]) {
    let mut sub_scales = [0.0f32; 16];
    let mut sub_mins = [0.0f32; 16];
    let (mut max_scale, mut max_min) = (0.0f32, 0.0f32);
    for j in 0..16 {
        let sb = &x[j * 16..(j + 1) * 16];
        let mut mn = 0.0f32;
        let mut mx = 0.0f32;
        for &v in sb {
            if v < mn { mn = v; }
            if v > mx { mx = v; }
        }
        let ml = -mn; // >= 0
        let sc = (mx - mn) / 3.0;
        sub_scales[j] = sc;
        sub_mins[j] = ml;
        if sc > max_scale { max_scale = sc; }
        if ml > max_min { max_min = ml; }
    }
    let d_f16 = f16::from_f32(max_scale / 15.0);
    let dmin_f16 = f16::from_f32(max_min / 15.0);
    let d = d_f16.to_f32();
    let dmin = dmin_f16.to_f32();

    out[..Q2K_BYTES].fill(0);
    for j in 0..16 {
        let ls = if d > 0.0 { ((sub_scales[j] / d).round() as i32).clamp(0, 15) as u8 } else { 0 };
        let lm = if dmin > 0.0 { ((sub_mins[j] / dmin).round() as i32).clamp(0, 15) as u8 } else { 0 };
        out[j] = (ls & 0x0F) | ((lm & 0x0F) << 4);
        let dl = d * ls as f32;
        let ml = dmin * lm as f32;
        let chunk = j / 8;
        let in_chunk = j % 8;
        let shift = (in_chunk / 2) * 2;
        let half_off = (in_chunk % 2) * 16;
        let sb = &x[j * 16..(j + 1) * 16];
        for l in 0..16 {
            let qv = if dl > 0.0 { (((sb[l] + ml) / dl).round() as i32).clamp(0, 3) as u8 } else { 0 };
            out[16 + chunk * 32 + half_off + l] |= qv << shift;
        }
    }
    out[80..82].copy_from_slice(&d_f16.to_le_bytes());
    out[82..84].copy_from_slice(&dmin_f16.to_le_bytes());
}

/// Déquantifie UN super-bloc `Q2_K` (84 octets -> 256 flottants), conforme à `dequantize_row_q2_K` de ggml.
#[inline]
pub fn decode_q2k(b: &[u8], out: &mut [f32; QK_K]) {
    let d = f16::from_le_bytes([b[80], b[81]]).to_f32();
    let dmin = f16::from_le_bytes([b[82], b[83]]).to_f32();
    let mut is = 0usize;
    let mut y = 0usize;
    for chunk in 0..2 {
        let q = &b[16 + chunk * 32..16 + (chunk + 1) * 32];
        for shift in [0u8, 2, 4, 6] {
            let sc = b[is];
            is += 1;
            let dl = d * (sc & 0x0F) as f32;
            let ml = dmin * (sc >> 4) as f32;
            for l in 0..16 {
                out[y] = dl * ((q[l] >> shift) & 3) as f32 - ml;
                y += 1;
            }
            let sc = b[is];
            is += 1;
            let dl = d * (sc & 0x0F) as f32;
            let ml = dmin * (sc >> 4) as f32;
            for l in 0..16 {
                out[y] = dl * ((q[16 + l] >> shift) & 3) as f32 - ml;
                y += 1;
            }
        }
    }
}

/// Déquantifie UN bloc (32 valeurs) dans un petit tableau sur la pile (aucune allocation).
#[inline]
pub fn decode_block(dtype: Dtype, b: &[u8], out: &mut [f32; BLOCK]) {
    let d = scale_of(b);
    if dtype == Dtype::Q4 {
        for j in 0..BLOCK / 2 {
            out[j] = ((b[2 + j] & 15) as i32 - 8) as f32 * d;
            out[j + BLOCK / 2] = ((b[2 + j] >> 4) as i32 - 8) as f32 * d;
        }
    } else if dtype == Dtype::Q8 {
        for j in 0..BLOCK {
            out[j] = (b[2 + j] as i8) as f32 * d;
        }
    } else {
        let pos = u32::from_le_bytes([b[2], b[3], b[4], b[5]]);
        let neg = u32::from_le_bytes([b[6], b[7], b[8], b[9]]);
        for (j, v) in out.iter_mut().enumerate() {
            *v = (((pos >> j) & 1) as i32 - ((neg >> j) & 1) as i32) as f32 * d;
        }
    }
}

fn read_value(dtype: Dtype, b: &[u8], i: usize) -> f32 {
    match dtype {
        Dtype::F32 => f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]),
        Dtype::F16 => f16::from_le_bytes([b[2 * i], b[2 * i + 1]]).to_f32(),
        Dtype::Bf16 => bf16::from_le_bytes([b[2 * i], b[2 * i + 1]]).to_f32(),
        _ => 0.0,
    }
}

/// Lit 32 valeurs flottantes depuis n'importe quel type source pris en charge (F32/F16/BF16/Q8/Q4).
fn read_block32(dtype: Dtype, src: &[u8], out: &mut [f32; BLOCK]) {
    match dtype {
        Dtype::F32 | Dtype::F16 | Dtype::Bf16 => {
            for (i, v) in out.iter_mut().enumerate() {
                let x = read_value(dtype, src, i);
                *v = if x.is_finite() { x } else { 0.0 };
            }
        }
        Dtype::Q8 | Dtype::Q4 => {
            decode_block(dtype, src, out);
            for v in out.iter_mut() { if !v.is_finite() { *v = 0.0; } }
        }
        _ => out.fill(0.0),
    }
}

/// Lit un super-bloc de 256 valeurs flottantes depuis n'importe quel type source pris en charge.
fn read_super256(dtype: Dtype, src: &[u8], out: &mut [f32; QK_K]) {
    let (per, sz) = dtype.layout().unwrap();
    let step_bytes = (BLOCK / per) * sz;
    for k in 0..(QK_K / BLOCK) {
        let mut blk = [0.0f32; BLOCK];
        read_block32(dtype, &src[k * step_bytes..(k + 1) * step_bytes], &mut blk);
        out[k * BLOCK..(k + 1) * BLOCK].copy_from_slice(&blk);
    }
}

// ───────────────────────── Calcul à la volée ─────────────────────────

/// y = W · x. Les lignes sont réparties sur tous les cœurs (rayon). Un poids quantifié
/// est décodé bloc par bloc sur la pile : la matrice n'est jamais décompressée en entier.
pub fn matvec(dtype: Dtype, weights: &[u8], cols: usize, x: &[f32], y: &mut [f32]) -> Result<(), String> {
    let (per, size) = dtype.layout().ok_or("Type de tenseur non pris en charge.")?;
    if cols == 0 || !cols.is_multiple_of(per) || x.len() != cols { return Err("Dimensions incompatibles.".into()); }
    let row_bytes = cols / per * size;
    if weights.len() != row_bytes * y.len() { return Err("Taille des poids incohérente.".into()); }
    y.par_iter_mut().zip(weights.par_chunks_exact(row_bytes)).for_each(|(out, row)| {
        *out = if per == QK_K {
            let mut tmp = [0.0f32; QK_K];
            row.chunks_exact(size).zip(x.chunks_exact(QK_K)).map(|(block, xs)| {
                decode_q2k(block, &mut tmp);
                tmp.iter().zip(xs).map(|(a, b)| a * b).sum::<f32>()
            }).sum()
        } else if per == BLOCK {
            let mut tmp = [0.0f32; BLOCK];
            row.chunks_exact(size).zip(x.chunks_exact(BLOCK)).map(|(block, xs)| {
                decode_block(dtype, block, &mut tmp);
                tmp.iter().zip(xs).map(|(a, b)| a * b).sum::<f32>()
            }).sum()
        } else {
            (0..cols).map(|i| read_value(dtype, row, i) * x[i]).sum()
        };
    });
    Ok(())
}

// ───────────────────────── Lecture GGUF / MCZ ─────────────────────────

/// Lecteur qui vérifie chaque taille : un fichier abîmé donne une erreur, pas un crash.
struct Reader<'a> { data: &'a [u8], pos: usize }

impl<'a> Reader<'a> {
    fn take(&mut self, n: u64) -> Result<&'a [u8], String> {
        let n = usize::try_from(n).map_err(|_| "Fichier invalide.")?;
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len()).ok_or("Fichier tronqué ou invalide.")?;
        let out = &self.data[self.pos..end];
        self.pos = end;
        Ok(out)
    }
    fn u8(&mut self) -> Result<u8, String> { Ok(self.take(1)?[0]) }
    fn u32(&mut self) -> Result<u32, String> { Ok(u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| "u32")?)) }
    fn u64(&mut self) -> Result<u64, String> { Ok(u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| "u64")?)) }
    fn string(&mut self) -> Result<&'a [u8], String> { let n = self.u64()?; self.take(n) }
    fn skip_value(&mut self, kind: u32, depth: u8) -> Result<(), String> {
        let fixed = match kind { 0 | 1 | 7 => 1, 2 | 3 => 2, 4..=6 => 4, 10..=12 => 8, _ => 0 };
        if fixed > 0 { self.take(fixed)?; return Ok(()); }
        match kind {
            8 => { self.string()?; }
            9 if depth < 4 => {
                let item = self.u32()?;
                let count = self.u64()?;
                let item_size = match item { 0 | 1 | 7 => 1, 2 | 3 => 2, 4..=6 => 4, 10..=12 => 8, _ => 0 };
                if item_size > 0 { self.take(count.checked_mul(item_size).ok_or("Tableau invalide.")?)?; }
                else {
                    if count > self.data.len() as u64 { return Err("Tableau invalide.".into()); }
                    for _ in 0..count { self.skip_value(item, depth + 1)?; }
                }
            }
            _ => return Err("Métadonnée GGUF inconnue.".into()),
        }
        Ok(())
    }
}

pub struct Gguf {
    version: u32,
    kv_count: u64,
    /// Métadonnées recopiées telles quelles (tokenizer, architecture...).
    kv: Vec<u8>,
    /// Position de `general.file_type` dans `kv`.
    file_type_at: Option<usize>,
    alignment: u64,
    pub tensors: Vec<Tensor>,
}

fn round_up(v: u64, a: u64) -> u64 { v.div_ceil(a) * a }

fn tensor_bytes(dtype: Dtype, dims: &[u64]) -> Option<u64> {
    let (per, size) = dtype.layout()?;
    let values = dims.iter().try_fold(1u64, |a, &d| a.checked_mul(d))?;
    (values % per as u64 == 0).then(|| (values / per as u64).checked_mul(size as u64)).flatten()
}

fn map_whole(path: &Path) -> Result<(File, Mmap), String> {
    let file = File::open(path).map_err(|e| format!("Ouverture impossible : {e}"))?;
    // SAFETY : lecture seule. L'application interdit de supprimer le fichier pendant ce travail.
    let map = unsafe { Mmap::map(&file) }.map_err(|e| format!("mmap impossible : {e}"))?;
    Ok((file, map))
}

/// Fenêtre sur une partie du fichier. La mémoire est rendue dès que la fenêtre est détruite.
fn window(file: &File, offset: u64, len: u64) -> Result<Mmap, String> {
    let end = offset.checked_add(len).ok_or("Position invalide.")?;
    if end > file.metadata().map_err(|e| e.to_string())?.len() { return Err("Fichier tronqué.".into()); }
    // SAFETY : lecture seule, bornes vérifiées juste au-dessus.
    unsafe { MmapOptions::new().offset(offset).len(len as usize).map(file) }.map_err(|e| format!("mmap impossible : {e}"))
}

pub fn read_gguf(path: &Path) -> Result<Gguf, String> {
    let (_file, map) = map_whole(path)?; // seule la partie lue (l'en-tête) est chargée
    let mut r = Reader { data: &map, pos: 0 };
    if r.take(4)? != b"GGUF" { return Err("Ce n'est pas un fichier GGUF.".into()); }
    let version = r.u32()?;
    if !(2..=3).contains(&version) { return Err(format!("Version GGUF {version} non prise en charge.")); }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if tensor_count > 100_000 || kv_count > 100_000 { return Err("En-tête GGUF invalide.".into()); }
    let kv_start = r.pos;
    let (mut alignment, mut file_type_at) = (32u64, None);
    for _ in 0..kv_count {
        let key = r.string()?;
        let kind = r.u32()?;
        if key == b"general.alignment" && kind == 4 { alignment = r.u32()? as u64; continue; }
        if key == b"general.file_type" && kind == 4 { file_type_at = Some(r.pos - kv_start); }
        r.skip_value(kind, 0)?;
    }
    if alignment == 0 || alignment > 4096 || !alignment.is_power_of_two() { return Err("Alignement GGUF invalide.".into()); }
    let kv = map[kv_start..r.pos].to_vec();
    let mut tensors = Vec::new();
    for _ in 0..tensor_count {
        let name = String::from_utf8_lossy(r.string()?).into_owned();
        let n = r.u32()?;
        if n == 0 || n > 4 { return Err("Tenseur invalide.".into()); }
        let dims = (0..n).map(|_| r.u64()).collect::<Result<Vec<_>, _>>()?;
        let dtype = Dtype::from_ggml(r.u32()?);
        tensors.push(Tensor { name, dims, dtype, offset: r.u64()?, bytes: 0 });
    }
    let data_start = round_up(r.pos as u64, alignment);
    // La taille d'un type inconnu est déduite de la position du tenseur suivant.
    let mut starts: Vec<u64> = tensors.iter().map(|t| t.offset).collect();
    starts.sort_unstable();
    let data_len = (map.len() as u64).checked_sub(data_start).ok_or("Fichier tronqué.")?;
    for t in &mut tensors {
        let next = starts.iter().copied().find(|&s| s > t.offset).unwrap_or(data_len);
        t.bytes = tensor_bytes(t.dtype, &t.dims).unwrap_or_else(|| next.saturating_sub(t.offset));
        if t.offset.checked_add(t.bytes).is_none_or(|end| end > data_len) { return Err(format!("Tenseur hors du fichier : {}", t.name)); }
        t.offset += data_start;
    }
    Ok(Gguf { version, kv_count, kv, file_type_at, alignment, tensors })
}

pub fn read_mcz(path: &Path) -> Result<Vec<Tensor>, String> {
    let (_file, map) = map_whole(path)?;
    let mut r = Reader { data: &map, pos: 0 };
    if r.take(4)? != MHT_MAGIC { return Err("Fichier .mcz invalide.".into()); }
    let count = r.u32()?;
    if count > 100_000 { return Err("Fichier .mcz invalide.".into()); }
    (0..count).map(|_| {
        let name = String::from_utf8_lossy(r.string()?).into_owned();
        let n = r.u8()?;
        if n == 0 || n > 4 { return Err("Tenseur invalide.".to_string()); }
        let dims = (0..n).map(|_| r.u64()).collect::<Result<Vec<_>, _>>()?;
        let code = r.u32()?;
        let dtype = if code == u32::MAX { Dtype::Ternary } else { Dtype::from_ggml(code) };
        let (offset, bytes) = (r.u64()?, r.u64()?);
        if offset.checked_add(bytes).is_none_or(|e| e > map.len() as u64) { return Err("Tenseur hors du fichier.".to_string()); }
        Ok(Tensor { name, dims, dtype, offset, bytes })
    }).collect()
}

// ───────────────────────── Conversion ─────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format { Q4, Q2K, Ternary }

impl Format {
    fn out_block(self) -> (usize, usize) {
        match self {
            Format::Q4 => (BLOCK, Q4_BYTES),
            Format::Q2K => (QK_K, Q2K_BYTES),
            Format::Ternary => (BLOCK, T2_BYTES),
        }
    }
    fn is_gguf(self) -> bool { matches!(self, Format::Q4 | Format::Q2K) }
}

/// Seules les grandes matrices sont compressées ; les normes, positions et couches critiques
/// (en Q2_K, `output.weight` et `token_embd.weight` restent à leur précision d'origine pour
/// préserver la compréhension du modèle) sont laissées intactes.
fn quantizable(t: &Tensor, format: Format) -> bool {
    let src_ok = match format {
        Format::Q4 => matches!(t.dtype, Dtype::F32 | Dtype::F16 | Dtype::Bf16 | Dtype::Q8),
        Format::Q2K => matches!(t.dtype, Dtype::F32 | Dtype::F16 | Dtype::Bf16 | Dtype::Q8 | Dtype::Q4),
        Format::Ternary => matches!(t.dtype, Dtype::F32 | Dtype::F16 | Dtype::Bf16 | Dtype::Q8),
    };
    let (out_per, _) = format.out_block();
    let keep_precise = format == Format::Q2K && (t.name == "output.weight" || t.name == "token_embd.weight");
    src_ok
        && t.dims.len() == 2
        && t.dims[0].is_multiple_of(out_per as u64)
        && t.name.ends_with(".weight")
        && !t.name.contains("norm")
        && !t.name.contains("pos")
        && !keep_precise
}

#[derive(Serialize, Clone, Debug)]
pub struct Report {
    pub output: String,
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub converted: usize,
    pub kept: usize,
    /// Erreur relative moyenne sur les poids compressés, en % (0 = parfait).
    pub error_percent: f64,
    pub seconds: f64,
}

pub struct Plan {
    source: PathBuf,
    pub output: PathBuf,
    gguf: Gguf,
    format: Format,
    pub input_bytes: u64,
    pub output_bytes: u64,
    header: Vec<u8>,
    /// Pour chaque tenseur : (compressé ?, position dans la sortie, taille).
    slots: Vec<(bool, u64, u64)>,
}

fn put_string(out: &mut Vec<u8>, s: &str) {
    out.extend((s.len() as u64).to_le_bytes());
    out.extend(s.as_bytes());
}

/// Prépare la conversion (tailles connues d'avance, pour vérifier le disque).
pub fn plan(source: &Path, format: Format) -> Result<Plan, String> {
    let gguf = read_gguf(source)?;
    if !gguf.tensors.iter().any(|t| quantizable(t, format)) {
        return Err("Aucun poids compatible à compresser en mode Rust pur (F32/F16/BF16/Q8_0/Q4_0). Installe le moteur llama.cpp dans Réglages → Fichiers et moteurs pour re-quantifier n'importe quel format (Q4_K_M, Q6_K, etc.).".into());
    }
    let stem = source.file_stem().and_then(|s| s.to_str()).ok_or("Nom de fichier invalide.")?;
    if stem.contains("-of-") { return Err("Les modèles en plusieurs parties ne sont pas pris en charge ici.".into()); }
    let output = source.with_file_name(match format {
        Format::Q4 => format!("{stem}-MH-Q4_0.gguf"),
        Format::Q2K => format!("{stem}-CN-Q2_K.gguf"),
        Format::Ternary => format!("{stem}-MH-T2.mcz"),
    });
    let align = if format.is_gguf() { gguf.alignment } else { ALIGN };
    let (out_per, out_sz) = format.out_block();
    let mut slots = Vec::new();
    let mut relative = 0u64;
    for t in &gguf.tensors {
        let q = quantizable(t, format);
        let bytes = if q {
            t.values() / out_per as u64 * out_sz as u64
        } else { t.bytes };
        slots.push((q, relative, bytes));
        relative += round_up(bytes, align);
    }
    // L'en-tête a une taille fixe : on le construit deux fois quand les positions sont absolues.
    let build = |data_start: u64| {
        let mut h = Vec::new();
        if format.is_gguf() {
            let (ftype_code, tensor_code) = match format {
                Format::Q4 => (2u32, 2u32),
                Format::Q2K => (10u32, 10u32),
                Format::Ternary => unreachable!(),
            };
            h.extend(b"GGUF");
            h.extend(gguf.version.to_le_bytes());
            h.extend((gguf.tensors.len() as u64).to_le_bytes());
            h.extend(gguf.kv_count.to_le_bytes());
            let mut kv = gguf.kv.clone();
            if let Some(at) = gguf.file_type_at { kv[at..at + 4].copy_from_slice(&ftype_code.to_le_bytes()); }
            h.extend(kv);
            for (t, slot) in gguf.tensors.iter().zip(&slots) {
                put_string(&mut h, &t.name);
                h.extend((t.dims.len() as u32).to_le_bytes());
                for d in &t.dims { h.extend(d.to_le_bytes()); }
                let code = if slot.0 { tensor_code } else { ggml_code(t.dtype) };
                h.extend(code.to_le_bytes());
                h.extend(slot.1.to_le_bytes());
            }
        } else {
            h.extend(MHT_MAGIC);
            h.extend((gguf.tensors.len() as u32).to_le_bytes());
            for (t, slot) in gguf.tensors.iter().zip(&slots) {
                put_string(&mut h, &t.name);
                h.push(t.dims.len() as u8);
                for d in &t.dims { h.extend(d.to_le_bytes()); }
                let code = if slot.0 { u32::MAX } else { ggml_code(t.dtype) };
                h.extend(code.to_le_bytes());
                h.extend((data_start + slot.1).to_le_bytes());
                h.extend(slot.2.to_le_bytes());
            }
        }
        h
    };
    let data_start = round_up(build(0).len() as u64, align);
    let mut header = build(data_start);
    header.resize(data_start as usize, 0);
    let input_bytes = fs::metadata(source).map_err(|e| e.to_string())?.len();
    let output_bytes = data_start + relative;
    Ok(Plan { source: source.to_path_buf(), output, gguf, format, input_bytes, output_bytes, header, slots })
}

fn ggml_code(d: Dtype) -> u32 {
    match d {
        Dtype::F32 => 0,
        Dtype::F16 => 1,
        Dtype::Q4 => 2,
        Dtype::Q8 => 8,
        Dtype::Q2K => 10,
        Dtype::Bf16 => 30,
        Dtype::Other(o) => o,
        Dtype::Ternary => u32::MAX,
    }
}

/// Convertit en streaming : au plus ~4 Mo de source en mémoire à la fois.
pub fn convert(plan: &Plan, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64, &str)) -> Result<Report, String> {
    let start = Instant::now();
    let source = File::open(&plan.source).map_err(|e| e.to_string())?;
    let mut part = plan.output.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let io = |e: std::io::Error| format!("Erreur d'écriture : {e}");
    let result = (|| {
        let mut out = BufWriter::with_capacity(256 * 1024, File::create(&part).map_err(io)?);
        out.write_all(&plan.header).map_err(io)?;
        let total: u64 = plan.gguf.tensors.iter().map(|t| t.bytes).sum();
        let (mut done, mut signal, mut noise) = (0u64, 0.0f64, 0.0f64);
        let align = if plan.format.is_gguf() { plan.gguf.alignment } else { ALIGN };
        let (out_per, out_sz) = plan.format.out_block();
        for (t, &(compress, _, out_bytes)) in plan.gguf.tensors.iter().zip(&plan.slots) {
            let in_unit_bytes = if compress {
                let (in_per, in_sz) = t.dtype.layout().ok_or("Type source non pris en charge.")?;
                (out_per / in_per) * in_sz
            } else { 1 };
            let step = if compress {
                let units = if out_per == QK_K { CHUNK_SUPER } else { CHUNK_SUPER * 8 };
                (units * in_unit_bytes) as u64
            } else { 4 << 20 };
            let mut at = 0;
            while at < t.bytes {
                if cancel.load(Ordering::Relaxed) { return Err("Compression annulée.".to_string()); }
                let len = step.min(t.bytes - at);
                let map = window(&source, t.offset + at, len)?;
                if compress {
                    let count = map.len() / in_unit_bytes;
                    let mut packed = vec![0u8; count * out_sz];
                    let (s, n) = packed.par_chunks_mut(out_sz).zip(map.par_chunks_exact(in_unit_bytes)).map(|(dst, src)| {
                        if plan.format == Format::Q2K {
                            let mut x = [0.0f32; QK_K];
                            read_super256(t.dtype, src, &mut x);
                            q2k_encode(&x, dst);
                            let mut back = [0.0f32; QK_K];
                            decode_q2k(dst, &mut back);
                            x.iter().zip(back).fold((0.0f64, 0.0f64), |(s, n), (&a, b)| (s + (a as f64).powi(2), n + ((a - b) as f64).powi(2)))
                        } else {
                            let dtype = if plan.format == Format::Q4 { Dtype::Q4 } else { Dtype::Ternary };
                            let mut x = [0.0f32; BLOCK];
                            read_block32(t.dtype, src, &mut x);
                            if dtype == Dtype::Q4 { q4_encode(&x, dst) } else { t2_encode(&x, dst) }
                            let mut back = [0.0f32; BLOCK];
                            decode_block(dtype, dst, &mut back);
                            x.iter().zip(back).fold((0.0f64, 0.0f64), |(s, n), (&a, b)| (s + (a as f64).powi(2), n + ((a - b) as f64).powi(2)))
                        }
                    }).reduce(|| (0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
                    signal += s;
                    noise += n;
                    out.write_all(&packed).map_err(io)?;
                } else {
                    out.write_all(&map).map_err(io)?;
                }
                drop(map); // la fenêtre est libérée avant de lire la suivante
                at += len;
                done += len;
                progress(done, total, &t.name);
            }
            out.write_all(&vec![0u8; (round_up(out_bytes, align) - out_bytes) as usize]).map_err(io)?;
        }
        out.flush().map_err(io)?;
        let converted = plan.slots.iter().filter(|s| s.0).count();
        Ok(Report {
            output: plan.output.display().to_string(),
            input_bytes: plan.input_bytes,
            output_bytes: plan.output_bytes,
            converted,
            kept: plan.slots.len() - converted,
            error_percent: if signal > 0.0 { (noise / signal).sqrt() * 100.0 } else { 0.0 },
            seconds: start.elapsed().as_secs_f64(),
        })
    })();
    match result {
        Ok(r) => { fs::rename(&part, &plan.output).map_err(io)?; Ok(r) }
        Err(e) => { let _ = fs::remove_file(&part); Err(e) }
    }
}

// ───────────────────────── Streaming couche par couche ─────────────────────────

#[derive(Serialize, Clone, Debug)]
pub struct StreamReport {
    pub layers: usize,
    pub matrices: usize,
    /// Total des matrices parcourues.
    pub total_bytes: u64,
    /// Plus grosse matrice : la quantité maximale de poids mappée à un instant donné.
    pub largest_bytes: u64,
    pub seconds: f64,
}

/// "blk.12.ffn_up.weight" -> "blk.12" ; le reste forme sa propre couche.
fn layer_of(name: &str) -> String {
    let mut parts = name.split('.');
    match (parts.next(), parts.next()) {
        (Some("blk"), Some(n)) => format!("blk.{n}"),
        (Some(first), _) => first.to_string(),
        _ => String::new(),
    }
}

/// Parcourt le modèle et calcule un produit matrice-vecteur par grande matrice, en ne
/// mappant qu'une matrice à la fois. C'est un test de calcul et de mémoire, PAS une
/// génération de texte : pour discuter, c'est llama.cpp qui calcule.
pub fn stream_layers(path: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64, &str)) -> Result<StreamReport, String> {
    let tensors = if path.extension().is_some_and(|e| e == "mcz") { read_mcz(path)? } else { read_gguf(path)?.tensors };
    let usable: Vec<&Tensor> = tensors.iter()
        .filter(|t| t.dims.len() == 2 && t.dtype.layout().is_some_and(|(per, _)| t.dims[0] % per as u64 == 0))
        .collect();
    if usable.is_empty() { return Err("Aucune matrice lisible par ce test (formats : F32, F16, BF16, Q8_0, Q4_0, Q2_K, ternaire).".into()); }
    let total: u64 = usable.iter().map(|t| t.bytes).sum();
    let file = File::open(path).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut layers = std::collections::BTreeSet::new();
    let (mut done, mut largest) = (0u64, 0u64);
    for t in &usable {
        if cancel.load(Ordering::Relaxed) { return Err("Test annulé.".into()); }
        if t.dims[0] > 1 << 22 || t.dims[1] > 1 << 22 { return Err("Matrice trop grande.".into()); }
        let (cols, rows) = (t.dims[0] as usize, t.dims[1] as usize);
        let map = window(&file, t.offset, t.bytes)?;
        let x: Vec<f32> = (0..cols).map(|i| ((i % 17) as f32 - 8.0) / 8.0).collect();
        let mut y = vec![0.0f32; rows];
        matvec(t.dtype, &map, cols, &x, &mut y)?;
        std::hint::black_box(&y);
        drop(map); // couche terminée : sa mémoire est rendue avant la suivante
        layers.insert(layer_of(&t.name));
        largest = largest.max(t.bytes);
        done += t.bytes;
        progress(done, total, &t.name);
    }
    Ok(StreamReport { layers: layers.len(), matrices: usable.len(), total_bytes: total, largest_bytes: largest, seconds: start.elapsed().as_secs_f64() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed;
        // Somme de 4 tirages : distribution proche d'une gaussienne, comme de vrais poids.
        (0..n).map(|_| (0..4).map(|_| { s ^= s << 13; s ^= s >> 7; s ^= s << 17; (s % 2001) as f32 / 1000.0 - 1.0 }).sum::<f32>() * 0.02).collect()
    }

    fn relative_error(dtype: Dtype) -> f32 {
        let data = noise(32 * 500, 7);
        let (mut sig, mut err) = (0.0, 0.0);
        for block in data.chunks_exact(32) {
            let x: [f32; 32] = block.try_into().unwrap();
            let mut packed = [0u8; Q4_BYTES];
            if dtype == Dtype::Q4 { q4_encode(&x, &mut packed) } else { t2_encode(&x, &mut packed[..T2_BYTES]) }
            let mut back = [0.0; 32];
            decode_block(dtype, &packed, &mut back);
            for (a, b) in x.iter().zip(back) { sig += a * a; err += (a - b) * (a - b); }
        }
        (err / sig).sqrt()
    }

    #[test]
    fn q4_is_precise_and_ternary_is_much_rougher() {
        let (q4, t2) = (relative_error(Dtype::Q4), relative_error(Dtype::Ternary));
        assert!(q4 < 0.2, "{q4}");
        assert!(t2 > q4 * 2.0 && t2 < 0.55, "{t2}");
    }

    #[test]
    fn zero_block_and_pure_ternary_block_are_exact() {
        for dtype in [Dtype::Q4, Dtype::Ternary] {
            let mut packed = [0u8; Q4_BYTES];
            let mut back = [1.0; 32];
            if dtype == Dtype::Q4 { q4_encode(&[0.0; 32], &mut packed) } else { t2_encode(&[0.0; 32], &mut packed[..10]) }
            decode_block(dtype, &packed, &mut back);
            assert_eq!(back, [0.0; 32]);
        }
        let x: [f32; 32] = std::array::from_fn(|i| [0.5, -0.5, 0.0][i % 3]);
        let mut packed = [0u8; T2_BYTES];
        t2_encode(&x, &mut packed);
        let mut back = [0.0; 32];
        decode_block(Dtype::Ternary, &packed, &mut back);
        assert_eq!(back, x);
    }

    #[test]
    fn on_the_fly_matvec_matches_full_decompression() {
        let (cols, rows) = (96, 17);
        let w = noise(cols * rows, 3);
        let x = noise(cols, 11);
        for (dtype, size) in [(Dtype::Q4, Q4_BYTES), (Dtype::Ternary, T2_BYTES)] {
            let mut packed = vec![0u8; cols / 32 * rows * size];
            for (b, dst) in w.chunks_exact(32).zip(packed.chunks_exact_mut(size)) {
                let block: [f32; 32] = b.try_into().unwrap();
                if dtype == Dtype::Q4 { q4_encode(&block, dst) } else { t2_encode(&block, dst) }
            }
            let mut dense = Vec::new();
            for b in packed.chunks_exact(size) { let mut t = [0.0; 32]; decode_block(dtype, b, &mut t); dense.extend(t); }
            let mut y = vec![0.0; rows];
            matvec(dtype, &packed, cols, &x, &mut y).unwrap();
            for (r, got) in y.iter().enumerate() {
                let want: f32 = (0..cols).map(|c| dense[r * cols + c] * x[c]).sum();
                assert!((got - want).abs() < 1e-4);
            }
        }
        assert!(matvec(Dtype::Q4, &[0; 3], 32, &[0.0; 32], &mut [0.0]).is_err());
    }

    /// Petit GGUF F32 : une métadonnée file_type, une matrice (largeur 256) et un vecteur de norme.
    fn tiny_gguf(path: &Path) {
        let mut h = b"GGUF".to_vec();
        h.extend(3u32.to_le_bytes()); h.extend(2u64.to_le_bytes()); h.extend(1u64.to_le_bytes());
        put_string(&mut h, "general.file_type"); h.extend(4u32.to_le_bytes()); h.extend(0u32.to_le_bytes());
        for (name, dims, off) in [("blk.0.ffn_up.weight", vec![256u64, 250], 0u64), ("blk.0.attn_norm.weight", vec![256], 256_000)] {
            put_string(&mut h, name); h.extend((dims.len() as u32).to_le_bytes());
            for d in dims { h.extend(d.to_le_bytes()); }
            h.extend(0u32.to_le_bytes()); h.extend(off.to_le_bytes());
        }
        h.resize(round_up(h.len() as u64, 32) as usize, 0);
        for v in noise(256 * 250 + 256, 5) { h.extend(v.to_le_bytes()); }
        fs::write(path, h).unwrap();
    }

    #[test]
    fn q2k_double_quant_roundtrip_and_matvec() {
        let data = noise(QK_K * 64, 19);
        let (mut sig, mut err) = (0.0f32, 0.0f32);
        let mut packed = vec![0u8; 64 * Q2K_BYTES];
        for (blk, dst) in data.chunks_exact(QK_K).zip(packed.chunks_exact_mut(Q2K_BYTES)) {
            let x: [f32; QK_K] = blk.try_into().unwrap();
            q2k_encode(&x, dst);
            let mut back = [0.0f32; QK_K];
            decode_q2k(dst, &mut back);
            for (a, b) in x.iter().zip(back) { sig += a * a; err += (a - b) * (a - b); }
        }
        let rel = (err / sig).sqrt();
        assert!(rel < 0.35, "erreur Q2_K trop grande : {rel}");

        // matvec Q2_K identique à la décompression complète
        let (cols, rows) = (QK_K * 2, 5);
        let w = noise(cols * rows, 23);
        let x = noise(cols, 29);
        let mut q2 = vec![0u8; cols / QK_K * rows * Q2K_BYTES];
        let mut dense = Vec::new();
        for (b, dst) in w.chunks_exact(QK_K).zip(q2.chunks_exact_mut(Q2K_BYTES)) {
            let arr: [f32; QK_K] = b.try_into().unwrap();
            q2k_encode(&arr, dst);
            let mut dec = [0.0f32; QK_K];
            decode_q2k(dst, &mut dec);
            dense.extend(dec);
        }
        let mut y = vec![0.0; rows];
        matvec(Dtype::Q2K, &q2, cols, &x, &mut y).unwrap();
        for (r, got) in y.iter().enumerate() {
            let want: f32 = (0..cols).map(|c| dense[r * cols + c] * x[c]).sum();
            assert!((got - want).abs() < 1e-4);
        }
    }

    #[test]
    fn converts_both_formats_then_streams_them() {
        let dir = std::env::temp_dir().join(format!("mh_mc_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("tiny-f32.gguf");
        tiny_gguf(&src);
        let flag = AtomicBool::new(false);
        for (format, ratio) in [(Format::Q4, 6.5), (Format::Q2K, 10.5), (Format::Ternary, 11.0)] {
            let p = plan(&src, format).unwrap();
            let r = convert(&p, &flag, |_, _, _| {}).unwrap();
            assert_eq!((r.converted, r.kept), (1, 1));
            assert_eq!(fs::metadata(&p.output).unwrap().len(), r.output_bytes);
            assert!(r.input_bytes as f64 / r.output_bytes as f64 > ratio * 0.95, "{r:?}");
            let s = stream_layers(&p.output, &flag, |_, _, _| {}).unwrap();
            assert_eq!((s.layers, s.matrices), (1, 1));
        }
        let q = read_gguf(&dir.join("tiny-f32-MH-Q4_0.gguf")).unwrap();
        assert_eq!((q.tensors[0].dtype, q.tensors[1].dtype), (Dtype::Q4, Dtype::F32));
        // Q4_0 -> Q2_K (double compression sur un modèle déjà quantifié !)
        let p2 = plan(&dir.join("tiny-f32-MH-Q4_0.gguf"), Format::Q2K).unwrap();
        let r2 = convert(&p2, &flag, |_, _, _| {}).unwrap();
        assert_eq!(r2.converted, 1);
        assert!(r2.output_bytes < r2.input_bytes);
        let q2 = read_gguf(&p2.output).unwrap();
        assert_eq!((q2.tensors[0].dtype, q2.tensors[1].dtype), (Dtype::Q2K, Dtype::F32));
        assert!(plan(&dir.join("tiny-f32-MH-Q4_0.gguf"), Format::Q4).is_err(), "déjà en Q4_0");
        // Annulation : aucun fichier partiel ne reste.
        fs::remove_file(dir.join("tiny-f32-MH-Q4_0.gguf")).unwrap();
        assert!(convert(&plan(&src, Format::Q4).unwrap(), &AtomicBool::new(true), |_, _, _| {}).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn broken_files_give_errors_not_crashes() {
        let path = std::env::temp_dir().join(format!("mh_bad_{}.gguf", std::process::id()));
        tiny_gguf(&path);
        let good = fs::read(&path).unwrap();
        for cut in [0, 3, 10, 30, 70, 120, good.len() - 1] {
            fs::write(&path, &good[..cut]).unwrap();
            assert!(read_gguf(&path).is_err(), "{cut}");
        }
        let mut huge = good.clone();
        huge[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        fs::write(&path, huge).unwrap();
        assert!(read_gguf(&path).is_err());
        fs::remove_file(path).unwrap();
    }
}
