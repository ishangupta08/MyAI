//! Builds the model catalogue from Hugging Face. Sizes always come from the
//! real files, never from the model's name or parameter count.
//!
//! `myai build` runs this. It asks Hugging Face for the most downloaded models, reads the beginning of
//! one file of each, and writes what it learns to catalogue.json. All other commands only read that
//! file.
//!
//! People repack each other's models all the time, often under a slightly different name. Much of the
//! code below sorts that out, because a test score may only be passed on if the weights really are the
//! same.

use crate::gguf::{self, Header};
use crate::http::{HUB, Http, Res, file_url};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};


/// The whole of catalogue.json. `engine` is the llama.cpp release it was checked against.
#[derive(Default, Serialize, Deserialize)]
pub struct Catalogue {
    pub built_unix: u64,
    pub engine: String,
    pub models: Vec<Model>,
}

/// One model as published in one place. A copy by someone else is another `Model`, linked by
/// `original`.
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
    /// The model this one was packed or edited from.
    pub original: Option<String>,
    /// Same weights as `original`, only compressed. Only then do scores carry over.
    pub repack: bool,
    pub params: u64,
    pub header: Header,
    /// Extra file a vision model loads to read images, in bytes.
    pub vision_bytes: u64,
    pub files: Vec<File>,
    /// Can the current engine load this design?
    pub runs: bool,
    pub scores: BTreeMap<String, f64>,
    /// What it is good for; the first is what it does best. See `TASKS`.
    #[serde(default)]
    pub tasks: Vec<String>,
    /// Published tests of one skill. Shown, but not used to rank models.
    #[serde(default)]
    pub skills: BTreeMap<String, f64>,
    /// Day it came out, as "2026-03-02"; for a copy, when its original did.
    #[serde(default)]
    pub released: Option<String>,
    /// Day this repo last changed.
    #[serde(default)]
    pub updated: Option<String>,
    /// What the weights were trained, edited or merged from.
    #[serde(default)]
    pub based_on: Vec<String>,
}

/// The task filters on the Models page.
pub const TASKS: [&str; 10] =
    ["General", "Coding", "Reasoning", "Maths", "Writing", "Agents", "Medical", "Images", "Video", "Audio"];

/// One version of a model. The same model comes in several, compressed to fewer or more bits per
/// number: "Q4_K_M" has about 4. Fewer bits make it smaller and faster but a little less accurate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct File {
    pub quant: String,
    pub bits: u64,
    pub bytes: u64,
    pub parts: Vec<Part>,
}

/// Large versions are split into several files. The checksum proves that a download arrived intact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// The labels its publisher gave a model.
fn tags(v: &Value) -> Vec<String> {
    let list = v["tags"].as_array().into_iter().flatten();
    list.filter_map(|t| Some(t.as_str()?.to_string())).collect()
}

/// Whether a word is in the model's name or tags.
fn mentions(id: &str, tags: &[String], word: &str) -> bool {
    // Skip base_model tags: they describe the parent, not this model.
    let own = tags.iter().filter(|t| !t.starts_with("base_model:"));
    own.chain([&id.to_string()]).any(|t| t.to_lowercase().contains(word))
}

/// Safety refusals removed by editing the weights. Heretic is a tool that does this.
fn is_abliterated(id: &str, tags: &[String]) -> bool {
    ["abliterat", "obliterat", "heretic"].iter().any(|w| mentions(id, tags, w))
}

/// The maker says it refuses less, by whatever method.
fn is_uncensored(id: &str, tags: &[String]) -> bool {
    ["uncensored", "decensored"].iter().any(|w| mentions(id, tags, w))
}

