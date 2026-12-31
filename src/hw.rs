//! What this computer can offer a model right now.
//!
//! Everything the formula needs to know about a computer ends up in a `Profile`: memory, how fast that
//! memory is, free disk space and the graphics card. Speeds are measured where possible. For a graphics
//! card whose speed cannot be read, a table of known cards is used.

use llmfit_core::hardware::{GpuBackend, SystemSpecs, gpu_memory_bandwidth_gbps};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Bytes in a GiB, the unit for memory. Files on disk are given in GB of a thousand million bytes.
pub const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Editable: save it with `scan --save`, change it, pass it to `--profile`.
/// Memory is in GiB, bandwidth in GB/s.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub cpu: String,
    pub cores: usize,
    pub ram_total: f64,
    pub ram_free: f64,
    pub ram_bandwidth: f64,
    pub disk_free: f64,
    /// The one GPU models are planned for. Several cards are not added up.
    pub gpu: Option<Gpu>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// A graphics card. `bandwidth` is how many GB it reads from its memory per second, the number that
/// decides how fast a model writes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub backend: String,
    pub vram_total: f64,
    pub vram_free: f64,
    pub bandwidth: f64,
    /// Shares system RAM instead of having its own memory.
    pub unified: bool,
}

/// Looks at this computer. The notes collect everything that had to be assumed, so the user can see it.
pub fn probe() -> Profile {
    if let Some(p) = quick() {
        return p;
    }
    let specs = SystemSpecs::detect();
    let mut notes = vec![];
    let mut ram_free = specs.available_ram_gb;
    let mut ram_total = specs.total_ram_gb;
    // Inside a container the limit set for it counts, not the memory of the whole machine.
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    if let Some(c) = system.cgroup_limits() {
        ram_free = ram_free.min(c.free_memory as f64 / GIB);
        ram_total = ram_total.min(c.total_memory as f64 / GIB);
    }
    let ram_bandwidth = ram_speed(ram_free);
    // No NVIDIA card, or `quick` would have answered: the name and a table have to do.
    let gpu = other_gpu(&specs, ram_free, &mut notes);
    if gpu.is_none() {
        notes.push("No usable GPU identified; planning for the CPU".into());
    }
    if specs.gpus.iter().map(|g| g.count).sum::<u32>() > 1 {
        notes.push("Several GPUs found; planning for one only".into());
    }
    Profile {
        cpu: specs.cpu_name.trim().into(),
        cores: specs.total_cpu_cores,
        ram_total,
        ram_free,
        ram_bandwidth,
        disk_free: disk_free(Path::new(".")),
        gpu,
        notes,
    }
}

/// The same for a computer with an NVIDIA card, in about a second. The card is asked directly, while
/// `probe` has to run several slow commands to find any other kind. None if there is no such card.
pub fn quick() -> Option<Profile> {
    let gpu = nvidia()?;
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.refresh_cpu_all();
    let limits = system.cgroup_limits();
    let ram_free = limits.as_ref().map_or(u64::MAX, |c| c.free_memory).min(system.available_memory()) as f64 / GIB;
    let ram_total = limits.as_ref().map_or(u64::MAX, |c| c.total_memory).min(system.total_memory()) as f64 / GIB;
    let name = system.cpus().iter().map(|c| c.brand().trim()).find(|n| !n.is_empty());
    let cards = nvml_wrapper::Nvml::init().and_then(|n| n.device_count()).unwrap_or(1);
    Some(Profile {
        cpu: name.unwrap_or("Unknown CPU").into(),
        cores: system.cpus().len(),
        ram_total,
        ram_free,
        ram_bandwidth: ram_speed(ram_free),
        disk_free: disk_free(Path::new(".")),
        gpu: Some(gpu),
        notes: if cards > 1 { vec!["Several GPUs found; planning for one only".into()] } else { vec![] },
    })
}

