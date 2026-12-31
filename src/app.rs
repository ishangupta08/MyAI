//! The app in the browser: a Chat page and a Models page, served to this computer only.
//!
//! The browser page is a face for this file. The page asks for something at an address such as
//! /api/start, `answer` passes the request to the right function, and the reply goes back as JSON.
//!
//! Loading a model takes a while, so `start` only checks and plans, then hands over to `work` in the
//! background. The page asks /api/state every few seconds, and more often while something loads, to
//! show how far it is.
//!
//! Requests run side by side. What they share sits in `State` behind a lock, and only one of them can
//! hold it at a time.

use crate::chats;
use crate::catalogue::{self, Catalogue, File, Model};
use crate::fit::{self, Place, Rules};
use crate::http::{Http, Res};
use crate::hw::Profile;
use crate::run::{self, Job, Server};
use crate::tablet::{self, Door};
use crate::team;
use crate::together::{self, Held, Want};
use crate::usage::{self, Usage};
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

/// The page is at http://127.0.0.1:8640.
const PORT: u16 = 8640;

/// Everything the app knows while it runs.
pub struct App {
    pub folder: PathBuf,
    /// As it was at the start. `here` has the memory free now.
    pub profile: Profile,
    latest: Mutex<Profile>,
    pub catalogue: Catalogue,
    pub rules: Rules,
    pub engine: Option<PathBuf>,
    pub http: Http,
    pub state: Mutex<State>,
    /// Loaded only while someone speaks. Locked while it loads, so others wait for it.
    pub speech: Mutex<Option<Server>>,
    /// Open while tablets may connect.
    pub door: Mutex<Option<Door>>,
    pub address: Option<IpAddr>,
    /// Size of the extra file for reading images, for the models that have one.
    pub vision: HashMap<String, u64>,
    /// Brings the window to the front, if there is one.
    pub front: Option<Box<dyn Fn() + Send + Sync>>,
    /// Answers being written now, and when the last one ended.
    answering: AtomicUsize,
    last_use: Mutex<Instant>,
    /// Closes the window and starts this installer. Only the program with a window can do that.
    pub renew: Option<Box<dyn Fn(PathBuf) + Send + Sync>>,
    /// The newer version found at the start.
    newer: Mutex<Option<update::New>>,
    /// Statistics, if the user agreed to them.
    pub usage: Usage,
}

/// The loaded models, last used first, and the one being fetched or loaded.
/// A chat can go on during a download.
#[derive(Default)]
pub struct State {
    loaded: Vec<Loaded>,
    /// Loaded, but its speed is still being measured.
    starting: Option<Server>,
    job: Option<Work>,
    error: Option<String>,
    /// The model that was unloaded because nobody used it. The next message loads it again.
    rest: Option<Running>,
}

/// A model in memory, ready to answer.
struct Loaded {
    server: Server,
    run: Running,
    held: Held,
    /// Each engine writes its own.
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
    /// Can take images now, and could after loading the extra file.
    images: bool,
    sees: bool,
    /// The user ticked "Keep loaded".
    kept: bool,
    /// Memory it takes, in GiB: graphics card and ordinary.
    gpu: f64,
    ram: f64,
}

/// What is being prepared right now. The page shows it in the bar at the top.
#[derive(Clone, Serialize)]
struct Work {
    id: String,
    quant: String,
    phase: &'static str,
    total: u64,
    /// The model for voice typing, not one to chat with.
    speech: bool,
}

/// Set when the program is closing, so that a model still loading gives up.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Minutes without a message before a model is unloaded. "rest" in settings.json changes it; 0 is never.
const REST: f64 = 15.0;

/// Counts an answer for as long as it is being written.
struct Answering<'a>(&'a App);

impl<'a> Answering<'a> {
    /// Call it with the state locked, or the model could be unloaded just before the answer starts.
    fn new(app: &'a App) -> Self {
        app.answering.fetch_add(1, Relaxed);
        Answering(app)
    }
}

