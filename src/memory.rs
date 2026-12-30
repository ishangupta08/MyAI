//! Finds the parts of old chats that matter for a question, word for word.
//!
//! The approach follows MemPalace (github.com/MemPalace/mempalace, MIT): chats are kept
//! in full, searched by exchange, and only a few pieces are given to the model.
//! Here the search goes by words, so it needs no extra model.
//!
//! Two things use this: the search box above the history, and "Use past chats", which gives the model
//! matching pieces of old chats along with a question.

use crate::chats::{self, Chat, Message};
use crate::http::Res;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Letters in one piece.
const PIECE: usize = 800;

/// Words that are in every text and say nothing about what it is about.
const COMMON: &str = " a an the and or but if then than so of to in on at by for from with about as into is are was were be been am \
    do does did done have has had i me my you your we us our it its he she they them this that these those there here what which who whom \
    when where why how can could would should will shall may might must not no yes please again tell give show say said get got just also \
    some any all more most much many very use used make made let want need know think like one ";

/// Words in a plain form. Scripts without spaces are taken letter by letter.
fn words(text: &str) -> Vec<String> {
    let mut out = vec![];
    for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if w.chars().any(|c| c >= '\u{2e80}') {
            out.extend(w.chars().map(String::from));
        } else if !w.is_empty() && !COMMON.contains(&format!(" {w} ")) {
            out.push(stem(w).into());
        }
    }
    out
}

/// "prices" and "price", "planned" and "plan" should meet.
fn stem(w: &str) -> &str {
    if !w.is_ascii() || w.len() < 4 || w.ends_with("ss") {
        return w;
    }
    let w = ["ing", "ed", "es", "s"].iter().find_map(|e| w.strip_suffix(e).filter(|x| x.len() > 2)).unwrap_or(w);
    let w = w.strip_suffix('e').filter(|x| x.len() > 2).unwrap_or(w);
    let b = w.as_bytes();
    if b.len() > 3 && b[b.len() - 1] == b[b.len() - 2] { &w[..w.len() - 1] } else { w }
}

/// Splits at line ends where it can.
fn split(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for line in text.split_inclusive('\n') {
        let mut line = line;
        while !line.is_empty() {
            let now = out.last_mut().unwrap();
            let room = PIECE.saturating_sub(now.len());
            if line.len() <= room {
                now.push_str(line);
                break;
            }
            if now.is_empty() {
                let mut at = room;
                while !line.is_char_boundary(at) {
                    at -= 1;
                }
                at = line[..at].rfind(' ').map_or(at, |x| x + 1);
                now.push_str(&line[..at]);
                line = &line[at..];
            }
            out.push(String::new());
        }
    }
    out.retain(|x| !x.trim().is_empty());
    out
}

/// A question with its answer, and documents by their parts.
fn pieces(messages: &[Message]) -> Vec<String> {
    let mut out = vec![];
    let mut now = String::new();
    for m in messages {
        match m.role.as_str() {
            "user" => {
                out.extend(split(&std::mem::take(&mut now)));
                for f in &m.files {
                    out.extend(split(&f.text).iter().map(|x| format!("(file {}) {x}", f.name)));
                }
                now = format!("User: {}\n", m.content);
            }
            "assistant" if !m.content.is_empty() => now.push_str(&format!("Answer: {}\n", m.content)),
            _ => {}
        }
    }
    out.extend(split(&now));
    out
}

/// A piece that matches, and how well.
struct Hit<'a> {
    chat: &'a Chat,
    text: String,
    score: f64,
}

/// Ranks pieces by the usual measure for word search (BM25). `least` is how much of the
/// question, weighed by how rare its words are, a piece must contain.
fn rank<'a>(all: Vec<(&'a Chat, String)>, query: &str, least: f64, starts: bool) -> Vec<Hit<'a>> {
    let mut asked = words(query);
    let mut seen = HashSet::new();
    asked.retain(|w| seen.insert(w.clone()));
    let docs: Vec<Vec<String>> = all.iter().map(|x| words(&x.1)).collect();
    let average = docs.iter().map(Vec::len).sum::<usize>() as f64 / docs.len().max(1) as f64;
    let same = |w: &String, q: &String| if starts { w.starts_with(q.as_str()) } else { w == q };
    // A word that few pieces contain says more than one found everywhere.
    let rare: HashMap<&String, f64> = asked.iter().map(|q| {
        let n = docs.iter().filter(|d| d.iter().any(|w| same(w, q))).count() as f64;
        (q, (1.0 + (docs.len() as f64 - n + 0.5) / (n + 0.5)).ln())
    }).collect();
    let total: f64 = rare.values().sum();
    let mut out: Vec<Hit> = all.into_iter().zip(&docs).filter_map(|((chat, text), d)| {
        let (mut score, mut found) = (0.0, 0.0);
        for q in &asked {
            let n = d.iter().filter(|w| same(w, q)).count() as f64;
            // More mentions count for more, but each extra one adds less. Long pieces have to mention a
            // word more often.
            if n > 0.0 {
                found += rare[q];
                score += rare[q] * n * 2.5 / (n + 1.5 * (0.25 + 0.75 * d.len() as f64 / average));
            }
        }
        (found > 0.0 && found >= least * total).then_some(Hit { chat, text, score })
    }).collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

