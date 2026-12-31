//! Reads the model facts we need from the first bytes of a GGUF file.
//!
//! GGUF is the file format of the models. A file starts with a list of settings (how many layers, how
//! long a conversation may be) and the bulk after it is the model's numbers. Only the beginning is
//! needed here, so a 20 GB model can be judged after downloading a few hundred kilobytes.
//!
//! The hardest part is working out how much the model stores per token of conversation. Many designs
//! save memory there, each in its own way, and `parse` goes through them layer by layer.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The settings the formula uses. "Experts" are explained at the top of fit.rs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Header {
    pub arch: String,
    pub layers: u64,
    /// Layers run per token; more than `layers` if the model loops through some.
    #[serde(default)]
    pub runs: u64,
    pub embedding: u64,
    pub context: u64,
    /// Key + value numbers stored per token of context, summed over all layers.
    pub kv_per_token: u64,
    /// The same for layers that only remember the last `window` tokens.
    #[serde(default)]
    pub window_kv_per_token: u64,
    #[serde(default)]
    pub window: u64,
    /// Which version of this reader produced the record; see `READER`.
    #[serde(default)]
    pub reader: u32,
    pub experts: u64,
    pub experts_used: u64,
    /// Parameters that sit in expert blocks (0 for ordinary models).
    pub expert_params: u64,
}

/// Raise this when `parse` learns something new, so old records are re-read.
pub const READER: u32 = 2;

/// Why reading stopped.
#[derive(Debug, PartialEq)]
pub enum Error {
    /// The file is fine so far, but more bytes are needed.
    NeedMore,
    /// Not GGUF, corrupt, or not a text model.
    Invalid(&'static str),
}
use Error::*;

/// A setting's value. Text and whole numbers matter here; the rest is skipped.
enum Value {
    Int(u64),
    Ints(Vec<u64>),
    Str(String),
    Other,
}

/// Reads the bytes from front to back, always aware that the download may stop in the middle.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// The next `n` bytes, or `NeedMore` if they have not been downloaded.
    fn take(&mut self, n: u64) -> Result<&'a [u8], Error> {
        if n > self.0.len() as u64 {
            return Err(NeedMore);
        }
        let (head, tail) = self.0.split_at(n as usize);
        self.0 = tail;
        Ok(head)
    }
    /// A whole number of `n` bytes, lowest byte first.
    fn uint(&mut self, n: u64) -> Result<u64, Error> {
        let mut b = [0u8; 8];
        b[..n as usize].copy_from_slice(self.take(n)?);
        Ok(u64::from_le_bytes(b))
    }
    /// Text: first its length, then the letters. An absurd length means the file is damaged.
    fn string(&mut self) -> Result<String, Error> {
        let n = self.uint(8)?;
        if n > 1 << 26 {
            return Err(Invalid("oversized string"));
        }
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    /// One setting. The file gives a number for its kind: 8 is text, 9 a list, most others are numbers
    /// of various sizes.
    fn value(&mut self, kind: u64) -> Result<Value, Error> {
        Ok(match kind {
            0 | 1 | 7 => Value::Int(self.uint(1)?),
            2 | 3 => Value::Int(self.uint(2)?),
            4 | 5 => Value::Int(self.uint(4)?),
            10 | 11 => Value::Int(self.uint(8)?),
            6 => {
                self.take(4)?;
                Value::Other
            }
            12 => {
                self.take(8)?;
                Value::Other
            }
            8 => Value::Str(self.string()?),
            9 => {
                let kind = self.uint(4)?;
                let len = self.uint(8)?;
                if kind == 9 || len > 1 << 28 {
                    return Err(Invalid("unsupported array"));
                }
                let mut ints = vec![];
                for _ in 0..len {
                    if let Value::Int(i) = self.value(kind)?
                        && len <= 4096
                    {
                        ints.push(i);
                    }
                }
                Value::Ints(ints)
            }
            _ => return Err(Invalid("unknown value type")),
        })
    }
}