// Runs by itself when the answer ends, however it ends: finished, stopped or failed.
impl Drop for Answering<'_> {
    fn drop(&mut self) {
        self.0.used_now();
        self.0.answering.fetch_sub(1, Relaxed);
    }
}

/// The app while it runs. The terminal and the window both start it with `open` and end it with `close`.
pub struct Opened {
    app: Arc<App>,
    pub url: String,
}

/// Starts answering the page. None if MyAI is running already. Each request gets its own thread, so a
/// long answer does not hold up the rest of the page.
pub fn open(mut app: App) -> Res<Option<Opened>> {
    // Models are listed and started for text; the file for images is added when asked for.
    for m in app.catalogue.models.iter_mut().filter(|m| m.vision_bytes > 0) {
        app.vision.insert(m.id.clone(), std::mem::take(&mut m.vision_bytes));
    }
    // Always the same address if possible: the browser keeps the chat and theme per address.
    let listener = match TcpListener::bind(("127.0.0.1", PORT)) {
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
                // A closed tab is no reason to complain.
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
        self.app.lock().job.is_some()
    }

    /// Stops downloads and closes all models.
    pub fn close(self) {
        let app = self.app;
        app.http.progress.stop.store(true, Relaxed);
        CLOSING.store(true, Relaxed);
        *app.door() = None;
        *app.speech() = None;
        // Give a model that is still loading a moment to be stopped too.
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

/// The app from a terminal: stays until Enter is pressed there.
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
        // No keyboard attached: run until this program is stopped.
        loop {
            std::thread::park();
        }
    }
    opened.close();
    Ok(())
}

/// Where the app is, unless another program has taken its place.
pub fn address() -> String {
    format!("http://127.0.0.1:{PORT}")
}

/// Asks the MyAI that is already running to show its window. False if it has none.
pub fn to_front() -> bool {
    let ask = run::agent(3).post(format!("{}/api/front", address())).header("Origin", address()).send_json(json!({}));
    ask.ok().and_then(|mut r| r.body_mut().read_json::<Value>().ok()).is_some_and(|v| v["window"] == true)
}

/// Whether it is MyAI that holds the port, not some other program.
fn already_open() -> bool {
    let page = run::agent(3).get(format!("http://127.0.0.1:{PORT}/api/state")).call();
    page.is_ok_and(|r| r.headers().get("X-MyAI").is_some())
}

/// The parts of a web request that matter here.
struct Request {
    method: String,
    path: String,
    host: String,
    origin: String,
    cookie: String,
    body: Vec<u8>,
}

