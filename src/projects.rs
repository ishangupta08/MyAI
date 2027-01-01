//! Projects: groups of chats with shared skills.
//!
//! They are kept in settings.json. A chat stores only the id of its project.

use crate::http::Res;
use crate::settings;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// All projects.
pub fn list(home: &Path) -> Value {
    Some(settings::read(home)["projects"].take()).filter(Value::is_array).unwrap_or(json!([]))
}

/// Changes a project, or adds one if `id` is empty.
pub fn save(home: &Path, id: &str, name: &str, skills: &Value) -> Res<Value> {
    let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    if name.is_empty() {
        return Err("give the project a name".into());
    }
    let skills: Vec<&str> = skills.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut all = list(home);
    let all = all.as_array_mut().ok_or("bad settings")?;
    if all.iter().any(|p| p["id"] != id && p["name"].as_str().is_some_and(|n| n.to_lowercase() == name.to_lowercase())) {
        return Err(format!("there is already a project called {name}").into());
    }
    let id = if id.is_empty() {
        // Never use an old number: deleted projects leave it in chats.
        let new = format!("p{}", SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis());
        all.push(json!({ "id": new }));
        new
    } else {
        id.into()
    };
    let p = all.iter_mut().find(|p| p["id"] == id).ok_or("this project no longer exists")?;
    *p = json!({ "id": id, "name": name, "skills": skills });
    settings::set(home, "projects", json!(all))?;
    Ok(json!({ "id": id }))
}

/// Deletes a project. Its chats stay.
pub fn delete(home: &Path, id: &str) -> Res<()> {
    let mut all = list(home);
    all.as_array_mut().ok_or("bad settings")?.retain(|p| p["id"] != id);
    settings::set(home, "projects", all)
}

/// Follows a skill that gets a new name.
pub fn renamed(home: &Path, old: &str, new: &str) -> Res<()> {
    let mut all = list(home);
    let mut found = false;
    for s in all.as_array_mut().into_iter().flatten().filter_map(|p| p["skills"].as_array_mut()).flatten() {
        if s == old {
            *s = json!(new);
            found = true;
        }
    }
    if found { settings::set(home, "projects", all) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_keep_their_skills() {
        let home = std::env::temp_dir().join(format!("myai-projects-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        settings::set(&home, "chats", json!("D:\\x")).unwrap();
        assert_eq!(list(&home), json!([]));
        let id = save(&home, "", " Shop  site ", &json!(["explain"])).unwrap()["id"].as_str().unwrap().to_string();
        assert!(save(&home, "", "shop SITE", &json!([])).is_err() && save(&home, "", " ", &json!([])).is_err());
        assert!(save(&home, "p1", "Other", &json!([])).is_err());
        save(&home, &id, "Shop", &json!(["explain", "proofread"])).unwrap();
        renamed(&home, "explain", "teach").unwrap();
        assert_eq!(list(&home), json!([{ "id": id, "name": "Shop", "skills": ["teach", "proofread"] }]));
        delete(&home, &id).unwrap();
        assert_eq!(settings::read(&home), json!({ "chats": "D:\\x", "projects": [] }));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