/// Turns the beginning of a file into a `Header`. Answers `NeedMore` if the settings go on past the
/// given bytes; the caller then fetches a larger piece.
pub fn parse(bytes: &[u8]) -> Result<Header, Error> {
    let mut r = Reader(bytes);
    if r.take(4)? != b"GGUF" {
        return Err(Invalid("not a GGUF file"));
    }
    if !(2..=3).contains(&r.uint(4)?) {
        return Err(Invalid("unsupported GGUF version"));
    }
    r.uint(8)?; // tensor count
    let pairs = r.uint(8)?;
    let mut arch = String::new();
    let mut kv: HashMap<String, Value> = HashMap::new();
    for _ in 0..pairs {
        let key = r.string()?;
        // Writers put model keys before the tokenizer, which is megabytes long.
        if key.starts_with("tokenizer.")
            && ["block_count", "embedding_length", "attention.head_count"]
                .iter()
                .all(|k| kv.contains_key(&format!("{arch}.{k}")))
        {
            break;
        }
        let kind = r.uint(4)?;
        match r.value(kind)? {
            Value::Str(s) if key == "general.architecture" => arch = s,
            v @ (Value::Int(_) | Value::Ints(_)) => {
                kv.insert(key, v);
            }
            _ => {}
        }
    }
    // Settings carry the design's name in front, such as "llama.block_count".
    let get = |k: &str| kv.get(&format!("{arch}.{k}"));
    let int = |k: &str| match get(k) {
        Some(Value::Int(i)) => Some(*i),
        // Per-layer lists: the largest is the safe choice.
        Some(Value::Ints(v)) => v.iter().copied().max(),
        _ => None,
    };
    let layers = int("block_count").ok_or(Invalid("no layer count"))?;
    let embedding = int("embedding_length").ok_or(Invalid("no embedding size"))?;
    let heads = int("attention.head_count").ok_or(Invalid("no attention heads"))?;
    if get("pooling_type").is_some() || layers == 0 || layers > 10_000 {
        return Err(Invalid("not a text-generation model"));
    }
    // Each layer looks at the conversation with several "heads", and each head stores a key and a value
    // per token. Heads times their size gives the numbers to keep.
    let head_dim = embedding / heads.max(1);
    let per_head = int("attention.key_length").unwrap_or(head_dim)
        + int("attention.value_length").unwrap_or(head_dim);
    let window_per_head = match (int("attention.key_length_swa"), int("attention.value_length_swa")) {
        (Some(k), Some(v)) => k + v,
        _ => per_head,
    };
    // A setting that may be one number or a list with one entry per layer.
    let at = |k: &str, i: u64| match get(k) {
        Some(Value::Ints(v)) => v.get(i as usize).copied(),
        Some(Value::Int(x)) => Some(*x),
        _ => None,
    };
    let is_list = |k: &str| matches!(get(k), Some(Value::Ints(_)));
    // Hybrid models keep a conversation cache only in every n-th layer. Extra
    // prediction layers at the end always keep one.
    let interval = int("full_attention_interval")
        .filter(|n| *n > 0 && int("ssm.state_size").is_some())
        .or((arch == "qwen3next").then_some(4)); // older files leave it out
    let main_layers = layers.saturating_sub(int("nextn_predict_layers").unwrap_or(0));
    let window = int("attention.sliding_window").unwrap_or(0);
    // These designs have no list in the file: every n-th layer remembers
    // everything. Checked against the engine's own memory report.
    let every = match arch.as_str() {
        "gpt-oss" | "gemma2" => Some(2),
        "gemma3" => Some(6),
        _ => None,
    };
    // The last layers may reuse the memory of earlier ones.
    let own_cache = layers.saturating_sub(int("attention.shared_kv_layers").unwrap_or(0));
    // Compressed attention (MLA) stores one entry per token instead of two.
    let per_head = match int("attention.key_length_mla") {
        Some(n) if n > 0 => int("attention.key_length").unwrap_or(per_head),
        _ => per_head,
    };
    // A few models run some of their layers several times per token. Each round needs its own memory.
    let loops = int("loop.count").unwrap_or(1).clamp(1, 100);
    let looped = int("loop.start").unwrap_or(0)..int("loop.end").unwrap_or(0).min(layers);
    let (mut kv_per_token, mut window_kv_per_token) = (0u64, 0u64);
    // Adds up what each layer keeps: nothing, only the most recent tokens (its "window"), or
    // everything.
    for i in 0..own_cache {
        let no_cache = if is_list("attention.recurrent_layers") {
            at("attention.recurrent_layers", i) == Some(1)
        } else {
            interval.is_some_and(|n| i < main_layers && (i + 1) % n != 0)
        };
        if no_cache {
            continue;
        }
        let times = if looped.contains(&i) { loops } else { 1 };
        let kv_heads = at("attention.head_count_kv", i).unwrap_or(heads).saturating_mul(times);
        // Without an explicit list, assume the layer remembers everything.
        let pattern = "attention.sliding_window_pattern";
        let windowed = if is_list(pattern) {
            at(pattern, i) == Some(1)
        } else {
            every.is_some_and(|n| (i + 1) % n != 0)
        };
        if window > 0 && windowed {
            window_kv_per_token = window_kv_per_token.saturating_add(kv_heads.saturating_mul(window_per_head));
        } else {
            kv_per_token = kv_per_token.saturating_add(kv_heads.saturating_mul(per_head));
        }
    }
    let experts = int("expert_count").unwrap_or(0);
    // The size of the experts follows from the settings. The first few layers often have none.
    let expert_ff = int("expert_feed_forward_length").or_else(|| int("feed_forward_length"));
    let moe_layers = layers.saturating_sub(int("leading_dense_block_count").unwrap_or(0));
    let looped = looped.end.saturating_sub(looped.start);
    Ok(Header {
        layers,
        runs: layers + looped * (loops - 1),
        embedding,
        context: int("context_length").unwrap_or(0),
        kv_per_token,
        window_kv_per_token,
        window,
        reader: READER,
        experts,
        experts_used: int("expert_used_count").unwrap_or(0),
        // Three matrices (gate, up, down) per expert.
        expert_params: [experts, 3, embedding, expert_ff.unwrap_or(0)]
            .iter()
            .fold(moe_layers, |a, b| a.saturating_mul(*b)),
        arch,
    })
}

