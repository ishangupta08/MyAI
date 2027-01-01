//! The app's server: answers the page on this computer.
//!
//! The page calls addresses such as /api/start. `answer` passes each call to a function and sends JSON back.
//!
//! Slow work runs in the background: `start` plans, `work` loads. The page asks /api/state for progress.
//!
//! Requests run side by side. What they share is in `State`, behind a lock.

use crate::chats;
use crate::catalogue::{self, Catalogue, File, Model};
use crate::fit::{self, Place, Rules};
use crate::http::{Http, Res};
use crate::hw::Profile;
use crate::run::{self, Job, Server};
use crate::tablet::{self, Door};
use crate::tasks::{self, At, Task, Tasks};
use crate::team;
use crate::together::{self, Held, Want};
use crate::usage::{self, Usage};
use crate::create::{self, Maker, Suits};
use crate::{hw, memory, projects, settings, skills, update};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The usual port: http://127.0.0.1:8640.
const PORT: u16 = 8640;

/// MYAI_PORT picks another port, to test a copy.
fn port() -> u16 {
    std::env::var("MYAI_PORT").ok().and_then(|x| x.parse().ok()).unwrap_or(PORT)
}

/// Everything the app knows while it runs.
pub struct App {
    pub folder: PathBuf,
    /// This computer at the start. `here` has the memory free now.
    pub profile: Profile,
    latest: Mutex<Profile>,
    pub catalogue: Catalogue,
    pub rules: Rules,
    pub engine: Option<PathBuf>,
    pub http: Http,
    pub state: Mutex<State>,
    /// The voice typing model. Loaded only while someone speaks.
    pub speech: Mutex<Option<Server>>,
    /// The model that made the last image, video or recording.
    maker: Mutex<Option<Ready>>,
    /// Set to stop what is being made.
    halt: AtomicBool,
    /// The queue, and whether someone works on it.
    tasks: Mutex<Tasks>,
    working: AtomicBool,
    /// Open while tablets may connect.
    pub door: Mutex<Option<Door>>,
    pub address: Option<IpAddr>,
    /// Size of the image-reading file, for models that have one.
    pub vision: HashMap<String, u64>,
    /// Model files the user added. Kept in memory until MyAI closes.
    own: Mutex<Vec<&'static Model>>,
    /// Brings the window to the front, if there is one.
    pub front: Option<Box<dyn Fn() + Send + Sync>>,
    /// Answers being written, and when the last one ended.
    answering: AtomicUsize,
    last_use: Mutex<Instant>,
    /// Closes the window and starts this installer. Window program only.
    pub renew: Option<Box<dyn Fn(PathBuf) + Send + Sync>>,
    /// A newer version, if one was found.
    newer: Mutex<Option<update::New>>,
    /// Statistics, if the user agreed to them.
    pub usage: Usage,
}

/// Loaded models, last used first, and the one on its way in.
#[derive(Default)]
pub struct State {
    loaded: Vec<Loaded>,
    /// Loaded, but its speed is still being measured.
    starting: Option<Server>,
    job: Option<Work>,
    error: Option<String>,
    /// The model unloaded while idle. The next message loads it again.
    rest: Option<Running>,
    /// What is being made right now.
    making: Option<Making>,
}

/// A loaded model that makes something.
struct Ready {
    id: String,
    server: Server,
    used: Instant,
}

/// What the page shows while something is being made.
#[derive(Clone, Serialize)]
struct Making {
    kind: String,
    #[serde(flatten)]
    at: create::Progress,
}

/// Minutes before an unused image, video or speech model is unloaded.
const MAKER_REST: u64 = 5;

/// A model in memory, ready to answer.
struct Loaded {
    server: Server,
    run: Running,
    held: Held,
    /// The log file of this engine.
    log: String,
}

impl Loaded {
    /// The same model in the same compressed version?
    fn is(&self, id: &str, quant: &str) -> bool {
        self.run.id == id && self.run.quant == quant
    }
}

/// How a model will be started, and which others stay loaded.
struct Start {
    m: Model,
    plan: fit::Plan,
    images: bool,
    stay: Vec<(String, String)>,
}

/// What the page is told about a loaded model.
#[derive(Clone, Serialize)]
struct Running {
    id: String,
    quant: String,
    speed: f64,
    context: u64,
    /// Can read images now. `sees`: could, with the extra file.
    images: bool,
    sees: bool,
    /// The user ticked "Keep loaded".
    kept: bool,
    /// Memory in GiB: graphics card and RAM.
    gpu: f64,
    ram: f64,
}

/// What is being prepared. Shown in the bar at the top.
#[derive(Clone, Serialize)]
struct Work {
    id: String,
    quant: String,
    phase: &'static str,
    total: u64,
    /// For voice typing, not for chat.
    speech: bool,
}

/// Set when MyAI closes, so a loading model gives up.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Idle minutes before a chat model is unloaded. "rest" in settings.json changes it; 0 is never.
const REST: f64 = 15.0;

/// Counts an answer for as long as it is being written.
struct Answering<'a>(&'a App);

impl<'a> Answering<'a> {
    /// Call this with the state locked, or the model could be unloaded first.
    fn new(app: &'a App) -> Self {
        app.answering.fetch_add(1, Relaxed);
        Answering(app)
    }
}

// Runs when the answer ends, for any reason.
impl Drop for Answering<'_> {
    /// Counts the answer as ended.
    fn drop(&mut self) {
        self.0.used_now();
        self.0.answering.fetch_sub(1, Relaxed);
    }
}

/// The running app. Start it with `open`, end it with `close`.
pub struct Opened {
    app: Arc<App>,
    pub url: String,
}

/// Starts the server. None if MyAI is already running. Each request gets its own thread.
pub fn open(mut app: App) -> Res<Option<Opened>> {
    // Models load without the image file; it is added when needed.
    for m in app.catalogue.models.iter_mut().filter(|m| m.vision_bytes > 0) {
        app.vision.insert(m.id.clone(), std::mem::take(&mut m.vision_bytes));
    }
    // Keep the same address: the browser stores the chat and theme per address.
    let listener = match TcpListener::bind(("127.0.0.1", port())) {
        Ok(l) => l,
        Err(_) if already_open() => return Ok(None),
        Err(_) => TcpListener::bind("127.0.0.1:0")?,
    };
    let port = listener.local_addr()?.port();
    let app = Arc::new(app);
    let shared = app.clone();
    let idle = Arc::downgrade(&app);
    std::thread::spawn(move || {
        while let Some(app) = idle.upgrade() {
            app.rest();
            drop(app);
            std::thread::sleep(Duration::from_secs(20));
        }
    });
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let app = shared.clone();
            std::thread::spawn(move || {
                // A closed tab is not an error.
                let _ = app.answer(stream, port, None);
            });
        }
    });
    if tablet::wanted(&app.folder) {
        match app.let_in(port) {
            Ok(at) => println!("Tablets can connect at http://{at}"),
            Err(e) => println!("{e}"),
        }
    }
    app.usage.opened();
    Ok(Some(Opened { app, url: format!("http://127.0.0.1:{port}") }))
}

impl Opened {
    /// Something is being downloaded or loaded.
    pub fn busy(&self) -> bool {
        let state = self.app.lock();
        state.job.is_some() || state.making.is_some()
    }

    /// Stops downloads and closes all models.
    pub fn close(self) {
        let app = self.app;
        app.http.progress.stop.store(true, Relaxed);
        CLOSING.store(true, Relaxed);
        *app.door() = None;
        *app.speech() = None;
        app.halt.store(true, Relaxed);
        *app.maker() = None;
        // Give a loading model a moment to stop.
        for _ in 0..50 {
            if app.lock().job.is_none() {
                break;
            }
            app.lock().loaded.clear();
            app.lock().starting = None;
            std::thread::sleep(Duration::from_millis(100));
        }
        app.lock().loaded.clear();
        app.lock().starting = None;
    }
}

/// The app in a terminal. Runs until Enter is pressed.
pub fn serve(app: App, browser: bool) -> Res<()> {
    let Some(opened) = open(app)? else {
        println!("Already running at {}", address());
        if browser {
            run::open_browser(&address());
        }
        return Ok(());
    };
    println!("Open {}", opened.url);
    if browser {
        run::open_browser(&opened.url);
    }
    println!("Press Enter to stop.");
    if std::io::stdin().lock().read_line(&mut String::new())? == 0 {
        // No keyboard: run until stopped.
        loop {
            std::thread::park();
        }
    }
    opened.close();
    Ok(())
}

/// The address of the app.
pub fn address() -> String {
    format!("http://127.0.0.1:{}", port())
}

/// Asks a running MyAI to show its window. False if it has none.
pub fn to_front() -> bool {
    let ask = run::agent(3).post(format!("{}/api/front", address())).header("Origin", address()).send_json(json!({}));
    ask.ok().and_then(|mut r| r.body_mut().read_json::<Value>().ok()).is_some_and(|v| v["window"] == true)
}

/// Is it MyAI on this port, or another program?
fn already_open() -> bool {
    let page = run::agent(3).get(format!("{}/api/state", address())).call();
    page.is_ok_and(|r| r.headers().get("X-MyAI").is_some())
}

/// The parts of a web request we use.
struct Request {
    method: String,
    path: String,
    host: String,
    origin: String,
    cookie: String,
    /// The wanted part of a file, such as "bytes=0-99".
    range: String,
    body: Vec<u8>,
}

