//! `git log` without patches (`--stat`, `--name-only`, `--name-status`, plain):
//! every commit header and subject is kept, long message bodies and long
//! per-commit file lists are cut, `N files changed` summaries are kept.

use crate::fold::FOLD_PREFIX;

const BODY_MAX: usize = 6;
const FILES_MAX: usize = 3;

pub fn is_commit_line(l: &str) -> bool {
    let Some(rest) = l.strip_prefix("commit ") else {
        return false;
    };
    let sha = rest.split_whitespace().next().unwrap_or("");
    sha.len() >= 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn looks_like_log(text: &str) -> bool {
    let mut commits = 0;
    let mut authors = 0;
    for l in text.lines() {
        if is_commit_line(l) {
            commits += 1;
        } else if l.starts_with("Author:") {
            authors += 1;
        }
    }
    commits >= 2 && authors >= 2
}

fn is_header(l: &str) -> bool {
    [
        "Author:",
        "AuthorDate:",
        "Commit:",
        "CommitDate:",
        "Date:",
        "Merge:",
    ]
    .iter()
    .any(|p| l.starts_with(p))
}

fn is_summary(l: &str) -> bool {
    let t = l.trim_start();
    (t.contains(" file changed") || t.contains(" files changed"))
        && t.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

pub fn shrink_log(lines: &[&str]) -> (Vec<String>, usize) {
    let mut out = Vec::with_capacity(lines.len() / 2);
    let mut folded = 0usize;
    let mut body_seen = 0usize; // message lines after the subject
    let mut body_dropped = 0usize;
    let mut files_seen = 0usize;
    let mut files_dropped = 0usize;

    let flush_body = |out: &mut Vec<String>, dropped: &mut usize, folded: &mut usize| {
        if *dropped > 0 {
            out.push(format!("    {FOLD_PREFIX}{} more message lines]", *dropped));
            *folded += *dropped;
            *dropped = 0;
        }
    };
    let flush_files = |out: &mut Vec<String>, dropped: &mut usize, folded: &mut usize| {
        if *dropped > 0 {
            out.push(format!(" {FOLD_PREFIX}{} more files]", *dropped));
            *folded += *dropped;
            *dropped = 0;
        }
    };

    for &l in lines {
        if is_commit_line(l) {
            flush_body(&mut out, &mut body_dropped, &mut folded);
            flush_files(&mut out, &mut files_dropped, &mut folded);
            body_seen = 0;
            files_seen = 0;
            out.push(l.to_string());
        } else if is_header(l) || l.is_empty() {
            out.push(l.to_string());
        } else if l.starts_with("    ") {
            // message line: subject is the first, then up to BODY_MAX more
            if body_seen <= BODY_MAX {
                out.push(l.to_string());
            } else {
                body_dropped += 1;
            }
            body_seen += 1;
        } else if is_summary(l) {
            flush_body(&mut out, &mut body_dropped, &mut folded);
            flush_files(&mut out, &mut files_dropped, &mut folded);
            out.push(l.to_string());
        } else {
            // file list line (--stat / --name-only / --name-status)
            flush_body(&mut out, &mut body_dropped, &mut folded);
            if files_seen < FILES_MAX {
                out.push(l.to_string());
            } else {
                files_dropped += 1;
            }
            files_seen += 1;
        }
    }
    flush_body(&mut out, &mut body_dropped, &mut folded);
    flush_files(&mut out, &mut files_dropped, &mut folded);
    (out, folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_headers_cuts_file_lists() {
        let sha = "a".repeat(40);
        let commit = format!("commit {sha}");
        let mut v = vec![
            commit.as_str(),
            "Author: A <a@example.com>",
            "Date:   today",
            "",
            "    Subject line",
            "",
        ];
        let files: Vec<String> = (0..10).map(|i| format!(" src/f{i}.rs | 2 +-")).collect();
        for f in &files {
            v.push(f);
        }
        v.push(" 10 files changed, 10 insertions(+), 10 deletions(-)");
        let (out, folded) = shrink_log(&v);
        assert_eq!(folded, 7);
        assert!(out.contains(&"    Subject line".to_string()));
        assert!(out.contains(&" src/f2.rs | 2 +-".to_string()));
        assert!(!out.contains(&" src/f3.rs | 2 +-".to_string()));
        assert!(out.iter().any(|l| l.contains("10 files changed")));
    }
}
