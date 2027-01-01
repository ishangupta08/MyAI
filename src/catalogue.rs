//! Builds the list of models from Hugging Face.
//!
//! `myai build` reads the most downloaded models and the start of one file of each. The result is
//! catalogue.json.
//! Sizes come from the real files, not from names.
//!
//! Many models are copies with new names. Much of this file finds the original, because a copy may only use its
//! scores if the weights are the same.

use crate::gguf::{self, Header};
use crate::http::{HUB, Http, Res, file_url};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};


/// All of catalogue.json. `engine` is the llama.cpp release it was checked with.
#[derive(Default, Serialize, Deserialize)]
pub struct Catalogue {
    pub built_unix: u64,
    pub engine: String,
    pub models: Vec<Model>,
}

/// One model from one publisher. A copy has its own entry, linked by `original`.
#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub revision: String,
    pub downloads: u64,
    pub licence: String,
    pub gated: bool,
    pub vision: bool,
    pub abliterated: bool,
    pub uncensored: bool,
    /// The model this one was made from.
    pub original: Option<String>,
    /// Same weights as `original`, only compressed. Then the scores count here too.
    pub repack: bool,
    pub params: u64,
    pub header: Header,
    /// Size of the image-reading file, in bytes.
    pub vision_bytes: u64,
    pub files: Vec<File>,
    /// Can the engine load it?
    pub runs: bool,
    pub scores: BTreeMap<String, f64>,
    /// What it is good at, best first. See `TASKS`.
    #[serde(default)]
    pub tasks: Vec<String>,
    /// Tests of one skill. Shown, not ranked.
    #[serde(default)]
    pub skills: BTreeMap<String, f64>,
    /// The day it came out, or its original did.
    #[serde(default)]
    pub released: Option<String>,
    /// Day this repo last changed.
    #[serde(default)]
    pub updated: Option<String>,
    /// What it was trained, edited or merged from.
    #[serde(default)]
    pub based_on: Vec<String>,
}

/// The task filters on the Models page.
pub const TASKS: [&str; 10] =
    ["General", "Coding", "Reasoning", "Maths", "Writing", "Agents", "Medical", "Images", "Video", "Audio"];

/// One version of a model. "Q4" has about 4 bits per number: smaller and faster, a little less accurate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub quant: String,
    pub bits: u64,
    pub bytes: u64,
    pub parts: Vec<Part>,
}

/// One file of a version. The checksum proves the download is intact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// The publisher's labels.
fn tags(v: &Value) -> Vec<String> {
    let list = v["tags"].as_array().into_iter().flatten();
    list.filter_map(|t| Some(t.as_str()?.to_string())).collect()
}

/// Is the word in the model's name or labels?
fn mentions(id: &str, tags: &[String], word: &str) -> bool {
    // Skip base_model labels: they describe the parent.
    let own = tags.iter().filter(|t| !t.starts_with("base_model:"));
    own.chain([&id.to_string()]).any(|t| t.to_lowercase().contains(word))
}

/// Safety refusals were removed from the weights. Heretic is a tool for that.
fn is_abliterated(id: &str, tags: &[String]) -> bool {
    ["abliterat", "obliterat", "heretic"].iter().any(|w| mentions(id, tags, w))
}

/// The maker says it refuses less.
fn is_uncensored(id: &str, tags: &[String]) -> bool {
    ["uncensored", "decensored"].iter().any(|w| mentions(id, tags, w))
}

/// What a model is good at, from its name, labels, template and tests. `eyes`: it can read images, video or
/// sound.
fn tasks(id: &str, tags: &[String], template: &str, eyes: bool, skills: &BTreeMap<String, f64>) -> Vec<String> {
    let name = id.rsplit('/').next().unwrap().to_lowercase();
    let name: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    let named = |words: &[&str]| name.iter().any(|w| words.contains(w));
    // Whole labels only: "codeqwen" says nothing about coding.
    let tagged = |words: &[&str]| tags.iter().any(|t| words.contains(&t.to_lowercase().replace(' ', "-").as_str()));
    let tested = |skill: &str| skills.get(skill).is_some_and(|s| *s >= 40.0);
    let template = template.to_lowercase();

    let special = [
        ("Coding", named(&["coder", "code", "coding", "codestral", "devstral", "starcoder", "starcoder2", "codellama", "codegemma"]),
            tagged(&["code", "coder", "coding", "agentic-coding", "code-generation"])),
        ("Maths", named(&["math", "mathstral"]), tagged(&["math", "maths", "mathematics"])),
        ("Medical", named(&["med", "medical", "medgemma"]), tagged(&["medical", "medicine", "healthcare"])),
        ("Writing", named(&["writer", "story", "roleplay", "rp"]),
            tagged(&["roleplay", "roleplaying", "creative-writing", "storytelling", "story", "fiction"])),
        ("Images", eyes && named(&["vl", "vision", "ocr"]), false),
    ];
    // The name decides. A label counts only if it is the single speciality.
    let by_tag: Vec<_> = special.iter().filter(|s| s.2).collect();
    let first = special.iter().find(|s| s.1).or(by_tag.first().copied().filter(|_| by_tag.len() == 1));
    let best = first.map_or("General", |s| s.0);

    // Other skills, or a test score of 40 or more.
    let also = |task: &str| match task {
        "Coding" | "Maths" if tested(task) => true,
        "Reasoning" => named(&["thinking", "reasoning", "reasoner", "r1"]) || tagged(&["reasoning", "thinking"]) || template.contains("<think"),
        "Agents" => tagged(&["agent", "agents", "agentic", "function-calling", "tool-use", "tool-calling"]),
        "Images" => eyes,
        "Video" => eyes && template.contains("video"),
        // Families share templates, so only the page counts.
        "Audio" => eyes && tagged(&["audio", "any-to-any", "audio-text-to-text", "speech"]),
        _ => special.iter().any(|s| s.0 == task && (s.1 || s.2)),
    };
    let rest = TASKS.iter().filter(|t| **t != best && also(t));
    std::iter::once(&best).chain(rest).map(|t| t.to_string()).collect()
}

