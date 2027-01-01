//! Makes images, videos and speech.
//!
//! data/create.json lists the models, the best last. `rate` says how well one fits, `best` picks one.
//!
//! stable-diffusion.cpp makes images and videos. llama.cpp makes speech. Finished files go to "created".

use crate::chats;
use crate::http::Res;
use crate::hw::Profile;
use crate::run::{self, Server};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// A model that makes something.
#[derive(Clone, Debug, Deserialize)]
pub struct Maker {
    pub id: String,
    pub name: String,
    /// "image", "video" or "speech".
    pub kind: String,
    pub licence: String,
    /// What it is good for, and its quality. Says so if untested.
    pub good: String,
    pub quality: String,
    /// The publisher's settings: steps, how closely to follow the words, and the step plan.
    steps: u32,
    cfg: f64,
    shift: Option<f64>,
    /// Steps for the first of two models.
    #[serde(default)]
    high_steps: u32,
    #[serde(default)]
    pub fps: u32,
    /// The longest video it can make well.
    #[serde(default)]
    pub seconds: f64,
    /// Time on our test laptop. Empty if not timed.
    #[serde(default)]
    pub tested: String,
    /// Can change a picture it is given.
    #[serde(default)]
    pub edits: bool,
    pub parts: Vec<Piece>,
}

/// One file of a model.
#[derive(Clone, Debug, Deserialize)]
pub struct Piece {
    /// Its job: "diffusion" paints, "llm" and "t5" read the words, "vae" makes the pixels.
    pub part: String,
    pub repo: String,
    pub revision: String,
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

/// All of them.
pub static MAKERS: LazyLock<Vec<Maker>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/create.json")).expect("data/create.json is part of the program"));

/// Graphics memory other programs usually take, in GiB.
const CARD_TAKEN: f64 = 0.8;
/// With less room than this, the card is not worth using.
const CARD_LEAST: f64 = 1.0;

/// How well a model fits, best last.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Suits {
    /// Not enough memory.
    No,
    /// Processor only.
    Slow,
    /// Graphics card and RAM.
    Shared,
    /// All on the graphics card.
    Full,
}

impl Maker {
    /// All files, in GiB.
    pub fn size(&self) -> f64 {
        self.parts.iter().map(|p| p.bytes).sum::<u64>() as f64 / crate::hw::GIB
    }

    /// Its largest file. They load one at a time.
    fn largest(&self) -> f64 {
        self.parts.iter().map(|p| p.bytes).max().unwrap_or(0) as f64 / crate::hw::GIB
    }

    /// Memory for the picture while it is made, in GiB.
    fn work(&self) -> f64 {
        match self.kind.as_str() {
            "video" => 2.0,
            "image" => 1.2,
            _ => 0.6,
        }
    }

    /// Memory to tell people about, in GB: all in all, for full speed, and the smallest usable card.
    pub fn needs(&self) -> (f64, f64, f64) {
        let least = if self.kind == "video" { (self.work() + CARD_LEAST + CARD_TAKEN).ceil() } else { 0.0 };
        ((self.largest() + self.work() + CARD_TAKEN).ceil(), (self.size() + self.work()).ceil(), least)
    }

    /// How it would run with the memory free now.
    pub fn rate(&self, p: &Profile) -> Suits {
        let gpu = p.gpu.as_ref();
        // If the card does not say, count all its memory.
        let card = gpu.map_or(0.0, |g| if g.vram_free.is_finite() { g.vram_free } else { g.vram_total });
        let shared = gpu.is_some_and(|g| g.unified);
        let all = if shared { p.ram_free } else { p.ram_free + card };
        let need = self.size() + self.work();
        if all < need {
            Suits::No
        } else if gpu.is_some() && card >= self.largest() + self.work() {
            Suits::Full
        } else if card >= self.work() + CARD_LEAST && self.kind != "speech" {
            Suits::Shared
        } else if self.kind == "video" {
            // It would take hours.
            Suits::No
        } else {
            Suits::Slow
        }
    }

    /// The engine option for this kind of file.
    fn flag(part: &str) -> &'static str {
        match part {
            "diffusion" => "--diffusion-model",
            "high" => "--high-noise-diffusion-model",
            "llm" => "--llm",
            "t5" => "--t5xxl",
            "vae" => "--vae",
            "mmproj" => "--mmproj",
            _ => "-m",
        }
    }

    /// Files not downloaded yet.
    pub fn missing(&self, home: &Path) -> Vec<&Piece> {
        self.parts.iter().filter(|p| !run::local(home, &p.repo, &p.path).is_ok_and(|x| run::present(&x, p.bytes))).collect()
    }
}

