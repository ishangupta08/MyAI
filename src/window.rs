//! MyAI in a window of its own.
//!
//! It shows the same page as the browser, from the same server. Closing it closes the models. Starting MyAI
//! again shows the open window. For Windows and Macs.
//!
//! The user's data is apart from the program, so updates never touch it: see home.rs.

// No terminal beside the window.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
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
    use tao::window::WindowBuilder;
    #[cfg(windows)]
    use tao::{platform::windows::IconExtWindows, window::Icon};
    use wry::{NewWindowResponse, PermissionKind, PermissionResponse, WebContext, WebViewBuilder};
    #[cfg(windows)]
    use wry::{MemoryUsageLevel, WebViewExtWindows};

    /// What other threads tell the window.
    enum News {
        Ready(String, Option<Opened>),
        Failed(String),
        Front,
        Close,
        /// The user wants to quit.
        #[cfg_attr(windows, allow(dead_code))]
        Leave,
        /// Close, then run this installer.
        Renew(PathBuf),
    }

    /// Shown while the computer is checked.
    const WAIT: &str = r#"<!doctype html><meta charset="utf-8"><title>MyAI</title><style>:root{color-scheme:light dark}
body{margin:0;height:100vh;display:grid;place-items:center;background:light-dark(#f7f8f6,#121514);color:light-dark(#4f5752,#a3aca6);font:400 1rem/1.75 "IBM Plex Sans",system-ui,sans-serif}
p{max-width:560px;padding:24px;text-align:center;white-space:pre-line}</style><p id="p" role="status">Starting MyAI…</p>"#;

    /// The data folder (home.rs).
    fn home() -> Res<PathBuf> {
        let program = std::env::current_exe()?;
        myai::home::find(program.parent().ok_or("the program has no folder")?)
    }

    /// A file that comes with the program. In a Mac app these are in Resources.
    fn part(name: &str) -> Res<PathBuf> {
        let program = std::env::current_exe()?;
        Ok(if cfg!(windows) { program.with_file_name(name) } else { program.with_file_name("../Resources").join(name) })
    }

    /// Looks at the computer. Without NVIDIA the terminal program does it, so no black windows appear.
    #[cfg(windows)]
    fn look(home: &Path) -> hw::Profile {
        let (saved, helper) = (home.join("computer.json"), std::env::current_exe().map(|x| x.with_file_name("myai-terminal.exe")));
        let ask = || {
            let mut c = std::process::Command::new(helper.ok()?);
            run::quiet(&mut c).arg("scan").arg("--save").arg(&saved).stdin(std::process::Stdio::null()).output().ok()?.status.success().then_some(())?;
            serde_json::from_slice(&std::fs::read(&saved).ok()?).ok()
        };
        hw::quick().or_else(ask).unwrap_or_else(hw::probe)
    }

    /// Looks at the computer.
    #[cfg(not(windows))]
    fn look(_: &Path) -> hw::Profile {
        hw::probe()
    }

    /// Starts the server. None if MyAI is already running.
    fn start(home: &Path, news: EventLoopProxy<News>) -> Res<Option<Opened>> {
        // The list of models comes with the program.
        let beside = part("catalogue.json")?;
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

    /// Starts the server in the background, so the window opens at once.
    fn begin(home: PathBuf, news: EventLoopProxy<News>) {
        std::thread::spawn(move || {
            let _ = news.send_event(match start(&home, news.clone()) {
                Ok(Some(x)) => News::Ready(x.url.clone(), Some(x)),
                // The other window comes to the front. This one goes.
                Ok(None) if app::to_front() => News::Close,
                // It runs in a terminal: show it here.
                Ok(None) => News::Ready(app::address(), None),
                Err(e) => News::Failed(e.to_string()),
            });
        });
    }

    /// For problems before there is a window.
    #[cfg(windows)]
    fn complain(text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("MyAI").as_ptr(), MB_ICONERROR) };
    }

    /// For problems before there is a window.
    #[cfg(not(windows))]
    fn complain(text: &str) {
        let _ = std::process::Command::new("osascript")
            .args(["-e", "on run a", "-e", "display alert \"MyAI\" message (item 1 of a) as critical", "-e", "end run", text])
            .output();
    }

    /// The menu at the top of the screen. On a Mac, copy and paste only work with it.
    #[cfg(target_os = "macos")]
    fn menu(news: EventLoopProxy<News>) -> Res<muda::Menu> {
        use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem as Usual, Submenu};
        // Our own Quit, so the models close first.
        let quit = MenuItem::with_id("quit", "Quit MyAI", true, Some("Cmd+Q".parse()?));
        let line = Usual::separator();
        let all = Menu::with_items(&[
            &Submenu::with_items("MyAI", true, &[&Usual::about(None, None), &line, &Usual::hide(None), &Usual::hide_others(None), &Usual::show_all(None), &line, &quit])?,
            &Submenu::with_items("Edit", true, &[
                &Usual::undo(None), &Usual::redo(None), &line, &Usual::cut(None), &Usual::copy(None), &Usual::paste(None), &Usual::select_all(None),
            ])?,
            &Submenu::with_items("Window", true, &[&Usual::minimize(None), &Usual::maximize(None), &Usual::fullscreen(None)])?,
        ])?;
        all.init_for_nsapp();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if e.id() == "quit" {
                let _ = news.send_event(News::Leave);
            }
        })));
        Ok(all)
    }

    /// The installer uses this name to ask MyAI to close.
    #[cfg(windows)]
    fn announce() {
        let name: Vec<u16> = "MyAI-is-running\0".encode_utf16().collect();
        unsafe { windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    }

    pub fn main() {
        if let Err(e) = show() {
            complain(&e.to_string());
        }
    }

    /// Opens the window. Stays until it is closed.
    fn show() -> Res<()> {
        #[cfg(windows)]
        announce();
        let home = home()?;
        let events = EventLoopBuilder::<News>::with_user_event().build();
        #[cfg(target_os = "macos")]
        let menu = menu(events.create_proxy())?;
        let window = WindowBuilder::new()
            .with_title("MyAI")
            .with_inner_size(LogicalSize::new(1240.0, 820.0))
            .with_min_inner_size(LogicalSize::new(720.0, 520.0));
        #[cfg(windows)]
        let window = window.with_window_icon(Icon::from_resource(1, None).ok());
        let window = window.build(&events)?;
        let (inside, news) = (events.create_proxy(), events.create_proxy());
        // Here the page remembers its theme and chat.
        let mut context = WebContext::new(Some(home.join("window")));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_html(WAIT)
            // Only our page shows here. Links open in the browser.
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
            // For voice typing. It listens only after a click.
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
            .map_err(|e| if cfg!(not(windows)) { format!("MyAI could not open its window: {e}") } else { format!("MyAI needs the WebView2 Runtime from Microsoft to show its window.\nGet it at https://go.microsoft.com/fwlink/p/?LinkId=2124703 and start MyAI again.\n\n({e})") })?;
        update::tidy(&home);
        begin(home, news);
        let mut installer: Option<PathBuf> = None;
        #[cfg(windows)]
        let mut small = false;
        let (mut opened, mut asked): (Option<Opened>, Option<Instant>) = (None, None);
        events.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            // The page's files stay while the window is open.
            let _ = &context;
            #[cfg(target_os = "macos")]
            let _ = &menu;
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
                // Minimised: free memory. Answers and downloads go on.
                #[cfg(windows)]
                Event::WindowEvent { event: WindowEvent::Resized(_), .. } => {
                    if small != window.is_minimized() {
                        small = !small;
                        let _ = view.set_visible(!small);
                        let _ = view.set_memory_usage_level(if small { MemoryUsageLevel::Low } else { MemoryUsageLevel::Normal });
                    }
                    false
                }
                // Clicked in the Dock.
                #[cfg(target_os = "macos")]
                Event::Reopen { .. } => {
                    window.set_minimized(false);
                    window.set_focus();
                    false
                }
                // The Mac ends the app, such as when it shuts down.
                Event::LoopDestroyed => {
                    if let Some(x) = opened.take() {
                        x.close();
                    }
                    false
                }
                Event::UserEvent(News::Leave) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                    // A download is running: ask first. A second click closes.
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

    /// Opens a web link in the browser. Nothing else, so the page cannot start programs.
    fn outside(url: &str) {
        if url.starts_with("https://") || url.starts_with("http://") {
            run::open_browser(url);
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    window::main();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("The window is made for Windows and Macs. Here, `myai app` opens MyAI in the browser.");
}
