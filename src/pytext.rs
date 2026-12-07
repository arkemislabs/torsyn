//! Python's text semantics where they differ from Rust's: whitespace (`str.isspace`), `strip`, `split`,
//! `splitlines`, slicing by code points, and text-mode files (universal newlines in, the platform's
//! newline out), so files Torsyn edits look exactly as the Python version left them.

use std::fs;
use std::io::Write;
use std::path::Path;

/// `str.isspace()` for one character: Unicode White_Space plus the ASCII separators \x1c-\x1f.
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `s.strip()`.
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `s.split()`.
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|p| !p.is_empty()).collect()
}

/// `" ".join(s.split())`.
pub fn squash_ws(s: &str) -> String {
    split_ws(s).join(" ")
}

/// `s[:n]` (code points).
pub fn take(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `len(s)` (code points).
pub fn len(s: &str) -> usize {
    s.chars().count()
}

/// `s.splitlines()`.
pub fn splitlines(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(std::mem::take(&mut cur));
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}'
            | '\u{2029}' => {
                out.push(std::mem::take(&mut cur));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Universal newlines: "\r\n" and a lone "\r" become "\n" (Python's text-mode read).
pub fn universal_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_string();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// What Python's text mode writes for "\n" on this platform.
pub const PLATFORM_NEWLINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn to_platform(s: &str) -> String {
    if cfg!(windows) {
        s.replace('\n', "\r\n")
    } else {
        s.to_string()
    }
}

/// `path.read_text(encoding="utf-8")`.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(universal_newlines(&text))
}

/// `path.read_text(encoding="utf-8-sig")`.
pub fn read_text_sig(path: &Path) -> std::io::Result<String> {
    let text = read_text(path)?;
    Ok(text
        .strip_prefix('\u{feff}')
        .map(str::to_string)
        .unwrap_or(text))
}

/// `path.write_text(text, encoding="utf-8")`.
pub fn write_text(path: &Path, text: &str) -> std::io::Result<()> {
    fs::write(path, to_platform(text))
}

/// `open(path, "a", encoding="utf-8").write(text)`.
pub fn append_text(path: &Path, text: &str) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    f.write_all(to_platform(text).as_bytes())
}
