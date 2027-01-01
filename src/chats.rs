//! Saves chats on disk.
//!
//! Each chat is a JSON file in "history". Export writes a readable copy with its files. Notes from "Compact
//! chat"
//! go to "compact".

use crate::http::Res;
use crate::settings;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// One chat as it is stored.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Chat {
    /// Starts with the date, so names sort by age.
    pub id: String,
    pub title: String,
    pub messages: Vec<Message>,
    /// Skills that stay on in this chat.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Its project, if any.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
}

/// One message and its files.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    /// "user", "assistant", or "note" for a summary of what came before.
    pub role: String,
    pub content: String,
    think: String,
    by: String,
    error: String,
    /// Pictures as data.
    images: Vec<String>,
    pub files: Vec<Attached>,
    /// Files made for this message, kept in "created".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub made: Vec<Made>,
    /// Tokens and seconds. Only the page reads this.
    #[serde(skip_serializing_if = "Value::is_null")]
    used: Value,
    /// The skill used here: name and text.
    #[serde(skip_serializing_if = "Value::is_null")]
    skill: Value,
}

/// Something made: its kind and file name. No name means it failed.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Made {
    pub kind: String,
    pub file: String,
}

/// A document: the text the model read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Attached {
    pub name: String,
    pub text: String,
    /// Such as "3 pages".
    info: String,
    /// How much fitted in the model's memory, in percent.
    part: u8,
}

/// The chats folder.
pub fn folder(home: &Path) -> Res<PathBuf> {
    Ok(match settings::read(home)["chats"].as_str() {
        Some(x) => x.into(),
        None => std::path::absolute(home.join("chats"))?,
    })
}

/// Chats already saved stay in the old folder.
pub fn set_folder(home: &Path, path: &str) -> Res<()> {
    settings::set(home, "chats", json!(settings::usable(path)?))
}

/// The file of a chat. Refuses ids that lead outside the folder.
fn file(home: &Path, id: &str) -> Res<PathBuf> {
    let plain = id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !plain || id.is_empty() || id.len() > 40 {
        return Err("bad chat name".into());
    }
    Ok(folder(home)?.join("history").join(format!("{id}.json")))
}

/// The folder of an exported chat. Starts with the chat's id.
fn saved(home: &Path, id: &str) -> Option<PathBuf> {
    let start = format!("{id} ");
    let all = std::fs::read_dir(folder(home).ok()?).ok()?.flatten();
    all.map(|e| e.path()).find(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&start)))
}

/// Chats already read, with the time and size of their files.
type Known = HashMap<PathBuf, (Option<SystemTime>, u64, Arc<Chat>)>;

/// Every chat without pictures. Reads only changed files.
pub fn all(home: &Path) -> Res<Vec<Arc<Chat>>> {
    // Kept while MyAI runs.
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let dir = folder(home)?.join("history");
    let mut now = Known::new();
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let (path, Ok(about)) = (e.path(), e.metadata()) else { continue };
        let stamp = (about.modified().ok(), about.len());
        let chat = match known.remove(&path) {
            Some(x) if (x.0, x.1) == stamp => x.2,
            _ => {
                // Other files are not ours.
                let Some(mut c) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Chat>(&b).ok()) else {
                    continue;
                };
                if !file(home, &c.id).is_ok_and(|f| f == path) {
                    continue;
                }
                c.messages.iter_mut().for_each(|m| m.images.clear());
                Arc::new(c)
            }
        };
        now.insert(path, (stamp.0, stamp.1, chat));
    }
    let mut out: Vec<_> = now.values().map(|x| x.2.clone()).collect();
    *known = now;
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

/// The history list: titles, and whether an export or notes exist.
pub fn list(home: &Path) -> Res<Value> {
    // Exports and notes start with the chat's id.
    let ids = |dir: PathBuf| -> HashSet<String> {
        let names = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        names.filter_map(|n| Some(n.split_once(' ')?.0.to_string())).collect()
    };
    let (saved, notes) = (ids(folder(home)?), ids(folder(home)?.join("compact")));
    let chats: Vec<Value> = all(home)?.iter().map(|c| json!({
        "id": c.id, "title": c.title, "saved": saved.contains(&c.id), "notes": notes.contains(&c.id), "made": c.messages.iter().any(|m| m.made.iter().any(|x| !x.file.is_empty())),
        "project": c.project,
    })).collect();
    Ok(json!({ "folder": folder(home)?, "chats": chats }))
}

/// The notes of a compacted chat.
fn notes(home: &Path, id: &str) -> Option<PathBuf> {
    let start = format!("{id} ");
    let all = std::fs::read_dir(folder(home).ok()?.join("compact")).ok()?.flatten();
    all.map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&start)))
}

