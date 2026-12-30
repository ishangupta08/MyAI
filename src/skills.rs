//! Skills: instructions for one kind of job, used only when asked for with "/name".
//! Each is a folder with a SKILL.md, the same form Claude uses, so those work here too.
//!
//! A SKILL.md starts with a few settings between two "---" lines (the name and a description) and goes
//! on with the instructions in plain text. Nothing in a skill is run as a program; the text is given to
//! the model, no more.

use crate::http::Res;
use crate::projects;
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

/// The longest instructions worth keeping; no small model has room for more.
const MOST: usize = 100_000;

/// The skills a new user finds: name, description, instructions.
const STARTERS: [(&str, &str, &str); 4] = [
    ("summarize", "Shortens a text or document to its main points",
     "Summarize what the user gives you.\n\n- Start with one sentence that says the most important thing.\n- Then give 3 to 6 short bullet points with the facts, names, numbers and dates that matter.\n- Say what is still open or undecided, if anything.\n- Use the language of the text. Add nothing that it does not say."),
    ("proofread", "Corrects spelling and grammar without changing the style",
     "Correct the user's text.\n\n- Fix spelling, grammar and punctuation. Keep the meaning, tone and wording otherwise.\n- Give the corrected text first, complete and ready to copy.\n- Then list the changes that matter in a few short bullet points. If nothing was wrong, say so."),
    ("explain", "Explains something in simple words with an example",
     "Explain what the user asks about to someone who is new to it.\n\n- Start with the answer in one or two plain sentences.\n- Give one concrete everyday example.\n- Explain any technical word the first time you use it.\n- Say so if you are not sure about something."),
    ("review-code", "Looks for bugs in code and suggests fixes",
     "Review the user's code.\n\n- List real problems first, the most serious on top: wrong results, crashes, security, lost data.\n- For each, name the line or function, say what goes wrong with which input, and show the fix.\n- Leave out matters of taste. If you find no problem, say so."),
];

/// A SKILL.md taken apart.
struct Skill {
    description: String,
    /// Other settings at the top of the file. Not used here, but kept.
    other: String,
    text: String,
}

/// The skills folder. The first time, it is made and filled with the starters.
fn folder(home: &Path) -> Res<PathBuf> {
    let dir = std::path::absolute(home.join("skills"))?;
    if !dir.exists() {
        std::fs::create_dir_all(&dir)?;
        for (name, description, text) in STARTERS {
            write(&dir, name, &Skill { description: description.into(), other: String::new(), text: text.into() })?;
        }
    }
    Ok(dir)
}

/// The folder to open in the file manager.
pub fn show(home: &Path) -> Res<PathBuf> {
    folder(home)
}