/// The best model that stays on the card, or the smallest that runs.
pub fn best(kind: &str, p: &Profile) -> Option<&'static Maker> {
    let all: Vec<_> = MAKERS.iter().filter(|m| m.kind == kind).collect();
    let full = all.iter().rev().find(|m| m.rate(p) == Suits::Full);
    let fits = all.iter().filter(|m| m.rate(p) > Suits::No).min_by(|a, b| a.size().total_cmp(&b.size()));
    full.or(fits).copied()
}

/// This computer with this much free memory.
pub fn with(p: &Profile, now: (f64, f64)) -> Profile {
    let mut p = p.clone();
    p.ram_free = now.0;
    if let Some(g) = &mut p.gpu {
        g.vram_free = now.1;
    }
    p
}

/// This computer on a usual day, so suggestions do not change all the time.
pub fn usual(p: &Profile) -> Profile {
    with(p, (p.ram_total * 0.65, p.gpu.as_ref().map_or(0.0, |g| g.vram_total - CARD_TAKEN)))
}

/// Missing memory, in GiB.
pub fn short(m: &Maker, p: &Profile) -> f64 {
    let card = p.gpu.as_ref().filter(|g| !g.unified).map_or(0.0, |g| if g.vram_free.is_finite() { g.vram_free } else { g.vram_total });
    (m.size() + m.work() - p.ram_free - card).max(0.1)
}

/// The English voices of Kokoro.
pub const VOICES: [(&str, &str); 8] = [
    ("af_heart", "Heart, American woman"), ("af_bella", "Bella, American woman"), ("am_michael", "Michael, American man"),
    ("am_fenrir", "Fenrir, American man"), ("bf_emma", "Emma, British woman"), ("bf_isabella", "Isabella, British woman"),
    ("bm_george", "George, British man"), ("bm_fable", "Fable, British man"),
];

/// Starts the engine with this model. `card`: speech may use the graphics card.
pub fn launch(home: &Path, engine: &Path, m: &Maker, card: bool, stop: &AtomicBool) -> Res<Server> {
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let mut cmd = Command::new(engine);
    for p in &m.parts {
        cmd.arg(Maker::flag(&p.part)).arg(run::local(home, &p.repo, &p.path)?);
    }
    let log = home.join("create.log");
    if m.kind == "speech" {
        cmd.args(["-np", "1", "--no-ui"]);
        if card {
            cmd.args(["-ngl", "99"]);
        } else {
            cmd.args(["--device", "none", "-ngl", "0", "--no-mmproj-offload"]);
        }
        return Server::open(cmd, port, &log, stop, false, 0, false);
    }
    cmd.args(["--listen-ip", "127.0.0.1", "--listen-port", &port.to_string()]);
    // Weights wait in RAM and visit the card in turn.
    cmd.args(["--offload-to-cpu"]);
    // Work in tiles to save memory. 512 was three times as fast for images; videos need 256 on a 6 GB card.
    let tile = if m.kind == "video" { "256x256" } else { "512x512" };
    cmd.args(["--vae-tiling", "--vae-tile-size", tile, "--vae-tile-overlap", "0.25"]);
    Server::open_plain(cmd, port, &log, stop)
}

/// What a video should avoid. These words come from the makers of Wan, in its training language.
const AVOID: &str = "色调艳丽，过曝，静态，细节模糊不清，字幕，风格，作品，画作，画面，静止，整体发灰，最差质量，低质量，\
    JPEG压缩残留，丑陋的，残缺的，多余的手指，画得不好的手部，画得不好的脸部，畸形的，毁容的，形态畸形的肢体，手指融合，\
    静止不动的画面，杂乱的背景，三条腿，背景人很多，倒着走";

/// What the user asked for.
pub struct Wish<'a> {
    pub text: &'a str,
    pub width: u64,
    pub height: u64,
    pub seconds: f64,
    pub voice: &'a str,
    /// Pictures to change.
    pub pictures: Vec<&'a str>,
}

/// Progress: the step, and rounds done.
#[derive(Clone, Default, Serialize)]
pub struct Progress {
    pub stage: String,
    pub done: u64,
    pub total: u64,
}