/// The source model named in the labels.
fn parent(tags: &[String], relation: &str) -> Option<String> {
    let id = tags.iter().find_map(|t| t.strip_prefix(&format!("base_model:{relation}")))?;
    (id.matches('/').count() == 1 && !id.contains(':')).then(|| id.to_string())
}

/// Follows copies back to the original. True if they were only compressed.
fn original(id: &str, own: &[String], fetch: &dyn Fn(&str) -> Vec<String>) -> (Option<String>, bool) {
    let (mut id, mut tags) = (id.to_string(), own.to_vec());
    let (mut found, mut repack) = (None, true);
    let mut seen = HashSet::from([id.clone()]);
    for _ in 0..6 {
        let edited = is_abliterated(&id, &tags) || is_uncensored(&id, &tags);
        let packed = parent(&tags, "quantized:");
        let next = match packed {
            Some(p) => p,
            None if edited || found.is_none() => {
                repack = false;
                let any = ["finetune:", "merge:", "adapter:", ""];
                match any.iter().find_map(|r| parent(&tags, r)) {
                    Some(p) => p,
                    None => break,
                }
            }
            None => break,
        };
        repack &= !edited;
        if !seen.insert(next.clone()) {
            break;
        }
        tags = fetch(&next);
        id = next.clone();
        found = Some(next);
    }
    (found.clone(), repack && found.is_some())
}

/// Finds the version in a file name, such as "Q4_K_M" or "BF16".
static QUANT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[-._/ ])((?:UD-)?(?:I?Q[1-8](?:_(?:[0-9]|K|NL|XXS|XXL|XS|XL|S|M|L|P))*|BF16|FP?16|F32|TQ[12]_0|MXFP4|NVFP4))(?:[-._/ ]|$)").unwrap()
});
/// Finds "-00001-of-00003" in the name of a file that is one of several.
static SHARD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(\d{5})-of-(\d{5})$").unwrap());