/// Names are typed after "/" and are folders, so only plain ones will do.
fn good(name: &str) -> bool {
    (1..=40).contains(&name.len()) && !name.starts_with('-') && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

/// "PDF Forms!" becomes "pdf-forms".
fn tidy(name: &str) -> String {
    let plain: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    let mut out = plain.split_whitespace().collect::<Vec<_>>().join("-");
    out.truncate(40);
    out.trim_end_matches('-').into()
}

/// Takes a SKILL.md apart. Without settings at the top, all of it is instructions.
fn parse(file: &str) -> (String, Skill) {
    let file = file.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let parts = file.strip_prefix("---\n").and_then(|x| x.split_once("\n---"));
    let Some((top, rest)) = parts else {
        return (String::new(), Skill { description: String::new(), other: String::new(), text: file.trim().into() });
    };
    let (mut name, mut description, mut other) = (String::new(), String::new(), String::new());
    let mut lines = top.lines().peekable();
    while let Some(line) = lines.next() {
        // A value may go on in indented lines.
        let mut more = vec![];
        while let Some(l) = lines.next_if(|l| l.starts_with([' ', '\t']) || l.is_empty()) {
            more.push(l);
        }
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        let into = match key {
            "name" => &mut name,
            "description" => &mut description,
            _ => {
                for l in [line].iter().chain(&more) {
                    other.push_str(l);
                    other.push('\n');
                }
                continue;
            }
        };
        let first = value.trim();
        let first = if [">", "|", ">-", "|-", ">+", "|+"].contains(&first) { "" } else { first };
        let all = [first].into_iter().chain(more.iter().map(|l| l.trim())).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        *into = match all.as_bytes() {
            [b'"', .., b'"'] => serde_json::from_str(&all).unwrap_or_else(|_| all.trim_matches('"').into()),
            [b'\'', .., b'\''] => all[1..all.len() - 1].replace("''", "'"),
            _ => all,
        };
    }
    let text = rest.split_once('\n').map_or("", |x| x.1).trim().into();
    (name, Skill { description, other, text })
}

/// Writes a SKILL.md.
fn write(dir: &Path, name: &str, s: &Skill) -> Res<()> {
    let dir = dir.join(name);
    std::fs::create_dir_all(&dir)?;
    let text = format!("---\nname: {name}\ndescription: {}\n{}---\n\n{}\n", json!(s.description), s.other, s.text.trim());
    // Write beside, then swap: a crash never leaves half a skill.
    let tmp = dir.join("SKILL.tmp");
    std::fs::write(&tmp, text)?;
    Ok(std::fs::rename(tmp, dir.join("SKILL.md"))?)
}

/// All skills, by name. Folders without a usable SKILL.md are passed over.
pub fn list(home: &Path) -> Res<Value> {
    let mut out = vec![];
    for e in std::fs::read_dir(folder(home)?)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(file) = std::fs::read(e.path().join("SKILL.md")).ok().filter(|b| good(&name) && b.len() <= MOST) else { continue };
        let s = parse(&String::from_utf8_lossy(&file)).1;
        // Scripts and extra pages that a skill may bring are not used.
        let more = std::fs::read_dir(e.path()).is_ok_and(|d| d.count() > 1);
        out.push((name.clone(), json!({ "name": name, "description": s.description, "text": s.text, "more": more })));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out.into_iter().map(|x| x.1).collect())
}

/// Adds a skill, or changes `old`, which may get a new name.
pub fn save(home: &Path, old: &str, name: &str, description: &str, text: &str) -> Res<Value> {
    let (dir, name) = (folder(home)?, tidy(name));
    if !good(&name) {
        return Err("give it a short name with letters or digits, such as weekly-report".into());
    }
    if text.trim().is_empty() {
        return Err("write what the model should do".into());
    }
    if text.len() > MOST {
        return Err("these instructions are too long".into());
    }
    let changed = good(old) && dir.join(old).join("SKILL.md").exists();
    if (!changed || old != name) && dir.join(&name).exists() {
        return Err(format!("there is already a skill called /{name}").into());
    }
    let mut other = String::new();
    if changed {
        other = parse(&std::fs::read_to_string(dir.join(old).join("SKILL.md"))?).1.other;
        if old != name {
            std::fs::rename(dir.join(old), dir.join(&name))?;
            projects::renamed(home, old, &name)?;
        }
    }
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    write(&dir, &name, &Skill { description, other, text: text.into() })?;
    Ok(json!({ "name": name }))
}