/// Makes it. Returns the file and its ending. `tell` gets the progress.
pub fn make(server: &mut Server, m: &Maker, w: &Wish, stop: &AtomicBool, tell: impl Fn(Progress)) -> Res<(Vec<u8>, &'static str)> {
    let agent = run::agent(1800);
    if m.kind == "speech" {
        if !VOICES.iter().any(|v| v.0 == w.voice) {
            return Err("this voice does not exist".into());
        }
        // In pieces, to show progress and stop fast.
        let (all, mut sound) = (pieces(w.text), vec![]);
        for (i, piece) in all.iter().enumerate() {
            if stop.load(Relaxed) {
                return Err("cancelled".into());
            }
            tell(Progress { stage: "speaking".into(), done: i as u64, total: all.len() as u64 });
            let ask = json!({ "input": piece, "voice": w.voice, "response_format": "pcm16" });
            let mut r = agent.post(format!("{}/tts", server.url)).send_json(ask)?;
            sound.extend(r.body_mut().with_config().limit(1 << 30).read_to_vec()?);
        }
        return Ok((wav(&sound), "wav"));
    }
    let job: Value = {
        let video = m.kind == "video";
        let mut ask = json!({
            "prompt": w.text, "width": w.width, "height": w.height, "seed": -1,
            "sample_params": { "sample_method": "euler", "sample_steps": m.steps, "guidance": { "txt_cfg": m.cfg } },
        });
        if let Some(x) = m.shift {
            ask["sample_params"]["flow_shift"] = json!(x);
        }
        if video {
            // The engine makes one picture, then groups of four.
            ask["video_frames"] = json!(((w.seconds * m.fps as f64 / 4.0).round() as u64).max(1) * 4 + 1);
            ask["fps"] = json!(m.fps);
            ask["output_format"] = json!("webm");
            ask["negative_prompt"] = json!(AVOID);
            // Skips steps that change little. Twice as fast in our test.
            ask["cache_mode"] = json!("easycache");
            if m.high_steps > 0 {
                ask["high_noise_sample_params"] = json!({
                    "sample_method": "euler", "sample_steps": m.high_steps, "flow_shift": m.shift, "guidance": { "txt_cfg": m.cfg },
                });
            }
        } else {
            ask["ref_images"] = json!(w.pictures);
        }
        let to = format!("{}/sdcpp/v1/{}", server.url, if video { "vid_gen" } else { "img_gen" });
        agent.post(to).send_json(ask)?.body_mut().read_json()?
    };
    let place = format!("{}/sdcpp/v1/jobs/{}", server.url, job["id"].as_str().ok_or("the engine did not accept this")?);
    loop {
        if stop.load(Relaxed) {
            // The caller closes the engine. That is faster.
            return Err("cancelled".into());
        }
        if !server.alive() {
            return Err("The engine stopped. There may not be enough free memory: close other programs or choose a smaller size.".into());
        }
        let v: Value = match agent.get(&place).call() {
            Ok(mut r) => r.body_mut().with_config().limit(1 << 30).read_json()?,
            // It may be busy. If it quit, the next round sees it.
            Err(_) => {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        match v["status"].as_str() {
            Some("completed") => {
                let r = &v["result"];
                let data = r["images"][0]["b64_json"].as_str().or_else(|| r["b64_json"].as_str()).ok_or("the engine sent no result")?;
                let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
                return Ok((bytes, if m.kind == "video" { "webm" } else { "png" }));
            }
            Some("failed" | "cancelled") => {
                return Err(format!("It could not be made: {}", v["error"]["message"].as_str().unwrap_or("the engine gave no reason")).into());
            }
            _ => {}
        }
        let p = &v["progress"];
        tell(Progress {
            stage: p["stage"].as_str().unwrap_or("").into(),
            done: p["completed"].as_u64().unwrap_or(0),
            total: p["total"].as_u64().unwrap_or(0),
        });
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Cuts a text into pieces of about 400 letters, at the end of sentences.
fn pieces(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for sentence in text.split_inclusive(['.', '!', '?', '\n', ';', ':']) {
        // "3.5" is not the end of a sentence; a space must follow.
        let last = out.last_mut().expect("there is always one");
        if last.len() > 400 && sentence.starts_with(char::is_whitespace) || last.len() > 400 && last.ends_with('\n') {
            out.push(sentence.into());
        } else {
            last.push_str(sentence);
        }
    }
    out.retain(|x| x.chars().any(char::is_alphanumeric));
    out
}

/// Turns samples into a sound file: one channel, 24,000 per second.
fn wav(samples: &[u8]) -> Vec<u8> {
    let n = samples.len() as u32;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + n).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(24_000u32.to_le_bytes());
    out.extend(48_000u32.to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(n.to_le_bytes());
    out.extend(samples);
    out
}

/// The folder for finished files.
pub fn folder(home: &Path) -> Res<PathBuf> {
    Ok(chats::folder(home)?.join("created"))
}

/// A finished file. Refuses names that lead outside the folder.
pub fn file(home: &Path, name: &str) -> Res<PathBuf> {
    let plain = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.');
    if !plain || name.is_empty() || name.len() > 60 || name.contains("..") || name.starts_with('.') {
        return Err("bad file name".into());
    }
    Ok(folder(home)?.join(name))
}

/// Saves a finished file. Returns its name.
pub fn store(home: &Path, kind: &str, ending: &str, bytes: &[u8]) -> Res<String> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let name = format!("{kind}-{:016x}.{ending}", u64::from_le_bytes(random));
    let path = file(home, &name)?;
    std::fs::create_dir_all(path.parent().ok_or("bad folder")?)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)?;
    Ok(name)
}

/// The file type for the browser.
pub fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next() {
        Some("png") => "image/png",
        Some("jpg") => "image/jpeg",
        Some("webm") => "video/webm",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::tests::machine;

    fn pick(kind: &str, vram: f64, ram: f64) -> Option<(&'static str, Suits)> {
        let p = machine(vram, ram);
        best(kind, &p).map(|m| (m.id.as_str(), m.rate(&p)))
    }

    #[test]
    fn the_list_is_complete() {
        for m in MAKERS.iter() {
            assert!(["image", "video", "speech"].contains(&m.kind.as_str()), "{}", m.id);
            assert!(m.parts.iter().all(|p| p.sha256.len() == 64 && p.revision.len() == 40 && p.bytes > 1 << 20), "{}", m.id);
        }
    }

    #[test]
    fn larger_cards_get_larger_models() {
        assert_eq!(pick("image", 4.0, 12.0), Some(("flux2-klein-4b-small", Suits::Full)));
        assert_eq!(pick("video", 6.0, 12.0), Some(("wan2.1-1.3b", Suits::Full)));
        assert_eq!(pick("video", 12.0, 24.0), Some(("wan2.2-5b", Suits::Full)));
        assert_eq!(pick("video", 24.0, 48.0), Some(("wan2.2-14b", Suits::Full)));
        assert_eq!(pick("image", 24.0, 48.0), Some(("flux2-klein-4b", Suits::Full)));
    }

    #[test]
    fn graphics_memory_and_ram_count_together() {
        // Too large for the card alone, but not for both.
        let (m, p) = (MAKERS.iter().find(|m| m.id == "wan2.2-5b").unwrap(), machine(4.0, 16.0));
        assert_eq!(m.rate(&p), Suits::Shared);
        assert_eq!(m.rate(&machine(4.0, 6.0)), Suits::No);
    }

    #[test]
    fn what_people_are_told_matches_what_is_suggested() {
        for m in MAKERS.iter() {
            let (best, all, least) = m.needs();
            // A computer with exactly that runs it, and the card alone is enough for full speed.
            assert_eq!(m.rate(&usual(&machine(best, 64.0))), Suits::Full, "{}", m.id);
            assert!(m.rate(&machine(best, all)) > Suits::No, "{}", m.id);
            assert_eq!(m.rate(&machine(0.0, all - 1.5)), Suits::No, "{}", m.id);
            if least > 0.0 {
                assert!(m.rate(&usual(&machine(least, 99.0))) > Suits::No, "{}", m.id);
                assert_eq!(m.rate(&usual(&machine(least - 1.0, 99.0))), Suits::No, "{}", m.id);
            }
            assert_eq!(m.kind == "video", m.seconds > 0.0, "{}", m.id);
        }
    }

    #[test]
    fn without_a_card_there_are_images_and_speech_but_no_video() {
        let mut p = machine(0.0, 16.0);
        p.gpu = None;
        assert_eq!(best("image", &p).map(|m| m.rate(&p)), Some(Suits::Slow));
        assert_eq!(best("speech", &p).map(|m| m.rate(&p)), Some(Suits::Slow));
        assert!(best("video", &p).is_none());
    }

    #[test]
    fn long_texts_are_read_in_pieces_without_losing_a_word() {
        let text = "It costs 3.50 today. Dr. Smith agrees! ".repeat(60);
        let all = pieces(&text);
        assert!(all.len() > 3 && all.iter().all(|x| x.len() < 500));
        assert_eq!(all.concat(), text);
        assert!(all.iter().all(|x| !x.starts_with("50")));
        assert!(pieces(" \n ").is_empty());
        assert_eq!(wav(&[1, 2, 3, 4]).len(), 48);
    }

    #[test]
    fn file_names_cannot_leave_the_folder() {
        let home = Path::new("home");
        assert!(file(home, "image-00ff.png").is_ok());
        for bad in ["", "../a.png", "a/b.png", "a\\b.png", "c:x.png", "..", ".png", "A.png"] {
            assert!(file(home, bad).is_err(), "{bad}");
        }
    }
}
