//! Can this computer run a model, how fast, and which one is best?
//!
//! How the formula works:
//!
//! - A model reads its whole file for every token, so time is about file size divided by memory speed.
//! - The chat takes memory too. The code calls it "kv".
//! - A graphics card reads its memory much faster than the processor reads RAM.
//! - A "mixture of experts" model reads only a few of its experts per token, so it is fast for its size.
//!
//! `plan_with` works out memory and speed, `estimate` corrects them with real measurements, `choose` picks a
//! version
//! and `recommend` lists all models.

use crate::catalogue::{Catalogue, File, Model};
use crate::hw::{GIB, Profile};
use crate::run::{Speed, Used};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Share of free memory a model may use.
const MEMORY_SHARE: f64 = 0.9;
/// Memory for the engine, in GiB. Measured 0.21 to 0.37; this leaves a margin.
const OVERHEAD: f64 = 0.6;

/// Extra seconds per layer when experts sit in RAM. Measured on one laptop.
const HANDOFF: f64 = 0.000_9;

/// The user's limits, and what was measured here.
#[derive(Clone)]
pub struct Rules {
    pub context: u64,
    pub min_speed: f64,
    pub min_bits: u64,
    /// Real speeds seen on this machine.
    pub speeds: Vec<Speed>,
    /// Memory really used on this machine.
    pub used: Vec<Used>,
}

impl Default for Rules {
    /// A chat of 8192 tokens, 8 tokens per second, 4 bits.
    fn default() -> Self {
        Rules { context: 8192, min_speed: 8.0, min_bits: 4, speeds: vec![], used: vec![] }
    }
}

/// Where a model runs: graphics card, card and RAM, or processor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Place {
    Gpu,
    Split,
    Cpu,
}

/// The result for one file: where it runs, its memory and its speed.
#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub place: Place,
    pub memory: f64,
    /// The part of `memory` on the graphics card.
    pub on_gpu: f64,
    pub context: u64,
    /// Tokens per second: slow end, middle, fast end.
    pub speed: [f64; 3],
    /// Speed for an empty chat, before and after the correction.
    pub empty: f64,
    pub corrected_empty: f64,
    /// Settings for the engine.
    pub gpu_layers: u64,
    pub cpu_expert_layers: u64,
}

/// Raise this when the formula changes, so old measurements still compare.
pub const FORMULA: u32 = 1;

/// How well a device uses its memory speed: share reached, extra seconds per layer, and more per expert layer.
/// Fitted to data/benchmarks.tsv.
fn device(backend: &str, name: &str) -> (f64, f64, f64) {
    let name = name.to_lowercase();
    match backend {
        "CUDA" => (0.76, 0.000_020, 0.000_045),
        // An Ultra is two chips. That costs time per layer.
        "Metal" if name.contains("ultra") => (0.98, 0.000_100, 0.000_095),
        "Metal" => (0.92, 0.000_050, 0.000_055),
        // Mostly from one card family.
        "ROCm" | "Vulkan" if ["radeon", "amd", "rx "].iter().any(|n| name.contains(n)) => (0.96, 0.000_060, 0.000_015),
        // 0.55 measured with the default threads.
        "CPU" => (0.55, 0.0, 0.000_2),
        // No data for Intel cards, so be careful.
        _ => (0.50, 0.0, 0.000_2),
    }
}

/// Plans a file. The error says how much memory is missing.
pub fn plan(p: &Profile, m: &Model, f: &File, context: u64) -> Result<Plan, String> {
    plan_with(p, m, f, context, None)
}

