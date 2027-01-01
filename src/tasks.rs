//! The queue of images, recordings and videos.
//!
//! Finished things stay in it too. It is saved in created/tasks.json. app.rs does the work.

use crate::{create, settings};
use crate::http::Res;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The most that can wait.
const MOST: usize = 200;

/// How far a task is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum At {
    #[default]
    Waiting,
    Making,
    Done,
    Failed,
}

/// One thing to make, or a finished one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub id: String,
    /// "image", "video" or "speech".
    pub kind: String,
    /// The id and name of the model.
    pub model: String,
    pub by: String,
    pub title: String,
    pub text: String,
    pub width: u64,
    pub height: u64,
    pub seconds: f64,
    pub voice: String,
    /// Pictures to change, by file name.
    pub pictures: Vec<String>,
    /// Its project, and the chat that planned it.
    pub project: String,
    pub chat: String,
    pub at: At,
    /// Asked for directly: goes ahead even if the queue is paused.
    pub now: bool,
    /// The finished file, or the error.
    pub file: String,
    pub error: String,
    /// When it began, in milliseconds since 1970, and the seconds it took.
    pub began: u64,
    pub took: u64,
}

/// The whole queue.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tasks {
    /// Paused: nothing new starts.
    pub paused: bool,
    pub list: Vec<Task>,
    /// The kinds switched on. Other tasks wait out of sight.
    #[serde(skip)]
    pub on: Vec<String>,
    /// Goes up with every change, so the page knows when to ask.
    #[serde(skip_deserializing)]
    pub version: u64,
}

/// The time in milliseconds since 1970.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64)
}

/// The file that holds the queue.
fn place(home: &Path) -> Res<PathBuf> {
    Ok(create::folder(home)?.join("tasks.json"))
}

/// The kinds the user switched on. None at first.
pub fn switched_on(home: &Path) -> Vec<String> {
    settings::read(home)["make"].as_array().into_iter().flatten().filter_map(|x| Some(x.as_str()?.to_string())).collect()
}

impl Tasks {
    /// What waits and may be made.
    fn waiting(&self) -> impl Iterator<Item = &Task> + Clone {
        self.list.iter().filter(|x| x.at == At::Waiting && self.on.contains(&x.kind))
    }

    /// Loads the last list. It starts paused, so opening MyAI starts no work.
    pub fn load(home: &Path) -> Tasks {
        let bytes = place(home).and_then(|p| Ok(std::fs::read(p)?)).unwrap_or_default();
        let mut t: Tasks = serde_json::from_slice(&bytes).unwrap_or_default();
        for x in t.list.iter_mut().filter(|x| matches!(x.at, At::Making | At::Waiting)) {
            (x.at, x.now) = (At::Waiting, false);
            t.paused = true;
        }
        t.version = now();
        t.on = switched_on(home);
        t
    }

    /// Saves the list. Call it after every change.
    pub fn save(&mut self, home: &Path) -> Res<()> {
        self.version += 1;
        let path = place(home)?;
        std::fs::create_dir_all(path.parent().ok_or("bad folder")?)?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        Ok(std::fs::rename(tmp, path)?)
    }

    /// The task with this id.
    pub fn find(&mut self, id: &str) -> Option<&mut Task> {
        self.list.iter_mut().find(|x| x.id == id)
    }

    /// The next task.
    pub fn next(&self) -> Option<&Task> {
        let mut waiting = self.waiting();
        waiting.clone().find(|x| x.now).or_else(|| waiting.next().filter(|_| !self.paused))
    }

    /// Is nothing waiting or being made?
    fn idle(&self) -> bool {
        self.waiting().next().is_none() && !self.list.iter().any(|x| x.at == At::Making)
    }

    /// Adds tasks. "now" makes them at once, "queue" starts the queue, "later" waits.
    pub fn add(&mut self, new: Vec<Task>, start: &str) -> Res<()> {
        if new.is_empty() {
            return Err("there is nothing to add".into());
        }
        if self.list.iter().filter(|x| x.at == At::Waiting).count() + new.len() > MOST {
            return Err(format!("the queue is full: at most {MOST} can wait").into());
        }
        match start {
            "now" if self.idle() => self.paused = false,
            "queue" => self.paused = false,
            "later" if self.idle() => self.paused = true,
            _ => {}
        }
        let first = now();
        for (i, mut x) in new.into_iter().enumerate() {
            // No number twice.
            let mut id = first + i as u64;
            while self.list.iter().any(|o| o.id == format!("t{id}")) {
                id += 1;
            }
            (x.id, x.at, x.now) = (format!("t{id}"), At::Waiting, start == "now");
            self.list.push(x);
        }
        Ok(())
    }