/// Groups files into versions of the main model and drops the rest. Also returns the size of the image part.
pub fn group(tree: &[Part], params: u64) -> (Vec<File>, u64) {
    let mut vision: Vec<u64> = vec![];
    let mut groups: BTreeMap<(String, String), (u64, Vec<Part>)> = BTreeMap::new();
    for part in tree {
        let Some(path) = part.path.strip_suffix(".gguf") else { continue };
        let lower = path.to_lowercase();
        let base = lower.rsplit('/').next().unwrap();
        if lower.contains("mmproj") {
            vision.push(part.bytes);
            continue;
        }
        let side = ["mtp-", "dflash", "draft", "eagle", "imatrix", "engram-", "lora"];
        if side.iter().any(|s| base.starts_with(s)) || base.contains("imatrix.") {
            continue;
        }
        let (path, shards) = match SHARD.captures(path) {
            Some(c) => (&path[..c.get(0).unwrap().start()], c[2].parse().unwrap()),
            None => (path, 1),
        };
        let name = path.rsplit('/').next().unwrap();
        let (quant, stem) = match QUANT.captures_iter(name).last() {
            Some(c) => {
                let q = c.get(1).unwrap();
                (q.as_str().to_uppercase(), format!("{}{}", &name[..q.start()], &name[q.end()..]))
            }
            None => match QUANT.captures_iter(path).last() {
                Some(c) => (c[1].to_uppercase(), name.to_string()),
                None => ("?".into(), name.to_string()),
            },
        };
        let stem = stem.to_lowercase().replace(['-', '.', '_', ' '], "");
        let g = groups.entry((stem, quant)).or_insert((shards, vec![]));
        g.1.push(part.clone());
    }
    // The main model has the most versions, then the most bytes.
    let mut votes: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for ((stem, _), (_, parts)) in &groups {
        let v = votes.entry(stem.clone()).or_default();
        v.0 += 1;
        v.1 += parts.iter().map(|p| p.bytes).sum::<u64>();
    }
    let main = votes.into_iter().max_by_key(|(_, v)| *v).map(|(s, _)| s);
    let mut files: Vec<File> = groups
        .into_iter()
        .filter(|((stem, _), (shards, parts))| Some(stem) == main.as_ref() && *shards == parts.len() as u64)
        .filter_map(|((_, quant), (_, mut parts))| {
            parts.sort_by(|a, b| a.path.cmp(&b.path));
            let bytes: u64 = parts.iter().map(|p| p.bytes).sum();
            let bits = match quant.find(|c: char| c.is_ascii_digit()) {
                Some(i) if quant.contains("16") || quant.contains("32") => quant[i..].parse().ok()?,
                Some(_) if quant.ends_with("FP4") => 4,
                Some(i) => quant[i..=i].parse().ok()?,
                None if params > 0 => bytes * 8 / params,
                None => return None,
            };
            Some(File { quant, bits, bytes, parts })
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse((f.bits, f.bytes)));
    (files, vision.into_iter().min().unwrap_or(0))
}

/// A file name without "-00001-of-00003".
pub fn whole(name: &str) -> String {
    SHARD.replace(name, "").into_owned()
}

/// Reads a model file the user downloaded. Errors say what to do.
pub fn own(path: &Path) -> Res<Model> {
    use std::io::Read;
    if !path.is_absolute() {
        let example = if cfg!(windows) { "D:\\Downloads\\model.gguf" } else { "/home/me/model.gguf" };
        return Err(format!("give the full location of the file, such as {example}").into());
    }
    if path.is_dir() {
        return Err("this is a folder. Choose the model file in it, which usually ends in .gguf".into());
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("this file cannot be opened: {e}"))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (mut bytes, mut header) = (vec![], None);
    for size in [128u64 << 10, 4 << 20, 48 << 20] {
        file.by_ref().take(size - bytes.len() as u64).read_to_end(&mut bytes)?;
        if !bytes.starts_with(b"GGUF") {
            return Err("this is not a GGUF file, the only kind MyAI can run. Many models also come as GGUF: search for the model's name and \"GGUF\" on huggingface.co".into());
        }
        if name.to_lowercase().contains("mmproj") {
            return Err("this file only lets another model read images. Keep it in the same folder as that model, and choose the model's own file".into());
        }
        match gguf::parse(&bytes) {
            Ok(h) => {
                header = Some(h);
                break;
            }
            Err(gguf::Error::NeedMore) => {}
            Err(gguf::Error::Invalid(why)) => return Err(format!("this file does not hold a chat model ({why}). MyAI cannot use your own files for images, video or speech yet").into()),
        }
    }
    let header = header.ok_or("this file is damaged, or its download did not finish")?;
    if HELPERS.iter().any(|h| header.arch.contains(h)) {
        return Err("this file only helps another model and cannot chat by itself".into());
    }
    let dir = path.parent().ok_or("this file has no folder")?;
    let stem = name.strip_suffix(".gguf").unwrap_or(&name);
    // The parts of a large model differ only in their number.
    let names: Vec<String> = if SHARD.is_match(stem) {
        let all = std::fs::read_dir(dir)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        all.filter(|n| n.strip_suffix(".gguf").is_some_and(|s| SHARD.is_match(s) && whole(s) == whole(stem))).collect()
    } else {
        vec![name.clone()]
    };
    let mut parts = vec![];
    for n in &names {
        parts.push(Part { path: if n.ends_with(".gguf") { n.clone() } else { format!("{n}.gguf") }, bytes: std::fs::metadata(dir.join(n))?.len(), sha256: String::new() });
    }
    let (mut files, _) = group(&parts, 0);
    if files.is_empty() {
        if let Some(c) = SHARD.captures(stem) {
            return Err(format!("this model comes in {} files and {} are here. Put all of them in one folder", c[2].trim_start_matches('0'), names.len()).into());
        }
        // No version in the name: assume four bits.
        files = vec![File { quant: "?".into(), bits: 4, bytes: parts[0].bytes, parts }];
    }
    for n in &names {
        let (mut start, part) = (vec![], dir.join(n));
        std::fs::File::open(&part)?.take(48 << 20).read_to_end(&mut start)?;
        // If the list is over 48 MB, let the engine judge.
        let long = std::fs::metadata(&part)?.len();
        match gguf::least_size(&start) {
            Ok(least) if least <= long => {}
            Err(gguf::Error::NeedMore) if long > 48 << 20 => {}
            _ => return Err(format!("{n} is damaged, or its download did not finish. Download it again").into()),
        }
    }
    let mut f = files.remove(0);
    for p in &mut f.parts {
        let real = if names.contains(&p.path) { p.path.as_str() } else { &name };
        p.path = dir.join(real).to_string_lossy().into_owned();
    }
    let params = (f.bytes as f64 * 8.0 / (f.bits as f64 + 0.6)) as u64;
    let id = crate::run::own_id(path);
    Ok(Model {
        tasks: tasks(&id, &[], "", false, &BTreeMap::new()), abliterated: is_abliterated(&id, &[]), uncensored: is_uncensored(&id, &[]),
        id, revision: String::new(), downloads: 0, licence: String::new(), gated: false, vision: false, original: None, repack: false,
        params, header, vision_bytes: 0, files: vec![f], runs: true, scores: BTreeMap::new(), skills: BTreeMap::new(),
        released: None, updated: None, based_on: vec![],
    })
}

/// Checks the parameter count against the file sizes, as the Hub may count the wrong file.
fn checked_params(claimed: u64, files: &[File]) -> u64 {
    let mut implied: Vec<u64> = files
        .iter()
        .filter(|f| f.quant != "?")
        .map(|f| {
            let overhead = if f.bits == 16 { 0.0 } else { 0.6 }; // scales stored beside the weights
            (f.bytes as f64 * 8.0 / (f.bits as f64 + overhead)) as u64
        })
        .collect();
    implied.sort();
    // The middle value ignores a wrong label.
    let Some(&implied) = implied.get(implied.len() / 2) else { return claimed };
    if similar(claimed, implied) { claimed } else { implied }
}

/// Words about packaging only. APEX, Ridge, Gyro, GSQ and RCO are ways to compress.
const PACKAGING: &str =
    r"^(gguf|imatrix|i1|mtp|ud|apex|ridge|gyro|gsq|rco|nvfp4|(bf|fp|f)(16|32)|i?q[1-8]|k|xxs|xs|s|m|l|xl|nl)$";

/// A plain copy has the original name plus packaging words. Other words suggest changed weights.
fn same_name(copy: &str, original: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        let s = s.to_lowercase();
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
    };
    let packaging = regex::Regex::new(PACKAGING).unwrap();
    let (publisher, name) = original.split_once('/').unwrap_or(("", original));
    let publisher = words(publisher);
    let mut name = words(name);
    name.retain(|w| w != "bf16" && w != "fp16");
    let (copy, name) = (words(copy.rsplit('/').next().unwrap()), name.concat());
    // Find the original name, then judge the rest.
    (0..copy.len()).any(|i| {
        (i + 1..=copy.len()).any(|j| {
            copy[i..j].concat() == name
                && copy[..i].iter().all(|w| publisher.contains(w))
                && copy[j..].iter().all(|w| packaging.is_match(w))
        })
    })
}

