//! Usage statistics, sent only if the user agrees.
//!
//! They show the makers of MyAI which computers and models it is used with and what fails. The page asks
//! once; until the answer is yes, nothing leaves the computer. The list of what may be sent is short and is
//! all in this file: `about` (the computer), `started` (a model) and `FEATURES`, and whether the engine quit. What people write, their
//! files, folder names and the text of error messages are never part of it.
//!
//! It goes to PostHog, a service that draws charts of such events. KEY says which project there. Without a
//! key the page does not ask and nothing is sent.

use crate::http::Res;
use crate::hw::Profile;
use crate::settings;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The project key from PostHog, "phc_…". It can only add events, not read them, so it may be public.
const KEY: &str = "phc_pD6rJa9rck3jokNzwRQxgTJs9dQSVdE8Nezx6cc3EgRa";
/// PostHog's computers in the EU. A project in the US needs https://us.i.posthog.com.
const PLACE: &str = "https://eu.i.posthog.com";

/// What the page may report as used, each once per start of MyAI.
const FEATURES: [&str; 9] =
    ["chat", "deep thinking", "skills", "images", "documents", "voice typing", "compact chat", "export chat", "tablet"];

/// What the statistics need: the settings folder, facts about the computer, where to send them, and what has
/// gone out since MyAI was opened.
pub struct Usage {
    home: PathBuf,
    about: Value,
    key: String,
    place: String,
    sent: Arc<Mutex<Vec<Value>>>,
    used: Mutex<Vec<&'static str>>,
}

/// Opens a lock, even if another request crashed while holding it.
fn held<T>(x: &Mutex<T>) -> MutexGuard<'_, T> {
    x.lock().unwrap_or_else(|e| e.into_inner())
}

/// The computer, as far as it matters for speed.
fn about(p: &Profile) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"), "system": sysinfo::System::name(), "system version": sysinfo::System::os_version(),
        "graphics card": p.gpu.as_ref().map_or("none", |g| &g.name),
        "graphics memory GB": p.gpu.as_ref().map(|g| g.vram_total.round()), "memory GB": p.ram_total.round(),
    })
}

/// How starting a model went. `step` is where it failed, without saying why.
pub fn started(id: &str, quant: &str, downloaded: bool, result: &str, step: Option<&str>, speed: Option<(f64, f64)>) -> Value {
    let tenth = |x: f64| (x * 10.0).round() / 10.0;
    json!({
        "model": id, "version of model": quant, "downloaded now": downloaded, "result": result, "failed while": step,
        "tokens per second": speed.map(|s| tenth(s.0)), "estimated tokens per second": speed.map(|s| tenth(s.1)),
    })
}

impl Usage {
    /// Prepares everything and sends nothing.
    pub fn new(home: &Path, p: &Profile) -> Usage {
        let (mut key, mut place) = (KEY.to_string(), PLACE.to_string());
        // For trying it out: a stand-in for PostHog on this computer, and nowhere else.
        if let Some(x) = std::env::var("MYAI_USAGE_TEST").ok().filter(|x| x.starts_with("http://127.0.0.1:")) {
            (key, place) = ("test".into(), x);
        }
        Usage { home: home.into(), about: about(p), key, place, sent: Default::default(), used: Default::default() }
    }

    /// The random number of this copy of MyAI. There is one only while the user agrees.
    fn id(&self) -> Option<String> {
        let saved = settings::read(&self.home);
        saved["usage"]["id"].as_str().filter(|_| !self.key.is_empty() && saved["usage"]["on"] == true).map(Into::into)
    }

    /// The answer to the question, or a change of mind. Switching off forgets the number, so that agreeing
    /// again later does not connect to what was sent before.
    pub fn agree(&self, on: bool) -> Res<()> {
        if on == self.id().is_some() && !settings::read(&self.home)["usage"].is_null() {
            return Ok(());
        }
        settings::set(&self.home, "usage", if on { json!({ "on": true, "id": uuid(now())? }) } else { json!({ "on": false }) })?;
        held(&self.used).clear();
        held(&self.sent).clear();
        self.opened();
        Ok(())
    }

    /// For the page: whether to ask, how the switch stands, and what has gone out.
    pub fn status(&self) -> Value {
        json!({
            "available": !self.key.is_empty(), "on": settings::read(&self.home)["usage"]["on"], "id": self.id(),
            "about": self.about, "features": FEATURES, "sent": *held(&self.sent),
        })
    }

    /// Tells that MyAI was opened, if the user agreed. The same goes for everything below.
    pub fn opened(&self) {
        self.send("app opened", json!({}));
    }

    /// Only names on the list count, whatever the page says.
    pub fn feature(&self, name: &str) {
        let Some(name) = FEATURES.iter().find(|x| **x == name).filter(|_| self.id().is_some()) else { return };
        let mut used = held(&self.used);
        if !used.contains(name) {
            used.push(name);
            self.send("feature used", json!({ "feature": name }));
        }
    }