/// Reads a request. `most` limits the size of its body.
fn read(stream: impl Read, most: impl Fn(&Request) -> usize) -> Res<Request> {
    let mut r = BufReader::new(stream);
    let mut head = r.by_ref().take(64 << 10);
    let mut line = String::new();
    head.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next().ok_or("empty request")?.into(), words.next().ok_or("no path")?.into());
    let mut q = Request { method, path, host: String::new(), origin: String::new(), cookie: String::new(), range: String::new(), body: vec![] };
    let mut length = 0;
    loop {
        let mut line = String::new();
        if head.read_line(&mut line)? == 0 {
            return Err("request cut short".into());
        }
        let Some((name, value)) = line.trim_end().split_once(':') else { break };
        let value = value.trim();
        match name.to_lowercase().as_str() {
            "host" => q.host = value.into(),
            "origin" => q.origin = value.into(),
            "cookie" => q.cookie = value.into(),
            "range" => q.range = value.into(),
            "content-length" => length = value.parse()?,
            _ => {}
        }
    }
    if length > most(&q) {
        return Err("request too large".into());
    }
    q.body = vec![0; length];
    r.read_exact(&mut q.body)?;
    Ok(q)
}

/// Blocks other websites. The Host check stops names pointed at this computer.
fn allowed(q: &Request, port: u16, away: Option<SocketAddr>) -> bool {
    let ours = match away {
        Some(at) => vec![at.to_string()],
        None => vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")],
    };
    ours.contains(&q.host)
        && match q.method.as_str() {
            "GET" => true,
            "POST" => q.origin == format!("http://{}", q.host),
            _ => false,
        }
}

/// Sends a whole reply.
fn send(s: &TcpStream, status: u16, kind: &str, body: &[u8]) -> Res<()> {
    send_with(s, status, kind, "", body)
}

/// The same with extra headers. The page is never stored or shown inside another site.
fn send_with(mut s: &TcpStream, status: u16, kind: &str, more: &str, body: &[u8]) -> Res<()> {
    write!(
        s,
        "HTTP/1.1 {status} \r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-MyAI: 1\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n{more}\r\n",
        body.len()
    )?;
    s.write_all(body)?;
    Ok(s.flush()?)
}

impl App {
    /// An app with nothing loaded yet. `open` starts it.
    pub fn new(folder: PathBuf, profile: Profile, catalogue: Catalogue, rules: Rules) -> App {
        // Skip files that are gone, such as on an unplugged drive.
        let own = run::own_files(&folder).iter().filter_map(|p| catalogue::own(p).ok()).map(|m| &*Box::leak(Box::new(m))).collect();
        App {
            tasks: Mutex::new(Tasks::load(&folder)), working: AtomicBool::new(false),
            own: Mutex::new(own), usage: Usage::new(&folder, &profile), latest: Mutex::new(profile.clone()), folder, profile, catalogue, rules, engine: None, http: Http::new(), state: Default::default(), speech: Default::default(), maker: Default::default(), halt: AtomicBool::new(false),
            door: Default::default(), address: None, vision: Default::default(), front: None, renew: None, newer: Default::default(),
            answering: AtomicUsize::new(0), last_use: Mutex::new(Instant::now()),
        }
    }

    /// Locks the shared state, even if another request crashed.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Unloads idle models to free memory. Models marked "Keep loaded" stay.
    fn rest(&self) {
        if self.lock().making.is_none() {
            let mut maker = self.maker();
            if maker.as_ref().is_some_and(|r| r.used.elapsed() > Duration::from_secs(60 * MAKER_REST)) {
                *maker = None;
            }
        }
        let minutes = settings::read(&self.folder)["rest"].as_f64().unwrap_or(REST);
        let unused = |t: &Mutex<Instant>| t.lock().unwrap_or_else(|e| e.into_inner()).elapsed().as_secs_f64() / 60.0;
        let mut state = self.lock();
        let busy = state.job.is_some() || self.answering.load(Relaxed) > 0;
        if minutes <= 0.0 || busy || state.loaded.is_empty() || state.loaded.iter().any(|l| l.run.kept) || unused(&self.last_use) < minutes {
            return;
        }
        state.rest = Some(state.loaded[0].run.clone());
        let models = std::mem::take(&mut state.loaded);
        drop(state);
        drop(models);
    }