    /// Moves a waiting task up or down.
    pub fn shift(&mut self, id: &str, forward: bool) {
        let waiting: Vec<usize> = (0..self.list.len()).filter(|&i| self.list[i].at == At::Waiting && self.on.contains(&self.list[i].kind)).collect();
        let Some(at) = waiting.iter().position(|&i| self.list[i].id == id) else { return };
        let other = if forward { at.checked_sub(1) } else { Some(at + 1) };
        if let Some(&to) = other.and_then(|i| waiting.get(i)) {
            self.list.swap(waiting[at], to);
        }
    }

    /// Tasks follow their chat to another project.
    pub fn move_chat(&mut self, chat: &str, project: &str) {
        for x in self.list.iter_mut().filter(|x| !chat.is_empty() && x.chat == chat) {
            x.project = project.into();
        }
    }

    /// Removes a task. Returns the files only it used.
    pub fn remove(&mut self, id: &str) -> Res<Vec<String>> {
        let i = self.list.iter().position(|x| x.id == id).ok_or("this is no longer in the list")?;
        if self.list[i].at == At::Making {
            return Err("this is being made. Stop it first.".into());
        }
        let x = self.list.remove(i);
        let used = |f: &String| self.list.iter().any(|o| o.file == *f || o.pictures.contains(f));
        Ok(x.pictures.into_iter().chain([x.file]).filter(|f| !f.is_empty() && !used(f)).collect())
    }

    /// The short form for the page.
    pub fn brief(&self) -> Value {
        json!({
            "version": self.version, "paused": self.paused,
            "waiting": self.waiting().count(),
            "task": self.list.iter().find(|x| x.at == At::Making).map(|x| &x.id),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some(names: &[&str]) -> Vec<Task> {
        names.iter().map(|n| Task { kind: "image".into(), text: n.to_string(), ..Default::default() }).collect()
    }
    fn order(t: &Tasks) -> String {
        t.list.iter().map(|x| x.text.as_str()).collect()
    }

    #[test]
    fn tasks_are_made_in_turn() {
        let mut t = Tasks { on: vec!["image".into()], ..Default::default() };
        t.add(some(&["a", "b", "c"]), "later").unwrap();
        assert!(t.paused && t.next().is_none(), "planned work waits for the user");
        // One thing asked for directly does not start the rest.
        t.add(some(&["d"]), "now").unwrap();
        assert_eq!((t.paused, t.next().unwrap().text.as_str()), (true, "d"));
        let id = t.next().unwrap().id.clone();
        t.find(&id).unwrap().at = At::Done;
        assert!(t.next().is_none());
        t.paused = false;
        let ids: Vec<_> = t.list.iter().map(|x| x.id.clone()).collect();
        assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 4);
        t.shift(&ids[2], true);
        t.shift(&ids[0], true);
        assert_eq!((order(&t).as_str(), t.next().unwrap().text.as_str()), ("acbd", "a"));
        t.shift(&ids[1], false);
        assert_eq!(order(&t), "acbd", "the last one cannot go further back");
        // A running queue goes on when something is added for later.
        t.add(some(&["e"]), "later").unwrap();
        assert!(!t.paused);
        // Switched off in Settings: nothing is made, and nothing is lost.
        t.on.clear();
        assert!(t.next().is_none() && t.brief()["waiting"] == 0 && t.list.len() == 5);
        t.on.push("image".into());
        assert!(t.next().is_some());
        t.find(&ids[0]).unwrap().at = At::Making;
        assert!(t.remove(&ids[0]).is_err());
        assert!(t.add(some(&["x"; MOST]), "now").is_err() && t.add(vec![], "now").is_err());
    }

    #[test]
    fn the_list_survives_a_restart() {
        let home = std::env::temp_dir().join(format!("myai-tasks-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut t = Tasks::load(&home);
        assert!(t.list.is_empty() && !t.paused);
        t.add(some(&["a", "b"]), "queue").unwrap();
        (t.list[0].at, t.list[0].chat, t.list[0].pictures) = (At::Making, "c1".into(), vec!["p.png".into()]);
        (t.list[1].at, t.list[1].file, t.list[1].pictures) = (At::Done, "b.png".into(), vec!["p.png".into()]);
        t.move_chat("c1", "p7");
        t.move_chat("", "p8");
        t.save(&home).unwrap();
        let mut t = Tasks::load(&home);
        assert!(t.paused && t.list[0].at == At::Waiting && t.list[0].project == "p7" && t.list[1].project.is_empty());
        // A picture that another task still needs stays.
        let id = t.list[1].id.clone();
        assert_eq!(t.remove(&id).unwrap(), ["b.png"]);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
