//! MyAI as an ordinary program: a window of its own, no terminal and no browser.
//!
//! The window shows the same page a browser would, from the same small server inside this program.
//! Closing the window closes the models too. Starting MyAI a second time brings the open window to
//! the front.
//!
//! What the user makes and chooses is kept in %LOCALAPPDATA%\MyAI, away from the program itself, so an
//! update never touches it. Set MYAI_HOME to keep it elsewhere.

// Without this, Windows would open a terminal next to the window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod window {
    use myai::app::{self, App, Opened};
    use myai::catalogue::Catalogue;
    use myai::fit::Rules;
    use myai::http::Res;
    use myai::{hw, run, settings, update};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::IconExtWindows;
    use tao::window::{Icon, WindowBuilder};
    use wry::{MemoryUsageLevel, NewWindowResponse, PermissionKind, PermissionResponse, WebContext, WebViewBuilder, WebViewExtWindows};

    /// What other threads tell the window.
    enum News {
        Ready(String, Option<Opened>),
        Failed(String),
        Front,
        Close,
        /// Close, then run this installer.
        Renew(PathBuf),
    }

    /// Shown for the second or two in which the computer is being looked at.
    const WAIT: &str = r#"<!doctype html><meta charset="utf-8"><title>MyAI</title><style>:root{color-scheme:light dark}
