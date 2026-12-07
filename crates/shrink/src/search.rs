//! Search results (`grep -rn`, `rg -n`, `git grep -n`, `findstr /n`):
//! consecutive hits in the same file are grouped under one path line, files
//! with many hits keep their first and last hits, very long hit lists keep
//! the first and last files, very long matched lines are clipped.

use crate::fold::{clip, FOLD_PREFIX};

const PER_FILE_HEAD: usize = 8;
const PER_FILE_TAIL: usize = 2;
const FILES_HEAD: usize = 40;
const FILES_TAIL: usize = 10;
const LINE_MAX: usize = 300;

/// Split `path:rest` where `rest` usually starts with a line number.
pub fn split_hit(line: &str) -> Option<(&str, &str)> {
    let b = line.as_bytes();
    if b.is_empty() || b[0] == b' ' || b[0] == b'\t' {
        return None;
    }
    // Windows drive letter: `C:\x\y.rs:12:...`
    let skip = if b.len() > 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
    {
        2
    } else {
        0
    };
    let idx = skip + line[skip..].find(':')?;
    let path = &line[..idx];
    let rest = &line[idx + 1..];
    if path.len() > 260 || path.contains(": ") || path.contains('\t') {
        return None;
    }
    // a path has letters; timestamps such as `2026-12-07T10:00:02` do not
    if path.bytes().filter(|c| c.is_ascii_alphabetic()).count() < 2 {
        return None;
    }
    let numbered = {
        let digits = rest.bytes().take_while(|c| c.is_ascii_digit()).count();
        digits > 0 && matches!(rest.as_bytes().get(digits), Some(b':') | Some(b'-'))
    };
    let pathish = path.contains('/')
        || path.contains('\\')
        || path.rsplit_once('.').is_some_and(|(s, e)| {
            !s.is_empty()
                && !e.is_empty()
                && e.len() <= 8
                && e.bytes().all(|c| c.is_ascii_alphanumeric())
        });
    if (numbered || pathish) && !path.contains(' ') {
        Some((path, rest))
    } else {
        None
    }
}

pub fn looks_like_search(lines: &[&str]) -> bool {
    let non_empty: Vec<&&str> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    if non_empty.len() < 5 {
        return false;
    }
    let hits = non_empty.iter().filter(|l| split_hit(l).is_some()).count();
    hits * 10 >= non_empty.len() * 8
}

enum Item<'a> {
    Group(&'a str, Vec<&'a str>),
    Other(&'a str),
}

fn clipped(rest: &str) -> String {
    if rest.len() <= LINE_MAX {
        return rest.to_string();
    }
    let c = clip(rest, LINE_MAX);
    format!("{c}...[+{} chars]", rest.len() - c.len())
}

pub fn shrink_search(lines: &[&str]) -> (Vec<String>, usize) {
    let mut items: Vec<Item> = Vec::new();
    for &l in lines {
        match split_hit(l) {
            Some((p, r)) => match items.last_mut() {
                Some(Item::Group(gp, rs)) if *gp == p => rs.push(r),
                _ => items.push(Item::Group(p, vec![r])),
            },
            None => items.push(Item::Other(l)),
        }
    }
    let groups = items
        .iter()
        .filter(|i| matches!(i, Item::Group(..)))
        .count();
    let mut out = Vec::new();
    let mut folded = 0usize;
    let mut gi = 0usize; // group index
    let mut skipped_files = 0usize;
    let mut skipped_hits = 0usize;
    for item in &items {
        match item {
            Item::Other(l) => {
                if skipped_files == 0 {
                    out.push(l.to_string());
                }
            }
            Item::Group(path, rests) => {
                let in_window = groups <= FILES_HEAD + FILES_TAIL + 3
                    || gi < FILES_HEAD
                    || gi >= groups - FILES_TAIL;
                gi += 1;
                if !in_window {
                    skipped_files += 1;
                    skipped_hits += rests.len();
                    folded += rests.len();
                    continue;
                }
                if skipped_files > 0 {
                    out.push(format!(
                        "{FOLD_PREFIX}{skipped_hits} hits in {skipped_files} more files]"
                    ));
                    skipped_files = 0;
                    skipped_hits = 0;
                }
                if rests.len() == 1 {
                    out.push(format!("{path}:{}", clipped(rests[0])));
                    continue;
                }
                out.push(format!("{path}: ({} hits)", rests.len()));
                let n = rests.len();
                let cut = n > PER_FILE_HEAD + PER_FILE_TAIL + 2;
                for (k, r) in rests.iter().enumerate() {
                    if cut && k == PER_FILE_HEAD {
                        let d = n - PER_FILE_HEAD - PER_FILE_TAIL;
                        out.push(format!("  {FOLD_PREFIX}{d} more hits in this file]"));
                        folded += d;
                    }
                    if cut && k >= PER_FILE_HEAD && k < n - PER_FILE_TAIL {
                        continue;
                    }
                    out.push(format!("  {}", clipped(r)));
                }
            }
        }
    }
    if skipped_files > 0 {
        out.push(format!(
            "{FOLD_PREFIX}{skipped_hits} hits in {skipped_files} more files]"
        ));
    }
    (out, folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits() {
        assert_eq!(
            split_hit("src/a.rs:12:fn x()"),
            Some(("src/a.rs", "12:fn x()"))
        );
        assert_eq!(split_hit("C:\\r\\a.rs:3:x"), Some(("C:\\r\\a.rs", "3:x")));
        assert_eq!(split_hit("a.py:def f():"), Some(("a.py", "def f():")));
        assert_eq!(split_hit("error: something bad"), None);
        assert_eq!(split_hit("  indented: x"), None);
        assert_eq!(split_hit("Note: 12:30"), None);
        assert_eq!(split_hit("2026-12-07T10:00:02.074Z INFO x"), None);
        assert_eq!(
            split_hit("Makefile:3:all: build"),
            Some(("Makefile", "3:all: build"))
        );
    }

    #[test]
    fn groups_and_cuts() {
        let mut v = Vec::new();
        for i in 0..30 {
            v.push(format!("src/long/path/file.py:{i}:def f{i}():"));
        }
        v.push("other.py:1:def g():".to_string());
        let refs: Vec<&str> = v.iter().map(|s| s.as_str()).collect();
        let (out, folded) = shrink_search(&refs);
        assert_eq!(out[0], "src/long/path/file.py: (30 hits)");
        assert_eq!(out[1], "  0:def f0():");
        assert!(out.contains(&"  29:def f29():".to_string()));
        assert!(out.contains(&"other.py:1:def g():".to_string()));
        assert_eq!(folded, 20);
    }
}