/// Counts the numbers held in expert blocks and in the whole file. Needs the
/// complete header, tokenizer included.
pub fn expert_split(bytes: &[u8]) -> Result<(u64, u64), Error> {
    let mut r = Reader(bytes);
    if r.take(4)? != b"GGUF" {
        return Err(Invalid("not a GGUF file"));
    }
    r.uint(4)?;
    let tensors = r.uint(8)?;
    for _ in 0..r.uint(8)? {
        r.string()?;
        let kind = r.uint(4)?;
        r.value(kind)?;
    }
    let (mut experts, mut all) = (0u64, 0u64);
    for _ in 0..tensors {
        let name = r.string()?;
        let mut size = 1u64;
        for _ in 0..r.uint(4)? {
            size = size.saturating_mul(r.uint(8)?);
        }
        r.take(12)?; // type and offset
        all = all.saturating_add(size);
        if name.contains("_exps") {
            experts = experts.saturating_add(size);
        }
    }
    Ok((experts, all))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }

    fn file(ints: &[(&str, u32)], kv_heads: &[u32]) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend((ints.len() as u64 + 3).to_le_bytes());
        s(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        s(&mut b, "llama");
        for (k, v) in ints {
            s(&mut b, &format!("llama.{k}"));
            b.extend(4u32.to_le_bytes());
            b.extend(v.to_le_bytes());
        }
        s(&mut b, "llama.attention.head_count_kv");
        b.extend(9u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend((kv_heads.len() as u64).to_le_bytes());
        kv_heads.iter().for_each(|h| b.extend(h.to_le_bytes()));
        s(&mut b, "tokenizer.ggml.model"); // cut off here, as a ranged read would be
        b
    }

    const BASE: [(&str, u32); 4] = [
        ("block_count", 4),
        ("embedding_length", 64),
        ("attention.head_count", 8),
        ("context_length", 4096),
    ];

    #[test]
    fn sums_kv_heads_per_layer_and_stops_at_the_tokenizer() {
        let h = parse(&file(&BASE, &[2, 0, 2, 0])).unwrap();
        assert_eq!((h.layers, h.context), (4, 4096));
        assert_eq!(h.kv_per_token, 4 * (8 + 8));
    }

    #[test]
    fn hybrid_models_cache_only_some_layers() {
        let mut keys = BASE.to_vec();
        keys.extend([("full_attention_interval", 2), ("ssm.state_size", 16), ("nextn_predict_layers", 1)]);
        // Of layers 0-3: the 2nd is full attention, the 4th is a prediction layer.
        assert_eq!(parse(&file(&keys, &[2; 4])).unwrap().kv_per_token, 2 * 2 * 16);
    }

    #[test]
    fn shared_compressed_and_looped_layers_are_counted_like_the_engine_does() {
        let kv = |extra: &[(&str, u32)]| {
            let h = parse(&file(&[&BASE[..], extra].concat(), &[1; 4])).unwrap();
            (h.kv_per_token, h.runs)
        };
        assert_eq!(kv(&[]), (4 * 16, 4));
        assert_eq!(kv(&[("attention.shared_kv_layers", 1)]), (3 * 16, 4));
        let mla = [("attention.key_length", 9), ("attention.value_length", 8), ("attention.key_length_mla", 3)];
        assert_eq!(kv(&mla), (4 * 9, 4));
        assert_eq!(kv(&[("loop.count", 3), ("loop.start", 1), ("loop.end", 3)]), (8 * 16, 8));
    }

    #[test]
    fn truncated_and_foreign_files_are_told_apart() {
        let f = file(&BASE, &[2; 4]);
        assert_eq!(parse(&f[..60]), Err(NeedMore));
        assert!(matches!(parse(b"PK\x03\x04 not a model"), Err(Invalid(_))));
    }

    #[test]
    fn expert_split_counts_tensors() {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(2u64.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        for (name, dims) in [("blk.0.ffn_up_exps.weight", [10u64, 9]), ("output.weight", [10, 1])] {
            s(&mut b, name);
            b.extend(2u32.to_le_bytes());
            dims.iter().for_each(|d| b.extend(d.to_le_bytes()));
            b.extend([0u8; 12]);
        }
        assert_eq!(expert_split(&b), Ok((90, 100)));
        assert_eq!(expert_split(&b[..b.len() - 1]), Err(NeedMore));
    }

    #[test]
    fn embedding_models_are_refused() {
        let mut keys = BASE.to_vec();
        keys.push(("pooling_type", 1));
        assert!(matches!(parse(&file(&keys, &[2; 4])), Err(Invalid(_))));
    }
}