/// Reads memory the way a model does, on every core, and returns GB/s.
/// Median of five short rounds, about a second in all.
fn ram_speed(ram_free: f64) -> f64 {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    // Large enough to miss the CPU cache, small enough for a tiny computer.
    let total = (ram_free * GIB / 4.0).clamp(32e6, 1e9) as usize;
    let data = vec![1u64; total / 8];
    let mut rounds: Vec<f64> = (0..5)
        .map(|_| {
            let start = std::time::Instant::now();
            let mut passes = 0;
            while passes == 0 || start.elapsed().as_secs_f64() < 0.15 {
                std::thread::scope(|s| {
                    for part in data.chunks(data.len().div_ceil(threads)) {
                        s.spawn(|| std::hint::black_box(part.iter().fold(0u64, |a, b| a.wrapping_add(*b))));
                    }
                });
                passes += 1;
            }
            (passes * data.len() * 8) as f64 / start.elapsed().as_secs_f64() / 1e9
        })
        .collect();
    rounds.sort_by(f64::total_cmp);
    rounds[2]
}

/// Memory free at this moment, in GiB: ordinary, and on this graphics card.
/// Cards that don't report it count as endless, so other limits apply.
pub fn free_now(gpu: Option<&Gpu>) -> (f64, f64) {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let card = || {
        let nvml = nvml_wrapper::Nvml::init().ok()?;
        let all = (0..nvml.device_count().ok()?).filter_map(|i| nvml.device_by_index(i).ok());
        let free = all.filter(|d| d.name().is_ok_and(|n| gpu.is_some_and(|g| g.name == n)));
        free.filter_map(|d| Some(d.memory_info().ok()?.free as f64 / GIB)).reduce(f64::max)
    };
    let cuda = gpu.is_some_and(|g| g.backend == "CUDA");
    // Inside a container its own limit counts.
    let limit = system.cgroup_limits().map_or(u64::MAX, |c| c.free_memory);
    (system.available_memory().min(limit) as f64 / GIB, cuda.then(card).flatten().unwrap_or(f64::INFINITY))
}

/// NVML gives free memory and enough to work out bandwidth for any NVIDIA card,
/// including laptop parts that name-based tables leave out.
fn nvidia() -> Option<Gpu> {
    use nvml_wrapper::{Nvml, enum_wrappers::device::Clock};
    let nvml = Nvml::init().ok()?;
    (0..nvml.device_count().ok()?)
        .filter_map(|i| {
            let d = nvml.device_by_index(i).ok()?;
            let mem = d.memory_info().ok()?;
            let name = d.name().ok()?;
            let measured = || {
                let bytes = d.memory_bus_width().ok()? as f64 / 8.0;
                // The reported clock is half the data rate.
                Some(bytes * d.max_clock_info(Clock::Memory).ok()? as f64 * 2.0 / 1000.0)
            };
            Some(Gpu {
                bandwidth: measured().or_else(|| gpu_speed(&name))?,
                backend: "CUDA".into(),
                vram_total: mem.total as f64 / GIB,
                vram_free: mem.free as f64 / GIB,
                unified: false,
                name,
            })
        })
        .max_by(|a, b| a.vram_free.total_cmp(&b.vram_free))
}

/// AMD, Intel and Apple graphics. Graphics built into an ordinary processor are left out: they share
/// its memory, so they are no faster than the processor itself. Apple's are the exception.
fn other_gpu(specs: &SystemSpecs, ram_free: f64, notes: &mut Vec<String>) -> Option<Gpu> {
    let g = specs.gpus.iter().find(|g| g.vram_gb.is_some())?;
    let Some(bandwidth) = gpu_speed(&g.name).or_else(|| separate(&g.name).then_some(SLOW_GPU)) else {
        notes.push(format!("{}: shares system memory, so the CPU does as well", g.name));
        return None;
    };
    if gpu_speed(&g.name).is_none() {
        notes.push(format!("{}: speed unknown, assuming a slow {SLOW_GPU} GB/s", g.name));
    }
    let per_card = g.vram_gb?;
    let vram_free = if g.unified_memory {
        // Apple caps what the GPU may take from shared memory.
        specs.gpu_available_gb.unwrap_or(per_card * 0.67).min(ram_free)
    } else if let Some(f) = g.free_vram_gb {
        f / g.count.max(1) as f64
    } else {
        notes.push(format!("{}: free memory not reported, assuming 85%", g.name));
        per_card * 0.85
    };
    Some(Gpu {
        name: g.name.clone(),
        backend: match g.backend {
            GpuBackend::Metal => "Metal",
            GpuBackend::Rocm => "ROCm",
            GpuBackend::Sycl => "oneAPI",
            _ => "Vulkan",
        }
        .into(),
        vram_total: per_card,
        vram_free,
        bandwidth,
        unified: g.unified_memory,
    })
}

