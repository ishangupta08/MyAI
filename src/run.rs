//! Downloads a model and the engine, starts them, and measures the real speed.
//!
//! `prepare` lists what is missing, `Job::fetch` downloads it, `launch` starts the engine. The engine is
//! llama.cpp's
//! server, a separate program.
//!
//! `measure` times it. speeds.json and memory.json keep the results for fit.rs.

use crate::catalogue::{Catalogue, File, Model, Part, repo_files};
use crate::fit::{self, Place, Plan};
use crate::http::{HUB, Http, Res, file_url};
use crate::hw::{self, GIB, Profile};
use crate::settings;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// One measured speed. `estimate` is the formula for an empty chat.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Speed {
    pub machine: String,
    pub model: String,
    pub quant: String,
    pub place: Place,
    pub estimate: f64,
    /// The version of the formula.
    #[serde(default)]
    pub formula: u32,
    pub real: f64,
}

/// The memory one model really took, in GiB.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Used {
    pub machine: String,
    pub model: String,
    pub quant: String,
    /// Loaded with its image file.
    pub images: bool,
    /// The chat length asked for.
    pub asked: u64,
    pub gpu: f64,
    pub ram: f64,
    /// Hangs here unless flash attention is off.
    #[serde(default)]
    pub plain: bool,
}

/// Everything in memory.json, from all computers.
fn all_used(folder: &Path) -> Vec<Used> {
    let bytes = std::fs::read(folder.join("memory.json")).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Only for this computer.
pub fn used(folder: &Path, p: &Profile) -> Vec<Used> {
    let mut all = all_used(folder);
    all.retain(|u| u.machine == machine(p));
    all
}

/// Saves an entry. Replaces the old one for the same model and settings.
pub fn remember_used(folder: &Path, new: Used) -> Res<()> {
    let mut all = all_used(folder);
    let key = |u: &Used| (u.machine.clone(), u.model.clone(), u.quant.clone(), u.images, u.asked);
    all.retain(|u| key(u) != key(&new));
    all.push(new);
    Ok(std::fs::write(folder.join("memory.json"), serde_json::to_vec_pretty(&all)?)?)
}

/// The name of a computer in those files.
pub fn machine(p: &Profile) -> String {
    format!("{} | {}", p.cpu, p.gpu.as_ref().map_or("no GPU", |g| &g.name))
}

/// Speeds measured here. None if the file is missing.
pub fn speeds(folder: &Path, p: &Profile, c: &Catalogue, context: u64) -> Vec<Speed> {
    let mut all = all_speeds(folder);
    all.retain(|s| s.machine == machine(p));
    for s in all.iter_mut().filter(|s| s.formula != fit::FORMULA) {
        // Without a new estimate it counts only for its own model.
        let m = c.models.iter().find(|m| m.id == s.model);
        let plan = m.and_then(|m| fit::plan(p, m, m.files.iter().find(|f| f.quant == s.quant)?, context).ok());
        s.estimate = plan.filter(|x| x.place == s.place).map_or(0.0, |x| x.empty);
    }
    all
}

/// All measured speeds, from any computer.
fn all_speeds(folder: &Path) -> Vec<Speed> {
    let bytes = std::fs::read(folder.join("speeds.json")).unwrap_or_default();
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Saves a measured speed.
pub fn remember(folder: &Path, p: &Profile, m: &Model, f: &File, plan: &Plan, real: f64) -> Res<()> {
    let new = Speed {
        machine: machine(p),
        model: m.id.clone(),
        quant: f.quant.clone(),
        place: plan.place,
        estimate: plan.empty,
        formula: fit::FORMULA,
        real,
    };
    let mut all = all_speeds(folder);
    all.retain(|s| (&s.machine, &s.model, &s.quant, s.place) != (&new.machine, &new.model, &new.quant, new.place));
    all.push(new);
    Ok(std::fs::write(folder.join("speeds.json"), serde_json::to_vec_pretty(&all)?)?)
}

/// Asks yes or no in the terminal. Anything but yes is no.
fn agreed(question: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().lock().read_line(&mut answer);
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

/// The ids of added files start with this. The space keeps them apart from Hugging Face names.
pub const OWN: &str = "your file/";

/// The model files the user added.
pub fn own_files(folder: &Path) -> Vec<PathBuf> {
    settings::read(folder)["own"].as_array().into_iter().flatten().filter_map(|x| Some(x.as_str()?.into())).collect()
}

/// The id of an added file: its name without ending and part number.
pub fn own_id(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.strip_suffix(".gguf").unwrap_or(&name);
    format!("{OWN}{}", crate::catalogue::whole(name))
}

/// The image file of an added model. Only if its folder holds no other model.
fn own_picture(folder: &Path, id: &str) -> Option<PathBuf> {
    let dir = own_files(folder).into_iter().find(|p| own_id(p) == id)?.parent()?.to_path_buf();
    let files = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    let (pictures, models): (Vec<_>, Vec<_>) = files.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")))
        .partition(|p| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase().contains("mmproj"));
    (pictures.len() == 1 && models.iter().all(|p| own_id(p) == id)).then(|| pictures[0].clone())
}

/// Where a file is, or will go. Uses only the last part of its path, so it stays inside the folder.
pub fn local(folder: &Path, model: &str, path: &str) -> Res<PathBuf> {
    // Added files stay where they are.
    if model.starts_with(OWN) {
        return Ok(path.into());
    }
    let name = path.rsplit('/').next().unwrap_or("");
    if name.is_empty() || name.starts_with('.') || name.contains(['\\', ':']) {
        return Err(format!("unsafe file name: {path}").into());
    }
    let places: Vec<PathBuf> = folders_of(folder, model).iter().map(|d| d.join(name)).collect();
    Ok(places.iter().find(|p| p.is_file()).unwrap_or(&places[0]).clone())
}

/// "openbmb/MiniCPM5" becomes the folder name "openbmb--MiniCPM5".
pub fn own_folder(model: &str) -> String {
    model.replace(['/', '\\', ':'], "--")
}

/// The model's folder in each place. New files go to the first.
fn folders_of(folder: &Path, model: &str) -> Vec<PathBuf> {
    settings::model_folders(folder).iter().map(|d| d.join(own_folder(model))).collect()
}

/// All of a model's files.
fn files_of(folder: &Path, model: &str) -> Vec<PathBuf> {
    let all = folders_of(folder, model).into_iter().filter_map(|d| std::fs::read_dir(d).ok());
    all.flat_map(|d| d.flatten().map(|e| e.path())).filter(|p| p.is_file()).collect()
}

/// Are all files of this version here and complete?
pub fn downloaded(folder: &Path, model: &str, f: &File) -> bool {
    f.parts.iter().all(|x| local(folder, model, &x.path).is_ok_and(|path| present(&path, x.bytes)))
}

/// The complete versions of a model. Reads each folder once.
pub fn versions<'a>(folder: &Path, m: &'a Model) -> Vec<&'a File> {
    if m.id.starts_with(OWN) {
        return m.files.iter().filter(|f| downloaded(folder, &m.id, f)).collect();
    }
    // Windows ignores capitals in names.
    let plain = |name: &str| if cfg!(windows) { name.to_lowercase() } else { name.into() };
    let mut here = std::collections::HashMap::new();
    for path in files_of(folder, &m.id) {
        let name = plain(&path.file_name().unwrap_or_default().to_string_lossy());
        here.entry(name).or_insert(path);
    }
    let whole = |x: &Part| here.get(&plain(x.path.rsplit('/').next().unwrap_or(""))).is_some_and(|p| present(p, x.bytes));
    m.files.iter().filter(|f| f.parts.iter().all(whole)).collect()
}

/// Checks the size only, which is quick.
pub fn present(path: &Path, bytes: u64) -> bool {
    // Files get their name after the checksum is right.
    std::fs::metadata(path).is_ok_and(|m| m.len() == bytes)
}

/// Choices for `myai run`.
pub struct Options {
    pub yes: bool,
    pub images: bool,
    pub open: bool,
    pub engine: Option<PathBuf>,
}

/// The downloaded image file.
pub fn picture_file(folder: &Path, model: &str) -> Option<PathBuf> {
    if model.starts_with(OWN) {
        return own_picture(folder, model);
    }
    files_of(folder, model).into_iter().find(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        name.contains("mmproj") && name.ends_with(".gguf")
    })
}