/// `real` is the memory this file really took, in GiB.
fn plan_with(p: &Profile, m: &Model, f: &File, context: u64, real: Option<f64>) -> Result<Plan, String> {
    // Part 1: memory. No model goes beyond its longest chat.
    let h = &m.header;
    let context = if h.context > 0 { context.min(h.context) } else { context };
    let weights = f.bytes as f64;
    // The engine keeps the window plus 512 tokens.
    let windowed = context.min((h.window + 512).next_multiple_of(256));
    let kv = ((h.kv_per_token * context + h.window_kv_per_token * windowed) * 2) as f64; // 16-bit values
    // A little above the measured value, within reason.
    let overhead = real.map_or(OVERHEAD, |r| (r * 1.03 - (weights + kv + m.vision_bytes as f64) / GIB).clamp(0.2, 2.0));
    // What must stay on the card: engine memory and the image part.
    let fixed = overhead * GIB + m.vision_bytes as f64;
    let need = weights + kv + fixed;

    // Mixture-of-experts models read only a few experts per token.
    let expert_share = if m.params > h.expert_params && h.experts > h.experts_used && h.experts_used > 0 {
        h.expert_params as f64 / m.params as f64
    } else {
        0.0 // unknown layout: assume everything is read
    };
    let used = if expert_share > 0.0 { h.experts_used as f64 / h.experts as f64 } else { 1.0 };
    // "Dense" is read for every token. Of the experts, only `used`.
    let (dense, experts) = (weights * (1.0 - expert_share), weights * expert_share);

    // Part 2: place. Try the card, then card and RAM, then RAM. Apple shares its memory, so no split.
    let ram = p.ram_free * MEMORY_SHARE * GIB;
    let vram = p.gpu.as_ref().map_or(0.0, |g| g.vram_free * MEMORY_SHARE * GIB);
    let unified = p.gpu.as_ref().is_some_and(|g| g.unified);

    let (place, on_gpu) = if need <= vram {
        (Place::Gpu, weights)
    } else if !unified && vram > fixed + kv && need <= vram + ram {
        (Place::Split, vram - fixed - kv)
    } else if need <= ram {
        (Place::Cpu, 0.0)
    } else {
        let have = if unified { vram.max(ram) } else { ram + if vram > fixed + kv { vram } else { 0.0 } };
        return Err(format!("needs {:.1} GB, {:.1} GB usable", need / GIB, have / GIB));
    };

    // Part 3: speed. Count the bytes each side reads per token. Experts leave the card first.
    let gpu_dense = on_gpu.min(dense);
    let gpu_read = gpu_dense + (on_gpu - gpu_dense) * used;
    let cpu_experts = (experts - (on_gpu - gpu_dense)).max(0.0);
    let cpu_read = (dense - gpu_dense) + cpu_experts * used;
    let gpu = p.gpu.as_ref().filter(|_| on_gpu > 0.0);
    let (eff, layer, moe_layer) = gpu.map_or(device("CPU", ""), |g| device(&g.backend, &g.name));
    // Some models run layers several times.
    let layers = h.layers.max(1) as f64;
    let runs = h.runs.max(h.layers) as f64;
    let again = runs / layers;
    // Seconds per token: bytes divided by real speed, plus time per layer. A fuller chat is slower.
    let seconds = |context_read: f64| {
        let (g, c) = if gpu.is_some() { (context_read, 0.0) } else { (0.0, context_read) };
        let gpu_time = gpu.map_or(0.0, |d| (gpu_read * again + g) / (d.bandwidth * 1e9 * eff));
        let cpu_time = (cpu_read * again + c) / (p.ram_bandwidth * 1e9 * device("CPU", "").0);
        let fixed = runs * (layer + if expert_share > 0.0 { moe_layer } else { 0.0 });
        let handoff = if gpu.is_some() && experts > 0.0 {
            runs * cpu_experts / experts * HANDOFF
        } else {
            0.0
        };
        gpu_time + cpu_time + fixed + handoff
    };
    // The margin of error. A split is harder to predict.
    let spread = if place == Place::Gpu { 0.2 } else { 0.35 };
    // Part 4: the same plan in layers, as the engine wants it.
    let mixed = experts > 0.0;
    let gpu_share = if mixed { gpu_dense / dense } else { on_gpu / weights };
    Ok(Plan {
        gpu_layers: (layers * gpu_share + 1e-6).floor() as u64,
        cpu_expert_layers: if gpu.is_some() && mixed { (layers * cpu_experts / experts - 1e-6).ceil() as u64 } else { 0 },
        empty: 1.0 / seconds(0.0),
        corrected_empty: 1.0 / seconds(0.0),
        place,
        memory: need / GIB,
        on_gpu: if on_gpu > 0.0 { (on_gpu + kv + fixed) / GIB } else { 0.0 },
        context,
        speed: [
            (1.0 - spread) / seconds(kv), // conversation memory full
            1.0 / seconds(kv / 2.0),
            (1.0 + spread) / seconds(0.0),
        ],
    })
}

