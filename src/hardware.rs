//! Détection matérielle et surveillance en direct (un seul thread, toutes les 2 s).
use crate::compat::GB;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use sysinfo::{Disks, System};

#[derive(Serialize, Clone, Default)]
pub struct Gpu {
    pub name: String,
    pub vendor: String,
    pub vram_total: u64,
    pub vram_free: u64,
    /// true = VRAM libre estimée (AMD/Intel), false = mesurée (NVIDIA).
    pub estimated: bool,
}

#[derive(Serialize, Clone, Default)]
pub struct Snapshot {
    pub cpu_name: String,
    pub cpu_usage: f32,
    pub cores: usize,
    pub threads: usize,
    pub avx: bool,
    pub avx2: bool,
    pub ram_total: u64,
    pub ram_used: u64,
    pub ram_available: u64,
    /// RAM virtuelle (fichier d'échange de Windows) : taille totale et partie encore libre.
    pub swap_total: u64,
    pub swap_free: u64,
    pub gpu: Option<Gpu>,
    pub mem_gbs: f64,
}

pub type Shared = Arc<RwLock<Snapshot>>;

#[cfg(target_arch = "x86_64")]
fn cpu_flags() -> (bool, bool) {
    (std::arch::is_x86_feature_detected!("avx"), std::arch::is_x86_feature_detected!("avx2"))
}
#[cfg(not(target_arch = "x86_64"))]
fn cpu_flags() -> (bool, bool) { (false, false) }

/// Mini-test (moins d'une seconde) du débit mémoire : c'est ce qui limite la vitesse d'un LLM sur CPU.
fn measure_memory_gbs(threads: usize, available: u64) -> f64 {
    // 96 Mo au total, 24 Mo si la machine est presque saturée.
    let total_mb: usize = if available < GB as u64 { 24 } else { 96 };
    let threads = threads.clamp(1, 8);
    let words = total_mb * 1024 * 1024 / 8 / threads;
    let buffers: Vec<Vec<u64>> = (0..threads).map(|i| vec![i as u64 + 1; words]).collect();
    const PASSES: usize = 4;
    let start = Instant::now();
    std::thread::scope(|s| {
        for b in &buffers {
            s.spawn(move || {
                for _ in 0..PASSES {
                    let sum = std::hint::black_box(b.as_slice()).iter().fold(0u64, |a, &x| a.wrapping_add(x));
                    std::hint::black_box(sum);
                }
            });
        }
    });
    let bytes = (words * 8 * threads * PASSES) as f64;
    bytes / GB / start.elapsed().as_secs_f64().max(1e-6)
}

/// NVIDIA : VRAM libre réelle via nvml.dll (fournie avec le pilote).
fn nvidia(nvml: &nvml_wrapper::Nvml) -> Option<Gpu> {
    let count = nvml.device_count().ok()?;
    (0..count)
        .filter_map(|i| {
            let d = nvml.device_by_index(i).ok()?;
            let mem = d.memory_info().ok()?;
            Some(Gpu { name: d.name().ok()?, vendor: "NVIDIA".into(), vram_total: mem.total, vram_free: mem.free, estimated: false })
        })
        .max_by_key(|g| g.vram_free)
}

/// AMD (et autres) sous Windows : DXGI donne la VRAM totale. La VRAM libre est estimée.
#[cfg(windows)]
fn dxgi() -> Option<Gpu> {
    use windows::Win32::Graphics::Dxgi::*;
    let mut best: Option<Gpu> = None;
    // SAFETY : appels COM DXGI standard, les objets sont libérés automatiquement.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut index = 0;
        while let Ok(adapter) = factory.EnumAdapters1(index) {
            index += 1;
            let Ok(d) = adapter.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 { continue; }
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..end]);
            let total = d.DedicatedVideoMemory as u64;
            let vendor = match d.VendorId { 0x1002 => "AMD", 0x10DE => "NVIDIA", 0x8086 => "Intel", _ => continue };
            // Les puces intégrées réservent peu de mémoire : on ne les compte pas comme GPU dédié.
            let dedicated = total >= 1_800_000_000 && (vendor != "Intel" || name.contains("Arc"));
            if dedicated && best.as_ref().is_none_or(|b| total > b.vram_total) {
                best = Some(Gpu { name, vendor: vendor.into(), vram_total: total, vram_free: total / 100 * 85, estimated: true });
            }
        }
    }
    best
}
#[cfg(not(windows))]
fn dxgi() -> Option<Gpu> { None }