/// The files to delete with a version. The last version takes the whole folder.
fn belongings(folder: &Path, m: &Model, f: &File) -> Res<Vec<PathBuf>> {
    // Never delete files the user added.
    if m.id.starts_with(OWN) {
        return Ok(vec![]);
    }
    let others = versions(folder, m).iter().any(|x| x.quant != f.quant);
    if others {
        return f.parts.iter().map(|x| local(folder, &m.id, &x.path)).collect();
    }
    Ok(files_of(folder, &m.id))
}

/// Space that deleting this version frees.
pub fn frees(folder: &Path, m: &Model, f: &File) -> u64 {
    let files = belongings(folder, m, f).unwrap_or_default();
    files.iter().filter_map(|p| Some(std::fs::metadata(p).ok()?.len())).sum()
}

/// Deletes a version for good. The app asks first.
pub fn delete(folder: &Path, m: &Model, f: &File) -> Res<()> {
    for path in belongings(folder, m, f)? {
        std::fs::remove_file(&path).map_err(|e| format!("{} could not be deleted: {e}", path.display()))?;
    }
    // Only removes empty folders.
    for dir in folders_of(folder, &m.id) {
        let _ = std::fs::remove_dir(dir);
    }
    Ok(())
}

/// What a model needs before it can start.
pub struct Job {
    wanted: Vec<(Part, PathBuf)>,
    first: PathBuf,
    picture: Option<PathBuf>,
    engine: Option<PathBuf>,
    setup: Vec<Asset>,
    /// Bytes still to download.
    pub need: u64,
}