/// Slower than nearly any graphics card with its own memory.
pub const SLOW_GPU: f64 = 100.0;

/// Memory speed in GB/s by name: an exact match in our table (see data/NOTICE.md),
/// then llmfit's looser one, then a few Intel cards both leave out.
pub fn gpu_speed(name: &str) -> Option<f64> {
    /// Brings names to one form: "NVIDIA GeForce RTX 4090" and "RTX 4090" both become "rtx4090".
    fn plain(name: &str) -> String {
        /// Words that say nothing about which card it is.
        const SKIP: [&str; 13] = [
            "nvidia", "geforce", "amd", "radeon", "intel", "apple", "graphics", "generation", "edition", "gpu", "tm", "r", "gddr6x",
        ];
        let lower = name.to_lowercase();
        let words = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && !SKIP.contains(w));
        words.collect::<Vec<_>>().concat()
    }
    let table = include_str!("../data/gpu_speeds.tsv").lines().filter_map(|l| l.split_once('\t'));
    let want = plain(name);
    // Two cards that differ only in a skipped word: take the slower.
    let exact = table.filter(|(n, _)| plain(n) == want).filter_map(|(_, s)| s.trim().parse().ok()).min_by(f64::total_cmp);
    let arc = [("a380", 186.0), ("a580", 512.0), ("a750", 512.0), ("a770", 512.0), ("b570", 380.0), ("b50", 224.0)];
    let lower = name.to_lowercase();
    exact.or_else(|| gpu_memory_bandwidth_gbps(name)).or_else(|| {
        let words: Vec<_> = lower.split_whitespace().collect();
        arc.iter().find(|(n, _)| lower.contains("arc") && words.contains(n)).map(|a| a.1)
    })
}

/// Is this a card with its own memory, not graphics built into the CPU?
pub fn separate(name: &str) -> bool {
    let n = name.to_lowercase();
    let cards = ["rtx", "gtx", "rx ", "radeon pro", "instinct", "tesla", "quadro", "arc a", "arc b", "arc pro"];
    cards.iter().any(|c| n.contains(c))
}

/// Free space on the disk that holds a folder.
pub fn disk_free(place: &Path) -> f64 {
    let here = std::path::absolute(place).unwrap_or_default();
    sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter(|d| here.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0.0, |d| d.available_space() as f64 / GIB)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_cards_are_found_by_their_real_names() {
        let is = |name, speed| assert_eq!(gpu_speed(name), speed, "{name}");
        is("NVIDIA GeForce RTX 4090", Some(1008.0));
        is("NVIDIA GeForce GTX 1080 Ti", Some(484.0));
        is("NVIDIA RTX 6000 Ada Generation", Some(960.0));
        is("AMD Radeon RX 9070 GRE", Some(432.0));
        is("Intel(R) Arc(TM) B580 Graphics", Some(456.0));
        is("Apple M5 Ultra", Some(1200.0));
        // A laptop part is slower than the desktop card it is named after.
        assert_ne!(gpu_speed("NVIDIA GeForce RTX 5070 Laptop GPU"), gpu_speed("NVIDIA GeForce RTX 5070"));
    }
}