/// Pieces for a question: from the first `compacted` messages of the open chat,
/// and from other chats if the user wants that.
pub fn recall(home: &Path, query: &str, id: &str, compacted: usize, others: bool) -> Res<Value> {
    let chats = chats::all(home)?;
    let mut from = vec![];
    for c in chats.iter().map(|c| &**c) {
        let part = if c.id == id { &c.messages[..compacted.min(c.messages.len())] } else if others { &c.messages[..] } else { &[] };
        from.extend(pieces(part).into_iter().map(|x| (c, x)));
    }
    let hits = rank(from, query, 0.4, false);
    Ok(json!(hits.iter().take(3).map(|h| json!({ "text": h.text.trim(), "title": h.chat.title, "own": h.chat.id == id })).collect::<Vec<_>>()))
}

/// Chats that contain what was typed, each with the best place.
pub fn find(home: &Path, query: &str) -> Res<Value> {
    let chats = chats::all(home)?;
    let from = chats.iter().map(|c| &**c).flat_map(|c| pieces(&c.messages).into_iter().chain([c.title.clone()]).map(move |x| (c, x))).collect();
    let mut seen = HashSet::new();
    let asked = words(query);
    let hits = rank(from, query, 0.6, true).into_iter().filter(|h| seen.insert(&h.chat.id)).take(30);
    Ok(json!(hits.map(|h| {
        let text = h.text.replace(['*', '`', '#'], "");
        let flat = text.split_whitespace().collect::<Vec<_>>();
        let at = flat.iter().position(|w| words(w).iter().any(|w| asked.iter().any(|q| w.starts_with(q.as_str())))).unwrap_or(0);
        json!({ "id": h.chat.id, "place": flat[at.saturating_sub(2)..].iter().take(14).copied().collect::<Vec<_>>().join(" ") })
    }).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, says: &[(&str, &str)]) -> Chat {
        let messages = says.iter().map(|(r, c)| serde_json::from_value(json!({ "role": r, "content": c })).unwrap()).collect();
        Chat { id: id.into(), title: format!("Chat {id}"), messages, ..Default::default() }
    }

    #[test]
    fn the_right_piece_is_recalled_word_for_word() {
        let home = std::env::temp_dir().join(format!("myai-memory-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let old = chat("a", &[("user", "What did the oak desk cost?"), ("assistant", "The desk cost 310 euros."), ("user", "Hello"), ("assistant", "Hi there")]);
        let mut now = chat("b", &[("user", "My sister Ines plans the garden"), ("assistant", "Noted."), ("user", "Next"), ("assistant", "Fine")]);
        now.messages[0].files = serde_json::from_value(json!([{ "name": "plan.txt", "text": "Roses go by the north wall." }])).unwrap();
        for c in [&old, &now] {
            chats::keep(&home, c).unwrap();
        }
        let ask = |q: &str, compacted, others| recall(&home, q, "b", compacted, others).unwrap();
        assert_eq!(ask("desk prices and cost", 0, true)[0], json!({ "text": "User: What did the oak desk cost?\nAnswer: The desk cost 310 euros.", "title": "Chat a", "own": false }));
        assert_eq!(ask("desk cost", 0, false), json!([]));
        assert_eq!(ask("Who is planning the garden?", 2, false)[0]["own"], true);
        assert_eq!(ask("Who is planning the garden?", 0, false), json!([]));
        assert_eq!(ask("where do the roses go", 2, false)[0]["text"], "(file plan.txt) Roses go by the north wall.");
        // Nothing useful is better than something beside the point.
        assert_eq!(ask("Write a poem about the sea and a desk lamp in winter", 2, true), json!([]));
        let found = find(&home, "gard").unwrap();
        assert_eq!((found[0]["id"].as_str(), found.as_array().unwrap().len()), (Some("b"), 1));
        assert!(found[0]["place"].as_str().unwrap().contains("garden"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn long_text_is_split_without_loss() {
        let text = format!("{}\n{}", "wörter und mehr ".repeat(200), "kurz\n".repeat(300));
        let parts = split(&text);
        assert!(parts.len() > 4 && parts.iter().all(|x| x.len() <= PIECE));
        assert_eq!(parts.concat(), text);
        assert_eq!(split(&"é".repeat(2000)).concat(), "é".repeat(2000));
    }
}