/// `plan`, corrected by real speeds. A speed for this file replaces the estimate; others shift it.
pub fn estimate(p: &Profile, m: &Model, f: &File, r: &Rules) -> Result<Plan, String> {
    // Use the memory it really took before.
    let sees = m.vision_bytes > 0;
    let used = r.used.iter().find(|u| u.model == m.id && u.quant == f.quant && u.images == sees && u.asked == r.context);
    let mut plan = plan_with(p, m, f, r.context, used.map(|u| u.gpu + u.ram))?;
    let same_place = || r.speeds.iter().filter(|s| s.place == plan.place);
    if let Some(s) = same_place().find(|s| s.model == m.id && s.quant == f.quant) {
        let slowdown = plan.speed[1] / plan.empty; // a filling conversation costs speed
        plan.speed = [s.real * slowdown * 0.85, s.real * slowdown, s.real * 1.1];
        plan.corrected_empty = s.real;
        return Ok(plan);
    }
    // Shift by the middle error of other models here.
    let mut ratios: Vec<f64> = same_place().filter(|s| s.estimate > 0.0).map(|s| s.real / s.estimate).collect();
    ratios.sort_by(f64::total_cmp);
    if let Some(ratio) = ratios.get(ratios.len() / 2) {
        let ratio = ratio.clamp(0.4, 2.5);
        plan.speed.iter_mut().for_each(|s| *s *= ratio);
        plan.corrected_empty *= ratio;
    }
    Ok(plan)
}

/// Picks the version to run, or says why none. First the graphics card, then speed, then quality up to 8 bits.
pub fn choose<'a>(p: &Profile, m: &'a Model, r: &Rules) -> Result<(&'a File, Plan), String> {
    if !m.runs {
        return Err(format!("no runtime: the engine cannot load \"{}\" models", m.header.arch));
    }
    let mut why = format!("only comes in versions below {} bits", r.min_bits);
    // Above 16 bits adds only size. Files are sorted largest first, so the last reason is for the smallest.
    let mut pick: Option<((bool, bool, bool), &File, Plan)> = None;
    for f in m.files.iter().filter(|f| f.bits >= r.min_bits && f.bits <= 16) {
        why = match estimate(p, m, f, r) {
            Err(e) => format!("too large: {} {e}", f.quant),
            Ok(plan) if plan.speed[1] < r.min_speed => {
                format!("too slow: {} runs at about {:.1} tokens/s", f.quant, plan.speed[1])
            }
            Ok(_) if f.bytes as f64 / GIB > p.disk_free => {
                format!("not enough disk space for {:.1} GB", f.bytes as f64 / GIB)
            }
            Ok(plan) => {
                // Compare in this order: on the card, surely fast enough, not over 8 bits.
                let rank = (plan.place == Place::Gpu, plan.speed[0] >= r.min_speed, f.bits <= 8);
                if pick.as_ref().is_none_or(|(best, ..)| rank > *best) {
                    pick = Some((rank, f, plan));
                }
                continue;
            }
        };
    }
    pick.map(|(_, f, plan)| (f, plan)).ok_or(why)
}

/// One row of the model table.
#[derive(Serialize)]
pub struct Row<'a> {
    pub model: &'a Model,
    pub quant: &'a str,
    pub bytes: u64,
    pub plan: Plan,
    /// Cross-checked benchmark level; see `quality`.
    pub quality: Option<f64>,
}

/// The best straight line through points.
pub fn line(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = points.len() as f64;
    let (mx, my) = (points.iter().map(|p| p.0).sum::<f64>() / n, points.iter().map(|p| p.1).sum::<f64>() / n);
    let var: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let slope = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>() / var;
    (points.len() >= 5 && var > 0.0).then_some((slope, my - slope * mx))
}

/// One quality number per model. Cuts back scores that look too good for the size.
pub fn quality(c: &Catalogue) -> HashMap<&str, f64> {
    // The two tests use different scales. Models with both show how they relate.
    let both = |m: &Model| Some((*m.scores.get("GPQA")?, *m.scores.get("MMLU-Pro")?));
    let mut pairs: Vec<_> = c.models.iter().filter_map(both).collect();
    pairs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    pairs.dedup();
    let (a, b) = line(&pairs).unwrap_or((1.0, 0.0));
    // Convert GPQA to the MMLU-Pro scale, then average.
    let level = |m: &Model| {
        let v: Vec<f64> = m.scores.iter().map(|(k, v)| if k == "GPQA" { a * v + b } else { *v }).collect();
        v.iter().sum::<f64>() / v.len() as f64
    };
    let mut scored: HashMap<&str, (f64, f64, usize)> = HashMap::new();
    for m in c.models.iter().filter(|m| !m.scores.is_empty() && m.params > 0) {
        let original = m.original.as_deref().unwrap_or(&m.id);
        scored.entry(original).or_insert(((m.params as f64).ln(), level(m), m.scores.len()));
    }
    // Bigger models score higher, along a line. `trust` cuts scores far above it.
    let points: Vec<_> = scored.values().map(|v| (v.0, v.1)).collect();
    let Some((a, b)) = line(&points) else {
        return scored.into_iter().map(|(k, v)| (k, v.1)).collect();
    };
    let spread = (points.iter().map(|(x, s)| (s - a * x - b).powi(2)).sum::<f64>() / points.len() as f64).sqrt();
    let trust = |(x, s, tests): (f64, f64, usize)| s.min(a * x + b + spread * tests as f64);
    scored.into_iter().map(|(k, v)| (k, trust(v))).collect()
}