/// `most` says how large the body may be, once the rest is known.
fn read(stream: impl Read, most: impl Fn(&Request) -> usize) -> Res<Request> {
    let mut r = BufReader::new(stream);
    let mut head = r.by_ref().take(64 << 10);
    let mut line = String::new();
    head.read_line(&mut line)?;
    let mut words = line.split_whitespace();
    let (method, path) = (words.next().ok_or("empty request")?.into(), words.next().ok_or("no path")?.into());
    let mut q = Request { method, path, host: String::new(), origin: String::new(), cookie: String::new(), body: vec![] };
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

/// Other websites must not be able to read this page or start downloads. The
/// Host check stops names that were pointed at this computer.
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

/// Sends a complete reply.
fn send(s: &TcpStream, status: u16, kind: &str, body: &[u8]) -> Res<()> {
    send_with(s, status, kind, "", body)
}

/// The same with extra header lines. The fixed ones tell the browser not to store the page and not to
/// show it inside another website.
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
        App {
            usage: Usage::new(&folder, &profile), latest: Mutex::new(profile.clone()), folder, profile, catalogue, rules, engine: None, http: Http::new(), state: Default::default(), speech: Default::default(),
            door: Default::default(), address: None, vision: Default::default(), front: None, renew: None, newer: Default::default(),
            answering: AtomicUsize::new(0), last_use: Mutex::new(Instant::now()),
        }
    }

    /// Access to the shared state. If another request crashed while holding it, carry on with what is
    /// there.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A loaded model takes gigabytes. After a while without a message it makes room for other programs.
    /// Models the user chose to keep loaded stay.
    fn rest(&self) {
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

    /// Starts the idle time from zero.
    fn used_now(&self) {
        *self.last_use.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// Whether there is a newer version. Asks GitHub only once per start.
    fn look_for_update(&self) -> Value {
        let on = update::wanted(&self.folder);
        let mut newer = self.newer.lock().unwrap_or_else(|e| e.into_inner());
        if on && newer.is_none() {
            // Without internet there is simply nothing to offer.
            *newer = update::look().ok().flatten();
        }
        let mut found = newer.as_ref().filter(|_| on).map(update::describe);
        if let Some(x) = &mut found {
            x["can"] = json!(x["can"] == true && self.renew.is_some());
        }
        json!({ "on": on, "new": found, "now": env!("CARGO_PKG_VERSION") })
    }

    /// Downloads the new version and hands over to its installer, which opens MyAI again.
    fn renew(&self) -> Res<Value> {
        let new = self.newer.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("there is no newer version")?;
        let renew = self.renew.as_ref().filter(|_| update::installed()).ok_or("this copy cannot update itself")?;
        if self.lock().job.is_some() {
            return Err("a model is still being prepared. Wait until it is ready, or cancel it.".into());
        }
        renew(update::fetch(&self.folder, &new)?);
        Ok(json!({}))
    }

    /// The computer with the memory that is free now, so that closing other programs helps at once.
    fn here(&self) -> Profile {
        let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let held: Option<Vec<Held>> = {
            let state = self.lock();
            // While a model is on its way in, nobody knows yet how much of the memory is its own.
            let moving = state.job.as_ref().is_some_and(|j| matches!(j.phase, "loading" | "measuring"));
            (!moving).then(|| state.loaded.iter().map(|l| l.held.clone()).collect())
        };
        if let Some(held) = held {
            *latest = together::refreshed(&self.profile, &held, together::free_now(&self.profile));
        }
        latest.clone()
    }

    /// The engine for voice typing, if it is loaded.
    fn speech(&self) -> MutexGuard<'_, Option<Server>> {
        self.speech.lock().unwrap_or_else(|e| e.into_inner())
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

    /// Loads the speech model, or downloads it once the user agreed to the size.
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

    /// The way in for tablets. Empty while access is off.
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

    /// Switches tablet access on or off, or just tells how it stands.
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

    /// `away` is set for requests from the network, and holds the address they came to.
    fn answer(self: &Arc<Self>, s: TcpStream, port: u16, away: Option<SocketAddr>) -> Res<()> {
        s.set_read_timeout(Some(Duration::from_secs(30)))?;
        let known = |q: &Request| away.is_none() || self.door().as_ref().is_some_and(|d| d.knows(&q.cookie));
        let q = read(&s, |q| if known(q) { 64 << 20 } else { 1 << 10 })?;
        if !allowed(&q, port, away) {
            return send(&s, 403, "text/plain", b"not allowed");
        }
        let mut body: Value = serde_json::from_slice(&q.body).unwrap_or_default();
        let refuse = |status, why: &str| send(&s, status, "application/json", json!({ "error": why }).to_string().as_bytes());
        // A tablet that has not given the code gets the page that asks for it, and nothing else.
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
        // A paired tablet may chat, but not change settings of the computer.
        if away.is_some() {
            if tablet::here_only(&q.path) {
                return refuse(403, "This can only be changed on the computer.");
            }
            // Nor may a tablet choose where downloads go.
            if let Some(all) = body.as_object_mut() {
                all.remove("folder");
            }
        }
        // The list of everything the page can ask for. "GET" only reads; "POST" does something.
        let reply = match (q.method.as_str(), q.path.as_str()) {
            ("GET", "/") => return send(&s, 200, "text/html; charset=utf-8", include_bytes!("app.html")),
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
                chats::set_folder(&self.folder, body["path"].as_str().unwrap_or("")).map(|_| json!({}))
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
            ("GET", "/api/disk") => Ok(json!(self.disk(&self.here(), &self.rules()))),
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
                .map(|c| json!({ "chats": c, "models": settings::model_folders(&self.folder)[0], "speech": run::speech_size(&self.folder), "rest": settings::read(&self.folder)["rest"] != 0.0 })),
            ("POST", "/api/models/folder") => {
                settings::set_model_folder(&self.folder, body["path"].as_str().unwrap_or("")).map(|_| json!({}))
            }
            ("POST", "/api/models/show") => {
                let place = &settings::model_folders(&self.folder)[0];
                std::fs::create_dir_all(place).map_err(Into::into).map(|_| {
                    run::open_browser(&place.to_string_lossy());
                    json!({})
                })
            }
            ("POST", "/api/chats/browse") => chats::browse().map(|p| json!({ "path": p })),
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

    /// The rules with the latest measurements. They are read anew each time because every model that
    /// runs adds some.
    fn rules(&self) -> Rules {
        let r = &self.rules;
        let speeds = run::speeds(&self.folder, &self.profile, &self.catalogue, r.context);
        Rules { context: r.context, min_speed: r.min_speed, min_bits: r.min_bits, speeds, used: run::used(&self.folder, &self.profile) }
    }

    /// Everything the Models page shows.
    fn models(&self) -> Value {
        let (p, rules) = (&self.here(), self.rules());
        let mut rows = fit::recommend(p, &self.catalogue, &rules);
        // Too slow to read along with, but fine for work that runs overnight. Never recommended.
        let patient = Rules { min_speed: rules.min_speed.min(1.0), ..self.rules() };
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
            "tasks": catalogue::TASKS, "models": models, "disk": self.disk(p, &rules),
        })
    }

    /// The models that are downloaded.
    fn downloads(&self) -> Vec<(&Model, &File)> {
        // One look at each folder, rather than one for each of the hundreds of models.
        let there: std::collections::HashSet<_> = settings::model_folders(&self.folder).iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|d| d.flatten().map(|x| x.file_name().to_string_lossy().to_lowercase()))
            .collect();
        self.catalogue.models.iter()
            .filter(|m| there.contains(&run::own_folder(&m.id).to_lowercase()))
            .flat_map(|m| m.files.iter().map(move |f| (m, f)))
            .filter(|(m, f)| run::downloaded(&self.folder, &m.id, f))
            .collect()
    }

    /// The downloaded models, and whether each fits in the memory that is free now.
    fn disk(&self, p: &Profile, rules: &Rules) -> Vec<Value> {
        let quality = fit::quality(&self.catalogue);
        self.downloads().iter().map(|(m, f)| {
            let plan = fit::estimate(p, m, f, rules);
            // What the chat says if it does not fit: how much must be freed, or that it never will.
            let short = plan.is_err().then(|| together::lacks(p, |q| fit::estimate(q, m, f, rules).is_ok()));
            json!({
                "short": short.flatten(), "big": short == Some(None),
                "id": m.id, "quant": f.quant, "size": f.bytes as f64 / 1e9,
                "speed": plan.as_ref().ok().map(|x| x.speed[1]), "problem": plan.err(),
                "abliterated": m.abliterated, "uncensored": m.uncensored,
                "frees": run::frees(&self.folder, m, f),
                "tasks": m.tasks, "skills": m.skills, "quality": fit::quality_of(&quality, m),
                "sees": self.vision.contains_key(&m.id), "eyes": run::picture_file(&self.folder, &m.id).is_some(),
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

    /// What is loaded, what is being prepared and what went wrong. Also notices engines that have quit.
    fn status(&self) -> Value {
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
            "done": self.http.progress.bytes.load(Relaxed), "rest": state.rest,
        })
    }

    /// Plans a model on a computer with this much free memory.
    fn fit_in(&self, p: &Profile, m: &Model, f: &File, rules: &Rules, wanted: bool) -> Result<(Model, fit::Plan, bool), String> {
        let plan = fit::estimate(p, m, f, rules);
        let Some(bytes) = self.vision.get(&m.id) else {
            return if wanted { Err("this model cannot read images".into()) } else { Ok((m.clone(), plan?, false)) };
        };
        let plan = plan?;
        let mut seeing = m.clone();
        seeing.vision_bytes = *bytes;
        match fit::estimate(p, &seeing, f, rules) {
            // Unasked, a file that is already here is used if it costs no speed.
            Ok(x) if wanted || (x.place == plan.place && run::picture_file(&self.folder, &m.id).is_some()) => Ok((seeing, x, true)),
            Err(e) if wanted => Err(format!("no room to read images as well: {e}")),
            _ => Ok((m.clone(), plan, false)),
        }
    }

    /// Decides how to start a model and which loaded ones stay. `now` is the memory free at this
    /// moment.
    fn plan_start(&self, m: &Model, f: &File, rules: &Rules, wanted: bool, want: Want, now: (f64, f64)) -> Result<Start, String> {
        let p = &self.here();
        let alone = self.fit_in(p, m, f, rules, wanted)?.1.speed[1];
        // The same model without its file for images makes way for itself.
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
        let find = |id: &str| self.catalogue.models.iter().find(|m| m.id == id);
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

    /// A score for each kind of question in `together::ASKED`.
    fn strengths(&self, m: &Model, quality: &HashMap<&str, f64>) -> Vec<f64> {
        let blind = |t: &str| t == "Images" && !self.vision.contains_key(&m.id);
        together::ASKED.iter().map(|t| if blind(t) { 0.0 } else { together::suits(m, fit::quality_of(quality, m), t) }).collect()
    }

    /// What a model really takes. Falls back on the plan where the computer does not say.
    fn weigh(&self, server: &Server, before: (f64, f64), plan: &fit::Plan, kept: bool) -> Held {
        let planned = together::held(plan, &self.profile, kept);
        let after = together::free_now(&self.profile);
        // Other programs move too, so a figure far from the plan is not believed.
        let sane = |real: f64, plan: f64| if real > plan * 0.5 && real < plan * 1.5 + 0.5 { real } else { plan };
        let gpu = if before.1.is_finite() { sane(before.1 - after.1, planned.gpu) } else { planned.gpu };
        Held { gpu, ram: sane(server.memory().unwrap_or(planned.ram), planned.ram), kept }
    }

    /// Downloaded models that cover different tasks and fit together, with what each adds.
    /// Includes the ones the user already keeps.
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

    /// Which downloaded models could be loaded next to the ones that are kept.
    fn room(&self) -> Value {
        let (rules, now) = (self.rules(), together::free_now(&self.profile));
        let all = self.catalogue.models.iter().filter(|m| m.runs).flat_map(|m| m.files.iter().map(move |f| (m, f)));
        let here: Vec<_> = all.filter(|(m, f)| run::downloaded(&self.folder, &m.id, f)).collect();
        let models: Vec<_> = here.iter().map(|(m, f)| {
            let next = |want| self.plan_start(m, f, &rules, false, want, now);
            let keep = next(Want::Keep);
            // Next to the others it may be slower than alone.
            let speed = keep.as_ref().ok().map(|x| x.plan.speed[1]);
            let takes = keep.as_ref().ok().map(|x| together::held(&x.plan, &self.profile, true));
            json!({
                "id": m.id, "quant": f.quant, "keep": keep.err(), "smart": next(Want::Smart).err(), "speed": speed,
                "gpu": takes.as_ref().map(|h| h.gpu), "ram": takes.as_ref().map(|h| h.ram),
            })
        }).collect();
        json!({ "models": models, "set": self.good_set(&here, &rules, now) })
    }

    /// Starts a model. If files are missing it first answers with the list to
    /// agree to; the page sends back the size the user accepted.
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
        let m = self.catalogue.models.iter().find(|m| m.id == id).ok_or("this model is not in the catalogue")?;
        let f = m.files.iter().find(|f| f.quant == quant).ok_or("this version is not in the catalogue")?.clone();
        if !m.runs {
            return Err("the engine cannot load this model".into());
        }
        let rules = self.rules();
        let Start { m, plan, images, stay } = self.plan_start(m, &f, &rules, wanted, want, together::free_now(&self.profile))?;
        // If it does not work out next to others, it gets the computer to itself.
        let again = (want == Want::Pick && !stay.is_empty())
            .then(|| self.fit_in(&self.here(), &self.catalogue.models.iter().find(|x| x.id == id)?.clone(), &f, &rules, wanted).ok())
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
        // The place chosen in the download window, for this and later downloads.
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
        // A kept model that is loaded again, to read images, stays kept.
        // Two yes-or-no answers for `work`: does it stay loaded, and does it queue behind the model in
        // use?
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
            // The estimate without what was measured here, to see how good the formula is.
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

    /// Removes a downloaded version, after stopping it if it is loaded.
    fn delete(&self, body: &Value) -> Res<Value> {
        let m = self.catalogue.models.iter().find(|m| body["id"] == m.id.as_str()).ok_or("this model is not in the catalogue")?;
        let f = m.files.iter().find(|f| body["quant"] == f.quant.as_str()).ok_or("this version is not in the catalogue")?;
        let mut state = self.lock();
        if state.job.is_some() {
            return Err("wait until the other model is ready, or cancel it".into());
        }
        state.loaded.retain(|l| l.run.id != m.id);
        run::delete(&self.folder, m, f)?;
        Ok(json!({}))
    }

    /// Tells the page which step the work has reached.
    fn phase(&self, phase: &'static str, total: u64) {
        if let Some(job) = &mut self.lock().job {
            (job.phase, job.total) = (phase, total);
        }
    }

    /// The slow part, in the background: download, load, measure the speed if this is the first time,
    /// and add the model to the loaded ones.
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
        // After the first answers, so every buffer is there.
        let held = self.weigh(&server, before, plan, kept);
        if !reduced {
            let (asked, machine) = (rules.context, run::machine(&self.profile));
            let used = run::Used { machine, model: m.id.clone(), quant: f.quant.clone(), images, asked, gpu: held.gpu, ram: held.ram, plain };
            run::remember_used(&self.folder, used)?;
        }
        let run = Running {
            id: m.id.clone(), quant: f.quant.clone(), speed, context, images, sees: self.vision.contains_key(&m.id), kept,
            gpu: held.gpu, ram: held.ram,
        };
        let new = Loaded { server, run, held, log };
        let mut state = self.lock();
        // One that is only kept ready does not take over from the one in use.
        let at = if behind { state.loaded.len() } else { 0 };
        state.loaded.insert(at, new);
        state.rest = None;
        self.used_now();
        Ok(())
    }

    /// Passes the reply on piece by piece. If the page goes away, writing fails
    /// and the closed connection tells the engine to stop.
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
        // The engine keeps the connection open and sends a few words at a time.
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let ask = json!({
            "messages": body["messages"], "stream": true, "max_tokens": body["limit"].as_i64().unwrap_or(-1),
            // What it is doing, and how many tokens it read and wrote.
            "return_progress": true, "timings_per_token": true, "stream_options": { "include_usage": true },
            // Templates without this choice ignore it.
            "chat_template_kwargs": { "enable_thinking": body["think"] == true },
        });
        let mut ask = ask;
        // Answers that must have a certain form.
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

/// The model may put the language it heard in front: "language English<asr_text>Hello."
fn spoken(text: &str) -> &str {
    text.rsplit("<asr_text>").next().unwrap_or("").trim()
}

/// A text from the request, or an empty one if it is missing.
fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body[key].as_str().unwrap_or("")
}

/// Where a model runs, in the words the user sees.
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