/// What a model is good for, from its name, tags, chat template and tests.
/// `eyes` means it comes with the extra file for images, video or sound.
fn tasks(id: &str, tags: &[String], template: &str, eyes: bool, skills: &BTreeMap<String, f64>) -> Vec<String> {
    let name = id.rsplit('/').next().unwrap().to_lowercase();
    let name: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    let named = |words: &[&str]| name.iter().any(|w| words.contains(w));
    // Whole tags only: "codeqwen" says nothing about coding.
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
    // The name settles it. A tag does only if it is the one speciality claimed.
    let by_tag: Vec<_> = special.iter().filter(|s| s.2).collect();
    let first = special.iter().find(|s| s.1).or(by_tag.first().copied().filter(|_| by_tag.len() == 1));
    let best = first.map_or("General", |s| s.0);

    // Other things it can do, or did reasonably well in a test (40 points or more).
    let also = |task: &str| match task {
        "Coding" | "Maths" if tested(task) => true,
        "Reasoning" => named(&["thinking", "reasoning", "reasoner", "r1"]) || tagged(&["reasoning", "thinking"]) || template.contains("<think"),
        "Agents" => tagged(&["agent", "agents", "agentic", "function-calling", "tool-use", "tool-calling"]),
        "Images" => eyes,
        "Video" => eyes && template.contains("video"),
        // Templates are shared within a family, so only the page counts here.
        "Audio" => eyes && tagged(&["audio", "any-to-any", "audio-text-to-text", "speech"]),
        _ => special.iter().any(|s| s.0 == task && (s.1 || s.2)),
    };
    let rest = TASKS.iter().filter(|t| **t != best && also(t));
    std::iter::once(&best).chain(rest).map(|t| t.to_string()).collect()
}

/// The model named as the source in the labels, for one kind of relation.
fn parent(tags: &[String], relation: &str) -> Option<String> {
    let id = tags.iter().find_map(|t| t.strip_prefix(&format!("base_model:{relation}")))?;
    (id.matches('/').count() == 1 && !id.contains(':')).then(|| id.to_string())
}

/// Follows the chain of packed copies (and safety-removed edits) back to the
/// model they came from. The flag is true if only compression happened.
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

/// Sorts a repo's files into runnable versions of its main model, dropping
/// vision parts, draft models and other models that share the repo.
/// Returns the versions and the size of the vision part, if any.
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
    // The main model is the name with the most versions, then the most bytes.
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

/// The Hub sometimes counts a side file instead of the model. Trust its number
/// only if it agrees with the size of the files themselves.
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
    // The middle value shrugs off a mislabelled version.
    let Some(&implied) = implied.get(implied.len() / 2) else { return claimed };
    if similar(claimed, implied) { claimed } else { implied }
}

/// Words that only describe the packaging. The named methods (APEX, Ridge, Gyro,
/// GSQ, RCO) are compression methods according to their publishers.
const PACKAGING: &str =
    r"^(gguf|imatrix|i1|mtp|ud|apex|ridge|gyro|gsq|rco|nvfp4|(bf|fp|f)(16|32)|i?q[1-8]|k|xxs|xs|s|m|l|xl|nl)$";

/// A plain copy is named after its original, plus packaging words or the original
/// publisher's name. Any other word suggests changed weights.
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
    // Find the original's name inside the copy's, then judge what is left over.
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

/// Exact share of a model held in expert blocks, for designs whose settings
/// don't add up. Reads the full header of every part of the smallest version.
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


/// Everything about one model that only changes when its repo changes.
fn read_repo(http: &Http, id: &str, sha: &str, params: u64) -> Res<(Header, Vec<File>, u64)> {
    let parts = repo_files(http, id, sha)?;
    let (files, vision) = group(&parts, params);
    let header = read_header(http, id, sha, &files)?;
    Ok((header, files, vision))
}

/// Every large file in a repo, with its size and checksum.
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

/// Fetches the beginning of the smallest version: 128 KB first, more only if the settings turn out
/// longer.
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

/// Tests of one skill listed on a model's own page.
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

/// The models a page names as its base: "base_model:finetune:Qwen/Qwen3.5-4B-Base".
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