body{margin:0;height:100vh;display:grid;place-items:center;background:light-dark(#f7f8f6,#121514);color:light-dark(#4f5752,#a3aca6);font:400 1rem/1.75 "IBM Plex Sans",system-ui,sans-serif}
p{max-width:560px;padding:24px;text-align:center;white-space:pre-line}</style><p id="p" role="status">Starting MyAI…</p>"#;

    /// Where chats, settings and models are kept: %LOCALAPPDATA%\MyAI, unless MYAI_HOME names another folder.
    fn home() -> Res<PathBuf> {
        let place = match std::env::var_os("MYAI_HOME") {
            Some(x) => x.into(),
            None => Path::new(&std::env::var_os("LOCALAPPDATA").ok_or("Windows did not say where to keep files")?).join("MyAI"),
        };
        std::fs::create_dir_all(&place).map_err(|e| format!("{} cannot be used: {e}", place.display()))?;
        Ok(place)
    }

    /// Reads the computer. Without an NVIDIA card that takes several commands, each of which would open a
    /// black window here. So the terminal version, which is installed as well, does it out of sight.
    fn look(home: &Path) -> hw::Profile {
        let (saved, helper) = (home.join("computer.json"), std::env::current_exe().map(|x| x.with_file_name("myai-terminal.exe")));
        let ask = || {
            let mut c = std::process::Command::new(helper.ok()?);
            run::quiet(&mut c).arg("scan").arg("--save").arg(&saved).stdin(std::process::Stdio::null()).output().ok()?.status.success().then_some(())?;
            serde_json::from_slice(&std::fs::read(&saved).ok()?).ok()
        };
        hw::quick().or_else(ask).unwrap_or_else(hw::probe)
    }

    /// Reads the computer and starts the server. None if MyAI is running already.
    fn start(home: &Path, news: EventLoopProxy<News>) -> Res<Option<Opened>> {
        // The list of models comes with the program.
        let beside = std::env::current_exe()?.with_file_name("catalogue.json");
        let list = if beside.is_file() { beside } else { home.join("catalogue.json") };
        let bytes = std::fs::read(&list).map_err(|_| "The list of models is missing. Install MyAI again.")?;
        let catalogue: Catalogue = serde_json::from_slice(&bytes).map_err(|_| "The list of models is damaged. Install MyAI again.")?;
        let mut profile = look(home);
        profile.disk_free = hw::disk_free(&settings::model_folders(home)[0]);
        let mut app = App::new(home.into(), profile, catalogue, Rules::default());
        let other = news.clone();
        app.front = Some(Box::new(move || {
            let _ = news.send_event(News::Front);
        }));
        app.renew = Some(Box::new(move |installer| {
            let _ = other.send_event(News::Renew(installer));
        }));
        app::open(app)
    }

    /// Starts the server on the side, so that the window can show "Starting MyAI…" at once.
    fn begin(home: PathBuf, news: EventLoopProxy<News>) {
        std::thread::spawn(move || {
            let _ = news.send_event(match start(&home, news.clone()) {
                Ok(Some(x)) => News::Ready(x.url.clone(), Some(x)),
                // The other one has a window: that comes to the front, and this one goes.
                Ok(None) if app::to_front() => News::Close,
                // It was started in a terminal: this is a window to it.
                Ok(None) => News::Ready(app::address(), None),
                Err(e) => News::Failed(e.to_string()),
            });
        });
    }

    /// For problems so early that there is no window to show them in.
    fn complain(text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("MyAI").as_ptr(), MB_ICONERROR) };
    }

    /// The installer looks for this name, to ask that MyAI be closed before an update.
    fn announce() {
        let name: Vec<u16> = "MyAI-is-running\0".encode_utf16().collect();
        unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    }

    pub fn main() {
        if let Err(e) = show() {
            complain(&e.to_string());
        }
    }

    /// Opens the window and stays here until it is closed.
    fn show() -> Res<()> {
        announce();
        let home = home()?;
        let events = EventLoopBuilder::<News>::with_user_event().build();
        let window = WindowBuilder::new()
            .with_title("MyAI")
            .with_inner_size(LogicalSize::new(1240.0, 820.0))
            .with_min_inner_size(LogicalSize::new(720.0, 520.0))
            .with_window_icon(Icon::from_resource(1, None).ok())
            .build(&events)?;
        let (inside, news) = (events.create_proxy(), events.create_proxy());
        // Where the page remembers its theme and the open chat.
        let mut context = WebContext::new(Some(home.join("window")));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(WAIT)
            // Only MyAI's own page is shown here. Links to other sites open in the browser.
            .with_navigation_handler(|url| {
                let own = ["http://127.0.0.1:", "about:", "data:"].iter().any(|x| url.starts_with(x));
                if !own {
                    outside(&url);
                }
                own
            })
            .with_new_window_req_handler(|url, _| {
                outside(&url);
                NewWindowResponse::Deny
            })
            // Voice typing. Nothing listens until its button is pressed.
            .with_permission_handler(|what| match what {
                PermissionKind::Microphone => PermissionResponse::Allow,
                _ => PermissionResponse::Default,
            })
            .with_ipc_handler(move |r| {
                if r.body() == "close" {
                    let _ = inside.send_event(News::Close);
                }
            })
            .build(&window)
            .map_err(|e| format!("MyAI needs the WebView2 Runtime from Microsoft to show its window.\nGet it at https://go.microsoft.com/fwlink/p/?LinkId=2124703 and start MyAI again.\n\n({e})"))?;
        update::tidy(&home);
        begin(home, news);
        let mut installer: Option<PathBuf> = None;
        let mut small = false;
        let (mut opened, mut asked): (Option<Opened>, Option<Instant>) = (None, None);
        events.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            // The page keeps its files there for as long as the window is open.
            let _ = &context;
            let leave = match event {
                Event::UserEvent(News::Ready(url, app)) => {
                    let _ = view.load_url(&url);
                    opened = app;
                    false
                }
                Event::UserEvent(News::Failed(why)) => {
                    let _ = view.evaluate_script(&format!("document.getElementById('p').textContent={}", serde_json::json!(why)));
                    false
                }
                Event::UserEvent(News::Front) => {
                    window.set_minimized(false);
                    window.set_focus();
                    false
                }
                Event::UserEvent(News::Close) => true,
                Event::UserEvent(News::Renew(path)) => {
                    installer = Some(path);
                    true
                }
                // Minimised: the page rests and gives back memory. Answers and downloads go on.
                Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                    if small != window.is_minimized() {
                        small = !small;
                        let _ = view.set_visible(!small);
                        let _ = view.set_memory_usage_level(if small { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal });
                    }
                    false
                }
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                    // Something is still downloading or loading: ask first. A second click closes in any case.
                    let ask = opened.as_ref().is_some_and(Opened::busy) && asked.is_none_or(|t| t.elapsed() > Duration::from_secs(10));
                    if ask {
                        asked = Some(Instant::now());
                        let _ = view.evaluate_script("leaving()");
                    }
                    !ask
                }
                _ => false,
            };
            if leave {
                window.set_visible(false);
                if let Some(x) = opened.take() {
                    x.close();
                }
                if let Some(Err(e)) = installer.take().map(|x| update::install(&x)) {
                    complain(&format!("The update could not be started: {e}"));
                }
                *flow = ControlFlow::Exit;
            }
        });
    }

    /// Opens a link in the user's own browser. Only web addresses: a page must not start programs.
    fn outside(url: &str) {
        if url.starts_with("https://") || url.starts_with("http://") {
            run::open_browser(url);
        }
    }
}

#[cfg(windows)]
fn main() {
    window::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The window is made for Windows. Here, `myai app` opens MyAI in the browser.");
}