/// Saves the notes of a chat. New notes replace old ones.
pub fn compact(home: &Path, c: &Chat, text: &str) -> Res<PathBuf> {
    file(home, &c.id)?;
    let dir = folder(home)?.join("compact");
    std::fs::create_dir_all(&dir)?;
    let path = notes(home, &c.id).unwrap_or(dir.join(format!("{} {}.md", c.id, plain(&c.title))));
    std::fs::write(&path, format!("# {}\n\n{}\n", c.title, text.trim()))?;
    Ok(path)
}

/// A title that can be part of a file name.
fn plain(title: &str) -> String {
    let title: String = title.chars().map(|x| if x.is_alphanumeric() { x } else { ' ' }).collect();
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(50).collect();
    if title.trim().is_empty() { "chat".into() } else { title.trim().into() }
}

/// One chat in full, pictures included.
pub fn open(home: &Path, id: &str) -> Res<Value> {
    Ok(serde_json::from_slice(&std::fs::read(file(home, id)?).map_err(|_| "this chat is no longer in the folder")?)?)
}

/// Saves a chat to the history.
pub fn keep(home: &Path, c: &Chat) -> Res<()> {
    let path = file(home, &c.id)?;
    std::fs::create_dir_all(path.parent().ok_or("bad folder")?)?;
    // Write beside, then swap, so a crash never leaves half a chat.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(c)?)?;
    Ok(std::fs::rename(tmp, path)?)
}

/// Deletes a chat from the history. Exports stay.
pub fn delete(home: &Path, id: &str) -> Res<()> {
    Ok(std::fs::remove_file(file(home, id)?)?)
}

/// The file ending for a programming language.
fn ending(language: &str) -> &'static str {
    match language.to_lowercase().as_str() {
        "python" | "py" => "py",
        "javascript" | "js" => "js",
        "typescript" | "ts" => "ts",
        "jsx" => "jsx",
        "tsx" => "tsx",
        "html" => "html",
        "css" => "css",
        "json" => "json",
        "sql" => "sql",
        "rust" | "rs" => "rs",
        "java" => "java",
        "c" => "c",
        "cpp" | "c++" => "cpp",
        "csharp" | "cs" | "c#" => "cs",
        "go" => "go",
        "php" => "php",
        "ruby" | "rb" => "rb",
        "bash" | "sh" | "shell" => "sh",
        "powershell" | "ps1" => "ps1",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" => "xml",
        "svg" => "svg",
        "csv" => "csv",
        "markdown" | "md" => "md",
        _ => "txt",
    }
}

/// The code blocks in an answer: language and text.
fn code(text: &str) -> Vec<(String, String)> {
    let (mut out, mut now) = (vec![], None::<(String, String)>);
    for line in text.lines() {
        let fence = line.trim_start().strip_prefix("```");
        match (&mut now, fence) {
            (None, Some(lang)) => now = Some((lang.split_whitespace().next().unwrap_or("").into(), String::new())),
            (Some(_), Some(_)) => out.extend(now.take()),
            (Some((_, body)), None) => {
                body.push_str(line);
                body.push('\n');
            }
            _ => {}
        }
    }
    out.extend(now);
    out.retain(|x| !x.1.trim().is_empty());
    out
}

/// Exports a chat: text, pictures and code as files.
pub fn save(home: &Path, c: &Chat) -> Res<PathBuf> {
    keep(home, c)?;
    let dir = saved(home, &c.id).unwrap_or(folder(home)?.join(format!("{} {}", c.id, plain(&c.title))));
    std::fs::create_dir_all(&dir)?;
    let mut text = format!("# {}\n", c.title);
    let (mut pictures, mut pieces, mut documents) = (0, 0, 0);
    for m in &c.messages {
        let who = if m.role == "user" { "You" } else if m.role == "note" { "Notes on the chat up to here" } else if m.by.is_empty() { "Model" } else { &m.by };
        text.push_str(&format!("\n**{who}**\n\n"));
        for picture in &m.images {
            let (kind, data) = picture.split_once(";base64,").ok_or("bad picture")?;
            let ext = if kind.ends_with("png") { "png" } else { "jpg" };
            pictures += 1;
            let name = format!("image-{pictures}.{ext}");
            std::fs::write(dir.join(&name), base64::engine::general_purpose::STANDARD.decode(data)?)?;
            text.push_str(&format!("![Image {pictures}]({name})\n\n"));
        }
        for f in &m.files {
            documents += 1;
            let name = format!("file-{documents}.txt");
            std::fs::write(dir.join(&name), &f.text)?;
            text.push_str(&format!("[{}]({name})\n\n", f.name.replace(['[', ']', '\n'], " ")));
        }
        for x in m.made.iter().filter(|x| !x.file.is_empty()) {
            // A file may be gone. Save the rest.
            if std::fs::copy(crate::create::file(home, &x.file)?, dir.join(&x.file)).is_ok() {
                let mark = if x.kind == "image" { "!" } else { "" };
                text.push_str(&format!("{mark}[{} made for this]({})\n\n", x.kind, x.file));
            }
        }
        if let Some(name) = m.skill["name"].as_str() {
            text.push_str(&format!("`/{name}` "));
        }
        text.push_str(&format!("{}\n", m.content));
        for (language, body) in code(&m.content).into_iter().filter(|_| m.role == "assistant") {
            pieces += 1;
            std::fs::write(dir.join(format!("code-{pieces}.{}", ending(&language))), body)?;
        }
    }
    std::fs::write(dir.join("chat.md"), text)?;
    Ok(dir)
}