    /// Restarts the idle time.
    fn used_now(&self) {
        *self.last_use.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// Looks for a newer version, once per start.
    fn look_for_update(&self) -> Value {
        let on = update::wanted(&self.folder);
        let mut newer = self.newer.lock().unwrap_or_else(|e| e.into_inner());
        if on && newer.is_none() {
            // No internet, nothing to offer.
            *newer = update::look().ok().flatten();
        }
        let mut found = newer.as_ref().filter(|_| on).map(update::describe);
        if let Some(x) = &mut found {
            x["can"] = json!(x["can"] == true && self.renew.is_some());
        }
        json!({ "on": on, "new": found, "now": env!("CARGO_PKG_VERSION") })
    }

    /// Downloads the new version and starts its installer.
    fn renew(&self) -> Res<Value> {
        let new = self.newer.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("there is no newer version")?;
        let renew = self.renew.as_ref().filter(|_| update::installed()).ok_or("this copy cannot update itself")?;
        if self.lock().job.is_some() {
            return Err("a model is still being prepared. Wait until it is ready, or cancel it.".into());
        }
        renew(update::fetch(&self.folder, &new)?);
        Ok(json!({}))
    }

    /// This computer with the memory free now.
    fn here(&self) -> Profile {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let held: Option<Vec<Held>> = {
            let state = self.lock();
            // While a model loads, nobody can tell whose memory is whose.
            let moving = state.job.as_ref().is_some_and(|j| matches!(j.phase, "loading" | "measuring"));
            (!moving).then(|| state.loaded.iter().map(|l| l.held.clone()).collect())
        };
        if let Some(held) = held {
            *latest = together::refreshed(&self.profile, &held, together::free_now(&self.profile));
        }
        latest.clone()
    }

    /// The voice typing engine, if loaded.
    fn speech(&self) -> MutexGuard<'_, Option<Server>> {
        self.speech.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The image, video or speech model, if loaded.
    fn maker(&self) -> MutexGuard<'_, Option<Ready>> {
        self.maker.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lists the image, video and speech models and how well each fits. `off` holds the kinds switched off.
    fn makers(&self) -> Value {
        let p = create::usual(&self.profile);
        let on = self.tasks().on.clone();
        let need = |m: &Maker| m.missing(&self.folder).iter().map(|x| x.bytes).sum::<u64>();
        let (kinds, off): (serde_json::Map<String, Value>, serde_json::Map<String, Value>) = ["image", "video", "speech"].into_iter().map(|kind| {
            let all: Vec<_> = create::MAKERS.iter().filter(|m| m.kind == kind).map(|m| (m, need(m))).map(|(m, need)| json!({
                "id": m.id, "name": m.name, "good": m.good, "quality": m.quality, "fps": m.fps, "edits": m.edits, "here": need == 0, "need": need, "suits": m.rate(&p),
                "seconds": m.seconds, "tested": m.tested, "needs": m.needs(), "short": create::short(m, &p),
                "size": m.parts.iter().map(|x| x.bytes).sum::<u64>(),
            })).collect();
            (kind.into(), json!({ "best": create::best(kind, &p).map(|m| &m.id), "models": all }))
        }).partition(|(k, _): &(String, Value)| on.contains(k));
        let can: Vec<_> = ["image", "video", "speech"].into_iter().filter(|k| create::best(k, &p).is_some()).collect();
        json!({ "on": on, "can": can, "kinds": kinds, "off": off, "voices": create::VOICES, "card": self.profile.gpu.as_ref().map_or(0.0, |g| g.vram_total) })
    }

    /// Makes something and answers when it is done. If files are missing, it returns the list to agree to.
    fn create(self: &Arc<Self>, body: &Value) -> Res<Value> {
        let kind = text(body, "kind");
        self.wanted(kind)?;
        let m = match text(body, "id") {
            "" => create::best(kind, &create::usual(&self.profile)),
            id => create::MAKERS.iter().find(|m| m.id == id && m.kind == kind),
        };
        let m = m.ok_or("this computer does not have enough memory for that")?;
        let speech = kind == "speech";
        // What is missing? Downloads nothing yet.
        let engine = if speech { run::find_engine(&self.folder, self.engine.as_deref()) } else { run::find_painter(&self.folder) };
        let setup = match (&engine, speech) {
            (Some(_), _) => vec![],
            (None, true) => run::engine_files(&self.http, &self.profile)?,
            (None, false) => run::painter_files(&self.http, &self.profile)?,
        };
        let need = m.missing(&self.folder).iter().map(|x| x.bytes).sum::<u64>() + setup.iter().map(|x| x.bytes).sum::<u64>();
        if need > 0 {
            if need > body["agreed"].as_u64().unwrap_or(0) {
                let from = if speech { "github.com/ggml-org/llama.cpp" } else { "github.com/leejet/stable-diffusion.cpp" };
                let missing = m.missing(&self.folder);
                let files: Vec<_> = missing.iter().map(|x| json!([x.path.rsplit('/').next(), x.bytes, format!("huggingface.co/{}", x.repo)]))
                    .chain(setup.iter().map(|x| json!([x.name, x.bytes, from]))).collect();
                let place = &settings::model_folders(&self.folder)[0];
                return Ok(json!({ "ask": {
                    "need": need, "files": files, "licence": m.licence, "name": m.name, "folder": (!missing.is_empty()).then_some(place),
                    "first": settings::undecided(&self.folder), "free": hw::disk_free(place),
                } }));
            }
            return self.fetch_maker(m, setup, need, body["folder"].as_str());
        }
        // The page only asked whether all is here.
        if body["check"] == true {
            return Ok(json!({}));
        }
        let words = text(body, "text").trim();
        if words.is_empty() {
            return Err("say what to make".into());
        }
        // Multiples of 32, within safe limits.
        let side = |k: &str| (body[k].as_u64().unwrap_or(512) / 32 * 32).clamp(256, 1536);
        let wish = create::Wish {
            text: words, width: side("width"), height: side("height"), seconds: body["seconds"].as_f64().unwrap_or(2.0).clamp(0.5, m.seconds.max(0.5)),
            voice: text(body, "voice"),
            pictures: body["pictures"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).filter(|_| m.edits).collect(),
        };
        // The queue already has its turn.
        if body["turn"] != true {
            self.take_turn(kind)?;
        }
        let result = engine.ok_or("the engine is missing").map_err(Into::into).and_then(|e| self.produce(m, &e, &wish));
        self.lock().making = None;
        if result.is_err() {
            // It may be stuck or half done.
            *self.maker() = None;
        }
        let name = result?;
        self.usage.feature(&format!("make {kind}"));
        Ok(json!({ "file": name, "by": m.name }))
    }

    /// Switches images, videos or speech on or off. Off frees the memory; models, files and tasks stay.
    fn switch(self: &Arc<Self>, body: &Value) -> Res<Value> {
        let kind = text(body, "kind");
        if !["image", "video", "speech"].contains(&kind) {
            return Err("unknown switch".into());
        }
        let mut tasks = self.tasks();
        let mut on = tasks.on.clone();
        on.retain(|x| x != kind);
        if body["on"] == true {
            on.push(kind.into());
        } else {
            if self.lock().making.as_ref().is_some_and(|m| m.kind == kind) {
                return Err("MyAI is making one right now. Stop it or wait for it, then switch this off.".into());
            }
        }
        settings::set(&self.folder, "make", json!(on))?;
        // Old work does not start by itself.
        if body["on"] == true && tasks.list.iter().any(|x| x.at == At::Waiting && x.kind == kind) {
            tasks.paused = true;
        }
        tasks.on = on;
        tasks.save(&self.folder)?;
        drop(tasks);
        if body["on"] != true && self.lock().making.is_none() {
            *self.maker() = None;
        }
        Ok(json!({}))
    }

    /// An error if this kind of work is switched off.
    fn wanted(&self, kind: &str) -> Res<()> {
        if self.tasks().on.iter().any(|x| x == kind) { Ok(()) } else { Err("this is switched off. Switch it on in Settings first.".into()) }
    }

    /// Marks that something is being made. Fails if the computer is busy.
    fn take_turn(&self, kind: &str) -> Res<()> {
        let mut state = self.lock();
        if state.making.is_some() {
            return Err("something is still being made. Wait for it, or stop it.".into());
        }
        if state.job.is_some() {
            return Err("a model is still being prepared".into());
        }
        if kind != "speech" && self.answering.load(Relaxed) > 0 {
            return Err("an answer is still being written. Wait until it is finished.".into());
        }
        state.making = Some(Making { kind: kind.into(), at: create::Progress { stage: "loading".into(), ..Default::default() } });
        self.halt.store(false, Relaxed);
        Ok(())
    }

    /// The queue.
    fn tasks(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Works through the queue in the background. Safe to call twice.
    fn go_on(self: &Arc<Self>) {
        // Keep the list locked here, or a new task could be missed.
        let tasks = self.tasks();
        if tasks.next().is_none() || self.working.swap(true, Relaxed) {
            return;
        }
        drop(tasks);
        let app = self.clone();
        std::thread::spawn(move || {
            loop {
                let task = {
                    let tasks = app.tasks();
                    let Some(x) = tasks.next().filter(|_| !CLOSING.load(Relaxed)) else {
                        app.working.store(false, Relaxed);
                        return;
                    };
                    x.clone()
                };
                // Busy with an answer or a model: wait.
                if app.take_turn(&task.kind).is_err() {
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
                let began = tasks::now();
                {
                    let mut tasks = app.tasks();
                    // It may be off the list by now.
                    match tasks.find(&task.id).filter(|x| x.at == At::Waiting) {
                        Some(x) => (x.at, x.began) = (At::Making, began),
                        None => {
                            drop(tasks);
                            app.lock().making = None;
                            continue;
                        }
                    }
                    let _ = tasks.save(&app.folder);
                }
                let made = app.work_on(&task);
                app.lock().making = None;
                // Closing MyAI is not a failure. It starts again next time.
                if CLOSING.load(Relaxed) {
                    return;
                }
                let mut tasks = app.tasks();
                if let Some(x) = tasks.find(&task.id) {
                    x.took = (tasks::now() - began) / 1000;
                    (x.at, x.now) = (At::Done, false);
                    match made {
                        Ok(file) => x.file = file,
                        Err(e) => (x.at, x.error) = (At::Failed, if app.halt.load(Relaxed) { "Stopped.".into() } else { e.to_string() }),
                    }
                }
                let _ = tasks.save(&app.folder);
            }
        });
    }

    /// Makes one task. Returns the file name.
    fn work_on(self: &Arc<Self>, x: &Task) -> Res<String> {
        use base64::Engine;
        let mut pictures = vec![];
        for name in &x.pictures {
            let bytes = std::fs::read(create::file(&self.folder, name)?).map_err(|_| "the picture to change is no longer in the folder")?;
            pictures.push(format!("data:{};base64,{}", create::mime(name), base64::engine::general_purpose::STANDARD.encode(bytes)));
        }
        let v = self.create(&json!({
            "turn": true, "kind": x.kind, "id": x.model, "text": x.text, "width": x.width, "height": x.height, "seconds": x.seconds,
            "voice": x.voice, "pictures": pictures,
        }))?;
        Ok(v["file"].as_str().ok_or("Its model is not on this computer yet.")?.into())
    }

    /// Adds tasks to the queue.
    fn add_tasks(self: &Arc<Self>, body: &Value) -> Res<Value> {
        use base64::Engine;
        let mut new = vec![];
        for x in body["tasks"].as_array().into_iter().flatten() {
            let kind = text(x, "kind");
            self.wanted(kind)?;
            let m = match text(x, "model") {
                "" => create::best(kind, &create::usual(&self.profile)),
                id => create::MAKERS.iter().find(|m| m.id == id && m.kind == kind),
            };
            let m = m.ok_or("this computer does not have enough memory for that")?;
            let words = text(x, "text").trim();
            if words.is_empty() {
                return Err("say what to make".into());
            }
            let mut pictures = vec![];
            for p in x["pictures"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|_| m.edits).take(4) {
                // A picture made here comes as a name, others as data.
                if let Some((head, data)) = p.split_once(";base64,") {
                    let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
                    pictures.push(create::store(&self.folder, "picture", if head.ends_with("png") { "png" } else { "jpg" }, &bytes)?);
                } else if create::file(&self.folder, p)?.is_file() {
                    pictures.push(p.into());
                }
            }
            new.push(Task {
                kind: kind.into(), model: m.id.clone(), by: m.name.clone(), title: text(x, "title").chars().take(80).collect(), text: words.into(),
                width: x["width"].as_u64().unwrap_or(0), height: x["height"].as_u64().unwrap_or(0), seconds: x["seconds"].as_f64().unwrap_or(0.0),
                voice: text(x, "voice").into(), pictures, project: text(x, "project").into(), chat: text(x, "chat").into(), ..Default::default()
            });
        }
        let mut tasks = self.tasks();
        tasks.add(new, text(body, "start"))?;
        tasks.save(&self.folder)?;
        drop(tasks);
        self.go_on();
        Ok(json!({}))
    }

    /// Handles the queue buttons.
    fn change_tasks(self: &Arc<Self>, body: &Value) -> Res<Value> {
        let id = text(body, "id");
        let mut tasks = self.tasks();
        match text(body, "what") {
            "start" => tasks.paused = false,
            "pause" => tasks.paused = true,
            "stop" if tasks.find(id).is_some_and(|x| x.at == At::Making) => self.halt.store(true, Relaxed),
            "stop" => {}
            what @ ("up" | "down") => tasks.shift(id, what == "up"),
            "again" => {
                let x = tasks.find(id).filter(|x| x.at == At::Failed).ok_or("this is no longer in the list")?;
                (x.at, x.now, x.error) = (At::Waiting, true, String::new());
            }
            "chat" => tasks.move_chat(text(body, "chat"), text(body, "project")),
            "remove" => {
                for name in tasks.remove(id)? {
                    let path = create::file(&self.folder, &name)?;
                    if path.is_file() {
                        std::fs::remove_file(path)?;
                    }
                }
            }
            _ => return Err("unknown button".into()),
        }
        tasks.save(&self.folder)?;
        drop(tasks);
        self.go_on();
        Ok(json!({}))
    }

    /// Downloads an image, video or speech model in the background.
    fn fetch_maker(self: &Arc<Self>, m: &'static Maker, setup: Vec<run::Asset>, need: u64, folder: Option<&str>) -> Res<Value> {
        if let Some(x) = folder {
            settings::set_model_folder(&self.folder, x)?;
        }
        run::check_room(&self.folder, need)?;
        {
            let mut state = self.lock();
            if state.job.is_some() {
                return Err("another model is still being prepared".into());
            }
            state.error = None;
            state.job = Some(Work { id: format!("create/{}", m.name), quant: "?".into(), phase: "downloading", total: need, speech: true });
            self.http.progress.stop.store(false, Relaxed);
            self.http.progress.bytes.store(0, Relaxed);
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let fetch = || -> Res<()> {
                for x in m.missing(&app.folder) {
                    let to = run::local(&app.folder, &x.repo, &x.path)?;
                    app.http.download(&crate::http::file_url(&x.repo, &x.revision, &x.path), &to, x.bytes, &x.sha256)?;
                }
                if !setup.is_empty() {
                    let install = if m.kind == "speech" { run::install_engine } else { run::install_painter };
                    install(&app.http, &app.folder, &setup)?;
                }
                Ok(())
            };
            let result = fetch();
            let cancelled = app.http.progress.stop.load(Relaxed);
            let mut state = app.lock();
            state.job = None;
            state.error = result.err().filter(|_| !cancelled).map(|e| e.to_string());
        });
        Ok(json!({ "downloading": true }))
    }

    /// Frees memory, loads the model if needed, and saves the result.
    fn produce(&self, m: &Maker, engine: &std::path::Path, wish: &create::Wish) -> Res<String> {
        let speech = m.kind == "speech";
        let mut maker = self.maker();
        if maker.as_mut().is_some_and(|r| r.id != m.id || !r.server.alive()) {
            *maker = None;
        }
        if maker.is_none() {
            let now = together::free_now(&self.profile);
            let known = now.1.is_finite();
            if !speech && !(known && m.rate(&create::with(&self.profile, now)) == Suits::Full) {
                // The chat model makes way. The next message loads it again.
                let mut state = self.lock();
                state.rest = state.loaded.first().map(|l| l.run.clone()).or(state.rest.take());
                let models = std::mem::take(&mut state.loaded);
                drop(state);
                drop(models);
                // Windows needs a moment to free the memory.
                std::thread::sleep(Duration::from_millis(500));
                let p = create::with(&self.profile, together::free_now(&self.profile));
                if m.rate(&p) == Suits::No {
                    let short = create::short(m, &p);
                    return Err(format!("{} needs about {short:.1} GB more free memory. Close some programs, then try again.", m.name).into());
                }
            }
            // The chat model stays. Speech uses what is left.
            let card = speech && self.profile.gpu.is_some() && if known { now.1 >= 1.0 } else { self.lock().loaded.is_empty() };
            let server = create::launch(&self.folder, engine, m, card, &self.halt)?;
            *maker = Some(Ready { id: m.id.clone(), server, used: Instant::now() });
        }
        let ready = maker.as_mut().ok_or("the model is not loaded")?;
        let tell = |at| {
            if let Some(x) = &mut self.lock().making {
                x.at = at;
            }
        };
        let (bytes, ending) = create::make(&mut ready.server, m, wish, &self.halt, tell)?;
        ready.used = Instant::now();
        create::store(&self.folder, &m.kind, ending, &bytes)
    }

    /// Deletes an image, video or speech model. Files that others need stay.
    fn drop_maker(&self, body: &Value) -> Res<Value> {
        let m = create::MAKERS.iter().find(|m| m.id == text(body, "id")).ok_or("this model is not in the list")?;
        if self.lock().making.is_some() {
            return Err("something is still being made. Wait for it, or stop it.".into());
        }
        *self.maker() = None;
        let others: Vec<_> = create::MAKERS.iter().filter(|o| o.id != m.id && o.missing(&self.folder).is_empty()).flat_map(|o| &o.parts).collect();
        // This file is also a chat model. It has its own Delete button.
        let chats = |x: &create::Piece| self.catalogue.models.iter().any(|c| c.id == x.repo);
        let only = |x: &&create::Piece| !chats(x) && !others.iter().any(|o| (&o.repo, &o.path) == (&x.repo, &x.path));
        for x in m.parts.iter().filter(only) {
            let path = run::local(&self.folder, &x.repo, &x.path)?;
            if path.is_file() {
                std::fs::remove_file(&path).map_err(|e| format!("{} could not be deleted: {e}", path.display()))?;
                // Only goes if empty.
                let _ = path.parent().map(std::fs::remove_dir);
            }
        }
        Ok(json!({}))
    }

    /// Sends a finished file, or the part a player asks for.
    fn hand_out(&self, s: &TcpStream, q: &Request, name: &str) -> Res<()> {
        let Ok(bytes) = create::file(&self.folder, name).and_then(|p| Ok(std::fs::read(p)?)) else {
            return send(s, 404, "text/plain", b"This file is no longer in the folder.");
        };
        let part = q.range.strip_prefix("bytes=").and_then(|r| r.split_once('-')).and_then(|(a, b)| {
            let from: usize = a.parse().ok()?;
            let to = b.parse().unwrap_or(usize::MAX).min(bytes.len().checked_sub(1)?);
            (from <= to).then_some((from, to))
        });
        match part {
            Some((from, to)) => {
                let more = format!("Accept-Ranges: bytes\r\nContent-Range: bytes {from}-{to}/{}\r\n", bytes.len());
                send_with(s, 206, create::mime(name), &more, &bytes[from..=to])
            }
            None => send_with(s, 200, create::mime(name), "Accept-Ranges: bytes\r\n", &bytes),
        }
    }

    /// What the page shows before a download.
    fn ask(&self, job: &Job, id: &str, licence: &str) -> Value {
        let place = &settings::model_folders(&self.folder)[0];
        json!({ "ask": {
            "need": job.need, "files": job.files(id), "licence": licence,
            "folder": job.for_models().then_some(place), "first": settings::undecided(&self.folder),
            "free": hw::disk_free(place),
        } })
    }

    /// Loads the speech model. Downloads it first, if the user agreed.
    fn listen(self: &Arc<Self>, body: &Value) -> Res<Value> {
        if let Some(x) = body["folder"].as_str() {
            settings::set_model_folder(&self.folder, x)?;
        }
        let job = run::prepare_speech(&self.http, &self.folder, &self.profile, self.engine.as_deref())?;
        if job.need == 0 {
            let mut speech = self.speech();
            if speech.as_mut().is_none_or(|s| !s.alive()) {
                let engine = job.fetch(&self.http, &self.folder, run::SPEECH, run::SPEECH_REVISION)?;
                *speech = Some(run::launch_speech(&self.folder, &engine, &job, &CLOSING)?);
            }
            return Ok(json!({}));
        }
        if job.need > body["agreed"].as_u64().unwrap_or(0) {
            return Ok(self.ask(&job, run::SPEECH, "apache-2.0"));
        }
        job.check_room(&self.folder)?;
        {
            let mut state = self.lock();
            if state.job.is_some() {
                return Err("another model is still being prepared".into());
            }
            state.error = None;
            state.job = Some(Work { id: run::SPEECH.into(), quant: "Q8_0".into(), phase: "downloading", total: job.need, speech: true });
            self.http.progress.stop.store(false, Relaxed);
            self.http.progress.bytes.store(0, Relaxed);
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let result = job.fetch(&app.http, &app.folder, run::SPEECH, run::SPEECH_REVISION);
            let cancelled = app.http.progress.stop.load(Relaxed);
            let mut state = app.lock();
            state.job = None;
            state.error = result.err().filter(|_| !cancelled).map(|e| e.to_string());
        });
        Ok(json!({ "downloading": true }))
    }

    /// Turns a recording into text, then frees the memory.
    fn write_down(&self, body: &Value) -> Res<Value> {
        use base64::Engine;
        let sound = base64::engine::general_purpose::STANDARD.decode(body["sound"].as_str().unwrap_or(""))?;
        let server = self.speech().take().ok_or("the speech model is not loaded")?;
        let edge = "myai-7c1f0e52b9";
        let mut form = format!(
            "--{edge}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n\
             --{edge}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n"
        ).into_bytes();
        form.extend(sound);
        form.extend(format!("\r\n--{edge}--\r\n").bytes());
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false).timeout_global(Some(Duration::from_secs(300))).build().into();
        let mut r = agent.post(format!("{}/v1/audio/transcriptions", server.url))
            .header("Content-Type", format!("multipart/form-data; boundary={edge}")).send(&form[..])?;
        let v: Value = r.body_mut().read_json()?;
        let text = v["text"].as_str().ok_or_else(|| {
            format!("the speech model failed: {}", v["error"]["message"].as_str().unwrap_or("no text came back"))
        })?;
        Ok(json!({ "text": spoken(text) }))
    }

