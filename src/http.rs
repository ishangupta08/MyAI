//! Web requests: rate limits, lists and large downloads.
//!
//! Everything this program fetches from the internet passes through here: lists and small files with
//! `get`, models and the engine with `download`. The only sites asked are Hugging Face for models and
//! GitHub for the engine. The one thing sent elsewhere is usage statistics, if the user agreed: see usage.rs.
//! update.rs asks GitHub for newer versions of MyAI.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

/// The result of anything that can go wrong: a value, or a message for the user.
pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
/// Where the models come from.
pub const HUB: &str = "https://huggingface.co";

/// The address of a file in a fixed revision, so that it cannot change between listing and downloading.
pub fn file_url(id: &str, sha: &str, path: &str) -> String {
    let path = path.replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3F");
    format!("{HUB}/{id}/resolve/{sha}/{path}")
}

/// The connection, a Hugging Face token if set, and the download chunk size.
pub struct Http {
    agent: ureq::Agent,
    token: Option<String>,
    step: u64,
    pub progress: Progress,
}

/// Lets another thread watch and stop downloads.
#[derive(Default)]
pub struct Progress {
    pub bytes: AtomicU64,
    pub stop: AtomicBool,
}

impl Http {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(300)))
            .build();
        Http { agent: agent.into(), token: std::env::var("HF_TOKEN").ok(), step: 16 << 20, progress: Progress::default() }
    }

    /// GET with an optional range of bytes (first, count); waits out rate limits.
    pub fn get(&self, url: &str, range: Option<(u64, u64)>) -> Res<(Vec<u8>, Option<String>)> {
        let mut last = String::new();
        for attempt in 0..5 {
            let mut req = self.agent.get(url).header("User-Agent", "myai");
            if let Some(t) = self.token.as_ref().filter(|_| url.starts_with(HUB)) {
                req = req.header("Authorization", format!("Bearer {t}"));
            }
            if let Some((from, count)) = range {
                req = req.header("Range", format!("bytes={from}-{}", from + count - 1));
            }
            let mut wait = 2 << attempt;
            match req.call() {
                Ok(mut r) => {
                    let head = |k| Some(r.headers().get(k)?.to_str().ok()?.to_string());
                    let status = r.status().as_u16();
                    if status == 206 || (status == 200 && range.is_none_or(|r| r.0 == 0)) {
                        let next = head("link").and_then(|l| {
                            let l = l.split(',').find(|p| p.contains("rel=\"next\""))?.to_string();
                            Some(l.split_once('<')?.1.split_once('>')?.0.to_string())
                        });
                        let cap = range.map_or(300 << 20, |r| r.1);
                        let mut body = vec![];
                        match r.body_mut().as_reader().take(cap).read_to_end(&mut body) {
                            Ok(_) => return Ok((body, next)),
                            Err(e) => last = e.to_string(),
                        }
                    } else if status == 429 {
                        // RateLimit: "api";r=0;t=123
                        wait = head("ratelimit")
                            .and_then(|h| h.rsplit_once("t=")?.1.parse::<u64>().ok())
                            .unwrap_or(60)
                            + 1;
                        last = "rate limited".into();
                    } else if status < 500 && status != 408 {
                        return Err(format!("HTTP {status}").into());
                    } else {
                        last = format!("HTTP {status}");
                    }
                }
                Err(e) => last = e.to_string(),
            }
            std::thread::sleep(Duration::from_secs(wait));
        }
        Err(last.into())
    }

    /// Fetches a page of data.
    pub fn json(&self, url: &str) -> Res<Value> {
        Ok(serde_json::from_slice(&self.get(url, None)?.0)?)
    }

    /// Models from Hugging Face, most downloaded first, page after page until there are `limit`.
    pub fn list(&self, query: &str, limit: usize) -> Res<Vec<Value>> {
        let fields = ["downloads", "tags", "gated", "pipeline_tag", "sha", "gguf", "createdAt", "lastModified"];
        let expand: String = fields.iter().map(|f| format!("&expand[]={f}")).collect();
        let mut url = Some(format!(
            "{HUB}/api/models?{query}&sort=downloads&direction=-1&limit={}{expand}",
            limit.min(500)
        ));
        let mut out = vec![];
        while let Some(u) = url.take().filter(|_| out.len() < limit) {
            let (body, next) = self.get(&u, None)?;
            out.extend(serde_json::from_slice::<Vec<Value>>(&body)?);
            url = next;
        }
        out.truncate(limit);
        Ok(out)
    }

    /// Downloads in chunks over several connections. An interrupted download
    /// continues where it stopped. The file gets its name only if the checksum fits.
    pub fn download(&self, url: &str, path: &Path, bytes: u64, sha256: &str) -> Res<()> {
        let step = self.step;
        std::fs::create_dir_all(path.parent().ok_or("bad path")?)?;
        let beside = |ext: &str| PathBuf::from(format!("{}.{ext}", path.display()));
        let (part, notes) = (beside("part"), beside("progress"));
        let chunks = bytes.div_ceil(step) as usize;
        // One byte per finished chunk, after the checksum they belong to.
        let mut done = std::fs::read(&notes).unwrap_or_default();
        if done.len() != 64 + chunks || &done[..64] != sha256.as_bytes() || !part.exists() {
            done = [sha256.as_bytes(), &vec![0; chunks]].concat();
            std::fs::write(&notes, &done)?;
            std::fs::File::create(&part)?.set_len(bytes)?;
        }
        // Only the chunks that are still missing.
        let todo: Vec<usize> = (0..chunks).filter(|i| done[64 + i] == 0).collect();
        let size = |i: usize| step.min(bytes - i as u64 * step);
        let had: u64 = (0..chunks).filter(|i| done[64 + i] != 0).map(size).sum();
        self.progress.bytes.fetch_add(had, Relaxed);
        let files = Mutex::new((
            std::fs::OpenOptions::new().write(true).open(&part)?,
            std::fs::OpenOptions::new().write(true).open(&notes)?,
        ));
        let (next, finished) = (AtomicUsize::new(0), AtomicUsize::new(chunks - todo.len()));
        let failed: Mutex<Option<String>> = Mutex::new(None);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let start = std::time::Instant::now();
        std::thread::scope(|s| {
            // Six connections at a time. Each takes the next chunk, writes it to its place in the file
            // and ticks it off.
            for _ in 0..6 {
                s.spawn(|| {
                    while let Some(&i) = todo.get(next.fetch_add(1, Relaxed)) {
                        if failed.lock().unwrap().is_some() {
                            return;
                        }
                        if self.progress.stop.load(Relaxed) {
                            *failed.lock().unwrap() = Some("cancelled".into());
                            return;
                        }
                        let (from, count) = (i as u64 * step, size(i));
                        let result = self.chunk(url, from, count).and_then(|data| {
                            let mut f = files.lock().unwrap();
                            f.0.seek(SeekFrom::Start(from))?;
                            f.0.write_all(&data)?;
                            f.1.seek(SeekFrom::Start(64 + i as u64))?;
                            Ok(f.1.write_all(&[1])?)
                        });
                        if let Err(e) = result {
                            *failed.lock().unwrap() = Some(e.to_string());
                            return;
                        }
                        self.progress.bytes.fetch_add(count, Relaxed);
                        let n = finished.fetch_add(1, Relaxed) + 1;
                        let speed = ((n + todo.len() - chunks) as u64 * step) as f64 / 1e6 / start.elapsed().as_secs_f64();
                        eprint!("\r  {name}: {}% at {speed:.0} MB/s   ", n * 100 / chunks);
                    }
                });
            }
        });
        eprintln!();
        if let Some(e) = failed.into_inner().unwrap() {
            return Err(format!("download stopped: {e}. Start it again to continue").into());
        }
        files.into_inner().unwrap().0.sync_all()?;
        if checksum(&part)? != sha256.to_lowercase() {
            let _ = (std::fs::remove_file(&part), std::fs::remove_file(&notes));
            return Err(format!("{name} arrived damaged and was deleted. Start it again to retry").into());
        }
        std::fs::rename(&part, path)?;
        Ok(std::fs::remove_file(&notes)?)
    }

    /// One chunk, asked for again if it comes back too short.
    fn chunk(&self, url: &str, from: u64, count: u64) -> Res<Vec<u8>> {
        for _ in 0..3 {
            let data = self.get(url, Some((from, count)))?.0;
            if data.len() as u64 == count {
                return Ok(data);
            }
        }
        Err("the server kept sending incomplete data".into())
    }
}

