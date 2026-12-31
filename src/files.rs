//! The text of an attached document, for a model that only reads text.
//!
//! Models read text, so documents are turned into text first. PDF, Word, PowerPoint and Excel each need
//! their own way; everything else is tried as plain text. Word and PowerPoint files are zip archives
//! with XML inside, which is why a few lines can read them.

use crate::http::Res;
use calamine::{Data, Reader};
use regex::Regex;
use serde_json::{Value, json};
use std::io::{Cursor, Read};

/// A small file can unpack to an enormous one.
const UNPACKED: u64 = 100 << 20;

/// The text and a short description, such as "3 pages".
pub fn read(name: &str, bytes: &[u8]) -> Res<Value> {
    let ending = name.rsplit_once('.').map_or("", |x| x.1).to_lowercase();
    let (text, info) = match ending.as_str() {
        "pdf" => pdf(bytes)?,
        "docx" => (office(&entry(bytes, "word/document.xml")?, 'w'), String::new()),
        "pptx" => slides(bytes)?,
        "xlsx" | "xlsm" | "xls" | "ods" => sheets(bytes)?,
        _ => {
            let text = plain(bytes).ok_or("this kind of file cannot be read. PDF, Word, PowerPoint, Excel, text and code files can")?;
            let lines = text.lines().count();
            (text, count(lines, "line"))
        }
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(if ending == "pdf" {
            "this PDF has no text in it, only pictures. Add a picture of the page instead".into()
        } else {
            "there is no text in this file".into()
        });
    }
    let info = if info.is_empty() { count(text.split_whitespace().count(), "word") } else { info };
    Ok(json!({ "text": text, "info": info }))
}

/// "1 page", "3 pages".
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Numbers the parts, so that a model can say where it found something.
fn parts(all: Vec<String>, what: &str) -> (String, String) {
    let info = count(all.len(), what);
    let head = |i| if all.len() > 1 { format!("[{} {}]\n", what, i + 1) } else { String::new() };
    let text = all.iter().enumerate().filter(|(_, x)| !x.trim().is_empty());
    (text.map(|(i, x)| format!("{}{}\n\n", head(i), x.trim())).collect(), info)
}

/// The text of each page. Scanned pages are pictures and give none.
fn pdf(bytes: &[u8]) -> Res<(String, String)> {
    // The reader panics on some damaged files.
    let pages = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem_by_pages(bytes))
        .map_err(|_| "this PDF could not be read")?
        .map_err(|e| if e.to_string().to_lowercase().contains("crypt") { "this PDF is locked with a password" } else { "this PDF could not be read" })?;
    Ok(parts(pages, "page"))
}

/// One file from inside a zip archive.
fn entry(bytes: &[u8], name: &str) -> Res<String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "this file is damaged or locked with a password")?;
    let mut out = String::new();
    zip.by_name(name).map_err(|_| "this file is damaged")?.take(UNPACKED).read_to_string(&mut out)?;
    Ok(out)
}

/// Slides are numbered from 1, so read on until one is missing.
fn slides(bytes: &[u8]) -> Res<(String, String)> {
    let mut all = vec![];
    while let Ok(x) = entry(bytes, &format!("ppt/slides/slide{}.xml", all.len() + 1)) {
        all.push(office(&x, 'a'));
    }
    Ok(parts(all, "slide"))
}

/// Text in a Word (`w`) or PowerPoint (`a`) file: runs, tabs, line and paragraph ends.
fn office(xml: &str, ns: char) -> String {
    let marks = Regex::new(&format!("<{ns}:t(?: [^>]*)?>([^<]*)</{ns}:t>|<{ns}:tab/>|<{ns}:br[ /]|</{ns}:p>")).unwrap();
    marks.captures_iter(xml).map(|c| match c.get(1) {
        Some(t) => unescape(t.as_str()),
        None if c[0].contains("tab") => "\t".into(),
        None => "\n".into(),
    }).collect()
}