    /// The way in for tablets. Empty while off.
    fn door(&self) -> MutexGuard<'_, Option<Door>> {
        self.door.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Opens the way in for tablets and returns its address.
    fn let_in(self: &Arc<Self>, port: u16) -> Res<SocketAddr> {
        let mut door = self.door();
        if let Some(d) = &*door {
            return Ok(d.at);
        }
        let app = self.clone();
        let new = Door::open(&self.folder, self.address, port, move |s, at| {
            let app = app.clone();
            std::thread::spawn(move || {
                let _ = app.answer(s, at.port(), Some(at));
            });
        })?;
        let at = new.at;
        *door = Some(new);
        Ok(at)
    }

    /// Switches tablet access, or reports it.
    fn tablets(self: &Arc<Self>, port: u16, on: Option<bool>) -> Res<Value> {
        match on {
            Some(true) => {
                self.let_in(port)?;
                self.usage.feature("tablet");
            }
            Some(false) => {
                *self.door() = None;
                tablet::forget(&self.folder)?;
            }
            None => {}
        }
        Ok(self.door().as_ref().map_or(json!({ "on": false }), Door::status))
    }

    /// Answers one request. `away` is set for requests from the network.
    fn answer(self: &Arc<Self>, s: TcpStream, port: u16, away: Option<SocketAddr>) -> Res<()> {
        s.set_read_timeout(Some(Duration::from_secs(30)))?;
        let known = |q: &Request| away.is_none() || self.door().as_ref().is_some_and(|d| d.knows(&q.cookie));
        let q = read(&s, |q| if known(q) { 64 << 20 } else { 1 << 10 })?;
        if !allowed(&q, port, away) {
            return send(&s, 403, "text/plain", b"not allowed");
        }
        let mut body: Value = serde_json::from_slice(&q.body).unwrap_or_default();
        let refuse = |status, why: &str| send(&s, status, "application/json", json!({ "error": why }).to_string().as_bytes());
        // A new tablet only gets the page for the code.
        if !known(&q) {
            return match (q.method.as_str(), q.path.as_str()) {
                ("GET", "/") => send(&s, 200, "text/html; charset=utf-8", include_bytes!("pair.html")),
                ("POST", "/api/pair") => {
                    let key = self.door().as_mut().ok_or("closed")?.pair(body["code"].as_str().unwrap_or("").trim());
                    match key {
                        Ok(key) => {
                            let keep = format!("Set-Cookie: myai={key}; Path=/; Max-Age=31536000; HttpOnly; SameSite=Strict\r\n");
                            send_with(&s, 200, "application/json", &keep, b"{}")
                        }
                        Err(e) => refuse(403, &e.to_string()),
                    }
                }
                _ => refuse(401, "This tablet is not connected. Reload the page."),
            };
        }
        // A tablet may chat, but not change settings.
        if away.is_some() {
            if tablet::here_only(&q.path) {
                return refuse(403, "This can only be changed on the computer.");
            }
            // A tablet may not choose the download folder.
            if let Some(all) = body.as_object_mut() {
                all.remove("folder");
            }
        }
        // Every address the page can call. GET reads, POST acts.
        let reply = match (q.method.as_str(), q.path.as_str()) {
            ("GET", "/") => return send(&s, 200, "text/html; charset=utf-8", include_bytes!("app.html")),
            ("GET", path) if path.starts_with("/api/made/") => return self.hand_out(&s, &q, &path["/api/made/".len()..]),
            ("GET", "/api/create") => Ok(self.makers()),
            ("POST", "/api/create") => self.create(&body),
            ("POST", "/api/create/stop") => {
                self.halt.store(true, Relaxed);
                Ok(json!({}))
            }
            ("POST", "/api/create/delete") => self.drop_maker(&body),
            ("POST", "/api/create/show") => create::folder(&self.folder).and_then(|p| {
                std::fs::create_dir_all(&p)?;
                run::open_browser(&p.to_string_lossy());
                Ok(json!({}))
            }),
            ("GET", "/api/tasks") => Ok(json!(*self.tasks())),
            ("POST", "/api/tasks/add") => self.add_tasks(&body),
            ("POST", "/api/tasks/do") => self.change_tasks(&body),
            ("GET", "/api/models") => Ok(self.models()),
            ("POST", "/api/front") => {
                self.front.as_ref().inspect(|show| show());
                Ok(json!({ "window": self.front.is_some() }))
            }
            ("POST", "/api/pick") => Ok(self.pick(&body)),
            ("GET", "/api/state") => Ok(self.status()),
            ("POST", "/api/start") => self.start(&body),
            ("POST", "/api/cancel") => {
                self.http.progress.stop.store(true, Relaxed);
                Ok(json!({}))
            }
            ("POST", "/api/stop") => {
                let mut state = self.lock();
                state.rest = None;
                // Without a name, all of them.
                state.loaded.retain(|l| body["id"].is_string() && !l.is(text(&body, "id"), text(&body, "quant")));
                Ok(json!({}))
            }
            ("GET", "/api/room") => Ok(self.room()),
            ("POST", "/api/keep") => {
                let mut state = self.lock();
                for l in state.loaded.iter_mut().filter(|l| l.is(text(&body, "id"), text(&body, "quant"))) {
                    l.run.kept = body["on"] == true;
                    l.held.kept = l.run.kept;
                }
                Ok(json!({}))
            }
            ("POST", "/api/delete") => self.delete(&body),
            ("POST", "/api/read") => {
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD.decode(body["data"].as_str().unwrap_or(""));
                bytes.map_err(Into::into).and_then(|b| crate::files::read(body["name"].as_str().unwrap_or(""), &b))
            }
            ("GET", "/api/projects") => Ok(projects::list(&self.folder)),
            ("POST", "/api/projects/save") => projects::save(&self.folder, text(&body, "id"), text(&body, "name"), &body["skills"]),
            ("POST", "/api/projects/delete") => projects::delete(&self.folder, text(&body, "id")).map(|_| json!({})),
            ("GET", "/api/skills") => skills::list(&self.folder),
            ("POST", "/api/skills/save") => {
                skills::save(&self.folder, text(&body, "old"), text(&body, "name"), text(&body, "description"), text(&body, "text"))
            }
            ("POST", "/api/skills/delete") => skills::delete(&self.folder, text(&body, "name")).map(|_| json!({})),
            ("POST", "/api/skills/read") => {
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD.decode(text(&body, "data"));
                bytes.map_err(Into::into).and_then(|b| skills::import(text(&body, "name"), &b))
            }
            ("POST", "/api/skills/show") => skills::show(&self.folder).map(|p| {
                run::open_browser(&p.to_string_lossy());
                json!({})
            }),
            ("GET", "/api/chats") => chats::list(&self.folder),
            ("POST", "/api/chats/open") => chats::open(&self.folder, body["id"].as_str().unwrap_or("")),
            ("POST", "/api/chats/keep") => serde_json::from_value(body).map_err(Into::into)
                .and_then(|c| chats::keep(&self.folder, &c)).map(|_| json!({})),
            ("POST", "/api/chats/save") => serde_json::from_value(body).map_err(Into::into)
                .and_then(|c| chats::save(&self.folder, &c)).map(|dir| json!({ "saved": dir })),
            ("POST", "/api/chats/compact") => serde_json::from_value(body["chat"].clone()).map_err(Into::into)
                .and_then(|c| chats::compact(&self.folder, &c, body["notes"].as_str().unwrap_or("")))
                .map(|p| json!({ "saved": p })),
            ("POST", "/api/chats/find") => memory::find(&self.folder, body["query"].as_str().unwrap_or("")),
            ("POST", "/api/recall") => memory::recall(
                &self.folder, body["query"].as_str().unwrap_or(""), body["id"].as_str().unwrap_or(""),
                body["compacted"].as_u64().unwrap_or(0) as usize, body["others"] == true,
            ),
            ("POST", "/api/chats/delete") => {
                chats::delete(&self.folder, body["id"].as_str().unwrap_or("")).map(|_| json!({}))
            }
            ("POST", "/api/chats/folder") => {
                // Made files are listed in the chats folder too.
                let mut tasks = self.tasks();
                if tasks.list.iter().any(|x| x.at == At::Making) {
                    Err("something is still being made. Wait for it, or stop it.".into())
                } else {
                    chats::set_folder(&self.folder, body["path"].as_str().unwrap_or("")).map(|_| {
                        let version = tasks.version;
                        *tasks = Tasks::load(&self.folder);
                        tasks.version = tasks.version.max(version + 1);
                        json!({})
                    })
                }
            }
            ("POST", "/api/speech/start") => self.listen(&body),
            ("POST", "/api/speech/text") => self.write_down(&body),
            ("POST", "/api/speech/stop") => {
                *self.speech() = None;
                Ok(json!({}))
            }
            ("POST", "/api/speech/delete") => {
                *self.speech() = None;
                run::delete_speech(&self.folder).map(|_| json!({}))
            }
            ("GET", "/api/tablet") => self.tablets(port, None),
            ("POST", "/api/tablet") => self.tablets(port, body["on"].as_bool()),
            ("GET", "/api/disk") => Ok(json!(self.disk(&self.downloads(), &self.here(), &self.rules()))),
            ("POST", "/api/make") => self.switch(&body),
            ("POST", "/api/rest") => settings::set(&self.folder, "rest", json!(if body["on"] == true { REST } else { 0.0 })).map(|_| json!({})),
            ("GET", "/api/update") => Ok(self.look_for_update()),
            ("POST", "/api/update") => match body["on"].as_bool() {
                Some(on) => settings::set(&self.folder, "updates", json!(on)).map(|_| json!({})),
                None => self.renew(),
            },
            ("GET", "/api/usage") => Ok(self.usage.status()),
            ("POST", "/api/usage") => {
                let answer = body["on"].as_bool().map_or(Ok(()), |on| self.usage.agree(on));
                body["used"].as_array().into_iter().flatten().filter_map(Value::as_str).for_each(|x| self.usage.feature(x));
                answer.map(|_| self.usage.status())
            }
            ("GET", "/api/settings") => chats::folder(&self.folder)
                .map(|c| json!({ "home": std::path::absolute(&self.folder).unwrap_or_default(), "moves": update::installed(), "chats": c, "models": settings::model_folders(&self.folder)[0], "speech": run::speech_size(&self.folder), "rest": settings::read(&self.folder)["rest"] != 0.0 })),
            ("POST", "/api/models/folder") => {
                settings::set_model_folder(&self.folder, body["path"].as_str().unwrap_or("")).map(|_| json!({}))
            }
            ("POST", "/api/models/add") => self.add(text(&body, "path")),
            ("POST", "/api/models/show") => {
                let place = &settings::model_folders(&self.folder)[0];
                std::fs::create_dir_all(place).map_err(Into::into).map(|_| {
                    run::open_browser(&place.to_string_lossy());
                    json!({})
                })
            }
            ("POST", "/api/chats/browse") => chats::browse(body["file"] == true).map(|p| json!({ "path": p })),
            ("POST", "/api/chats/show") => chats::folder(&self.folder).map(|p| {
                run::open_browser(&p.to_string_lossy());
                json!({})
            }),
            ("POST", "/api/chat") => return self.chat(&s, &body),
            _ => return send(&s, 404, "text/plain", b"not found"),
        };
        match reply {
            Ok(v) => send(&s, 200, "application/json", v.to_string().as_bytes()),
            Err(e) => send(&s, 400, "application/json", json!({ "error": e.to_string() }).to_string().as_bytes()),
        }
    }