/// Two sizes that could belong to the same model.
fn similar(a: u64, b: u64) -> bool {
    (0.6..1.7).contains(&(a as f64 / b as f64))
}

/// The exact share of experts, read from the full headers of the smallest version.
fn expert_share(http: &Http, id: &str, sha: &str, files: &[File]) -> Option<f64> {
    let (mut experts, mut all) = (0, 0);
    for part in &files.last()?.parts {
        let mut size = 1 << 20;
        let (e, a) = loop {
            let (bytes, _) = http.get(&file_url(id, sha, &part.path), Some((0, size))).ok()?;
            match gguf::expert_split(&bytes) {
                Ok(split) => break split,
                Err(gguf::Error::NeedMore) if size < 48 << 20 => size = (size * 8).min(48 << 20),
                Err(_) => return None,
            }
        };
        experts += e;
        all += a;
    }
    (all > 0).then(|| experts as f64 / all as f64)
}


/// What only changes when the repo changes.
fn read_repo(http: &Http, id: &str, sha: &str, params: u64) -> Res<(Header, Vec<File>, u64)> {
    let parts = repo_files(http, id, sha)?;
    let (files, vision) = group(&parts, params);
    let header = read_header(http, id, sha, &files)?;
    Ok((header, files, vision))
}

/// Every large file with size and checksum.
pub fn repo_files(http: &Http, id: &str, sha: &str) -> Res<Vec<Part>> {
    let tree = http.json(&format!("{HUB}/api/models/{id}/tree/{sha}?recursive=true"))?;
    Ok(tree
        .as_array()
        .ok_or("no file list")?
        .iter()
        .filter_map(|f| {
            Some(Part {
                path: f["path"].as_str()?.into(),
                bytes: f["size"].as_u64()?,
                sha256: f["lfs"]["oid"].as_str()?.into(),
            })
        })
        .collect())
}

/// Reads the start of the smallest version: 128 KB, or more if needed.
fn read_header(http: &Http, id: &str, sha: &str, files: &[File]) -> Res<Header> {
    let path = &files.last().ok_or("no usable GGUF file")?.parts[0].path;
    for size in [128 << 10, 4 << 20, 48 << 20] {
        let (bytes, _) = http.get(&file_url(id, sha, path), Some((0, size)))?;
        match gguf::parse(&bytes) {
            Ok(h) => return Ok(h),
            Err(gguf::Error::NeedMore) => {}
            Err(gguf::Error::Invalid(why)) => return Err(why.into()),
        }
    }
    Err("header too long".into())
}

/// Skill tests on a model's page.
fn page_skills(page: &Value) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for e in page["evalResults"].as_array().into_iter().flatten() {
        let skill = match e["data"]["dataset"]["id"].as_str().unwrap_or("") {
            "SWE-bench/SWE-bench_Verified" => "Coding",
            "MMMU/MMMU_Pro" => "Images",
            "MathArena/aime_2026" => "Maths",
            _ => continue,
        };
        if let Some(v) = e["data"]["value"].as_f64().filter(|v| (1.0..=100.0).contains(v)) {
            out.entry(skill.to_string()).and_modify(|x: &mut f64| *x = x.min(v)).or_insert(v);
        }
    }
    out
}

/// The base models a page names.
fn parents(tags: &[String]) -> Vec<String> {
    let how = ["finetune", "merge", "adapter", "quantized"];
    let mut out: Vec<String> = tags.iter().filter_map(|t| {
        let (kind, id) = t.strip_prefix("base_model:")?.split_once(':')?;
        (how.contains(&kind) && id.contains('/')).then(|| id.to_string())
    }).collect();
    out.sort();
    out.dedup();
    out
}

/// "2026-03-02T10:15:00Z" becomes "2026-03-02".
fn day(v: &Value) -> Option<String> {
    v.as_str()?.get(..10).map(String::from)
}