/// Lists what is missing: model, image file, engine. Downloads nothing.
pub fn prepare(
    http: &Http, folder: &Path, p: &Profile, m: &Model, f: &File, images: bool, engine: Option<&Path>,
) -> Res<Job> {
    if m.id.starts_with(OWN) && !downloaded(folder, &m.id, f) {
        return Err("this file has been moved, changed or deleted. Add it again under Models".into());
    }
    let mut parts: Vec<Part> = f.parts.clone();
    let have = picture_file(folder, &m.id).filter(|_| images);
    if images && have.is_none() && m.vision_bytes > 0 {
        let all = repo_files(http, &m.id, &m.revision)?;
        let picture = all.into_iter().filter(|x| x.path.to_lowercase().contains("mmproj") && x.path.ends_with(".gguf"));
        parts.extend(picture.min_by_key(|x| x.bytes));
    }
    let paths = parts.iter().map(|x| local(folder, &m.id, &x.path)).collect::<Res<Vec<_>>>()?;
    let engine = find_engine(folder, engine);
    let setup = if engine.is_none() { engine_files(http, p)? } else { vec![] };
    let (first, picture) = (paths[0].clone(), have.or(paths.get(f.parts.len()).cloned()));
    let wanted: Vec<_> = parts.into_iter().zip(paths).filter(|(x, path)| !present(path, x.bytes)).collect();
    let need = wanted.iter().map(|w| w.0.bytes).sum::<u64>() + setup.iter().map(|s| s.bytes).sum::<u64>();
    if need > 0 && m.gated && std::env::var("HF_TOKEN").is_err() {
        return Err(format!("the publisher must approve access first: {HUB}/{}", m.id).into());
    }
    Ok(Job { wanted, first, picture, engine, setup, need })
}

/// The voice typing model. It cannot chat, so it is not in the list.
pub const SPEECH: &str = "ggml-org/Qwen3-ASR-0.6B-GGUF";
/// One fixed version, so the checksums fit.
pub const SPEECH_REVISION: &str = "b98bf4381df3b400b929dcaff0dc83b6dafe221b";
/// Name, size and checksum. The second file listens.
const SPEECH_FILES: [(&str, u64, &str); 2] = [
    ("Qwen3-ASR-0.6B-Q8_0.gguf", 804_749_536, "05c9e10cecb37f6fc0cac0e786195dba82f12c15021f0b8a09473dbf3b6f090d"),
    ("mmproj-Qwen3-ASR-0.6B-Q8_0.gguf", 214_392_544, "3b5e371a03e7d14bc1b5a66f38ff3c5eec3a99b3f96deb72b3814da9adafb16d"),
];

/// The same as `prepare`, for voice typing.
pub fn prepare_speech(http: &Http, folder: &Path, p: &Profile, engine: Option<&Path>) -> Res<Job> {
    let parts = SPEECH_FILES.map(|(path, bytes, sha)| Part { path: path.into(), bytes, sha256: sha.into() });
    let paths = parts.iter().map(|x| local(folder, SPEECH, &x.path)).collect::<Res<Vec<_>>>()?;
    let engine = find_engine(folder, engine);
    let setup = if engine.is_none() { engine_files(http, p)? } else { vec![] };
    let (first, picture) = (paths[0].clone(), Some(paths[1].clone()));
    let wanted: Vec<_> = parts.into_iter().zip(paths).filter(|(x, path)| !present(path, x.bytes)).collect();
    let need = wanted.iter().map(|w| w.0.bytes).sum::<u64>() + setup.iter().map(|s| s.bytes).sum::<u64>();
    Ok(Job { wanted, first, picture, engine, setup, need })
}

/// Size of the voice typing model, or 0 if not complete.
pub fn speech_size(folder: &Path) -> u64 {
    let all = SPEECH_FILES.iter().all(|x| local(folder, SPEECH, x.0).is_ok_and(|p| present(&p, x.1)));
    if all { SPEECH_FILES.iter().map(|x| x.1).sum() } else { 0 }
}

/// Deletes the voice typing model.
pub fn delete_speech(folder: &Path) -> Res<()> {
    for x in SPEECH_FILES {
        let path = local(folder, SPEECH, x.0)?;
        std::fs::remove_file(&path).map_err(|e| format!("{} could not be deleted: {e}", path.display()))?;
        // Only removes an empty folder.
        let _ = path.parent().map(std::fs::remove_dir);
    }
    Ok(())
}

/// Runs on the processor, so the chat model keeps the card.
pub fn launch_speech(folder: &Path, engine: &Path, job: &Job, stop: &AtomicBool) -> Res<Server> {
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let mut cmd = Command::new(engine);
    cmd.arg("-m").arg(&job.first).arg("--mmproj").args(&job.picture);
    cmd.args(["--device", "none", "-ngl", "0", "--no-mmproj-offload", "-c", "4096", "-np", "1", "--no-ui"]);
    Server::open(cmd, port, &folder.join("speech.log"), stop, false, 4096, false)
}

/// Stops a download that does not fit on the disk.
pub fn check_room(folder: &Path, need: u64) -> Res<()> {
    let place = &settings::model_folders(folder)[0];
    let free = hw::disk_free(place);
    // Archives need room to unpack.
    if need as f64 * 1.3 / GIB > free {
        return Err(format!("not enough space in {}: {:.1} GB to download, {free:.1} GB free", place.display(), need as f64 / 1e9).into());
    }
    Ok(())
}

impl Job {
    /// Is a model file missing, not just the engine?
    pub fn for_models(&self) -> bool {
        !self.wanted.is_empty()
    }

    /// Stops a download that does not fit on the disk.
    pub fn check_room(&self, folder: &Path) -> Res<()> {
        check_room(folder, self.need)
    }

    /// Name, size and source of each file.
    pub fn files(&self, id: &str) -> Vec<(String, u64, String)> {
        let model = self.wanted.iter().map(|(x, _)| (x.path.clone(), x.bytes, format!("huggingface.co/{id}")));
        let engine = self.setup.iter().map(|s| (s.name.clone(), s.bytes, "github.com/ggml-org/llama.cpp".into()));
        model.chain(engine).collect()
    }