    /// The rules with the newest measurements.
    fn rules(&self) -> Rules {
        let r = &self.rules;
        let speeds = run::speeds(&self.folder, &self.profile, &self.catalogue, r.context);
        Rules { context: r.context, min_speed: r.min_speed, min_bits: r.min_bits, speeds, used: run::used(&self.folder, &self.profile) }
    }

    /// Everything on the Models page.
    fn models(&self) -> Value {
        let (p, rules) = (&self.here(), self.rules());
        let mut rows = fit::recommend(p, &self.catalogue, &rules);
        // Slow models, fine for overnight work. Never recommended.
        let patient = Rules { min_speed: rules.min_speed.min(1.0), ..rules.clone() };
        let slow = fit::recommend(p, &self.catalogue, &patient);
        let listed: std::collections::HashSet<_> = rows.iter().map(|r| r.model.id.as_str()).collect();
        let slow: Vec<_> = slow.into_iter().filter(|r| r.plan.speed[1] < rules.min_speed && !listed.contains(r.model.id.as_str())).collect();
        rows.extend(slow);
        let here = self.downloads();
        let measured = |id: &str, quant: &str, place: Place| {
            rules.speeds.iter().any(|s| s.model == id && s.quant == quant && s.place == place)
        };
        let models: Vec<_> = rows.iter().map(|r| json!({
            "id": r.model.id, "quant": r.quant, "tasks": r.model.tasks, "speed": r.plan.speed,
            "measured": measured(&r.model.id, r.quant, r.plan.place),
            "size": r.bytes as f64 / 1e9, "memory": r.plan.memory, "params": r.model.params,
            "released": r.model.released, "updated": r.model.updated, "based": r.model.based_on,
            "original": r.model.original, "copy": r.model.repack,
            "scores": r.model.scores, "skills": r.model.skills, "quality": r.quality,
            "place": place(r.plan.place), "abliterated": r.model.abliterated, "uncensored": r.model.uncensored,
            "here": here.iter().any(|(m, f)| m.id == r.model.id && f.quant == r.quant),
        })).collect();
        let gpu = p.gpu.as_ref().map_or("no separate graphics card".into(), |g| format!("{} ({:.0} GB)", g.name, g.vram_total));
        json!({
            "machine": format!("{} · {gpu} · {:.0} GB of memory", p.cpu, p.ram_total),
            "tasks": catalogue::TASKS, "models": models, "disk": self.disk(&here, p, &rules),
            // Uses the memory that is usually free, so the answer stays the same.
            "leaders": fit::leaders(&create::usual(&self.profile), &self.catalogue, &rules),
        })
    }