/// A copy uses the score of its original. An edited model needs its own.
pub fn quality_of(all: &HashMap<&str, f64>, m: &Model) -> Option<f64> {
    let key = m.original.as_deref().filter(|_| m.repack).unwrap_or(&m.id);
    all.get(key).copied().filter(|_| !m.scores.is_empty())
}

/// All models worth running here, fastest first. Copies are shown once.
pub fn recommend<'a>(p: &Profile, c: &'a Catalogue, r: &Rules) -> Vec<Row<'a>> {
    let quality = quality(c);
    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<Row> = vec![];
    for m in &c.models {
        let key = m.original.as_deref().filter(|_| m.repack).unwrap_or(&m.id);
        if seen.contains(key) {
            continue;
        }
        if let Ok((f, plan)) = choose(p, m, r) {
            seen.insert(key);
            let quality = quality_of(&quality, m);
            rows.push(Row { model: m, quant: &f.quant, bytes: f.bytes, plan, quality });
        }
    }
    rows.sort_by(|a, b| b.plan.speed[1].total_cmp(&a.plan.speed[1]));
    rows
}

/// The best model for a task, and the best one that runs here.
#[derive(Serialize)]
pub struct Leader {
    pub task: &'static str,
    /// Name and score out of 100.
    pub best: (String, f64),
    /// Why it does not run here. None if it does.
    pub why: Option<String>,
    pub here: Option<(String, f64)>,
}

/// Finds the best model for each kind of chat work, by test scores. Edited models are left out.
pub fn leaders(p: &Profile, c: &Catalogue, r: &Rules) -> Vec<Leader> {
    let quality = quality(c);
    crate::catalogue::TASKS.into_iter().filter(|t| !["Video", "Audio"].contains(t)).filter_map(|task| {
        let fits = |m: &&Model| m.runs && !m.abliterated && !m.uncensored && m.files.iter().any(|f| f.bits >= r.min_bits)
            && if task == "General" { true } else { m.tasks.iter().any(|t| t == task) };
        // Some tasks have their own test. Models without it are not compared.
        let own = c.models.iter().any(|m| m.skills.contains_key(task));
        let score = |m: &Model| {
            let general = quality_of(&quality, m);
            let skill = m.skills.get(task).copied();
            if own && skill.is_none() {
                return None;
            }
            let both: Vec<f64> = general.into_iter().chain(skill).collect();
            (!both.is_empty()).then(|| both.iter().sum::<f64>() / both.len() as f64)
        };
        let mut all: Vec<(&Model, f64)> = c.models.iter().filter(fits).filter_map(|m| Some((m, score(m)?))).collect();
        // Among copies: one that runs here, then the most downloaded.
        let runs: HashMap<&str, bool> = all.iter().map(|(m, _)| (m.id.as_str(), choose(p, m, r).is_ok())).collect();
        all.sort_by(|a, b| b.1.total_cmp(&a.1).then(runs[b.0.id.as_str()].cmp(&runs[a.0.id.as_str()])).then(b.0.downloads.cmp(&a.0.downloads)));
        let (best, points) = *all.first()?;
        let here = all.iter().find(|(m, _)| runs[m.id.as_str()]);
        Some(Leader {
            task, best: (best.id.clone(), points), why: choose(p, best, r).err(), here: here.map(|(m, s)| (m.id.clone(), *s)),
        })
    }).collect()
}

/// Scores this close count as equal.
const SCORE_TIE: f64 = 3.0;
/// Speeds this close count as equal.
const SPEED_TIE: f64 = 0.10;