    /// Downloads what is missing. Returns the engine.
    pub fn fetch(&self, http: &Http, folder: &Path, id: &str, revision: &str) -> Res<PathBuf> {
        for (part, path) in &self.wanted {
            http.download(&file_url(id, revision, &part.path), path, part.bytes, &part.sha256)?;
        }
        match &self.engine {
            Some(e) => Ok(e.clone()),
            None => install_engine(http, folder, &self.setup),
        }
    }
}

/// Starts the engine. If it fails, tries a smaller plan.
pub fn launch(
    folder: &Path, engine: &Path, m: &Model, f: &File, plan: &Plan, job: &Job, log: &str, plain: bool, stop: &AtomicBool,
) -> Res<Server> {
    let log = folder.join(log);
    println!("Loading {} {} ...", m.id, f.quant);
    let start = |attempt, plain| Server::start(engine, &job.first, job.picture.as_deref(), m, plan, attempt, plain, &log, stop);
    let first = start(0, plain).or_else(|e| {
        if plain || e.to_string() != STUCK || stop.load(Relaxed) {
            return Err(e);
        }
        println!("{e}. Trying again without flash attention.");
        start(0, true)
    });
    first.or_else(|e| {
        if stop.load(Relaxed) {
            return Err(e);
        }
        println!("{e}. Trying again with a shorter conversation length.");
        start(1, plain).map_err(|e| format!("{e}. Details: {}", log.display()).into())
    })
}

/// Runs a model from the terminal. False if the user said no.
pub fn run(folder: &Path, p: &Profile, m: &Model, f: &File, plan: &Plan, o: &Options) -> Res<bool> {
    let http = Http::new();
    let mut job = prepare(&http, folder, p, m, f, o.images, o.engine.as_deref())?;
    if job.for_models() && settings::undecided(folder) && !o.yes {
        print!("Where should models be kept? Press Enter for {}\n> ", settings::model_folders(folder)[0].display());
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim().is_empty() {
            answer = settings::model_folders(folder)[0].to_string_lossy().into();
        }
        settings::set_model_folder(folder, &answer)?;
        job = prepare(&http, folder, p, m, f, o.images, o.engine.as_deref())?;
    }
    if job.need > 0 {
        job.check_room(folder)?;
        println!("\nTo download:");
        for (name, bytes, from) in job.files(&m.id) {
            println!("  {:>6.2} GB  {name}  from {from}", bytes as f64 / 1e9);
        }
        println!("Licence: {}. Saved in {}", m.licence, settings::model_folders(folder)[0].display());
        if !agreed(&format!("Download {:.1} GB?", job.need as f64 / 1e9), o.yes) {
            return Ok(false);
        }
    }
    let engine = job.fetch(&http, folder, &m.id, &m.revision)?;
    let mut server = launch(folder, &engine, m, f, plan, &job, "engine.log", false, &http.progress.stop)?;
    if !server.url.ends_with(&format!(":{PORT}")) {
        println!("Port {PORT} is busy. Using another, so earlier chats won't show this time.");
    }

    let real = measure(&server.url)?;
    println!("Measured speed: {real:.1} tokens/s (estimated {:.1})", plan.corrected_empty);
    if real < 8.0 {
        println!("That is slow, so this model will no longer be recommended here.");
    }
    if !server.reduced {
        remember(folder, p, m, f, plan, real)?;
    }
    println!("Chat: {}", server.url);
    if o.open {
        open_browser(&server.url);
    }
    println!("Press Enter to stop.");
    let mut line = String::new();
    // No keyboard: run until the engine stops.
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        server.child.wait()?;
    }
    Ok(true)
}

/// The engine's port.
const PORT: u16 = 8642;
/// RAM in MB for chats the user left, so going back is quick. The engine would take up to 8192.
const LEFT_CHATS: &str = "512";
/// The error when a model hangs on its first calculation.
const STUCK: &str = "The engine got stuck";

/// A running engine. Dropping it closes the engine and frees the memory.
pub struct Server {
    child: Child,
    pub url: String,
    /// Started with the image file.
    pub images: bool,
    /// The chat length it was started with.
    pub context: u64,
    /// Started smaller than planned, so its speed does not count.
    pub reduced: bool,
    /// Started without flash attention.
    pub plain: bool,
}

// Closes the engine and waits until it is gone.
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How to place the model. The second try asks for less.
fn settings(m: &Model, plan: &Plan, attempt: u32) -> Vec<String> {
    let layers = m.header.layers;
    let (context, gpu, experts) = match attempt {
        0 => (plan.context, plan.gpu_layers, plan.cpu_expert_layers),
        _ if plan.place == Place::Split && plan.cpu_expert_layers > 0 => (plan.context / 2, plan.gpu_layers, layers),
        _ if plan.place == Place::Split => (plan.context / 2, plan.gpu_layers * 3 / 4, 0),
        _ => (plan.context / 2, plan.gpu_layers, 0),
    };
    let mut args = vec!["-c".into(), context.to_string(), "-np".into(), "1".into(), "-fit".into(), "off".into()];
    if plan.place == Place::Cpu {
        args.extend(["-dev".into(), "none".into()]);
    } else {
        // One more than the layers: the output step.
        let gpu = if gpu >= layers { layers + 1 } else { gpu };
        args.extend(["-ngl".into(), gpu.to_string()]);
    }
    if experts > 0 {
        args.extend(["-ncmoe".into(), experts.to_string()]);
    }
    // Read the whole file first, or early answers are slow.
    args.extend(["-lm".into(), "none".into()]);
    args
}