/// General scores on a model's page.
fn page_scores(page: &Value) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for e in page["evalResults"].as_array().into_iter().flatten() {
        let set = &e["data"]["dataset"];
        let name = match (set["id"].as_str(), set["task_id"].as_str()) {
            (Some("TIGER-Lab/MMLU-Pro"), _) => "MMLU-Pro",
            (Some("Idavidrein/gpqa"), Some("diamond")) => "GPQA",
            _ => continue,
        };
        if let Some(v) = e["data"]["value"].as_f64() {
            // Several results for one test: keep the lowest.
            out.entry(name.to_string()).and_modify(|x: &mut f64| *x = x.min(v)).or_insert(v);
        }
    }
    out
}

/// Runs `f` on 12 threads. Most of the time is waiting for the network.
fn parallel<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let out = Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..12 {
            s.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Relaxed)) {
                    let r = f(item);
                    let mut o = out.lock().unwrap();
                    o.push(r);
                    if o.len() % 50 == 0 {
                        eprintln!("  {}/{}", o.len(), items.len());
                    }
                }
            });
        }
    });
    out.into_inner().unwrap()
}

/// Designs that only help other models.
const HELPERS: [&str; 9] = ["bert", "encoder", "embed", "clip", "tts", "wavtokenizer", "dflash", "draft", "eagle"];