    /// The model files the user added.
    fn own(&self) -> Vec<&'static Model> {
        self.own.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// A model from the catalogue or one the user added.
    fn find(&self, id: &str) -> Option<&Model> {
        self.catalogue.models.iter().find(|m| m.id == id).or_else(|| self.own().into_iter().find(|m| m.id == id))
    }

    /// Size of the image-reading file, if there is one.
    fn sees(&self, m: &Model) -> Option<u64> {
        if m.id.starts_with(run::OWN) {
            return std::fs::metadata(run::picture_file(&self.folder, &m.id)?).ok().map(|x| x.len());
        }
        self.vision.get(&m.id).copied()
    }

    /// Adds a model file from this computer. It stays where it is.
    fn add(&self, path: &str) -> Res<Value> {
        // Windows puts quotes around a copied path.
        let path = std::path::Path::new(path.trim().trim_matches('"'));
        let m = catalogue::own(path)?;
        let real = |p: &str| std::fs::canonicalize(p).ok();
        let chosen = real(&m.files[0].parts[0].path);
        for (x, f) in self.downloads() {
            if run::local(&self.folder, &x.id, &f.parts[0].path).is_ok_and(|p| real(&p.to_string_lossy()) == chosen) {
                return Err("this model is already in your list".into());
            }
        }
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        // A missing file makes way for the new one.
        own.retain(|x| x.id != m.id || run::downloaded(&self.folder, &x.id, &x.files[0]));
        if own.iter().any(|x| x.id == m.id) {
            return Err("you already added another file with this name. Rename one of them first".into());
        }
        let mut all = run::own_files(&self.folder);
        all.retain(|p| run::own_id(p) != m.id);
        all.push(m.files[0].parts[0].path.clone().into());
        settings::set(&self.folder, "own", json!(all))?;
        let id = m.id.clone();
        own.push(Box::leak(Box::new(m)));
        Ok(json!({ "id": id }))
    }