/// Opens the system's window to choose a folder or file. None if cancelled.
pub fn browse(file: bool) -> Res<Option<String>> {
    let mut cmd = match std::env::consts::OS {
        "windows" => {
            let mut c = Command::new("powershell");
            let (window, answer) = if file {
                ("OpenFileDialog -Property @{Title='Choose a model file';Filter='Model files (*.gguf)|*.gguf|All files|*.*'}", "FileName")
            } else {
                ("FolderBrowserDialog -Property @{Description='Choose a folder'}", "SelectedPath")
            };
            c.args(["-NoProfile", "-STA", "-Command", &format!(
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
                 $o=New-Object Windows.Forms.Form -Property @{{TopMost=$true}}; \
                 $d=New-Object Windows.Forms.{window}; \
                 if($d.ShowDialog($o) -eq 'OK'){{[Console]::Write($d.{answer})}}")]);
            c
        }
        "macos" => {
            let mut c = Command::new("osascript");
            let what = if file { "file with prompt \"Choose a model file\"" } else { "folder with prompt \"Choose a folder\"" };
            c.args(["-e", &format!("POSIX path of (choose {what})")]);
            c
        }
        _ => {
            let mut c = Command::new("zenity");
            c.arg("--file-selection").args((!file).then_some("--directory"));
            c
        }
    };
    let out = crate::run::quiet(&mut cmd).output().map_err(|_| "no window to choose from here; type the location instead")?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(Some(path).filter(|p| !p.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chats_are_kept_saved_and_deleted() {
        let home = std::env::temp_dir().join(format!("myai-chats-{}", std::process::id()));
        let place = home.join("My chats");
        assert!(set_folder(&home, "relative").is_err());
        std::fs::create_dir_all(&home).unwrap();
        set_folder(&home, &place.to_string_lossy()).unwrap();
        let say = |role: &str, content: &str| Message { role: role.into(), content: content.into(), ..Default::default() };
        let mut c = Chat {
            id: "2026-12-30-1530-ab12".into(),
            title: "../Sort: a \"list\"?".into(),
            messages: vec![say("user", "sort"), say("assistant", "Here:\n```python\nprint(1)\n```\nand\n```\nx\n```")],
            project: "p1".into(),
            ..Default::default()
        };
        c.messages[0].images = vec!["data:image/jpeg;base64,aGk=".into()];
        c.messages[0].files = vec![Attached { name: "../a.pdf".into(), text: "Report".into(), ..Default::default() }];
        let made = crate::create::store(&home, "image", "png", b"picture").unwrap();
        c.messages[1].made = vec![Made { kind: "image".into(), file: made.clone() }, Made { kind: "video".into(), file: "gone.webm".into() }];
        let dir = save(&home, &c).unwrap();
        assert_eq!(std::fs::read(dir.join(&made)).unwrap(), b"picture");
        assert_eq!(std::fs::read(dir.join("file-1.txt")).unwrap(), b"Report");
        assert_eq!(dir, place.join("2026-12-30-1530-ab12 Sort a list"));
        assert_eq!(std::fs::read(dir.join("image-1.jpg")).unwrap(), b"hi");
        assert_eq!(std::fs::read_to_string(dir.join("code-1.py")).unwrap(), "print(1)\n");
        assert!(dir.join("code-2.txt").exists());
        assert!(std::fs::read_to_string(dir.join("chat.md")).unwrap().contains("![Image 1](image-1.jpg)"));
        // A new title makes no second folder.
        c.title = "Other".into();
        assert_eq!(save(&home, &c).unwrap(), dir);
        assert_eq!(list(&home).unwrap()["chats"][0], json!({ "id": c.id, "title": "Other", "saved": true, "notes": false, "made": true, "project": "p1" }));
        assert_eq!(open(&home, &c.id).unwrap()["messages"][0]["content"], "sort");
        let md = compact(&home, &c, "- one").unwrap();
        assert_eq!(md, place.join("compact").join("2026-12-30-1530-ab12 Other.md"));
        c.title = "Third".into();
        assert_eq!(compact(&home, &c, "- two").unwrap(), md);
        assert_eq!(std::fs::read_to_string(&md).unwrap(), "# Third\n\n- two\n");
        delete(&home, &c.id).unwrap();
        assert!(md.exists());
        assert!(list(&home).unwrap()["chats"].as_array().unwrap().is_empty() && dir.join("chat.md").exists());
        for bad in ["../x", "", "a/b", "C:x"] {
            assert!(open(&home, bad).is_err() && delete(&home, bad).is_err());
        }
        std::fs::remove_dir_all(home).unwrap();
    }
}