impl Server {
    /// Starts the program with its options.
    fn start(
        engine: &Path, model: &Path, picture: Option<&Path>, m: &Model, plan: &Plan, attempt: u32, plain: bool, log: &Path,
        stop: &AtomicBool,
    ) -> Res<Server> {
        // Same port if possible. 127.0.0.1 is only open to this computer.
        let port = std::net::TcpListener::bind(("127.0.0.1", PORT))
            .or_else(|_| std::net::TcpListener::bind("127.0.0.1:0"))?
            .local_addr()?
            .port();
        let mut cmd = Command::new(engine);
        cmd.arg("-m").arg(model).args(settings(m, plan, attempt));
        if let Some(x) = picture {
            cmd.arg("--mmproj").arg(x);
        }
        let context = if attempt > 0 { plan.context / 2 } else { plan.context };
        if plain {
            cmd.args(["-fa", "off"]);
        }
        let mut s = Server::open(cmd, port, log, stop, picture.is_some(), context, attempt > 0)?;
        s.plain = plain;
        Ok(s)
    }

    /// Starts the chat engine and waits until it answers.
    pub fn open(
        mut cmd: Command, port: u16, log: &Path, stop: &AtomicBool, images: bool, context: u64, reduced: bool,
    ) -> Res<Server> {
        // Low priority, so other programs come first.
        cmd.args(["--prio", "-1", "-cram", LEFT_CHATS, "--host", "127.0.0.1", "--port", &port.to_string()]);
        Server::wait(cmd, port, log, stop, images, context, reduced, "health")
    }

    /// The same for the image and video engine.
    pub fn open_plain(cmd: Command, port: u16, log: &Path, stop: &AtomicBool) -> Res<Server> {
        Server::wait(cmd, port, log, stop, false, 0, false, "sdcpp/v1/capabilities")
    }

    /// Starts a program and waits until it answers at this address.
    #[allow(clippy::too_many_arguments)]
    fn wait(
        mut cmd: Command, port: u16, log: &Path, stop: &AtomicBool, images: bool, context: u64, reduced: bool, ready: &str,
    ) -> Res<Server> {
        let out = std::fs::File::create(log)?;
        // Uses the Microsoft files that come with MyAI, unless the computer has them.
        let extra = std::env::current_exe()?.with_file_name("runtime");
        if extra.is_dir() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            cmd.env("PATH", std::env::join_paths(std::env::split_paths(&path).chain([extra]))?);
        }
        let child = quiet(&mut cmd).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out).spawn()?;
        end_with_us(&child);
        let mut s = Server { child, url: format!("http://127.0.0.1:{port}"), images, context, reduced, plain: false };
        let mut read: Option<Instant> = None;
        let start = Instant::now();
        let agent = agent(5);
        // Check five times a second: cancelled, ended, ready or stuck?
        while start.elapsed() < Duration::from_secs(600) {
            if stop.load(Relaxed) {
                return Err("cancelled".into());
            }
            if let Some(status) = s.child.try_wait()? {
                return Err(format!("The engine could not load the model ({status})").into());
            }
            if agent.get(format!("{}/{ready}", s.url)).call().is_ok() {
                return Ok(s);
            }
            // The file is read. The first calculation takes seconds.
            if read.is_none() && std::fs::read(log).is_ok_and(|b| String::from_utf8_lossy(&b).contains("threadpool init")) {
                read = Some(Instant::now());
            }
            if read.is_some_and(|t| t.elapsed() > Duration::from_secs(30)) {
                return Err(STUCK.into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err("The engine took more than 10 minutes to load the model".into())
    }

    /// RAM the engine uses now, in GiB.
    pub fn memory(&self) -> Option<f64> {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let (mut all, id) = (System::new(), Pid::from_u32(self.child.id()));
        all.refresh_processes(ProcessesToUpdate::Some(&[id]), true);
        Some(all.process(id)?.memory() as f64 / GIB)
    }

    /// False if the engine quit.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

/// Writes 64 tokens twice. The first time only warms up.
pub fn measure(url: &str) -> Res<f64> {
    let agent = agent(300);
    let mut speed = 0.0;
    for _ in 0..2 {
        let mut r = agent.post(format!("{url}/completion")).send_json(serde_json::json!({
            "prompt": "Here is a long story about the sea:",
            "n_predict": 64, "ignore_eos": true, "temperature": 0, "cache_prompt": false
        }))?;
        let v: serde_json::Value = r.body_mut().read_json()?;
        speed = v["timings"]["predicted_per_second"].as_f64().ok_or("the engine reported no speed")?;
    }
    Ok(speed)
}

/// A connection that gives up after some seconds.
pub fn agent(seconds: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(seconds))).build().into()
}

/// No terminal window for background programs.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(cmd, 0x0800_0000); // CREATE_NO_WINDOW
    cmd
}

/// Closes the engine when MyAI ends, even after a crash.
fn end_with_us(child: &Child) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        // Windows calls this a job. It closes everything in it at the end.
        static GROUP: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
            job as usize
        });
        unsafe { AssignProcessToJobObject(*GROUP as _, child.as_raw_handle() as _) };
    }
    // A small script waits for MyAI to end.
    #[cfg(not(windows))]
    let _ = Command::new("/bin/sh")
        .args(["-c", "while kill -0 $1 && kill -0 $2; do sleep 2; done 2>/dev/null; kill $2 2>/dev/null", "sh"])
        .args([std::process::id().to_string(), child.id().to_string()])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// Opens an address or folder in the usual program.
