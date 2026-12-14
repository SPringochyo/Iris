//! Text-file decoding: BOM-aware UTF-8/UTF-16 reading, `chardetng` detection
//! and `encoding_rs` fallback for legacy Windows/Cyrillic encodings.

use std::fs;
use std::path::Path;

pub fn read_text_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|err| format!("Не удалось прочитать файл: {err}"))?;
    Ok(decode_text(&bytes))
}

pub fn decode_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (text, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return text.into_owned();
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (text, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return text.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }

    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\t' => out.push_str("    "),
            _ => out.push(ch),
        }
    }
    out
}

pub fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .filter(|ext| !ext.is_empty())
}

pub fn source_language_hint(path: &Path) -> Option<String> {
    if let Some(ext) = extension(path) {
        return Some(ext);
    }
    let name = path.file_name()?.to_str()?.to_lowercase();
    let hint = match name.as_str() {
        "makefile" | "gnumakefile" => "make",
        "dockerfile" | "containerfile" => "dockerfile",
        "cmakelists.txt" => "cmake",
        "cargo.lock" => "toml",
        "gemfile" | "rakefile" => "ruby",
        "justfile" => "make",
        "flake.nix" => "nix",
        _ => return None,
    };
    Some(hint.to_string())
}
