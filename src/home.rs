//! The data folder: chats, settings, skills, the engine and models.
//!
//! Usually %LOCALAPPDATA%\MyAI, or Library/Application Support/MyAI on a Mac. The Windows installer can choose
//! another one. A text file beside the program remembers it.

use crate::http::Res;
use crate::{hw, settings};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The file that names the data folder. The installer reads it too.
pub const NOTE: &str = "data-folder.txt";
/// The mark for UTF-8 text on Windows.
const MARK: &str = "\u{feff}";

/// %LOCALAPPDATA%\MyAI, or the same kind of place on other systems.
fn usual() -> Res<PathBuf> {
    if cfg!(not(windows)) {
        let home = std::env::home_dir().ok_or("the system did not say where to keep files")?;
        return Ok(home.join(if cfg!(target_os = "macos") { "Library/Application Support/MyAI" } else { ".local/share/MyAI" }));
    }
    Ok(Path::new(&std::env::var_os("LOCALAPPDATA").ok_or("Windows did not say where to keep files")?).join("MyAI"))
}

/// The folder named in that file, if any.
fn noted(program: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(program.join(NOTE)).ok()?;
    let text = text.trim_start_matches(MARK).trim();
    (!text.is_empty()).then(|| text.into())
}

/// Finds the data folder. MYAI_HOME comes first.
pub fn find(program: &Path) -> Res<PathBuf> {
    if let Some(x) = std::env::var_os("MYAI_HOME") {
        std::fs::create_dir_all(&x)?;
        return Ok(x.into());
    }
    if let Some(x) = noted(program) {
        // Do not start empty: it would look as if all chats were gone.
        if !x.is_dir() {
            return Err(format!("MyAI keeps its chats and settings in {}, and that folder cannot be found.\n\nIf it is on another drive, connect the drive and start MyAI again. To choose another folder, run the installer again.", x.display()).into());
        }
        return Ok(x);
    }
    let x = usual()?;
    std::fs::create_dir_all(&x).map_err(|e| format!("{} cannot be used: {e}", x.display()))?;
    Ok(x)
}

/// Is there nothing in the folder?
fn empty(folder: &Path) -> bool {
    std::fs::read_dir(folder).map_or(true, |mut x| x.next().is_none())
}

/// Moves the data from `from` to `to`. If it fails, the old folder stays in use.
pub fn settle(program: &Path, from: &Path, to: &Path) -> Res<()> {
    if !to.is_absolute() {
        return Err("give the full location of the folder".into());
    }
    // Windows ignores capitals in names.
    let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let (a, b) = (low(from), low(to));
    if a == b || empty(from) {
        std::fs::create_dir_all(to)?;
        return note(program, to);
    }
    if a.starts_with(&b) || b.starts_with(&a) {
        return Err("the new folder cannot be inside the old one, or the other way round".into());
    }
    if low(program).starts_with(&a) {
        return Err("the program is inside its data folder".into());
    }
    if !empty(to) {
        return Err(format!("{} is not empty. Choose an empty folder.", to.display()).into());
    }
    std::fs::create_dir_all(to)?;
    std::fs::remove_dir(to)?;
    // Quick on the same drive. Windows may hold a file for a moment.
    let quick = (0..10).any(|i| {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        std::fs::rename(from, to).is_ok()
    });
    let done = if quick { Ok(()) } else { copy_all(from, to) }.and_then(|_| readdress(from, to)).and_then(|_| note(program, to));
    if let Err(e) = done {
        if quick {
            std::fs::rename(to, from)?;
            let _ = readdress(to, from);
        } else {
            let _ = std::fs::remove_dir_all(to);
        }
        return Err(e);
    }
    // The new place works. Now delete the old copy.
    if !quick {
        std::fs::remove_dir_all(from).map_err(|e| format!("Everything was copied and MyAI uses the new folder, but the old one could not be deleted ({e}). You can delete it yourself: {}", from.display()))?;
    }
    Ok(())
}

/// Writes the file that names the data folder.
fn note(program: &Path, to: &Path) -> Res<()> {
    Ok(std::fs::write(program.join(NOTE), format!("{MARK}{}", to.display()))?)
}