pub fn open_browser(url: &str) {
    let program = match std::env::consts::OS {
        "windows" => "explorer",
        "macos" => "open",
        _ => "xdg-open",
    };
    if Command::new(program).arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_err() {
        println!("Open that address in your browser.");
    }
}

/// The engine's file name.
const SERVER: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// The engine that makes images and videos.
const PAINTER: &str = if cfg!(windows) { "sd-server.exe" } else { "sd-server" };
/// The tested release. Others may work differently.
const PAINTER_BUILD: &str = "master-1352-400a530";

/// The engine for chat and speech, if it is here.
pub fn find_engine(folder: &Path, given: Option<&Path>) -> Option<PathBuf> {
    find(folder, given, SERVER)
}

/// The engine for images and videos, if it is here.
pub fn find_painter(folder: &Path) -> Option<PathBuf> {
    find(&folder.join("engine").join(format!("sd-{PAINTER_BUILD}")), None, PAINTER)
        .or_else(|| find(folder, None, PAINTER))
}

/// Looks for an engine: the user's choice, our folder, then installed programs.
fn find(folder: &Path, given: Option<&Path>, name: &str) -> Option<PathBuf> {
    /// Searches a folder, `depth` levels deep.
    fn search(dir: &Path, depth: u32, name: &str) -> Option<PathBuf> {
        let here = dir.join(name);
        if here.is_file() {
            return Some(here);
        }
        let mut dirs: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).collect();
        dirs.retain(|d| d.is_dir() && !d.ends_with("download"));
        dirs.sort();
        // Newest first.
        dirs.iter().rev().filter(|_| depth > 0).find_map(|d| search(d, depth - 1, name))
    }
    if let Some(g) = given {
        return if g.is_file() { Some(g.into()) } else { search(g, 2, name) };
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Mac apps do not see what Homebrew installed.
    let brew = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from).into_iter().filter(|_| cfg!(target_os = "macos"));
    search(&folder.join("engine"), 3, name)
        .or_else(|| std::env::split_paths(&path).chain(brew).map(|d| d.join(name)).find(|f| f.is_file()))
}

/// One file of a release.
#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    url: String,
    pub bytes: u64,
    sha256: String,
    build: String,
}

/// Names of the llama.cpp files for this computer.
fn engine_names(os: &str, cpu: &str, backend: &str, old_nvidia: bool) -> Res<Vec<String>> {
    let cpu = match cpu {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => return Err(format!("llama.cpp has no ready build for {other}").into()),
    };
    let (system, end) = match os {
        "windows" => ("win", r"\.zip"),
        "linux" => ("ubuntu", r"\.tar\.gz"),
        "macos" if cpu == "arm64" => return Ok(vec![r"llama-b\d+-bin-macos-arm64\.tar\.gz".into()]),
        "macos" => return Err("llama.cpp has no ready build for Intel Macs. Install it with Homebrew, then try again".into()),
        other => return Err(format!("llama.cpp has no ready build for {other}").into()),
    };
    Ok(match backend {
        // CUDA 13 needs at least an RTX 20 or GTX 16 card.
        "CUDA" => {
            let version = if old_nvidia && cpu == "x64" { "12" } else { "13" };
            let rest = format!(r"-bin-{system}-cuda-{version}\.\d+-{cpu}{end}");
            vec![format!(r"llama-b\d+{rest}"), format!(r"cudart-llama(-b\d+)?{rest}")]
        }
        "CPU" if system == "win" => vec![format!(r"llama-b\d+-bin-win-cpu-{cpu}{end}")],
        "CPU" => vec![format!(r"llama-b\d+-bin-ubuntu-{cpu}{end}")],
        // Vulkan needs no extra drivers.
        _ => vec![format!(r"llama-b\d+-bin-{system}-vulkan-{cpu}{end}")],
    })
}

/// Does the whole name match?
fn matches(name: &str, pattern: &str) -> bool {
    regex::Regex::new(&format!("^{pattern}$")).is_ok_and(|r| r.is_match(name))
}

/// Finds the engine on GitHub. NVIDIA cards need a second file.
pub fn engine_files(http: &Http, p: &Profile) -> Res<Vec<Asset>> {
    let backend = p.gpu.as_ref().map_or("CPU", |g| g.backend.as_str());
    let old = p.gpu.as_ref().and_then(|g| llmfit_core::hardware::gpu_compute_capability(&g.name)).is_some_and(|c| c < (7, 5));
    let names = engine_names(std::env::consts::OS, std::env::consts::ARCH, backend, old)?;
    // The newest release may be incomplete, so take the newest complete one.
    let releases = http.json("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=15")?;
    for r in releases.as_array().into_iter().flatten() {
        let build = r["tag_name"].as_str().unwrap_or("");
        let assets = assets(r, build);
        let found: Vec<Asset> = names.iter().filter_map(|n| assets.iter().find(|a| matches(&a.name, n)).cloned()).collect();
        if found.len() == names.len() && !build.contains(['/', '\\', '.']) {
            return Ok(found);
        }
    }
    Err("no ready llama.cpp build found for this computer. Install llama.cpp and pass --engine".into())
}