pub fn start() -> Shared {
    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    let (avx, avx2) = cpu_flags();
    let threads = sys.cpus().len().max(1);
    let cores = System::physical_core_count().unwrap_or(threads).max(1);
    let nvml = nvml_wrapper::Nvml::init().ok();
    let fallback_gpu = dxgi();
    let read_gpu = move |n: &Option<nvml_wrapper::Nvml>| n.as_ref().and_then(nvidia).or_else(|| fallback_gpu.clone());

    let first = Snapshot {
        cpu_name: sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_else(|| "CPU inconnu".into()),
        cpu_usage: 0.0,
        cores,
        threads,
        avx,
        avx2,
        ram_total: sys.total_memory(),
        ram_used: sys.total_memory().saturating_sub(sys.available_memory()),
        ram_available: sys.available_memory(),
        swap_total: sys.total_swap(),
        swap_free: sys.free_swap(),
        gpu: read_gpu(&nvml),
        mem_gbs: measure_memory_gbs(cores, sys.available_memory()),
    };
    let shared: Shared = Arc::new(RwLock::new(first));
    let out = shared.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        sys.refresh_cpu_usage();
        sys.refresh_memory();
        let gpu = read_gpu(&nvml);
        let mut s = out.write().unwrap();
        s.cpu_usage = sys.global_cpu_usage();
        s.ram_available = sys.available_memory();
        s.swap_total = sys.total_swap();
        s.swap_free = sys.free_swap();
        s.ram_used = s.ram_total.saturating_sub(s.ram_available);
        s.gpu = gpu;
    });
    shared
}

/// (RAM physique, mémoire réservée) d'un processus. Sous Windows, la seconde compte aussi ce qui est placé en RAM virtuelle.
pub fn process_memory_full(pid: u32) -> Option<(u64, u64)> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
    let pid = Pid::from_u32(pid);
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing().with_memory());
    sys.process(pid).map(|p| (p.memory(), p.virtual_memory()))
}

/// RAM physique occupée par un processus (inclut les pages du fichier mappé présentes en RAM).
pub fn process_memory(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
    let pid = Pid::from_u32(pid);
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::nothing().with_memory());
    sys.process(pid).map(|p| p.memory())
}

#[derive(Serialize, Clone, Copy)]
pub struct DiskInfo {
    pub free: u64,
    pub total: u64,
    pub ssd: Option<bool>,
}

/// Espace libre du lecteur qui contient `path` (point de montage le plus long).
pub fn disk_for(path: &Path) -> Option<DiskInfo> {
    let abs = std::path::absolute(path).ok()?;
    // Si le dossier existe, on suit les liens et jonctions vers le vrai lecteur.
    let real = abs.canonicalize().unwrap_or(abs);
    let norm = |p: &Path| {
        let s = p.to_string_lossy().to_string();
        if cfg!(windows) { s.trim_start_matches(r"\\?\").to_lowercase() } else { s }
    };
    let target = norm(&real);
    let disks = Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| Path::new(&target).starts_with(norm(d.mount_point())))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| DiskInfo {
            free: d.available_space(),
            total: d.total_space(),
            ssd: match d.kind() { sysinfo::DiskKind::SSD => Some(true), sysinfo::DiskKind::HDD => Some(false), _ => None },
        })
}