/// Removes the skill. Files someone else put beside it stay.
pub fn delete(home: &Path, name: &str) -> Res<()> {
    if !good(name) {
        return Err("bad skill name".into());
    }
    let dir = folder(home)?.join(name);
    std::fs::remove_file(dir.join("SKILL.md"))?;
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// Reads a skill someone chose, a text file or a zip with a SKILL.md, for them to check before it is saved.
pub fn import(file: &str, bytes: &[u8]) -> Res<Value> {
    let (mut name, mut text, mut more) = (file.rsplit_once('.').map_or(file, |x| x.0).to_string(), vec![], false);
    if bytes.starts_with(b"PK") {
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "this file is damaged")?;
        let names: Vec<String> = zip.file_names().flatten().map(|n| n.into_owned()).filter(|n| !n.ends_with('/')).collect();
        // The one nearest the top, if there are several.
        let found = names.iter().filter(|n| n.rsplit('/').next() == Some("SKILL.md")).min_by_key(|n| n.matches('/').count());
        let inside = found.ok_or("this file has no SKILL.md in it")?.clone();
        more = names.len() > 1;
        if let Some(dir) = inside.strip_suffix("/SKILL.md") {
            name = dir.rsplit('/').next().unwrap_or(dir).into();
        }
        zip.by_name(&inside)?.take(MOST as u64 + 1).read_to_end(&mut text)?;
    } else {
        text.extend_from_slice(&bytes[..bytes.len().min(MOST + 1)]);
    }
    if text.len() > MOST {
        return Err("these instructions are too long".into());
    }
    let text = String::from_utf8(text).ok().filter(|t| !t.contains('\0')).ok_or("this is not a text file")?;
    let (own, s) = parse(&text);
    let name = tidy(if own.is_empty() { &name } else { &own });
    Ok(json!({ "name": if name == "skill" { "" } else { &name }, "description": s.description, "text": s.text, "more": more }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn skills_are_added_changed_and_deleted() {
        let home = std::env::temp_dir().join(format!("myai-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let names = || list(&home).unwrap().as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(names(), ["explain", "proofread", "review-code", "summarize"]);
        assert_eq!(save(&home, "", "Weekly Report!", "Says \"hi\":\n twice", "Do it.").unwrap()["name"], "weekly-report");
        assert!(save(&home, "", "weekly report", "", "Again.").is_err());
        assert!(save(&home, "", "../..", "", "x").is_err() && save(&home, "", "empty", "", " ").is_err());
        // What this app doesn't know stays, and so does a file beside it.
        let dir = home.join("skills");
        std::fs::write(dir.join("weekly-report/SKILL.md"), "---\nname: weekly-report\nallowed-tools:\n  - Read\ndescription: >-\n  Two\n  lines\n---\nBody\n---\nmore").unwrap();
        std::fs::write(dir.join("weekly-report/notes.txt"), "mine").unwrap();
        let s = list(&home).unwrap()[4].clone();
        assert_eq!((&s["description"], &s["text"], &s["more"]), (&json!("Two lines"), &json!("Body\n---\nmore"), &json!(true)));
        save(&home, "weekly-report", "report", "New", "Better").unwrap();
        let file = std::fs::read_to_string(dir.join("report/SKILL.md")).unwrap();
        assert_eq!(file, "---\nname: report\ndescription: \"New\"\nallowed-tools:\n  - Read\n---\n\nBetter\n");
        delete(&home, "report").unwrap();
        assert!(delete(&home, "../report").is_err());
        assert!(dir.join("report/notes.txt").exists() && !names().contains(&"report".into()));
        // Deleted starters do not come back.
        for n in names() {
            delete(&home, &n).unwrap();
        }
        assert!(names().is_empty());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn skills_made_for_claude_can_be_added() {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, text) in [("pdf-forms/more/SKILL.md", "no"), ("pdf-forms/SKILL.md", "---\r\ndescription: 'It''s good'\r\n---\r\n# Do\r\n"), ("pdf-forms/run.py", "x")] {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        let v = import("x.skill", &z.finish().unwrap().into_inner()).unwrap();
        assert_eq!(v, json!({ "name": "pdf-forms", "description": "It's good", "text": "# Do", "more": true }));
        assert_eq!(import("My notes.md", b"Just do it.").unwrap(), json!({ "name": "my-notes", "description": "", "text": "Just do it.", "more": false }));
        assert_eq!(import("SKILL.md", b"x").unwrap()["name"], "");
        assert!(import("a.md", b"\0\xff").is_err());
    }
}