    /// Sends one event in the background. If that fails it is dropped: MyAI also works offline.
    pub fn send(&self, event: &'static str, mut details: Value) {
        let Some(id) = self.id() else { return };
        for (k, v) in self.about.as_object().into_iter().flatten() {
            details[k] = v.clone();
        }
        let (place, key, sent) = (self.place.clone(), self.key.clone(), self.sent.clone());
        std::thread::spawn(move || {
            let at = now();
            let ok = post(&place, &key, &id, event, &details, at).is_ok();
            let mut sent = held(&sent);
            sent.push(json!({ "event": event, "at": time(at), "details": details, "arrived": ok }));
            // The page shows the latest ones.
            let extra = sent.len().saturating_sub(100);
            sent.drain(..extra);
        });
    }
}

/// PostHog's format: https://posthog.com/docs/api/capture-v1
fn post(place: &str, key: &str, id: &str, event: &str, details: &Value, at: u64) -> Res<()> {
    let mut properties = details.clone();
    // Do not look up where the internet address is.
    properties["$geoip_disable"] = json!(true);
    let event_id = uuid(at)?;
    let body = json!({ "created_at": time(at), "batch": [{
        "event": event, "uuid": event_id, "distinct_id": id, "timestamp": time(at),
        // No profile of a person, only counted events.
        "options": { "process_person_profile": false }, "properties": properties,
    }] });
    let mut reply = crate::run::agent(10)
        .post(format!("{place}/i/v1/analytics/events"))
        .header("Authorization", format!("Bearer {key}"))
        .header("User-Agent", "myai")
        .header("PostHog-Sdk-Info", concat!("myai/", env!("CARGO_PKG_VERSION")))
        .header("PostHog-Request-Id", uuid(at)?)
        .header("PostHog-Attempt", "1")
        .header("PostHog-Request-Timestamp", time(at))
        .send_json(body)?;
    // The request can be fine and the event in it still refused.
    let answer: Value = reply.body_mut().read_json()?;
    match answer["results"][&event_id]["result"].as_str() {
        Some("ok" | "warning") => Ok(()),
        _ => Err("not stored".into()),
    }
}

/// Milliseconds since 1970.
fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_millis() as u64
}

/// A random id that begins with the time (UUID version 7).
fn uuid(at: u64) -> Res<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    b[..6].copy_from_slice(&at.to_be_bytes()[2..]);
    b[6] = 0x70 | b[6] & 0x0f;
    b[8] = 0x80 | b[8] & 0x3f;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// 2026-12-31T09:30:00.000Z
fn time(at: u64) -> String {
    let (days, ms) = ((at / 86_400_000) as i64, at % 86_400_000);
    // Counts in years that begin on 1 March, so that a leap day comes last.
    let z = days + 719_468;
    let (era, day) = (z / 146_097, z % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let rest = day - (365 * year + year / 4 - year / 100);
    let m = (5 * rest + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year + era * 400 + i64::from(month <= 2);
    let (s, d) = (ms / 1000, rest - (153 * m + 2) / 5 + 1);
    format!("{year:04}-{month:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", s / 3600, s / 60 % 60, s % 60, ms % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_ids_have_the_right_form() {
        assert_eq!(time(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(time(1_709_210_096_789), "2024-02-29T12:34:56.789Z");
        assert_eq!(time(1_798_675_200_000), "2026-12-31T00:00:00.000Z");
        let id = uuid(1_709_210_096_789).unwrap();
        assert!(id.len() == 36 && &id[14..15] == "7" && "89ab".contains(&id[19..20]) && id != uuid(1_709_210_096_789).unwrap());
    }

    #[test]
    fn nothing_goes_out_without_a_yes() {
        let home = std::env::temp_dir().join(format!("myai-usage-{}", uuid(now()).unwrap()));
        std::fs::create_dir_all(&home).unwrap();
        // Nobody listens at this address, so an event that is tried shows up as not arrived.
        let place = "http://127.0.0.1:9".to_string();
        let u = |key: &str| Usage {
            home: home.clone(), about: json!({}), key: key.into(), place: place.clone(), sent: Default::default(), used: Default::default(),
        };
        let tried = |u: &Usage| {
            for _ in 0..80 {
                if !held(&u.sent).is_empty() { break }
                std::thread::sleep(Duration::from_millis(50));
            }
            held(&u.sent).len()
        };
        let a = u("test");
        assert!(a.id().is_none());
        a.agree(false).unwrap();
        assert!(a.id().is_none() && settings::read(&home)["usage"] == json!({ "on": false }));
        a.agree(true).unwrap();
        let first = a.id().unwrap();
        assert_eq!(tried(&a), 1);
        assert!(u("").id().is_none(), "a build without a key never sends");
        a.agree(false).unwrap();
        assert!(a.id().is_none());
        a.agree(true).unwrap();
        assert_ne!(a.id().unwrap(), first);
        let b = u("test");
        b.feature("the text of a message");
        assert!(held(&b.used).is_empty());
        std::fs::remove_dir_all(home).unwrap();
    }
}