/// The files of a release that have a checksum.
fn assets(release: &serde_json::Value, build: &str) -> Vec<Asset> {
    release["assets"].as_array().into_iter().flatten().filter_map(|a| {
        Some(Asset {
            name: a["name"].as_str()?.into(),
            url: a["browser_download_url"].as_str()?.into(),
            bytes: a["size"].as_u64()?,
            sha256: a["digest"].as_str()?.strip_prefix("sha256:")?.into(),
            build: build.into(),
        })
    }).collect()
}

/// The image engine for this system. Vulkan runs on every card and is much smaller.
fn painter_name(os: &str, cpu: &str, card: bool) -> Option<&'static str> {
    Some(match (os, cpu, card) {
        ("windows", "x86_64", true) => r"sd-.*-bin-win-vulkan-x64\.zip",
        ("windows", "x86_64", false) => r"sd-.*-bin-win-cpu-x64\.zip",
        ("linux", "x86_64", true) => r"sd-.*-bin-Linux-.*-x86_64-vulkan\.zip",
        ("linux", "x86_64", false) => r"sd-.*-bin-Linux-Ubuntu-[\d.]+-x86_64\.zip",
        ("macos", "aarch64", _) => r"sd-.*-bin-Darwin-.*-arm64\.zip",
        _ => return None,
    })
}

/// Finds the image engine on GitHub.
pub fn painter_files(http: &Http, p: &Profile) -> Res<Vec<Asset>> {
    let name = painter_name(std::env::consts::OS, std::env::consts::ARCH, p.gpu.is_some())
        .ok_or("there is no ready engine for images on this system")?;
    let r = http.json(&format!("https://api.github.com/repos/leejet/stable-diffusion.cpp/releases/tags/{PAINTER_BUILD}"))?;
    let found = assets(&r, &format!("sd-{PAINTER_BUILD}")).into_iter().find(|a| matches(&a.name, name));
    Ok(vec![found.ok_or("the engine for images is no longer on GitHub. Look for a newer version of MyAI.")?])
}

/// Installs the image engine.
pub fn install_painter(http: &Http, folder: &Path, files: &[Asset]) -> Res<PathBuf> {
    install(http, folder, files, PAINTER)
}

/// Installs the chat and speech engine.
pub fn install_engine(http: &Http, folder: &Path, files: &[Asset]) -> Res<PathBuf> {
    install(http, folder, files, SERVER)
}

/// Downloads and unpacks an engine into engine/<build>.
fn install(http: &Http, folder: &Path, files: &[Asset], name: &str) -> Res<PathBuf> {
    let build = &files.first().ok_or("nothing to install")?.build;
    let base = folder.join("engine");
    let (archives, fresh, done) = (base.join("download"), base.join(format!("{build}.new")), base.join(build));
    // Unpack beside, then rename, so it is never half done.
    let _ = std::fs::remove_dir_all(&fresh);
    std::fs::create_dir_all(&fresh)?;
    for a in files {
        let path = archives.join(&a.name);
        http.download(&a.url, &path, a.bytes, &a.sha256)?;
        // Use the tar of Windows: it reads zip files.
        let tar = match std::env::var("SystemRoot") {
            Ok(root) if cfg!(windows) => format!("{root}\\System32\\tar.exe"),
            _ => "tar".into(),
        };
        if !quiet(&mut Command::new(tar)).arg("-xf").arg(&path).arg("-C").arg(&fresh).status()?.success() {
            return Err(format!("could not unpack {}", a.name).into());
        }
        std::fs::remove_file(&path)?;
    }
    // The engine needs its library files beside it.
    let server = find(folder, Some(&fresh), name).ok_or_else(|| format!("the download holds no {name}"))?;
    let home = server.parent().ok_or("bad engine folder")?.to_path_buf();
    gather(&fresh, &home)?;
    std::fs::rename(&fresh, &done)?;
    find(folder, Some(&done), name).ok_or_else(|| "engine setup failed".into())
}