    /// The downloaded models.
    fn downloads(&self) -> Vec<(&Model, &File)> {
        // List the folders once, not once per model.
        let there: std::collections::HashSet<_> = settings::model_folders(&self.folder).iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|d| d.flatten().map(|x| x.file_name().to_string_lossy().to_lowercase()))
            .collect();
        self.catalogue.models.iter()
            .filter(|m| there.contains(&run::own_folder(&m.id).to_lowercase()))
            .chain(self.own())
            .flat_map(|m| run::versions(&self.folder, m).into_iter().map(move |f| (m, f)))
            .collect()
    }

    /// The downloaded models, and whether each fits now.
    fn disk(&self, here: &[(&Model, &File)], p: &Profile, rules: &Rules) -> Vec<Value> {
        let quality = fit::quality(&self.catalogue);
        here.iter().map(|(m, f)| {
            let plan = fit::estimate(p, m, f, rules);
            // How much memory is missing, or that it never fits.
            let short = plan.is_err().then(|| together::lacks(p, |q| fit::estimate(q, m, f, rules).is_ok()));
            json!({
                "short": short.flatten(), "big": short == Some(None),
                "id": m.id, "quant": f.quant, "size": f.bytes as f64 / 1e9,
                "speed": plan.as_ref().ok().map(|x| x.speed[1]), "problem": plan.err(),
                "abliterated": m.abliterated, "uncensored": m.uncensored,
                "frees": run::frees(&self.folder, m, f),
                "tasks": m.tasks, "skills": m.skills, "quality": fit::quality_of(&quality, m),
                "own": m.id.starts_with(run::OWN).then(|| &f.parts[0].path),
                "sees": self.sees(m).is_some(), "eyes": run::picture_file(&self.folder, &m.id).is_some(),
            })
        }).collect()
    }

    /// What to run for the chosen tasks.
    fn pick(&self, body: &Value) -> Value {
        let (p, rules) = (&self.here(), self.rules());
        let rows = fit::recommend(p, &self.catalogue, &rules);
        let chosen = |t: &&&str| body["tasks"].as_array().is_some_and(|a| a.iter().any(|x| x == **t));
        let wants: Vec<&'static str> = catalogue::TASKS.iter().filter(chosen).copied().collect();
        let eyes = |m: &Model| self.vision.get(&m.id).copied().unwrap_or(0);
        json!(team::pick(p, &self.catalogue, &rows, &rules, &wants, eyes))
    }

    /// The news for the page. Also notices engines that quit.
    fn status(&self) -> Value {
        let queue = self.tasks().brief();
        let mut state = self.lock();
        let before = state.loaded.len();
        state.loaded.retain_mut(|l| l.server.alive());
        if state.loaded.len() < before {
            self.usage.send("engine stopped", json!({}));
            state.error = Some("The engine stopped. Select the model again to restart it.".into());
        }
        json!({
            "running": state.loaded.first().map(|l| &l.run),
            "loaded": state.loaded.iter().map(|l| &l.run).collect::<Vec<_>>(), "job": state.job, "error": state.error,
            "done": self.http.progress.bytes.load(Relaxed), "rest": state.rest, "making": state.making, "queue": queue,
        })
    }

    /// Plans a model with this much free memory.
    fn fit_in(&self, p: &Profile, m: &Model, f: &File, rules: &Rules, wanted: bool) -> Result<(Model, fit::Plan, bool), String> {
        let plan = fit::estimate(p, m, f, rules);
        let Some(bytes) = self.sees(m) else {
            return if wanted { Err("this model cannot read images".into()) } else { Ok((m.clone(), plan?, false)) };
        };
        let plan = plan?;
        let mut seeing = m.clone();
        seeing.vision_bytes = bytes;
        match fit::estimate(p, &seeing, f, rules) {
            // Use the image file if it is here and costs no speed.
            Ok(x) if wanted || (x.place == plan.place && run::picture_file(&self.folder, &m.id).is_some()) => Ok((seeing, x, true)),
            Err(e) if wanted => Err(format!("no room to read images as well: {e}")),
            _ => Ok((m.clone(), plan, false)),
        }
    }

    /// Plans the start of a model and which others stay. `now` is the free memory.
    fn plan_start(&self, m: &Model, f: &File, rules: &Rules, wanted: bool, want: Want, now: (f64, f64)) -> Result<Start, String> {
        let p = &self.here();
        let alone = self.fit_in(p, m, f, rules, wanted)?.1.speed[1];
        // A model replaces its own copy.
        let (mut now, mut names, mut all) = (now, vec![], vec![]);
        for l in &self.lock().loaded {
            if l.is(&m.id, &f.quant) {
                now = (now.0 + l.held.ram, now.1 + l.held.gpu);
            } else {
                names.push((l.run.id.clone(), l.run.quant.clone()));
                all.push(l.held.clone());
            }
        }
        let quality = fit::quality(&self.catalogue);
        let find = |id: &str| self.find(id);
        let scores: Vec<_> = names.iter().map(|n| find(&n.0).map_or(vec![0.0; 8], |m| self.strengths(m, &quality))).collect();
        let own = self.strengths(m, &quality);
        let ((m, plan, images), stay) = together::make_room(&all, want, alone, |stay| {
            let x = self.fit_in(&together::beside(p, &all, stay, now, want), m, f, rules, wanted)?;
            let speed = x.1.speed[1];
            Ok((x, speed))
        }, |i, stay| {
            let others: Vec<&[f64]> = stay.iter().filter(|&&x| x != i).map(|&x| &scores[x][..]).chain([&own[..]]).collect();
            together::adds(&scores[i], &others).is_empty()
        })?;
        Ok(Start { m, plan, images, stay: stay.into_iter().map(|i| names[i].clone()).collect() })
    }

    /// A score for each kind of work in `together::ASKED`.
    fn strengths(&self, m: &Model, quality: &HashMap<&str, f64>) -> Vec<f64> {
        let blind = |t: &str| t == "Images" && self.sees(m).is_none();
        together::ASKED.iter().map(|t| if blind(t) { 0.0 } else { together::suits(m, fit::quality_of(quality, m), t) }).collect()
    }

    /// The memory a model really takes, or the plan if unknown.
    fn weigh(&self, server: &Server, before: (f64, f64), plan: &fit::Plan, kept: bool) -> Held {
        let planned = together::held(plan, &self.profile, kept);
        let after = together::free_now(&self.profile);
        // Other programs change memory too, so ignore odd numbers.
        let sane = |real: f64, plan: f64| if real > plan * 0.5 && real < plan * 1.5 + 0.5 { real } else { plan };
        let gpu = if before.1.is_finite() { sane(before.1 - after.1, planned.gpu) } else { planned.gpu };
        Held { gpu, ram: sane(server.memory().unwrap_or(planned.ram), planned.ram), kept }
    }

    /// Downloaded models that work well together, and what each adds.
    fn good_set(&self, here: &[(&Model, &File)], rules: &Rules, now: (f64, f64)) -> Value {
        let quality = fit::quality(&self.catalogue);
        let scores: Vec<_> = here.iter().map(|(m, _)| self.strengths(m, &quality)).collect();
        let (mut free, mut held, mut set) = (now, vec![], vec![]);
        for l in &self.lock().loaded {
            match here.iter().position(|(m, f)| l.run.kept && l.is(&m.id, &f.quant)) {
                Some(i) => {
                    set.push(i);
                    held.push(l.held.clone());
                }
                None => free = (free.0 + l.held.ram, free.1 + l.held.gpu),
            }
        }
        let set = together::complement(&scores, set, |_, new| {
            let stay: Vec<usize> = (0..held.len()).collect();
            let p = together::beside(&self.here(), &held, &stay, free, Want::Keep);
            let Ok((_, plan, _)) = self.fit_in(&p, here[new].0, here[new].1, rules, false) else { return false };
            if plan.speed[1] < rules.min_speed {
                return false;
            }
            let h = together::held(&plan, &self.profile, true);
            free = (free.0 - h.ram, free.1 - h.gpu);
            held.push(h);
            true
        });
        json!(set.iter().map(|&i| {
            let others: Vec<&[f64]> = set.iter().filter(|&&o| o != i).map(|&o| &scores[o][..]).collect();
            let best: Vec<&str> = together::ASKED.iter().enumerate()
                .filter(|(t, _)| scores[i][*t] > 0.0 && others.iter().all(|o| o[*t] < scores[i][*t])).map(|(_, n)| *n).collect();
            json!({ "id": here[i].0.id, "quant": here[i].1.quant, "for": best })
        }).collect::<Vec<_>>())
    }

    /// Which models could load beside the kept ones.
    fn room(&self) -> Value {
        let (rules, now) = (self.rules(), together::free_now(&self.profile));
        let here: Vec<_> = self.downloads().into_iter().filter(|(m, _)| m.runs || m.id.starts_with(run::OWN)).collect();
        let models: Vec<_> = here.iter().map(|(m, f)| {
            let next = |want| self.plan_start(m, f, &rules, false, want, now);
            let keep = next(Want::Keep);
            // It may be slower beside others.
            let speed = keep.as_ref().ok().map(|x| x.plan.speed[1]);
            let takes = keep.as_ref().ok().map(|x| together::held(&x.plan, &self.profile, true));
            json!({
                "id": m.id, "quant": f.quant, "keep": keep.err(), "smart": next(Want::Smart).err(), "speed": speed,
                "gpu": takes.as_ref().map(|h| h.gpu), "ram": takes.as_ref().map(|h| h.ram),
            })
        }).collect();
        json!({ "models": models, "set": self.good_set(&here, &rules, now) })
    }

    /// Starts a model. If files are missing, it returns the list to agree to.
    fn start(self: &Arc<Self>, body: &Value) -> Res<Value> {
        let (id, quant) = (text(body, "id").to_string(), text(body, "quant").to_string());
        let (keep, wanted) = (body["keep"] == true, body["images"] == true);
        let want = if keep { Want::Keep } else if body["smart"] == true { Want::Smart } else { Want::Pick };
        {
            // Already there: nothing to load.
            let mut state = self.lock();
            if let Some(i) = state.loaded.iter().position(|l| l.is(&id, &quant) && (l.run.images || !wanted)) {
                if keep {
                    (state.loaded[i].run.kept, state.loaded[i].held.kept) = (true, true);
                } else {
                    state.loaded[..=i].rotate_right(1);
                }
                return Ok(json!({}));
            }
        }
        if self.lock().making.as_ref().is_some_and(|x| x.kind != "speech") {
            return Err("MyAI is making an image or a video, which needs the memory. Pause the queue to chat once it is finished, or stop it.".into());
        }
        // The chat model needs the room.
        if let Ok(mut maker) = self.maker.try_lock() {
            *maker = None;
        }
        let m = self.find(&id).ok_or("this model is not in the catalogue")?;
        let f = m.files.iter().find(|f| f.quant == quant).ok_or("this version is not in the catalogue")?.clone();
        if !m.runs {
            return Err("the engine cannot load this model".into());
        }
        let rules = self.rules();
        let Start { m, plan, images, stay } = self.plan_start(m, &f, &rules, wanted, want, together::free_now(&self.profile))?;
        // If sharing fails, it gets the whole computer.
        let again = (want == Want::Pick && !stay.is_empty())
            .then(|| self.fit_in(&self.here(), &self.find(&id)?.clone(), &f, &rules, wanted).ok())
            .flatten().filter(|x| x.2 == images).map(|x| x.1);
        {
            let mut state = self.lock();
            if state.job.is_some() {
                return Err("another model is still being prepared".into());
            }
            state.error = None;
            state.job = Some(Work { id: id.clone(), quant: quant.clone(), phase: "preparing", total: 0, speech: false });
            self.http.progress.stop.store(false, Relaxed);
            self.http.progress.bytes.store(0, Relaxed);
        }
        // The folder chosen in the download window.
        let place = body["folder"].as_str().map_or(Ok(()), |x| settings::set_model_folder(&self.folder, x));
        let job = place.and_then(|_| run::prepare(&self.http, &self.folder, &self.profile, &m, &f, images, self.engine.as_deref()));
        let agreed = body["agreed"].as_u64().unwrap_or(0);
        let room = |job: Job| job.check_room(&self.folder).map(|_| job);
        let job = match job {
            Ok(job) if job.need == 0 => job,
            Ok(job) if job.need <= agreed => match room(job) {
                Ok(job) => job,
                Err(e) => {
                    self.lock().job = None;
                    return Err(e);
                }
            },
            other => {
                self.lock().job = None;
                let job = other?;
                return Ok(self.ask(&job, &m.id, &m.licence));
            }
        };
        // Does it stay loaded, and does it wait behind the model in use? A kept model stays kept.
        let mark = (keep || self.lock().loaded.iter().any(|l| l.is(&id, &quant) && l.run.kept), keep);
        let app = self.clone();
        std::thread::spawn(move || {
            let mut result = app.work(&m, &f, &plan, &job, &rules, &stay, mark);
            if let (Err(_), Some(alone), false) = (&result, &again, app.http.progress.stop.load(Relaxed)) {
                result = app.work(&m, &f, alone, &job, &rules, &[], mark);
            }
            let cancelled = app.http.progress.stop.load(Relaxed);
            let mut state = app.lock();
            let step = state.job.as_ref().map(|j| j.phase).filter(|_| result.is_err());
            // The plain formula, to check how good it is.
            let speed = state.loaded.iter().find(|l| l.is(&id, &quant)).filter(|_| result.is_ok())
                .and_then(|l| Some((l.run.speed, fit::estimate(&app.profile, &m, &f, &app.rules).ok()?.speed[1])));
            let how = if result.is_ok() { "ready" } else if cancelled { "cancelled" } else { "failed" };
            app.usage.send("model started", usage::started(&id, &quant, job.need > 0, how, step, speed));
            state.job = None;
            state.starting = None;
            if let Err(e) = result {
                state.error = (!cancelled).then(|| e.to_string());
            }
        });
        Ok(json!({}))
    }

    /// Deletes a downloaded version. Stops it first.
    fn delete(&self, body: &Value) -> Res<Value> {
        let m = self.find(text(body, "id")).ok_or("this model is not in the catalogue")?;
        let f = m.files.iter().find(|f| body["quant"] == f.quant.as_str()).ok_or("this version is not in the catalogue")?;
        let mut state = self.lock();
        if state.job.is_some() {
            return Err("wait until the other model is ready, or cancel it".into());
        }
        state.loaded.retain(|l| l.run.id != m.id);
        if m.id.starts_with(run::OWN) {
            // Only forget it. The file is the user's.
            let mut all = run::own_files(&self.folder);
            all.retain(|p| run::own_id(p) != m.id);
            settings::set(&self.folder, "own", json!(all))?;
            self.own.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.id != m.id);
            return Ok(json!({}));
        }
        run::delete(&self.folder, m, f)?;
        Ok(json!({}))
    }

    /// Tells the page the current step.
    fn phase(&self, phase: &'static str, total: u64) {
        if let Some(job) = &mut self.lock().job {
            (job.phase, job.total) = (phase, total);
        }
    }

    /// Downloads, loads and measures a model in the background.
    fn work(&self, m: &Model, f: &File, plan: &fit::Plan, job: &Job, rules: &Rules, stay: &[(String, String)], (kept, behind): (bool, bool)) -> Res<()> {
        if job.need > 0 {
            self.phase("downloading", job.need);
        }
        let engine = job.fetch(&self.http, &self.folder, &m.id, &m.revision)?;
        self.phase("loading", 0);
        let log = {
            let mut state = self.lock();
            state.loaded.retain(|l| stay.iter().any(|(id, quant)| l.is(id, quant)));
            let names = std::iter::once("engine.log".to_string()).chain((2..).map(|n| format!("engine-{n}.log")));
            names.into_iter().find(|n| state.loaded.iter().all(|l| l.log != *n)).unwrap_or_default()
        };
        let before = together::free_now(&self.profile);
        let plain = rules.used.iter().any(|u| u.model == m.id && u.quant == f.quant && u.plain);
        let server = run::launch(&self.folder, &engine, m, f, plan, job, &log, plain, &self.http.progress.stop)?;
        let (url, reduced, context, images) = (server.url.clone(), server.reduced, server.context, server.images);
        let plain = server.plain;
        self.lock().starting = Some(server);
        let known = rules.speeds.iter().find(|s| (&s.model, &s.quant, s.place) == (&m.id, &f.quant, plan.place));
        let speed = match known {
            Some(s) if !reduced => s.real,
            _ => {
                self.phase("measuring", 0);
                let real = run::measure(&url)?;
                if !reduced {
                    run::remember(&self.folder, &self.profile, m, f, plan, real)?;
                }
                real
            }
        };
        if self.http.progress.stop.load(Relaxed) {
            return Err("cancelled".into());
        }
        let Some(server) = self.lock().starting.take() else { return Err("cancelled".into()) };
        // After the first answers, when all memory is in use.
        let held = self.weigh(&server, before, plan, kept);
        if !reduced {
            let (asked, machine) = (rules.context, run::machine(&self.profile));
            let used = run::Used { machine, model: m.id.clone(), quant: f.quant.clone(), images, asked, gpu: held.gpu, ram: held.ram, plain };
            run::remember_used(&self.folder, used)?;
        }
        let run = Running {
            id: m.id.clone(), quant: f.quant.clone(), speed, context, images, sees: self.sees(m).is_some(), kept,
            gpu: held.gpu, ram: held.ram,
        };
        let new = Loaded { server, run, held, log };
        let mut state = self.lock();
        // A model kept ready does not replace the one in use.
        let at = if behind { state.loaded.len() } else { 0 };
        state.loaded.insert(at, new);
        state.rest = None;
        self.used_now();
        Ok(())
    }

    /// Passes the answer on piece by piece. If the page closes, the engine stops.
    fn chat(&self, mut s: &TcpStream, body: &Value) -> Res<()> {
        let _answering;
        let url = {
            let mut state = self.lock();
            _answering = Answering::new(self);
            let i = match body["id"].as_str() {
                Some(id) => state.loaded.iter().position(|l| l.is(id, text(body, "quant"))),
                None => (!state.loaded.is_empty()).then_some(0),
            };
            i.map(|i| {
                state.loaded[..=i].rotate_right(1);
                state.loaded[0].server.url.clone()
            })
        };
        let Some(url) = url else {
            return send(s, 400, "application/json", br#"{"error":"This model is no longer loaded. Send your message again."}"#);
        };
        // The engine sends a few words at a time.
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let ask = json!({
            "messages": body["messages"], "stream": true, "max_tokens": body["limit"].as_i64().unwrap_or(-1),
            // Progress and token counts.
            "return_progress": true, "timings_per_token": true, "stream_options": { "include_usage": true },
            // Templates without this choice ignore it.
            "chat_template_kwargs": { "enable_thinking": body["think"] == true },
        });
        let mut ask = ask;
        // For answers in a fixed form.
        if body["schema"].is_object() {
            ask["response_format"] = json!({ "type": "json_schema", "json_schema": { "name": "answer", "schema": body["schema"] } });
        }
        let mut r = match agent.post(format!("{url}/v1/chat/completions")).send_json(ask) {
            Ok(r) => r,
            Err(e) => return send(s, 502, "application/json", json!({ "error": e.to_string() }).to_string().as_bytes()),
        };
        if r.status() != 200 {
            let text = r.body_mut().read_to_string()?;
            return send(s, 400, "application/json", text.as_bytes());
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
        let mut reader = r.body_mut().as_reader();
        let mut buffer = [0; 8192];
        loop {
            match reader.read(&mut buffer)? {
                0 => return Ok(()),
                n => s.write_all(&buffer[..n])?,
            }
        }
    }
}

/// Removes the language mark: "language English<asr_text>Hello."
fn spoken(text: &str) -> &str {
    text.rsplit("<asr_text>").next().unwrap_or("").trim()
}

/// A text from the request, or "".
fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or("")
}

