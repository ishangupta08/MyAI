//! Choices that last: where models and chats are kept.
//!
//! They are in settings.json beside the catalogue. Projects and the key for tablets are kept there too.
//! A missing or damaged file counts as no choices made.

use crate::http::Res;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// All settings.
pub fn read(home: &Path) -> Value {
    let bytes = std::fs::read(home.join("settings.json")).unwrap_or_default();
    serde_json::from_slice(&bytes).ok().filter(Value::is_object).unwrap_or(json!({}))
}

/// Changes one setting and leaves the others.
pub fn set(home: &Path, key: &str, value: Value) -> Res<()> {
    // One at a time, or two changes at the same moment would undo each other.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut all = read(home);
    all[key] = value;
    // Write beside, then swap: a crash never leaves half a file, which would forget every choice.
    let tmp = home.join("settings.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&all)?)?;
    Ok(std::fs::rename(tmp, home.join("settings.json"))?)
}

/// Checks that files can be kept in a folder, and makes it if needed.
pub fn usable(path: &str) -> Res<PathBuf> {
    let path = Path::new(path.trim());
    if !path.is_absolute() {
        let example = if cfg!(windows) { "D:\\AI models" } else { "/home/me/models" };
        return Err(format!("give the full location, such as {example}").into());
    }
    std::fs::create_dir_all(path).map_err(|e| format!("this folder cannot be used: {e}"))?;
    let test = path.join(".myai-test");
    std::fs::write(&test, "").map_err(|e| format!("this folder cannot be written to: {e}"))?;
    std::fs::remove_file(test)?;
    Ok(path.into())
}

/// Folders that may hold models: the one for new downloads first, then earlier ones.
pub fn model_folders(home: &Path) -> Vec<PathBuf> {
    let all = read(home);
    let mut out: Vec<PathBuf> = all["models"].as_array().into_iter().flatten().filter_map(|x| Some(x.as_str()?.into())).collect();
    let usual = std::path::absolute(home.join("models")).unwrap_or_else(|_| home.join("models"));
    if !out.contains(&usual) {
        out.push(usual);
    }
    out
}

/// True until the user has said where models should go.
pub fn undecided(home: &Path) -> bool {
    !read(home)["models"].is_array()
}

/// New downloads go here from now on. The earlier folders stay on the list, so the models in them keep
/// working.
pub fn set_model_folder(home: &Path, path: &str) -> Res<()> {
    let new = usable(path)?;
    let mut all = model_folders(home);
    all.retain(|x| *x != new);
    all.insert(0, new);
    set(home, "models", json!(all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_changes_made_at_the_same_moment() {
        let home = std::env::temp_dir().join(format!("myai-settings-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::thread::scope(|s| {
            for i in 0..20 {
                let home = &home;
                s.spawn(move || set(home, &format!("k{i}"), json!(i)).unwrap());
            }
        });
        let all = read(&home);
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(all.as_object().unwrap().len(), 20);
    }
}
