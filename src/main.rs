//! MyAI finds the AI models a computer can run, and runs them.
//!
//! This file holds the terminal commands. `myai app` opens the page in the browser. Read the rest in this
//! order:
//!
//! - hw.rs looks at the computer.
//! - catalogue.rs collects the models, gguf.rs reads their files.
//! - fit.rs estimates memory and speed.
//! - team.rs and together.rs choose models.
//! - run.rs downloads and starts them. create.rs and tasks.rs make images, audio and video.
//! - app.rs answers the page, app.html. window.rs shows it in a window.
//! - chats.rs, memory.rs, projects.rs, skills.rs and files.rs keep what the user writes.
//! - tablet.rs lets a tablet in.

use myai::{app, catalogue, fit, http, hw, run, team};
use catalogue::Catalogue;
use clap::{Args, Parser, Subcommand};
use app::place;
use fit::{Row, Rules};
use http::Res;
use hw::{Gpu, Profile};
use std::path::{Path, PathBuf};

/// Finds the best AI model a computer can run.
// The `///` lines from here to the end of `Command` are shown to the user by `myai --help`.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Model catalogue file
    #[arg(long, global = true, default_value = "catalogue.json")]
    catalogue: PathBuf,
    #[command(flatten)]
    machine: Machine,
    /// Conversation length to plan for, in tokens
    #[arg(long, global = true, default_value_t = 8192)]
    context: u64,
    /// Hide models slower than this many tokens per second
    #[arg(long, global = true, default_value_t = 8.0)]
    min_speed: f64,
    /// Hide versions compressed below this many bits
    #[arg(long, global = true, default_value_t = 4)]
    min_bits: u64,
}

/// Describe another computer instead of reading this one.
#[derive(Args)]
struct Machine {
    /// Use a saved profile file
    #[arg(long, global = true, conflicts_with_all = ["gpu", "no_gpu", "ram"])]
    profile: Option<PathBuf>,
    /// GPU name, e.g. "RTX 4090" or "Apple M4 Max"
    #[arg(long, global = true, conflicts_with = "no_gpu")]
    gpu: Option<String>,
    /// GPU memory in GB (not needed for Apple chips)
    #[arg(long, global = true, requires = "gpu")]
    vram: Option<f64>,
    /// GPU memory speed in GB/s, if the GPU is not recognised
    #[arg(long, global = true, requires = "gpu")]
    gpu_bandwidth: Option<f64>,
    /// Plan for the CPU only
    #[arg(long, global = true)]
    no_gpu: bool,
    /// System memory in GB
    #[arg(long, global = true)]
    ram: Option<f64>,
    /// System memory speed in GB/s
    #[arg(long, global = true)]
    ram_bandwidth: Option<f64>,
}

// The commands. The /// lines are also the help text.
#[derive(Subcommand)]
enum Command {
    /// For the installer: where the installed program keeps its data
    #[command(hide = true)]
    DataFolder {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        to: PathBuf,
        /// A file for the reason if it does not work
        #[arg(long)]
        say: PathBuf,
    },
    /// Show what this computer offers
    Scan {
        /// Save the profile to a file you can edit
        #[arg(long)]
        save: Option<PathBuf>,
    },
    /// Name the best model, then list the rest, fastest first
    Recommend {
        #[arg(short = 'n', long, default_value_t = 20)]
        limit: usize,
        /// Leave out models with safety refusals removed
        #[arg(long)]
        no_abliterated: bool,
        /// Only these licences, e.g. apache-2.0,mit
        #[arg(long, value_delimiter = ',')]
        licence: Vec<String>,
        /// Only models for this: general, coding, reasoning, maths, writing, agents, medical, images, video, audio
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Open the app in the browser: choose a model that runs here and chat with it
    #[command(visible_alias = "table")]
    App {
        /// Don't open the browser
        #[arg(long)]
        no_browser: bool,
        /// Folder of a llama.cpp you already have
        #[arg(long)]
        engine: Option<PathBuf>,
        /// This computer's address for tablets, if the wrong one is offered
        #[arg(long)]
        address: Option<std::net::IpAddr>,
    },
    /// Download a model and chat with it in the browser
    Run {
        /// Part of a model's name. Leave out for the best model
        model: Option<String>,
        /// A certain version, e.g. Q4_K_M
        #[arg(long)]
        quant: Option<String>,
        /// Download without asking
        #[arg(long)]
        yes: bool,
        /// Skip the extra file for reading images
        #[arg(long)]
        no_images: bool,
        /// Don't open the browser
        #[arg(long)]
        no_browser: bool,
        /// Folder of a llama.cpp you already have
        #[arg(long)]
        engine: Option<PathBuf>,
    },
    /// Say why a model is or isn't recommended
    Explain { model: String },
    /// Rebuild the model catalogue from Hugging Face
    Build {
        /// Most-downloaded models to read
        #[arg(long, default_value_t = 1000)]
        limit: usize,
        /// Extra abliterated models to read
        #[arg(long, default_value_t = 300)]
        abliterated: usize,
        /// Only read the hand-picked models again and keep the rest of the list
        #[arg(long)]
        add: bool,
    },
}

// Builds the computer to plan for: this one, a saved one, or a described one.
impl Machine {
    /// Another computer than this one.
    fn described(&self) -> bool {
        self.profile.is_some() || self.gpu.is_some() || self.ram.is_some() || self.ram_bandwidth.is_some()
    }