/// Bytes in a folder.
fn size(folder: &Path) -> Res<u64> {
    let mut sum = 0;
    for x in std::fs::read_dir(folder)? {
        let x = x?;
        sum += if x.file_type()?.is_dir() { size(&x.path())? } else { x.metadata()?.len() };
    }
    Ok(sum)
}

/// Copies to another drive and checks the result.
fn copy_all(from: &Path, to: &Path) -> Res<()> {
    let need = size(from)?;
    if hw::disk_free(to) * 1024f64.powi(3) < need as f64 * 1.02 {
        return Err(format!("there is not enough space for {:.1} GB", need as f64 / 1e9).into());
    }
    copy(from, to)?;
    if size(to)? == need { Ok(()) } else { Err("the copy is not complete".into()) }
}

/// Copies a folder with all in it.
fn copy(from: &Path, to: &Path) -> Res<()> {
    std::fs::create_dir_all(to)?;
    for x in std::fs::read_dir(from)? {
        let x = x?;
        let (kind, new) = (x.file_type()?, to.join(x.file_name()));
        // Do not follow links out of the folder.
        if kind.is_symlink() {
            return Err(format!("{} is a link to another folder", x.path().display()).into());
        }
        if kind.is_dir() {
            copy(&x.path(), &new)?;
        } else {
            std::fs::copy(x.path(), &new).map_err(|e| format!("{}: {e}", x.path().display()))?;
        }
    }
    Ok(())
}

/// Corrects the folder names inside the settings.
fn readdress(from: &Path, to: &Path) -> Res<()> {
    fn change(v: &mut Value, from: &str, to: &str) {
        match v {
            Value::String(s) => {
                let same = s.get(..from.len()).is_some_and(|x| x.eq_ignore_ascii_case(from));
                if same && (s.len() == from.len() || s[from.len()..].starts_with(['\\', '/'])) {
                    *s = format!("{to}{}", &s[from.len()..]);
                }
            }
            Value::Array(x) => x.iter_mut().for_each(|v| change(v, from, to)),
            Value::Object(x) => x.values_mut().for_each(|v| change(v, from, to)),
            _ => {}
        }
    }
    let old = settings::read(to);
    if old == json!({}) {
        return Ok(());
    }
    for (key, value) in old.as_object().into_iter().flatten() {
        let mut new = value.clone();
        change(&mut new, &from.to_string_lossy(), &to.to_string_lossy());
        if new != *value {
            settings::set(to, key, new)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_moves_with_everything_in_it() {
        let base = std::env::temp_dir().join(format!("myai-home-{}", std::process::id()));
        let (program, old, new) = (base.join("program"), base.join("old"), base.join("new ä").join("data"));
        std::fs::create_dir_all(&program).unwrap();
        std::fs::create_dir_all(old.join("chats/history")).unwrap();
        std::fs::write(old.join("chats/history/a.json"), "hello").unwrap();
        let beside = format!("{}-2", old.display());
        settings::set(&old, "models", json!([old.join("models"), "E:\\AI Models", beside])).unwrap();

        // Something else is in the new folder: nothing happens to either.
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("mine.txt"), "x").unwrap();
        assert!(settle(&program, &old, &new).is_err() && old.join("chats").is_dir() && noted(&program).is_none());
        std::fs::remove_file(new.join("mine.txt")).unwrap();
        assert!(settle(&program, &old, &old.join("inside")).is_err() && settle(&program, &old, &base).is_err());
        assert!(settle(&program, &old, Path::new("data")).is_err());

        settle(&program, &old, &new).unwrap();
        assert!(!old.exists() && std::fs::read_to_string(new.join("chats/history/a.json")).unwrap() == "hello");
        assert_eq!(settings::read(&new)["models"], json!([new.join("models"), "E:\\AI Models", beside]));
        assert_eq!(noted(&program).unwrap(), new);
        // Installing again over the same folder changes nothing.
        settle(&program, &new, &new).unwrap();
        assert!(new.join("settings.json").is_file());

        // The way to another drive: copied, and complete.
        let far = base.join("far");
        copy_all(&new, &far).unwrap();
        assert_eq!(size(&far).unwrap(), size(&new).unwrap());

        // A drive that is not connected is no reason to start from nothing.
        std::fs::rename(&new, base.join("away")).unwrap();
        assert!(find(&program).is_err() && !new.exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