/// Where a model runs, in plain words.
pub fn place(p: Place) -> &'static str {
    match p {
        Place::Gpu => "GPU",
        Place::Split => "GPU+RAM",
        Place::Cpu => "CPU",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_comes_without_its_language_mark() {
        assert_eq!(spoken("language English<asr_text> Hello there."), "Hello there.");
        assert_eq!((spoken(" Hello. "), spoken("")), ("Hello.", ""));
    }

    #[test]
    fn only_our_own_page_may_ask() {
        let ask = |method: &str, host: &str, origin: &str| {
            let text = format!("{method} /api/start HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nContent-Length: 2\r\n\r\n{{}}");
            let q = read(text.as_bytes(), |_| 64).unwrap();
            assert_eq!((q.path.as_str(), q.body.as_slice()), ("/api/start", &b"{}"[..]));
            assert!(!allowed(&q, 8640, Some("192.168.1.5:8640".parse().unwrap())));
            allowed(&q, 8640, None)
        };
        assert!(ask("POST", "127.0.0.1:8640", "http://127.0.0.1:8640") && ask("GET", "localhost:8640", ""));
        assert!(!ask("POST", "127.0.0.1:8640", "https://evil.example"));
        assert!(!ask("POST", "127.0.0.1:8640", ""));
        assert!(!ask("GET", "evil.example:8640", "") && !ask("OPTIONS", "127.0.0.1:8640", "http://127.0.0.1:8640"));
        assert!(read(&b"POST / HTTP/1.1\r\nContent-Length: 65\r\n\r\n"[..], |_| 64).is_err());
        assert!(read(&b"GET / HTTP/1.1\r\nHost: x"[..], |_| 64).is_err());
    }
}