/// Designs the newest llama.cpp can load.
fn engine(http: &Http) -> Res<(String, HashSet<String>)> {
    let rel = http.json("https://api.github.com/repos/ggml-org/llama.cpp/releases/latest")?;
    let tag = rel["tag_name"].as_str().ok_or("no llama.cpp release")?.to_string();
    let url = format!("https://raw.githubusercontent.com/ggml-org/llama.cpp/{tag}/src/llama-arch.cpp");
    let src = String::from_utf8(http.get(&url, None)?.0)?;
    let names = Regex::new(r#"\{\s*LLM_ARCH_\w+,\s*"([^"]+)"\s*\}"#)?;
    let mut archs: HashSet<String> = names.captures_iter(&src).map(|c| c[1].to_string()).collect();
    // llama.cpp loads these, but they do not chat.
    archs.retain(|a| !HELPERS.iter().any(|h| a.contains(h)));
    if archs.len() < 50 {
        return Err("could not read llama.cpp's model list".into());
    }
    Ok((format!("llama.cpp {tag}"), archs))
}

/// Good models outside the most downloaded, found in Ollama's library. Its decision models are left out: they
/// only score answers.
const CHOSEN: [&str; 9] = [
    "unsloth/gemma-3n-E2B-it-GGUF", "unsloth/gemma-3n-E4B-it-GGUF", "unsloth/medgemma-1.5-4b-it-GGUF",
    "openbmb/MiniCPM-V-4_5-gguf", "openbmb/MiniCPM-V-4.6-gguf",
    "bartowski/molmoweb2_2B-GGUF", "bartowski/allenai_molmoweb2_4B-GGUF", "bartowski/allenai_molmoweb2_9B-GGUF", "bartowski/allenai_molmoweb2_27B-GGUF",
];

/// Collects all models. Unchanged ones come from the old list. `add` only reads the chosen ones above.
pub fn build(limit: usize, abliterated: usize, add: bool, old: Catalogue) -> Res<Catalogue> {
    let http = Http::new();
    let (engine, archs) = engine(&http)?;
    eprintln!("{engine}: {} designs", archs.len());

    let (limit, abliterated) = if add { (0, 0) } else { (limit, abliterated) };
    let mut repos = http.list("filter=gguf", limit)?;
    for id in CHOSEN {
        match http.model(id) {
            Ok(r) => repos.push(r),
            Err(e) => eprintln!("{id}: {e}"),
        }
    }
    // Abliterated models are rarely popular, so search for them.
    let mut extra = http.list("filter=gguf,abliterated", abliterated)?;
    extra.extend(http.list("filter=gguf&search=abliterated", abliterated)?);
    extra.sort_by_key(|r| std::cmp::Reverse(r["downloads"].as_u64()));
    let mut seen = HashSet::new();
    extra.retain(|r| seen.insert(r["id"].as_str().unwrap_or("").to_string()));
    extra.truncate(abliterated);
    repos.extend(extra);
    seen.clear();
    // Keep models without labels; their file decides.
    let text = ["text-generation", "image-text-to-text", "any-to-any", "audio-text-to-text"];
    repos.retain(|r| {
        r["pipeline_tag"].as_str().is_none_or(|t| text.contains(&t))
            && seen.insert(r["id"].as_str().unwrap_or("").to_string())
    });
    eprintln!("{} text models to read", repos.len());

    let (old_engine, old_day) = (old.engine, old.built_unix);
    let old: HashMap<_, _> = old.models.into_iter().map(|m| (m.id.clone(), m)).collect();
    /// Facts from the page of an original. Each page is read once.
    type Page = (Vec<String>, BTreeMap<String, f64>, u64, BTreeMap<String, f64>, Option<String>);
    let pages: Mutex<HashMap<String, Page>> = Mutex::new(HashMap::new());
    let page = |id: &str| -> Page {
        if let Some(t) = pages.lock().unwrap().get(id) {
            return t.clone();
        }
        let t = http
            .json(&format!("{HUB}/api/models/{id}?expand[]=tags&expand[]=evalResults&expand[]=safetensors&expand[]=createdAt"))
            .map(|v| (tags(&v), page_scores(&v), v["safetensors"]["total"].as_u64().unwrap_or(0), page_skills(&v), day(&v["createdAt"])))
            .unwrap_or_default();
        pages.lock().unwrap().insert(id.into(), t.clone());
        t
    };
    // For each model: read it, find its original, check copies, fill in the entry. Counts why others are left
    // out.
    let results = parallel(&repos, |r| -> Result<Model, String> {
        let id = r["id"].as_str().unwrap_or("").to_string();
        let sha = r["sha"].as_str().unwrap_or("main").to_string();
        let params = r["gguf"]["total"].as_u64().unwrap_or(0);
        let tags = tags(r);
        let same = old.get(&id).filter(|m| m.revision == sha);
        let (mut header, files, vision_bytes) = match same {
            Some(m) if m.header.reader == gguf::READER => (m.header.clone(), m.files.clone(), m.vision_bytes),
            Some(m) => {
                let h = read_header(&http, &id, &sha, &m.files).map_err(|e| e.to_string())?;
                (h, m.files.clone(), m.vision_bytes)
            }
            None => read_repo(&http, &id, &sha, params).map_err(|e| e.to_string())?,
        };
        let (original, mut repack) = original(&id, &tags, &|id| page(id).0);
        let params = checked_params(params, &files);
        if params < 50_000_000 || (1..2048).contains(&header.context) {
            return Err("too small to chat with".into());
        }
        // A copy has as many numbers as its original, or the label is wrong.
        let source = original.as_ref().filter(|_| repack).map(|o| page(o));
        let renamed = original.as_ref().is_some_and(|o| !same_name(&id, o));
        if renamed || source.as_ref().is_some_and(|s| s.2 > 0 && !similar(params, s.2)) {
            repack = false;
        }
        if header.experts > 0 && header.expert_params as f64 > 0.97 * params as f64 {
            let share = expert_share(&http, &id, &sha, &files).unwrap_or(0.0);
            header.expert_params = (share * params as f64) as u64;
        }
        let source = source.filter(|_| repack);
        let skills = source.as_ref().map(|s| s.3.clone()).unwrap_or_default();
        // A plain copy can do what its original can.
        let known: Vec<String> = tags.iter().chain(source.iter().flat_map(|s| &s.0)).cloned().collect();
        let template = r["gguf"]["chat_template"].as_str().unwrap_or("");
        // A copy has the dates of its original.
        let (released, based_on) = match (&source, &original) {
            (Some(s), Some(o)) => (s.4.clone(), parents(&s.0).into_iter().filter(|p| p != o).collect()),
            (_, Some(o)) => (day(&r["createdAt"]), vec![o.clone()]),
            _ => (day(&r["createdAt"]), parents(&tags)),
        };
        let licence = tags.iter().find_map(|t| t.strip_prefix("license:"));
        Ok(Model {
            downloads: r["downloads"].as_u64().unwrap_or(0),
            licence: licence.unwrap_or("not stated").into(),
            gated: r["gated"] != Value::Bool(false),
            vision: vision_bytes > 0,
            abliterated: is_abliterated(&id, &tags),
            uncensored: is_uncensored(&id, &tags),
            tasks: tasks(&id, &known, template, vision_bytes > 0, &skills),
            skills,
            scores: source.map(|s| s.1).unwrap_or_default(),
            released,
            updated: day(&r["lastModified"]),
            based_on,
            runs: archs.contains(&header.arch),
            revision: sha,
            id,
            original,
            repack,
            params,
            header,
            vision_bytes,
            files,
        })
    });

    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();
    let mut models = vec![];
    for r in results {
        match r {
            Ok(m) => models.push(m),
            Err(why) => *skipped.entry(why).or_default() += 1,
        }
    }
    if add {
        let new: HashSet<String> = models.iter().map(|m| m.id.clone()).collect();
        models.extend(old.into_values().filter(|m| !new.contains(&m.id)));
    }
    models.sort_by(|a, b| b.downloads.cmp(&a.downloads).then(a.id.cmp(&b.id)));
    eprintln!("{} models kept; skipped: {skipped:?}", models.len());
    if add {
        return Ok(Catalogue { built_unix: old_day, engine: old_engine, models });
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(Catalogue { built_unix: now.as_secs(), engine, models })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The beginning of a model file with these whole-number settings.
    fn gguf(arch: &str, settings: &[(&str, u32)]) -> Vec<u8> {
        let word = |out: &mut Vec<u8>, v: &str| {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        };
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend((settings.len() as u64 + 1).to_le_bytes());
        word(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        word(&mut b, arch);
        for (k, v) in settings {
            word(&mut b, &format!("{arch}.{k}"));
            b.extend(4u32.to_le_bytes());
            b.extend(v.to_le_bytes());
        }
        b
    }

    #[test]
    fn a_file_the_user_downloaded_can_be_added() {
        let home = std::env::temp_dir().join(format!("myai-own-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let put = |name: &str, bytes: &[u8]| {
            let p = home.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let why = |p: &Path| own(p).err().unwrap().to_string();
        let good = gguf("llama", &[("block_count", 4), ("embedding_length", 64), ("attention.head_count", 4), ("context_length", 2048)]);

        // The name says how far it is compressed and what it is for.
        let path = put("one/My-Coder-Q4_K_M.gguf", &good);
        let m = own(&path).unwrap();
        assert_eq!((m.id.as_str(), m.files[0].quant.as_str(), m.files[0].bits, m.tasks[0].as_str()), ("your file/My-Coder-Q4_K_M", "Q4_K_M", 4, "Coding"));
        assert_eq!(Path::new(&m.files[0].parts[0].path), path);
        assert!(crate::run::downloaded(&home, &m.id, &m.files[0]));
        // Names without that, and without an ending as Ollama keeps them, work too.
        assert_eq!(own(&put("two/sha256-3e4cb1", &good)).unwrap().files[0].quant, "?");

        // One block of numbers that should begin 5000 bytes after the list.
        let mut cut = good.clone();
        cut[8] = 1;
        for x in [&1u64.to_le_bytes()[..], b"w", &1u32.to_le_bytes(), &9u64.to_le_bytes(), &0u32.to_le_bytes(), &5000u64.to_le_bytes()] {
            cut.extend(x);
        }
        assert!(why(&put("bad/cut.gguf", &cut)).contains("did not finish"));
        cut.extend([0; 5100]);
        assert!(own(&put("bad/full.gguf", &cut)).is_ok());
        assert!(why(&put("bad/t5.gguf", &gguf("t5encoder", &[("block_count", 4), ("embedding_length", 64), ("attention.head_count", 4)]))).contains("helps another"));

        // Files that cannot be used, each with its own reason.
        assert!(why(&put("bad/photo.gguf", b"PNG something")).contains("not a GGUF"));
        assert!(why(&put("bad/half.gguf", &good[..good.len() - 9])).contains("did not finish"));
        assert!(why(&put("bad/empty.gguf", b"")).contains("not a GGUF"));
        assert!(why(&put("bad/mmproj-x.gguf", &good)).contains("read images"));
        assert!(why(&put("bad/flux.gguf", &gguf("flux", &[]))).contains("chat model"));
        assert!(why(&home.join("bad")).contains("folder"));
        assert!(why(&home.join("none.gguf")).contains("cannot be opened"));
        assert!(why(Path::new("model.gguf")).contains("full location"));

        // A model in several files needs all of them, and any of them can be chosen.
        put("three/Big-Q8_0-00001-of-00002.gguf", &good);
        assert!(why(&home.join("three/Big-Q8_0-00001-of-00002.gguf")).contains("2 files and 1"));
        let m = own(&put("three/Big-Q8_0-00002-of-00002.gguf", &good)).unwrap();
        assert_eq!((m.id.as_str(), m.files[0].parts.len()), ("your file/Big-Q8_0", 2));
        assert!(m.files[0].parts[0].path.contains("00001-of"));

        // Its file for images is found only where no other model could be meant.
        crate::settings::set(&home, "own", serde_json::json!([path])).unwrap();
        let id = "your file/My-Coder-Q4_K_M";
        assert!(crate::run::picture_file(&home, id).is_none());
        put("one/mmproj-F16.gguf", b"GGUF");
        assert!(crate::run::picture_file(&home, id).is_some());
        put("one/other.gguf", &good);
        assert!(crate::run::picture_file(&home, id).is_none());

        // MyAI never deletes it, and never reports its name.
        let m = own(&path).unwrap();
        crate::run::delete(&home, &m, &m.files[0]).unwrap();
        assert!(path.is_file() && crate::run::frees(&home, &m, &m.files[0]) == 0);
        assert_eq!(crate::usage::started(id, "Q4_K_M", false, "ready", None, None)["model"], "own file");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn base_models_come_from_tags() {
        let tags = |l: &[&str]| l.iter().map(|t| t.to_string()).collect::<Vec<_>>();
        let t = tags(&["base_model:Qwen/A", "base_model:merge:Qwen/B", "base_model:merge:Qwen/A", "license:mit"]);
        assert_eq!(parents(&t), ["Qwen/A", "Qwen/B"]);
        assert!(parents(&tags(&["base_model:Qwen/A"])).is_empty());
        assert_eq!(day(&serde_json::json!("2026-03-02T05:46:32.000Z")).unwrap(), "2026-03-02");
    }

    fn part(path: &str, bytes: u64) -> Part {
        Part { path: path.into(), bytes, sha256: String::new() }
    }

    #[test]
    fn a_mixed_repo_yields_only_whole_copies_of_the_main_model() {
        let (files, vision) = group(
            &[
                part("UD-Q4_K_M/Big-35B-UD-Q4_K_M-00001-of-00002.gguf", 20),
                part("UD-Q4_K_M/Big-35B-UD-Q4_K_M-00002-of-00002.gguf", 10),
                part("Q8_0/Big-35B-Q8_0-00001-of-00002.gguf", 35), // second half missing
                part("Big-35B-BF16.gguf", 70),
                part("Big-35B-UD-IQ2_XXS.gguf", 9),
                part("MTP/mtp-Big-35B-Q4_K_M.gguf", 1),
                part("Other-1B-Q4_K_M.gguf", 1),
                part("mmproj-F16.gguf", 2),
                part("mmproj-F32.gguf", 4),
            ],
            0,
        );
        let got: Vec<_> = files.iter().map(|f| (f.quant.as_str(), f.bits, f.bytes)).collect();
        assert_eq!(got, [("BF16", 16, 70), ("UD-Q4_K_M", 4, 30), ("UD-IQ2_XXS", 2, 9)]);
        assert_eq!(vision, 2);
    }

    #[test]
    fn a_side_files_parameter_count_is_not_believed() {
        let file = |bits, bytes| File { quant: String::new(), bits, bytes, parts: vec![] };
        assert_eq!(checked_params(8_000_000_000, &[file(4, 4_900_000_000)]), 8_000_000_000);
        assert_eq!(checked_params(30_000_000, &[file(16, 16_000_000_000)]), 8_000_000_000);
        assert_eq!(checked_params(0, &[file(16, 16_000_000_000)]), 8_000_000_000);
    }

    #[test]
    fn a_renamed_copy_is_not_trusted() {
        assert!(same_name("u/Llama-3.1-8B_Instruct-GGUF", "m/Llama-3.1-8B-Instruct-BF16"));
        assert!(!same_name("p/Tiel-Coder-35B-GGUF", "o/Ornith-1.5-35B"));
        for (copy, from) in [
            ("bartowski/Qwen_Qwen3.5-4B-GGUF", "Qwen/Qwen3.5-4B"),
            ("bartowski/Meta-Llama-3.1-8B-Instruct-GGUF", "meta-llama/Llama-3.1-8B-Instruct"),
            ("mudler/Ornith-1.5-35B-A3B-APEX-GGUF", "ornith-ai/Ornith-1.5-35B-A3B"),
            ("ISTA-DASLab/Qwen3.8-27B-GSQ-RCO-GGUF", "Qwen/Qwen3.8-27B"),
            ("u/M-7B-i1-Q4_K_M-GGUF", "o/M-7B"),
        ] {
            assert!(same_name(copy, from), "{copy}");
        }
        for (copy, from) in [
            ("DavidAU/LFM2.5-24B-A2B-Turbo-Brilliance-50X-NEO-MAX-Imatrix-GGUF", "LiquidAI/LFM2.5-24B-A2B"),
            ("ISTA-DASLab/Qwen3.8-Flash-Next-GSQ-RCO-Coder-GGUF", "Qwen/Qwen3.8-Flash-Next"),
            ("p/Nail-Qwen4-35B-A3B-GGUF", "Qwen/Qwen4-35B-A3B"),
            ("u/M-7B-Instruct-GGUF", "o/M-7B"),
            ("unsloth/gemma-4-E4B-it-qat-mobile-GGUF", "google/gemma-4-E4B-it"),
            ("u/Qwen3.5-40B-GGUF", "Qwen/Qwen3.5-4"),
        ] {
            assert!(!same_name(copy, from), "{copy}");
        }
    }

    #[test]
    fn abliterated_models_are_recognised_by_any_spelling() {
        let none: &[String] = &[];
        assert!(is_abliterated("m/Cyber-9B-OBLITERATED-GGUF", none) && is_abliterated("m/X-Heretic-v2", none));
        assert!(is_abliterated("m/X", &["abliteration".into()]) && is_uncensored("m/X", &["decensored".into()]));
        // The parent being edited is judged by following it, not by its name in a tag.
        assert!(!is_abliterated("m/X", &["base_model:quantized:a/X-heretic".into()]));
    }

    #[test]
    fn tasks_come_from_evidence() {
        let t = |id: &str, tags: &[&str], template: &str, eyes, swe: Option<f64>| {
            let tags: Vec<String> = tags.iter().map(|s| s.to_string()).collect();
            let skills = swe.map(|v| ("Coding".to_string(), v)).into_iter().collect();
            tasks(id, &tags, template, eyes, &skills).join(",")
        };
        assert_eq!(t("a/Qwen3-Coder-30B-GGUF", &["roleplay"], "", false, None), "Coding,Writing");
        assert_eq!(t("a/Plain-7B", &["codeqwen"], "", false, None), "General");
        assert_eq!(t("a/Plain-7B", &["Creative Writing"], "", false, None), "Writing");
        // Claiming everything means an all-rounder; a test counts as evidence.
        assert_eq!(t("a/All-7B", &["code", "math"], "<think>", false, None), "General,Coding,Reasoning,Maths");
        assert_eq!(t("a/Big-30B", &[], "", false, Some(60.0)), "General,Coding");
        // Seeing and hearing need the extra file.
        assert_eq!(t("a/X-VL-4B", &["audio"], "video", true, None), "Images,Video,Audio");
        assert_eq!(t("a/X-VL-4B", &["audio"], "video", false, None), "General");
    }

    #[test]
    fn scores_survive_repacking_but_not_abliteration() {
        let hub = |id: &str| -> Vec<String> {
            let t: &[&str] = match id {
                "a/M-abliterated" => &["abliterated", "base_model:finetune:org/M"],
                "u/M-GGUF" => &["base_model:quantized:org/M"],
                "org/M" => &["base_model:finetune:org/M-Base"],
                _ => &[],
            };
            t.iter().map(|s| s.to_string()).collect()
        };
        let from = |id: &str, t: &str| original(id, &[t.to_string()], &hub);
        let m = Some("org/M".to_string());
        assert_eq!(from("x/M-GGUF", "base_model:quantized:u/M-GGUF"), (m.clone(), true));
        assert_eq!(from("x/M-abl-GGUF", "base_model:quantized:a/M-abliterated"), (m, false));
    }
}