/// Scores listed on a model's own page: general knowledge and reasoning.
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
            // Several results for one test: keep the lowest claim.
            out.entry(name.to_string()).and_modify(|x: &mut f64| *x = x.min(v)).or_insert(v);
        }
    }
    out
}

/// Runs `f` over `items` on 12 threads (the work is all network waiting).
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

/// Model designs the newest llama.cpp release can load.
fn engine(http: &Http) -> Res<(String, HashSet<String>)> {
    let rel = http.json("https://api.github.com/repos/ggml-org/llama.cpp/releases/latest")?;
    let tag = rel["tag_name"].as_str().ok_or("no llama.cpp release")?.to_string();
    let url = format!("https://raw.githubusercontent.com/ggml-org/llama.cpp/{tag}/src/llama-arch.cpp");
    let src = String::from_utf8(http.get(&url, None)?.0)?;
    let names = Regex::new(r#"\{\s*LLM_ARCH_\w+,\s*"([^"]+)"\s*\}"#)?;
    let mut archs: HashSet<String> = names.captures_iter(&src).map(|c| c[1].to_string()).collect();
    // llama.cpp also loads these, but they don't chat.
    let helpers = ["bert", "encoder", "embed", "clip", "tts", "wavtokenizer", "dflash", "draft", "eagle"];
    archs.retain(|a| !helpers.iter().any(|h| a.contains(h)));
    if archs.len() < 50 {
        return Err("could not read llama.cpp's model list".into());
    }
    Ok((format!("llama.cpp {tag}"), archs))
}

/// Collects everything. Models that have not changed since the last catalogue are taken over from it,
/// so later runs are much shorter.
pub fn build(limit: usize, abliterated: usize, old: Catalogue) -> Res<Catalogue> {
    let http = Http::new();
    let (engine, archs) = engine(&http)?;
    eprintln!("{engine}: {} designs", archs.len());

    let mut repos = http.list("filter=gguf", limit)?;
    // Abliterated models are rarely among the most downloaded, so they are looked up separately.
    let mut extra = http.list("filter=gguf,abliterated", abliterated)?;
    extra.extend(http.list("filter=gguf&search=abliterated", abliterated)?);
    extra.sort_by_key(|r| std::cmp::Reverse(r["downloads"].as_u64()));
    let mut seen = HashSet::new();
    extra.retain(|r| seen.insert(r["id"].as_str().unwrap_or("").to_string()));
    extra.truncate(abliterated);
    repos.extend(extra);
    seen.clear();
    // Untagged models stay in; their file header decides.
    let text = ["text-generation", "image-text-to-text", "any-to-any", "audio-text-to-text"];
    repos.retain(|r| {
        r["pipeline_tag"].as_str().is_none_or(|t| text.contains(&t))
            && seen.insert(r["id"].as_str().unwrap_or("").to_string())
    });
    eprintln!("{} text models to read", repos.len());

    let old: HashMap<_, _> = old.models.into_iter().map(|m| (m.id.clone(), m)).collect();
    /// What is needed from the page of an original model: labels, scores, size, skill tests and date.
    /// Many copies share an original, so each page is read once and remembered.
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
    // For each model, twelve at a time: read it, find its original, check that a "copy" really is one,
    // then fill in the record. Whatever cannot chat is left out, with the reason counted.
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
        // A copy holds as many numbers as its original. If not, the label is wrong.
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
        // A plain copy does what its original does.
        let known: Vec<String> = tags.iter().chain(source.iter().flat_map(|s| &s.0)).cloned().collect();
        let template = r["gguf"]["chat_template"].as_str().unwrap_or("");
        // A copy has the history of its original.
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
    models.sort_by_key(|m| std::cmp::Reverse(m.downloads));
    eprintln!("{} models kept; skipped: {skipped:?}", models.len());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    Ok(Catalogue { built_unix: now.as_secs(), engine, models })
}

#[cfg(test)]
mod tests {
    use super::*;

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