/// XML writes some characters as codes, such as &amp; for &.
fn unescape(s: &str) -> String {
    let code = Regex::new("&#(x?)([0-9a-fA-F]+);").unwrap();
    let s = code.replace_all(s, |c: &regex::Captures| {
        let n = u32::from_str_radix(&c[2], if c[1].is_empty() { 10 } else { 16 });
        n.ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
    });
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Each row becomes one line, with tabs between the cells.
fn sheets(bytes: &[u8]) -> Res<(String, String)> {
    let mut book = calamine::open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|_| "this file is damaged or locked with a password")?;
    let all = book.worksheets();
    let mut text = String::new();
    for (name, rows) in all.iter().filter(|x| !x.1.is_empty()) {
        text.push_str(&format!("[sheet {name}]\n"));
        for row in rows.rows() {
            let row: Vec<String> = row.iter().map(cell).collect();
            text.push_str(row.join("\t").trim_end());
            text.push('\n');
        }
        text.push('\n');
    }
    Ok((text, count(all.len(), "sheet")))
}

/// One spreadsheet cell as text. A date without a time of day is written without the midnight.
fn cell(c: &Data) -> String {
    match c {
        Data::DateTime(d) if d.is_datetime() => {
            d.as_datetime().map_or(c.to_string(), |d| d.to_string().trim_end_matches(" 00:00:00").into())
        }
        // One cell must stay on one line.
        _ => c.to_string().replace(['\n', '\r', '\t'], " "),
    }
}

/// Text in the usual encodings. None if it is something else.
fn plain(bytes: &[u8]) -> Option<String> {
    let wide = |f: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|x| f([x[0], x[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => return Some(wide(u16::from_le_bytes)),
        [0xfe, 0xff, ..] => return Some(wide(u16::from_be_bytes)),
        _ => {}
    }
    if bytes.contains(&0) || bytes.starts_with(b"{\\rtf") {
        return None;
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.into()),
        // Old Windows and Mac files; other formats are full of control characters.
        Err(_) if bytes.iter().filter(|b| **b < 9).count() == 0 => Some(bytes.iter().map(|b| *b as char).collect()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pack(files: &[(&str, &str)]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, text) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(text.as_bytes()).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn documents_give_their_text() {
        let word = r#"<w:p><w:pPr><w:tabs/></w:pPr><w:r><w:t xml:space="preserve">Fish &amp;amp; </w:t></w:r><w:r><w:t>chips</w:t><w:tab/><w:t>&#163;9</w:t></w:r></w:p><w:p><w:t>End</w:t></w:p>"#;
        let v = read("Menu.DOCX", &pack(&[("word/document.xml", word)])).unwrap();
        assert_eq!(v, json!({ "text": "Fish &amp; chips\t£9\nEnd", "info": "5 words" }));
        let slide = |t: &str| format!("<a:p><a:r><a:t>{t}</a:t></a:r></a:p>");
        let v = read("a.pptx", &pack(&[("ppt/slides/slide1.xml", &slide("One")), ("ppt/slides/slide2.xml", &slide("Two"))])).unwrap();
        assert_eq!(v, json!({ "text": "[slide 1]\nOne\n\n[slide 2]\nTwo", "info": "2 slides" }));
        assert_eq!(read("a.csv", b"\xef\xbb\xbfa,b\n1,2\n").unwrap(), json!({ "text": "a,b\n1,2", "info": "2 lines" }));
        assert_eq!(read("a.txt", b"\xff\xfeh\0i\0").unwrap()["text"], "hi");
        assert_eq!(read("a.txt", b"caf\xe9").unwrap()["text"], "café");
    }

    #[test]
    fn unreadable_files_are_refused() {
        for (name, bytes) in [("a.pdf", &b"%PDF-1.4 junk"[..]), ("a.docx", b"junk"), ("a.xlsx", b"junk"), ("a.exe", b"MZ\0\0"), ("a.txt", b" \n"), ("a.rtf", b"{\\rtf1 x}")] {
            assert!(read(name, bytes).is_err(), "{name}");
        }
    }
}
