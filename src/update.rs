//! Newer versions of MyAI: looks for one at the start and installs it if the user says so.
//!
//! GitHub is asked for the latest release, unless that is switched off in Settings. If it is newer, the page
//! offers it. After a yes the installer is downloaded and compared with the checksum GitHub gives for it.
//! Then the window closes, the installer replaces the program and opens MyAI again (package/MyAI.iss).
//!
//! Only the installed Windows program can do that. A copy built from the code shows where to get the new one.

use crate::http::Res;
use crate::{run, settings};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// GitHub's description of the newest release.
const LATEST: &str = "https://api.github.com/repos/ishangupta08/MyAI/releases/latest";
/// An installer from anywhere else is refused.
const FILES: &str = "https://github.com/ishangupta08/MyAI/releases/download/";
/// For people: what is new, and the download.
const PAGE: &str = "https://github.com/ishangupta08/MyAI/releases/latest";
const INSTALLER: &str = "MyAI-Setup.exe";
/// Far more than the installer needs.
const MOST: u64 = 200 << 20;

/// A release that is newer than this program.
#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub version: String,
    pub size: u64,
    url: String,
    sha256: String,
}

/// "v1.2.3" as numbers, so that 0.10 comes after 0.9.
fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.trim_start_matches('v').split('.').map(|x| x.parse().ok()).collect();
    parts?.try_into().ok()
}

/// Where to ask, and how the addresses of installers must begin.
fn places() -> (String, String) {
    // For trying it out: a stand-in for GitHub on this computer, and nowhere else.
    match std::env::var("MYAI_UPDATE_TEST").ok().filter(|x| x.starts_with("http://127.0.0.1:")) {
        Some(x) => (format!("{x}/latest"), format!("{x}/")),
        None => (LATEST.into(), FILES.into()),
    }
}

/// Reads GitHub's answer. None if there is nothing newer, or no installer that can be checked.
fn newer(release: &Value, now: &str, files: &str) -> Option<New> {
    let version = release["tag_name"].as_str()?.trim_start_matches('v');
    if number(version)? <= number(now)? {
        return None;
    }
    let file = release["assets"].as_array()?.iter().find(|a| a["name"] == INSTALLER)?;
    let sha256 = file["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
    let url = file["browser_download_url"].as_str().filter(|u| u.starts_with(files))?;
    Some(New { version: version.into(), size: file["size"].as_u64().filter(|s| *s < MOST)?, url: url.into(), sha256 })
}

/// Whether to look for updates. Yes, until it is switched off in Settings.
pub fn wanted(home: &Path) -> bool {
    settings::read(home)["updates"] != false
}

/// Asks GitHub. None if this is the newest version.
pub fn look() -> Res<Option<New>> {
    let (latest, files) = places();
    let release = run::agent(10).get(latest).header("User-Agent", "myai").call()?.body_mut().read_json()?;
    Ok(newer(&release, env!("CARGO_PKG_VERSION"), &files))
}

/// Whether this program was put here by the installer, which can then also replace it.
pub fn installed() -> bool {
    cfg!(windows) && std::env::current_exe().is_ok_and(|x| x.with_file_name("unins000.exe").is_file())
}

/// Downloads the installer and checks it.
pub fn fetch(home: &Path, new: &New) -> Res<PathBuf> {
    let mut reply = run::agent(900).get(&new.url).header("User-Agent", "myai").call()?;
    let bytes = reply.body_mut().with_config().limit(MOST).read_to_vec()?;
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if sum != new.sha256 {
        return Err("the download was damaged on the way. Try again.".into());
    }
    let folder = home.join("update");
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(INSTALLER);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Removes the installer of the last update.
pub fn tidy(home: &Path) {
    let _ = std::fs::remove_file(home.join("update").join(INSTALLER));
    let _ = std::fs::remove_dir(home.join("update"));
}

/// Starts the installer. It waits until MyAI has closed.
pub fn install(path: &Path) -> Res<()> {
    std::process::Command::new(path).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/UPDATE"]).spawn()?;
    Ok(())
}

/// What the page needs to offer the update. `can` is whether this copy can replace itself.
pub fn describe(new: &New) -> Value {
    json!({ "version": new.version, "size": new.size, "now": env!("CARGO_PKG_VERSION"), "page": PAGE, "can": installed() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_newer_versions_that_can_be_checked() {
        let release = |tag: &str, url: &str, digest: Value| json!({ "tag_name": tag, "assets": [
            { "name": "notes.txt" }, { "name": INSTALLER, "size": 9, "digest": digest, "browser_download_url": url }] });
        let good = format!("{FILES}v0.10.0/{INSTALLER}");
        let ask = |tag: &str, url: &str, digest: Value| newer(&release(tag, url, digest), "0.9.1", FILES);
        assert_eq!(ask("v0.10.0", &good, json!("sha256:AB")).unwrap().sha256, "ab");
        assert!(ask("v0.9.1", &good, json!("sha256:ab")).is_none());
        assert!(ask("v0.9.0", &good, json!("sha256:ab")).is_none());
        assert!(ask("nightly", &good, json!("sha256:ab")).is_none());
        assert!(ask("v0.10.0", &good, Value::Null).is_none(), "no checksum");
        assert!(ask("v0.10.0", "https://example.com/MyAI-Setup.exe", json!("sha256:ab")).is_none(), "another place");
        assert!(newer(&json!({ "message": "rate limit" }), "0.9.1", FILES).is_none());
    }
}