    /// The computer to plan for, from a file or from the options.
    fn profile(&self) -> Res<Profile> {
        if let Some(path) = &self.profile {
            return Ok(serde_json::from_slice(&std::fs::read(path)?)?);
        }
        let mut p = hw::probe();
        if let Some(ram) = self.ram {
            p.cpu = "described computer".into();
            p.ram_total = ram;
            p.ram_free = ram * 0.75;
            p.ram_bandwidth = 40.0;
            p.disk_free = f64::INFINITY;
            p.gpu = None;
            p.notes = vec!["Assuming 75% of RAM is free".into()];
            if self.ram_bandwidth.is_none() {
                p.notes.push("Assuming RAM speed of 40 GB/s; set --ram-bandwidth if you know it".into());
            }
        }
        if let Some(b) = self.ram_bandwidth {
            p.ram_bandwidth = b;
        }
        if self.no_gpu {
            p.gpu = None;
        }
        if let Some(name) = &self.gpu {
            p.gpu = Some(self.described_gpu(name, &p)?);
            if self.gpu_bandwidth.is_none() && hw::gpu_speed(name).is_none() {
                p.notes.push("GPU speed unknown, assuming a slow 100 GB/s; set --gpu-bandwidth".into());
            }
            p.notes.push("Assuming 92% of a separate GPU's memory is free".into());
        }
        Ok(p)
    }