/// The fastest of the best models. Two tests beat one. Prefers models that are surely fast enough.
pub fn best<'r, 'a>(rows: &'r [Row<'a>], r: &Rules) -> Option<&'r Row<'a>> {
    let speed = |x: &Row| x.plan.speed[1];
    let sure = |x: &Row| x.plan.speed[0] >= r.min_speed;
    let tested = |x: &Row| x.model.scores.len() >= 2;
    let any_tested = rows.iter().any(|x| x.quality.is_some() && tested(x));
    let scored = rows.iter().filter(|x| x.quality.is_some() && (tested(x) || !any_tested));
    let any_sure = scored.clone().any(sure);
    let pool: Vec<_> = scored.filter(|x| sure(x) || !any_sure).collect();
    let top = pool.iter().filter_map(|x| x.quality).fold(f64::MIN, f64::max);
    let close: Vec<_> = pool.into_iter().filter(|x| x.quality >= Some(top - SCORE_TIE)).collect();
    let fastest = close.iter().map(|x| speed(x)).fold(0.0, f64::max);
    close
        .into_iter()
        .filter(|x| speed(x) >= fastest * (1.0 - SPEED_TIE))
        .max_by(|a, b| (a.quality, speed(a)).partial_cmp(&(b.quality, speed(b))).unwrap())
        .or_else(|| {
            let rank = |x: &Row| (sure(x), x.model.params, speed(x));
            rows.iter().max_by(|a, b| rank(a).partial_cmp(&rank(b)).unwrap())
        })
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{gguf::Header, hw::Gpu};

    pub fn model(gib: f64, bits: u64) -> Model {
        let header = Header {
            arch: "llama".into(), layers: 32, embedding: 4096, context: 32768,
            kv_per_token: 32 * 8 * 256, ..Default::default()
        };
        Model {
            id: "a/m".into(), revision: "".into(), downloads: 1, licence: "mit".into(),
            gated: false, vision: false, abliterated: false, uncensored: false,
            original: None, repack: false, params: 8_000_000_000, header, vision_bytes: 0,
            files: vec![File { quant: format!("Q{bits}"), bits, bytes: (gib * GIB) as u64, parts: vec![] }],
            runs: true, scores: Default::default(), tasks: vec![], skills: Default::default(), released: None, updated: None, based_on: vec![],
        }
    }

    pub fn machine(vram: f64, ram: f64) -> Profile {
        let gpu = Gpu {
            name: "g".into(), backend: "CUDA".into(), vram_total: vram, vram_free: vram,
            bandwidth: 300.0, unified: false,
        };
        Profile {
            cpu: "c".into(), cores: 8, ram_total: ram, ram_free: ram, ram_bandwidth: 25.0,
            disk_free: 1000.0, gpu: (vram > 0.0).then_some(gpu), notes: vec![],
        }
    }

    #[test]
    fn the_best_model_is_named_even_if_it_does_not_fit() {
        let scored = |id: &str, gib: f64, score: f64| {
            let mut m = model(gib, 4);
            (m.id, m.tasks) = (id.into(), vec!["General".into(), "Writing".into()]);
            m.scores.insert("MMLU-Pro".into(), score);
            m
        };
        let c = Catalogue { models: vec![scored("a/big", 12.0, 90.0), scored("a/small", 3.0, 60.0)], ..Default::default() };
        let weak = leaders(&machine(6.0, 4.0), &c, &RULES);
        let writing = weak.iter().find(|l| l.task == "Writing").unwrap();
        assert_eq!(writing.best.0, "a/big");
        assert!(writing.why.as_ref().unwrap().contains("needs"));
        assert_eq!(writing.here.as_ref().unwrap().0, "a/small");
        let strong = leaders(&machine(48.0, 64.0), &c, &RULES);
        assert!(strong.iter().all(|l| l.why.is_none() && l.here.as_ref().unwrap().0 == "a/big"));
        // Nobody is named for work that no model has been tested for.
        assert!(!weak.iter().any(|l| l.task == "Medical"));
    }

    const RULES: Rules = Rules { context: 8192, min_speed: 8.0, min_bits: 4, speeds: vec![], used: vec![] };

    #[test]
    fn memory_matches_the_published_qwen3_8b_figures() {
        // Raschka's calculator: the cache grows from 0.56 GiB at 4K to 4.5 GiB at 32K.
        let mut m = model(4.0, 4);
        m.header.kv_per_token = 36 * 8 * 256;
        let at = |c| plan(&machine(48.0, 8.0), &m, &m.files[0], c).unwrap().memory;
        assert!((at(4096) - 4.0 - OVERHEAD - 0.5625).abs() < 0.01);
        assert!((at(32768) - 4.0 - OVERHEAD - 4.5).abs() < 0.01);
    }

    /// llama.cpp b13810 with Qwen3.5-4B IQ4_XS on a GTX 1660 Ti and an i5-9300H.
    #[test]
    fn estimates_match_real_measurements() {
        let mut m = model(0.0, 4);
        m.files[0].bytes = 2_477_053_088;
        m.header.kv_per_token = 8 * 4 * 512;
        let mut p = machine(5.1, 9.0);
        (p.ram_bandwidth, p.gpu.as_mut().unwrap().bandwidth) = (29.0, 288.0);
        let near = |guess: f64, real: f64| assert!((guess / real - 1.0).abs() < 0.25, "{guess} vs {real}");

        let gpu = plan(&p, &m, &m.files[0], 8192).unwrap();
        near(gpu.speed[1], 74.6); // empty conversation
        near(gpu.speed[1], 64.0); // 7,000 tokens in
        let used = 2820.0 / 1024.0;
        assert!(gpu.memory >= used && gpu.memory < used + 0.5, "{}", gpu.memory);

        p.gpu = None;
        near(plan(&p, &m, &m.files[0], 8192).unwrap().speed[1], 6.3);
    }

    /// Same laptop, MiniCPM5-15B-A2.5B Q4_K_M, fully loaded before timing.
    #[test]
    fn mixture_of_experts_estimates_match_real_measurements() {
        let mut m = model(0.0, 4);
        m.files[0].bytes = 9_115_883_936;
        m.params = 15_002_556_640;
        m.header = Header {
            layers: 28, context: 524_288, kv_per_token: 14_336, experts: 160, experts_used: 16,
            expert_params: 13_589_544_960, ..Default::default()
        };
        let share = m.header.expert_params as f64 / m.params as f64;
        let weights = m.files[0].bytes as f64 / GIB;
        let kv = 14_336.0 * 2.0 * 8192.0 / GIB;
        // (layers with experts in RAM, measured tokens per second)
        for (in_ram, real) in [(28.0, 10.8), (23.0, 13.3), (18.0, 17.0)] {
            let on_gpu = weights * (1.0 - share) + weights * share * (28.0 - in_ram) / 28.0;
            let mut p = machine((on_gpu + kv + OVERHEAD) / MEMORY_SHARE + 0.001, 10.0);
            (p.ram_bandwidth, p.gpu.as_mut().unwrap().bandwidth) = (25.0, 288.0);
            let x = plan(&p, &m, &m.files[0], 8192).unwrap();
            assert_eq!(x.place, Place::Split);
            assert!((x.speed[1] / real - 1.0).abs() < 0.15, "{in_ram}: {} vs {real}", x.speed[1]);
        }
        let mut p = machine(0.0, 12.0);
        p.ram_bandwidth = 25.0;
        let x = plan(&p, &m, &m.files[0], 8192).unwrap();
        assert!((x.speed[1] / 8.9 - 1.0).abs() < 0.25, "cpu: {}", x.speed[1]);
    }

    #[test]
    fn placement_follows_free_memory() {
        let place = |v, r| {
            let m = model(4.5, 4);
            plan(&machine(v, r), &m, &m.files[0], 8192).map(|p| p.place)
        };
        assert_eq!(place(8.0, 8.0), Ok(Place::Gpu));
        assert_eq!(place(5.0, 8.0), Ok(Place::Split));
        assert_eq!(place(0.0, 16.0), Ok(Place::Cpu));
        assert!(place(2.0, 2.0).is_err());
    }

    #[test]
    fn a_tiny_computer_gets_nothing_rather_than_a_wrong_yes() {
        let mut p = machine(0.0, 0.4);
        p.ram_bandwidth = 1.0;
        assert!(choose(&p, &model(300.0, 4), &RULES).is_err());
        assert!(choose(&p, &model(0.3, 4), &RULES).is_err());
    }

    #[test]
    fn spilling_to_ram_is_slower_and_experts_make_it_faster() {
        let dense = model(12.0, 4);
        let speed = |v, m: &Model| plan(&machine(v, 32.0), m, &m.files[0], 8192).unwrap().speed[1];
        assert!(speed(24.0, &dense) > 3.0 * speed(8.0, &dense));
        let mut moe = model(12.0, 4);
        (moe.header.experts, moe.header.experts_used) = (64, 8);
        moe.header.expert_params = 7_000_000_000;
        assert!(speed(8.0, &moe) > 3.0 * speed(8.0, &dense));
    }

    #[test]
    fn a_version_that_stays_on_the_gpu_beats_a_bigger_one_that_spills() {
        let mut m = model(7.0, 8);
        m.files.extend(model(4.0, 4).files);
        let pick = |v| choose(&machine(v, 32.0), &m, &RULES).map(|(f, _)| f.bits);
        assert_eq!((pick(6.5), pick(12.0)), (Ok(4), Ok(8)));
    }

    #[test]
    fn one_inflated_score_does_not_win() {
        let mut models: Vec<Model> = [(4, 60.0), (8, 66.0), (14, 72.0), (30, 80.0), (70, 85.0), (4, 85.0)]
            .iter()
            .enumerate()
            .map(|(i, (b, s))| {
                let mut m = model(4.0, 4);
                m.id = format!("m{i}");
                m.params = b * 1_000_000_000;
                m.scores.insert("MMLU-Pro".into(), *s);
                m
            })
            .collect();
        models[5].id = "inflated".into();
        let c = Catalogue { models, ..Default::default() };
        let q = quality(&c);
        assert!(q["inflated"] < 80.0 && q["m3"] == 80.0);
    }

    #[test]
    fn best_is_the_fastest_among_near_equal_scores() {
        let m = model(4.0, 4);
        // (score, slow end, middle)
        let pick = |list: &[(Option<f64>, f64, f64)]| {
            let rows: Vec<Row> = list
                .iter()
                .map(|(quality, lo, mid)| Row {
                    model: &m, quant: "Q4", bytes: 0, quality: *quality,
                    plan: Plan {
                        place: Place::Gpu, memory: 4.0, on_gpu: 0.0, context: 8192, speed: [*lo, *mid, *mid],
                        empty: *mid, corrected_empty: *mid, gpu_layers: 32, cpu_expert_layers: 0,
                    },
                })
                .collect();
            best(&rows, &RULES).map(|b| b.plan.speed[1])
        };
        // 2.5 points behind but far faster wins; 3.5 points behind does not.
        assert_eq!(pick(&[(Some(89.4), 8.0, 13.0), (Some(86.9), 150.0, 192.0), (Some(85.9), 300.0, 400.0)]), Some(192.0));
        // Within 10% of the fastest, the higher score wins; equal scores go by speed.
        assert_eq!(pick(&[(Some(84.0), 90.0, 100.0), (Some(86.0), 85.0, 91.0)]), Some(91.0));
        assert_eq!(pick(&[(Some(84.0), 90.0, 100.0), (Some(86.0), 85.0, 89.0)]), Some(100.0));
        assert_eq!(pick(&[(Some(86.0), 85.0, 95.0), (Some(86.0), 90.0, 100.0)]), Some(100.0));
        // A model that may drop below the limit loses to one that surely won't.
        assert_eq!(pick(&[(Some(90.0), 6.0, 9.0), (Some(70.0), 20.0, 30.0)]), Some(30.0));
        // Unscored models never beat scored ones, but are used if alone.
        assert_eq!(pick(&[(None, 500.0, 600.0), (Some(40.0), 20.0, 30.0)]), Some(30.0));
        assert_eq!(pick(&[(None, 20.0, 25.0)]), Some(25.0));
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn best_needs_two_tests_if_any_model_has_them() {
        let with = |id: &str, tests: &[&str]| {
            let mut m = model(4.0, 4);
            m.id = id.into();
            m.scores = tests.iter().map(|t| (t.to_string(), 80.0)).collect();
            m
        };
        let (one, two) = (with("one", &["GPQA"]), with("two", &["GPQA", "MMLU-Pro"]));
        let row = |model, quality, lo: f64| {
            let mut plan = plan(&machine(8.0, 16.0), model, &model.files[0], 8192).unwrap();
            plan.speed = [lo, lo + 5.0, lo + 9.0];
            Row { model, quant: "Q4", bytes: 0, quality: Some(quality), plan }
        };
        let pick = |rows: &[Row]| best(rows, &RULES).unwrap().model.id.clone();
        // Higher score, faster and surer, but backed by a single test.
        assert_eq!(pick(&[row(&one, 90.0, 50.0), row(&two, 70.0, 5.0)]), "two");
        assert_eq!(pick(&[row(&one, 90.0, 50.0)]), "one");
    }

    #[test]
    fn real_speeds_correct_the_estimates() {
        let (p, m) = (machine(8.0, 16.0), model(4.0, 4));
        let plain = plan(&p, &m, &m.files[0], 8192).unwrap();
        let seen = |model: &str, place, real| Rules {
            speeds: vec![crate::run::Speed {
                machine: String::new(), model: model.into(), quant: "Q4".into(), place,
                estimate: plain.empty, formula: FORMULA, real,
            }],
            ..RULES
        };
        let speed = |r: &Rules| estimate(&p, &m, &m.files[0], r).map(|x| x.corrected_empty).unwrap();
        assert_eq!(speed(&seen("a/m", Place::Gpu, 33.0)), 33.0); // this file
        let half = speed(&seen("other", Place::Gpu, plain.empty / 2.0)); // another model
        assert!((half / plain.empty - 0.5).abs() < 1e-9);
        assert_eq!(speed(&seen("other", Place::Cpu, 1.0)), plain.empty); // another place
        // Really too slow: no longer recommended.
        assert!(choose(&p, &m, &seen("a/m", Place::Gpu, 5.0)).unwrap_err().contains("too slow"));
    }

    #[test]
    fn engine_settings_match_the_plan() {
        let mut m = model(12.0, 4);
        let at = |v: f64, m: &Model| plan(&machine(v, 32.0), m, &m.files[0], 8192).unwrap();
        assert_eq!(at(24.0, &m).gpu_layers, 32);
        assert!((1..31).contains(&at(8.0, &m).gpu_layers));
        (m.header.experts, m.header.experts_used, m.header.expert_params) = (64, 8, 7_000_000_000);
        let x = at(8.0, &m);
        assert!(x.gpu_layers == 32 && (1..32).contains(&x.cpu_expert_layers));
        assert_eq!(at(24.0, &m).cpu_expert_layers, 0);
    }

    /// Published llama.cpp runs on 24 devices; see data/NOTICE.md.
    #[test]
    fn speeds_match_published_benchmarks() {
        let mut errors: std::collections::BTreeMap<&str, Vec<f64>> = Default::default();
        for line in include_str!("../data/benchmarks.tsv").lines().filter(|l| !l.starts_with('#')) {
            let c: Vec<&str> = line.split('\t').collect();
            let n = |i: usize| c[i].parse::<f64>().unwrap();
            let mut m = model(0.0, 4);
            m.files[0].bytes = (n(3) * 1e9) as u64;
            m.params = n(6) as u64;
            m.header = Header {
                layers: n(7) as u64, context: 1 << 20, experts: n(8) as u64, experts_used: n(9) as u64,
                expert_params: n(10) as u64, kv_per_token: n(11) as u64, ..Default::default()
            };
            let mut p = machine(1000.0, 16.0);
            let g = p.gpu.as_mut().unwrap();
            let backend = match c[0] { "NVIDIA" => "CUDA", "AMD" => "Vulkan", _ => "Metal" };
            (g.name, g.backend, g.bandwidth) = (c[0].into(), backend.into(), n(2));
            // The middle estimate is for a half-full conversation.
            let x = plan(&p, &m, &m.files[0], 2 * n(5) as u64).unwrap();
            errors.entry(c[0]).or_default().push((x.speed[1] / n(4) - 1.0).abs());
        }
        assert_eq!(errors.values().map(Vec::len).sum::<usize>(), 78);
        for (maker, mut e) in errors {
            e.sort_by(f64::total_cmp);
            let close = e.iter().filter(|x| **x < 0.25).count() as f64 / e.len() as f64;
            println!("{maker}: median error {:.0}%, {:.0}% within a quarter", e[e.len() / 2] * 100.0, close * 100.0);
            assert!(e[e.len() / 2] < 0.12 && close > 0.8, "{maker}: {e:.2?}");
        }
    }

    #[test]
    fn low_bit_and_unsupported_models_are_refused() {
        assert!(choose(&machine(24.0, 32.0), &model(4.0, 2), &RULES).unwrap_err().contains("below 4 bits"));
        let mut m = model(4.0, 4);
        m.runs = false;
        assert!(choose(&machine(24.0, 32.0), &m, &RULES).unwrap_err().contains("no runtime"));
    }
}