/// Moves all files up into one folder.
fn gather(from: &Path, to: &Path) -> Res<()> {
    for e in std::fs::read_dir(from)?.flatten() {
        let path = e.path();
        if path.is_dir() {
            if path != to {
                gather(&path, to)?;
            }
        } else if from != to {
            let target = to.join(e.file_name());
            if !target.exists() {
                std::fs::rename(&path, target)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// Names as they are in the release MyAI uses.
    #[test]
    fn every_system_gets_the_right_image_engine() {
        let all = [
            "cudart-sd-bin-win-cu12-x64.zip", "sd-master-400a530-bin-Darwin-macOS-26.7.3-arm64.zip",
            "sd-master-400a530-bin-Linux-Ubuntu-24.04-x86_64-cuda12.zip", "sd-master-400a530-bin-Linux-Ubuntu-24.04-x86_64-vulkan.zip",
            "sd-master-400a530-bin-Linux-Ubuntu-24.04-x86_64.zip", "sd-master-400a530-bin-win-cpu-x64.zip",
            "sd-master-400a530-bin-win-cuda12-x64.zip", "sd-master-400a530-bin-win-vulkan-x64.zip",
        ];
        let pick = |os, cpu, card| all.iter().filter(|a| painter_name(os, cpu, card).is_some_and(|n| matches(a, n))).copied().collect::<Vec<_>>();
        assert_eq!(pick("windows", "x86_64", true), ["sd-master-400a530-bin-win-vulkan-x64.zip"]);
        assert_eq!(pick("windows", "x86_64", false), ["sd-master-400a530-bin-win-cpu-x64.zip"]);
        assert_eq!(pick("linux", "x86_64", true), ["sd-master-400a530-bin-Linux-Ubuntu-24.04-x86_64-vulkan.zip"]);
        assert_eq!(pick("linux", "x86_64", false), ["sd-master-400a530-bin-Linux-Ubuntu-24.04-x86_64.zip"]);
        assert_eq!(pick("macos", "aarch64", true), ["sd-master-400a530-bin-Darwin-macOS-26.7.3-arm64.zip"]);
        assert!(pick("windows", "aarch64", true).is_empty());
    }

    use super::*;

    #[test]
    fn every_system_gets_the_right_engine() {
        let all = [
            "cudart-llama-b13810-bin-ubuntu-cuda-12.8-x64.tar.gz", "cudart-llama-b13810-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-bin-win-cuda-12.4-x64.zip", "cudart-llama-bin-win-cuda-13.5-arm64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip", "llama-b13810-bin-macos-arm64.tar.gz",
            "llama-b13810-bin-ubuntu-arm64.tar.gz", "llama-b13810-bin-ubuntu-cuda-12.8-x64.tar.gz",
            "llama-b13810-bin-ubuntu-cuda-13.5-x64.tar.gz", "llama-b13810-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b13810-bin-ubuntu-x64.tar.gz", "llama-b13810-bin-win-cpu-x64.zip",
            "llama-b13810-bin-win-cuda-12.4-x64.zip", "llama-b13810-bin-win-cuda-13.5-x64.zip",
            "llama-b13810-bin-win-vulkan-x64.zip",
        ];
        let pick = |os, cpu, backend, old| -> Vec<&str> {
            let names = engine_names(os, cpu, backend, old).unwrap();
            names.iter().flat_map(|n| all.iter().filter(|a| matches(a, n)).copied().collect::<Vec<_>>()).collect()
        };
        assert_eq!(pick("windows", "x86_64", "CUDA", false), [all[13], all[4]]);
        assert_eq!(pick("windows", "x86_64", "CUDA", true), [all[12], all[2]]);
        assert_eq!(pick("linux", "x86_64", "CUDA", false), [all[8], all[1]]);
        assert_eq!(pick("windows", "x86_64", "Vulkan", false), [all[14]]);
        assert_eq!(pick("linux", "x86_64", "oneAPI", false), [all[9]]);
        assert_eq!(pick("windows", "x86_64", "CPU", false), [all[11]]);
        assert_eq!(pick("linux", "x86_64", "CPU", false), [all[10]]);
        assert_eq!(pick("linux", "aarch64", "CPU", false), [all[6]]);
        assert_eq!(pick("macos", "aarch64", "Metal", false), [all[5]]);
        assert!(engine_names("macos", "x86_64", "CPU", false).is_err());
    }

    #[test]
    fn deleting_a_version_keeps_the_others() {
        let folder = std::env::temp_dir().join(format!("myai-delete-{}", std::process::id()));
        let file = |q: &str| File {
            quant: q.into(), bits: 4, bytes: 3,
            parts: vec![Part { path: format!("x/{q}.gguf"), bytes: 3, sha256: String::new() }],
        };
        let mut m = fit::tests::model(1.0, 4);
        (m.id, m.files) = ("a/b".into(), vec![file("Q4"), file("Q8")]);
        let dir = folders_of(&folder, &m.id)[0].clone();
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["Q4.gguf", "Q8.gguf", "mmproj-F16.gguf"] {
            std::fs::write(dir.join(n), "abc").unwrap();
        }
        assert_eq!(frees(&folder, &m, &m.files[0]), 3);
        delete(&folder, &m, &m.files[0]).unwrap();
        assert!(!dir.join("Q4.gguf").exists() && dir.join("Q8.gguf").exists() && picture_file(&folder, "a/b").is_some());
        assert_eq!(frees(&folder, &m, &m.files[1]), 6);
        delete(&folder, &m, &m.files[1]).unwrap();
        assert!(!dir.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn models_are_found_in_every_folder_used() {
        let home = std::env::temp_dir().join(format!("myai-places-{}", std::process::id()));
        let (old, new) = (home.join("models").join("a--b"), home.join("Other place"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("m.gguf"), "abc").unwrap();
        assert!(settings::undecided(&home) && settings::set_model_folder(&home, "models").is_err());
        settings::set_model_folder(&home, &new.to_string_lossy()).unwrap();
        settings::set(&home, "chats", "x".into()).unwrap();
        assert!(!settings::undecided(&home));
        assert_eq!(settings::model_folders(&home), [new.clone(), home.join("models")]);
        // What is there stays there; what is missing goes to the new place.
        assert_eq!(local(&home, "a/b", "m.gguf").unwrap(), old.join("m.gguf"));
        assert_eq!(local(&home, "a/b", "n.gguf").unwrap(), new.join("a--b").join("n.gguf"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn repo_paths_cannot_leave_the_models_folder() {
        let at = |p| local(Path::new("d"), "a/b", p);
        let right = std::path::absolute("d").unwrap().join("models").join("a--b").join("m.gguf");
        assert_eq!(at("Q4/m.gguf").unwrap(), right);
        assert_eq!(at("../../m.gguf").unwrap(), right);
        assert!(at("..").is_err() && at("x/C:\\m.gguf").is_err() && at("x/").is_err());
    }
}