    // Only the name is known: the table gives its speed, the maker its engine.
    fn described_gpu(&self, name: &str, p: &Profile) -> Res<Gpu> {
        let lower = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let unified = has(&["apple"]);
        let bandwidth = self
            .gpu_bandwidth
            .or_else(|| hw::gpu_speed(name))
            .or_else(|| hw::separate(name).then_some(hw::SLOW_GPU))
            .ok_or_else(|| format!("\"{name}\" is not in the GPU list; add --gpu-bandwidth"))?;
        let (total, free) = if unified {
            // macOS gives graphics two thirds to three quarters.
            (p.ram_total, p.ram_free.min(p.ram_total * 0.67))
        } else {
            let v = self.vram.ok_or("add --vram, the GPU's memory in GB")?;
            (v, v * 0.92)
        };
        let backend = match () {
            _ if unified => "Metal",
            _ if has(&["radeon", "amd", "rx "]) => "Vulkan",
            _ if has(&["arc", "intel"]) => "oneAPI",
            _ => "CUDA",
        };
        Ok(Gpu {
            name: name.into(),
            backend: backend.into(),
            vram_total: total,
            vram_free: free,
            bandwidth,
            unified,
        })
    }
}

// Prints a computer.
fn show(p: &Profile) {
    println!("CPU   {} ({} threads)", p.cpu, p.cores);
    println!("RAM   {:.1} GB, {:.1} free, {:.0} GB/s", p.ram_total, p.ram_free, p.ram_bandwidth);
    match &p.gpu {
        Some(g) => println!(
            "GPU   {} via {}, {:.1} GB{}, {:.1} free, {:.0} GB/s",
            g.name, g.backend, g.vram_total, if g.unified { " shared" } else { "" }, g.vram_free, g.bandwidth
        ),
        None => println!("GPU   none used"),
    }
    if p.disk_free.is_finite() {
        println!("Disk  {:.0} GB free", p.disk_free);
    }
    p.notes.iter().for_each(|n| println!("Note  {n}"));
}

// Scores in one line: "GPQA 60, MMLU-Pro 71".
fn score(m: &catalogue::Model) -> String {
    if m.scores.is_empty() {
        return "not tested".into();
    }
    m.scores.iter().map(|(k, v)| format!("{k} {v:.0}")).collect::<Vec<_>>().join(", ")
}

// Prints one model, with warnings.
fn print_row(r: &Row, min_speed: f64) {
    let [lo, _, hi] = r.plan.speed;
    let mut flags = vec![];
    if lo < min_speed {
        flags.push("may run slower");
    }
    if r.model.abliterated {
        flags.push("Abliterated: safety refusals removed");
    } else if r.model.uncensored {
        flags.push("Uncensored");
    }
    if r.model.gated {
        flags.push("needs publisher approval");
    }
    println!(
        "{:>4.0}-{:<4.0} {:>5.1} GB {:>3}K {:<8} {:<11} {}  [{}] {}",
        lo, hi, r.plan.memory, r.plan.context / 1024, place(r.plan.place), r.quant, r.model.id,
        score(r.model), flags.join("; ")
    );
}

// Runs the command. Problems become one clear line.
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

// One branch per command.
fn run() -> Res<()> {
    let cli = Cli::parse();
    let mut rules = Rules { context: cli.context, min_speed: cli.min_speed, min_bits: cli.min_bits, speeds: vec![], used: vec![] };
    // Models, engine and speeds are beside the catalogue.
    let folder = cli.catalogue.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let load = || -> Res<Catalogue> {
        let bytes = std::fs::read(&cli.catalogue)
            .map_err(|e| format!("{}: {e}. Run `myai build` first", cli.catalogue.display()))?;
        Ok(serde_json::from_slice(&bytes)?)
    };
    match &cli.command {
        Command::DataFolder { from, to, say } => {
            let program = std::env::current_exe()?;
            let done = myai::home::settle(program.parent().ok_or("the program has no folder")?, &from, &to);
            if let Err(e) = &done {
                std::fs::write(say, format!("\u{feff}{e}"))?;
            }
            done?;
        }
        Command::Scan { save } => {
            let p = cli.machine.profile()?;
            show(&p);
            if let Some(path) = save {
                std::fs::write(path, serde_json::to_string_pretty(&p)?)?;
            }
        }
        Command::Recommend { limit, no_abliterated, licence, task, json } => {
            let mut c = load()?;
            // Before filtering: every measured model helps.
            let p = cli.machine.profile()?;
            rules.speeds = run::speeds(folder, &p, &c, cli.context);
            rules.used = run::used(folder, &p);
            c.models.retain(|m| {
                !(*no_abliterated && m.abliterated) && (licence.is_empty() || licence.contains(&m.licence))
            });
            // The basic model may not fit the task, so check all.
            let mut wants = vec![];
            let all = fit::recommend(&p, &c, &rules);
            if let Some(t) = task {
                let t = catalogue::TASKS.iter().find(|x| x.eq_ignore_ascii_case(t));
                let t = t.ok_or_else(|| format!("choose a task from: {}", catalogue::TASKS.join(", ").to_lowercase()))?;
                wants.push(*t);
            }
            let pick = team::pick(&p, &c, &all, &rules, &wants, |m| m.vision_bytes);
            let best = pick.first().and_then(|x| all.iter().find(|r| r.model.id == x.members[0].id));
            let fits = |r: &&Row| wants.iter().all(|t| r.model.tasks.iter().any(|x| x == t));
            let rows: Vec<&Row> = all.iter().filter(fits).collect();
            if *json {
                let top: Vec<_> = rows.iter().take(*limit).collect();
                println!("{}", serde_json::to_string(&serde_json::json!({
                    "machine": p, "best": best, "options": pick, "models": top, "total": rows.len()
                }))?);
                return Ok(());
            }
            show(&p);
            if pick.is_empty() {
                println!("\nNothing in the catalogue runs well enough on this computer.");
                return Ok(());
            }
            for x in &pick {
                let name = match x.kind {
                    team::Kind::Accurate => "MOST ACCURATE",
                    team::Kind::Faster => "FASTER",
                    team::Kind::Second => "ALSO GOOD",
                };
                let about = if x.tested { "" } else { "about " };
                println!("\n{name}: accuracy {about}{:.0} of 100, about {:.0} tokens/s", x.accuracy, x.speed);
                for m in &x.members {
                    println!("{:>5.0} tokens/s  {:>5.1} GB  {} {}  for {}", m.plan.speed[1], m.plan.memory, m.id, m.quant, m.jobs());
                }
            }
            println!("\nFASTEST FIRST ({} of {} that run here)", rows.len().min(*limit), rows.len());
            println!("tokens/s  memory  ctx  runs on  version     model");
            rows.iter().take(*limit).for_each(|r| print_row(r, rules.min_speed));
        }
        Command::App { no_browser, engine, address } => {
            if cli.machine.described() {
                return Err("`app` works on this computer only; use `recommend` for others".into());
            }
            let mut app = app::App::new(folder.into(), cli.machine.profile()?, load()?, rules);
            (app.engine, app.address) = (engine.clone(), *address);
            app::serve(app, !no_browser)?;
        }
        Command::Run { model, quant, yes, no_images, no_browser, engine } => {
            if cli.machine.described() {
                return Err("`run` works on this computer only; use `recommend` for others".into());
            }
            let mut c = load()?;
            if *no_images {
                c.models.iter_mut().for_each(|m| m.vision_bytes = 0);
            }
            let p = cli.machine.profile()?;
            rules.speeds = run::speeds(folder, &p, &c, cli.context);
            let rows = fit::recommend(&p, &c, &rules);
            let (m, f, plan) = match (model, quant) {
                (None, None) => {
                    let b = fit::best(&rows, &rules).ok_or("nothing in the catalogue runs well enough here")?;
                    let (f, plan) = fit::choose(&p, b.model, &rules)?;
                    (b.model, f, plan)
                }
                (None, Some(_)) => return Err("name a model as well as a version".into()),
                (Some(name), _) => {
                    let want = name.to_lowercase();
                    let hits: Vec<_> = c.models.iter().filter(|m| m.id.to_lowercase().contains(&want)).collect();
                    // An exact name first, then the most downloaded match.
                    let m = hits.iter().find(|m| m.id.to_lowercase() == want).or(hits.first());
                    let m = *m.ok_or_else(|| format!("\"{name}\" is not in the catalogue"))?;
                    let (f, plan) = match quant {
                        None => fit::choose(&p, m, &rules).map_err(|e| format!("{}: {e}", m.id))?,
                        Some(q) => {
                            let f = m.files.iter().find(|f| f.quant.eq_ignore_ascii_case(q));
                            let f = f.ok_or_else(|| format!("{} has no version {q}", m.id))?;
                            (f, fit::estimate(&p, m, f, &rules)?)
                        }
                    };
                    (m, f, plan)
                }
            };
            println!("{} ({}, {})", m.id, f.quant, score(m));
            if m.abliterated {
                println!("Abliterated: safety refusals removed");
            }
            println!("Needs {:.1} GB of memory, about {:.0} tokens/s on {}", plan.memory, plan.speed[1], place(plan.place));
            let o = run::Options { yes: *yes, images: !no_images, open: !no_browser, engine: engine.clone() };
            match run::run(folder, &p, m, f, &plan, &o) {
                Ok(true) => println!("Stopped."),
                Ok(false) => println!("Nothing downloaded."),
                Err(e) => {
                    let others: Vec<Row> = rows.into_iter().filter(|r| r.model.id != m.id).collect();
                    if let Some(b) = fit::best(&others, &rules) {
                        eprintln!("Another model to try: myai run {}", b.model.id);
                    }
                    return Err(e);
                }
            }
        }
        Command::Explain { model } => {
            let c = load()?;
            let p = cli.machine.profile()?;
            rules.speeds = run::speeds(folder, &p, &c, cli.context);
            let want = model.to_lowercase();
            let hits: Vec<_> = c.models.iter().filter(|m| m.id.to_lowercase().contains(&want)).collect();
            if hits.is_empty() {
                return Err(format!("\"{model}\" is not in the catalogue").into());
            }
            for m in hits.iter().take(5) {
                println!("\n{} ({:.1}B parameters, {})", m.id, m.params as f64 / 1e9, m.licence);
                if let Some(o) = &m.original {
                    println!("  {} {o}", if m.repack { "Same weights as" } else { "Edited from" });
                }
                println!("  Scores: {}", score(m));
                match fit::choose(&p, m, &rules) {
                    Ok((f, _)) => println!("  Recommended version: {}", f.quant),
                    Err(why) => println!("  Not recommended: {why}"),
                }
                for f in &m.files {
                    let size = f.bytes as f64 / hw::GIB;
                    match fit::estimate(&p, m, f, &rules) {
                        Ok(x) => println!(
                            "  {:<12} {size:>6.1} GB file  {:>6.1} GB memory  {:<8} about {:.0} tokens/s",
                            f.quant, x.memory, place(x.place), x.speed[1]
                        ),
                        Err(e) => println!("  {:<12} {size:>6.1} GB file  too large: {e}", f.quant),
                    }
                }
            }
            if hits.len() > 5 {
                println!("\n{} more match; use a longer name", hits.len() - 5);
            }
        }
        Command::Build { limit, abliterated, add } => {
            // Unchanged models are reused.
            let c = catalogue::build(*limit, *abliterated, *add, load().unwrap_or_default())?;
            // Write beside, then swap, so a failure keeps the old file.
            let tmp = cli.catalogue.with_extension("tmp");
            std::fs::write(&tmp, serde_json::to_vec(&c)?)?;
            std::fs::rename(&tmp, &cli.catalogue)?;
            println!("{} models written to {}", c.models.len(), cli.catalogue.display());
        }
    }
    Ok(())
}