/// The file's SHA-256, a fingerprint that changes if a single byte does.
fn checksum(path: &Path) -> Res<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 4 << 20];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect()),
            n => hash.update(&buffer[..n]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::sync::Arc;

    /// Serves `data` with range support; refuses everything after `limit` requests.
    fn serve(data: Arc<Vec<u8>>, limit: usize) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for (n, s) in l.incoming().enumerate() {
                let (mut s, data) = (s.unwrap(), data.clone());
                let mut range = (0, 0);
                for line in std::io::BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok) {
                    if let Some(r) = line.to_lowercase().strip_prefix("range: bytes=") {
                        let (a, b) = r.split_once('-').unwrap();
                        range = (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap());
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                let body = &data[range.0..=range.1];
                let (status, body) = if n < limit { ("206 Partial Content", body) } else { ("403 Forbidden", &body[..0]) };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(body);
            }
        });
        url
    }

    #[test]
    fn downloads_resume_and_damaged_files_are_refused() {
        let data: Arc<Vec<u8>> = Arc::new((0..600_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect());
        let sha: String = Sha256::digest(&data[..]).iter().map(|b| format!("{b:02x}")).collect();
        let dir = std::env::temp_dir().join(format!("myai-test-{}", std::process::id()));
        let (file, size, mut http) = (dir.join("m.gguf"), data.len() as u64, Http::new());
        http.step = 100_000;

        // The first try breaks after two chunks and must not look finished.
        assert!(http.download(&serve(data.clone(), 2), &file, size, &sha).is_err());
        assert!(!file.exists());
        // The second needs only the other four of the six chunks.
        http.download(&serve(data.clone(), 4), &file, size, &sha).unwrap();
        assert!(std::fs::read(&file).unwrap() == *data);

        // Progress counts what was already there; a cancelled download fetches nothing.
        let other = dir.join("other.gguf");
        http.progress = Progress::default();
        assert!(http.download(&serve(data.clone(), 2), &other, size, &sha).is_err());
        assert_eq!(http.progress.bytes.load(Relaxed), 200_000);
        http.progress = Progress::default();
        http.progress.stop.store(true, Relaxed);
        assert!(http.download(&serve(data.clone(), 99), &other, size, &sha).unwrap_err().to_string().contains("cancelled"));
        assert_eq!(http.progress.bytes.load(Relaxed), 200_000);
        http.progress = Progress::default();
        http.download(&serve(data.clone(), 4), &other, size, &sha).unwrap();
        assert_eq!(http.progress.bytes.load(Relaxed), size);

        let wrong = "0".repeat(64);
        let bad = dir.join("bad.gguf");
        assert!(http.download(&serve(data.clone(), 99), &bad, size, &wrong).unwrap_err().to_string().contains("damaged"));
        assert!(!bad.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
