//! Shared primitives: importance test, line templates, noise-run folding,
//! adjacent-duplicate collapse and log template folding.
//!
//! Everything here is deterministic: no hash-map iteration reaches the output.

use std::collections::HashMap;

/// Every marker this crate writes into shrunk text starts with this (after
/// optional indentation). `shrink` refuses input that already contains one.
pub const FOLD_PREFIX: &str = "[folded ";

/// ASCII case-insensitive substring search; `needle` must be lowercase.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    let h = hay.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if h.len() < n.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

const IMPORTANT: &[&str] = &[
    "error",
    "warn",
    "fail",
    "panic",
    "exception",
    "traceback",
    "fatal",
    "critical",
    "assert",
    "denied",
    "refused",
    "timed out",
    "timeout",
    "abort",
    "segmentation fault",
    "crash",
    "unhandled",
    "caused by",
    "severe",
    "killed",
    "deprecat",
];

/// A line that must never be folded: errors, warnings, failures, panics.
pub fn is_important(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    IMPORTANT.iter().any(|k| lower.contains(k))
}

/// A line that continues the block above it: indented text, stack frames,
/// rustc `-->`/`|` gutters, Python `File "..."` lines.
pub fn is_continuation(line: &str) -> bool {
    if line.is_empty() {
        return false;
    }
    let first = line.as_bytes()[0];
    if first == b' ' || first == b'\t' {
        return true;
    }
    let t = line.trim_start();
    t.starts_with("at ")
        || t.starts_with("File \"")
        || t.starts_with("Caused by")
        || t.starts_with("Traceback")
        || t.starts_with("...")
        || t.starts_with("-->")
        || t.starts_with('|')
        || t.starts_with('^')
        || t.starts_with("= ")
        || t.starts_with("note:")
        || t.starts_with("help:")
}

/// Template of a line: tokens that carry digits (ids, times, counts) or long
/// hex runs become `<*>`; `key=value` keeps its key.
pub fn template(line: &str) -> String {
    let mut out = String::with_capacity(line.len().min(160));
    for (i, tok) in line.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if let Some(eq) = tok.find('=') {
            if eq > 0 {
                out.push_str(&tok[..eq]);
                out.push_str("=<*>");
                continue;
            }
        }
        let has_digit = tok.bytes().any(|b| b.is_ascii_digit());
        let hexish = tok.len() >= 8 && tok.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        if has_digit || hexish {
            out.push_str("<*>");
        } else {
            out.push_str(tok);
        }
    }
    out
}

/// Only templates with at least two literal words are folded, so tables of
/// numbers, CSV rows and similar data never collapse into one example.
fn foldable_template(t: &str) -> bool {
    t.split(' ')
        .filter(|w| *w != "<*>" && w.bytes().filter(|b| b.is_ascii_alphabetic()).count() >= 2)
        .count()
        >= 2
}

/// Cut `s` to at most `max` bytes on a char boundary.
pub fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Ordered label counter (first-seen order, then sorted by count desc).
#[derive(Default)]
pub struct Counter {
    items: Vec<(String, usize)>,
    index: HashMap<String, usize>,
}

impl Counter {
    pub fn add(&mut self, label: &str) {
        if let Some(&i) = self.index.get(label) {
            self.items[i].1 += 1;
        } else {
            self.index.insert(label.to_string(), self.items.len());
            self.items.push((label.to_string(), 1));
        }
    }

    /// `(label, count)` sorted by count desc, ties in first-seen order.
    pub fn sorted(&self) -> Vec<(String, usize)> {
        let mut v: Vec<(usize, &(String, usize))> = self.items.iter().enumerate().collect();
        v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1).then(a.0.cmp(&b.0)));
        v.into_iter().map(|(_, x)| x.clone()).collect()
    }
}

/// Fold runs of lines for which `classify` returns a label into one marker
/// line: `[folded 230 lines: 228 passed, 2 skipped]`. Blank lines inside a
/// run are absorbed. Runs too short to pay for their marker stay verbatim.
pub fn fold_runs<F>(lines: &[&str], classify: F) -> (Vec<String>, usize)
where
    F: Fn(&str) -> Option<&'static str>,
{
    let labels = label_lines(lines, classify);
    let mut out = Vec::with_capacity(lines.len() / 2);
    let mut folded_total = 0usize;
    let mut i = 0;
    while i < lines.len() {
        if labels[i].is_none() {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        let mut counter = Counter::default();
        let mut end = i; // exclusive end of the run
        let mut j = i;
        while j < lines.len() {
            if let Some(label) = labels[j] {
                counter.add(label);
                j += 1;
                end = j;
            } else if lines[j].trim().is_empty() {
                j += 1; // tentatively absorb blanks
            } else {
                break;
            }
        }
        let run = &lines[start..end];
        let run_bytes: usize = run.iter().map(|l| l.len() + 1).sum();
        let labels = counter
            .sorted()
            .iter()
            .map(|(l, c)| format!("{c} {l}"))
            .collect::<Vec<_>>()
            .join(", ");
        let marker = format!("{FOLD_PREFIX}{} lines: {labels}]", run.len());
        if run.len() >= 2 && run_bytes > marker.len() + 1 {
            out.push(marker);
            folded_total += run.len();
        } else {
            out.extend(run.iter().map(|l| l.to_string()));
        }
        i = end;
    }
    (out, folded_total)
}

/// Label every line. A compiler invocation (``Running `...` ``) whose
/// backtick is not closed on its line continues on the following lines
/// (cargo prints multi-line package descriptions inside it); those lines get
/// the same label, up to 40 lines and never past a `warning:`/`error` line.
fn label_lines<F>(lines: &[&str], classify: F) -> Vec<Option<&'static str>>
where
    F: Fn(&str) -> Option<&'static str>,
{
    const INVOCATION: &str = "compiler invocations";
    let mut labels = Vec::with_capacity(lines.len());
    let mut open = 0usize; // continuation lines still allowed
    for l in lines {
        if open > 0 {
            let starts_diag = l.starts_with("warning") || l.starts_with("error");
            if !starts_diag {
                labels.push(Some(INVOCATION));
                open = if l.contains('`') { 0 } else { open - 1 };
                continue;
            }
            open = 0;
        }
        let label = classify(l);
        if label == Some(INVOCATION) && l.matches('`').count() % 2 == 1 {
            open = 40;
        }
        labels.push(label);
    }
    labels
}

/// Collapse 3+ identical adjacent non-blank lines into the line plus a count,
/// and 2+ blank lines into one blank line.
pub fn dedup_adjacent(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let mut j = i + 1;
        while j < lines.len() && lines[j] == lines[i] {
            j += 1;
        }
        let n = j - i;
        if lines[i].trim().is_empty() {
            out.push(String::new());
        } else if n >= 3 {
            out.push(lines[i].clone());
            out.push(format!("{FOLD_PREFIX}{} repeats of the line above]", n - 1));
        } else {
            out.extend(lines[i..j].iter().cloned());
        }
        i = j;
    }
    out
}

const LOG_HEAD: usize = 10;
const LOG_TAIL: usize = 10;

/// Log template folding. Keeps the first and last lines, every important
/// line with its continuation (stack frames), and the first example of each
/// template; folds later repeats of a template into a marker naming what was
/// dropped. Returns the lines and how many were folded.
pub fn fold_log(lines: &[&str]) -> (Vec<String>, usize) {
    let n = lines.len();
    let mut keep = vec![false; n];
    for k in keep.iter_mut().take(LOG_HEAD.min(n)) {
        *k = true;
    }
    for k in keep.iter_mut().skip(n.saturating_sub(LOG_TAIL)) {
        *k = true;
    }
    let mut i = 0;
    while i < n {
        if is_important(lines[i]) {
            keep[i] = true;
            let mut j = i + 1;
            while j < n && (is_continuation(lines[j]) || is_important(lines[j])) {
                keep[j] = true;
                j += 1;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    let templates: Vec<String> = lines.iter().map(|l| template(l)).collect();
    let mut seen: HashMap<&str, ()> = HashMap::new();
    for i in 0..n {
        if keep[i] {
            seen.insert(templates[i].as_str(), ());
            continue;
        }
        let t = templates[i].as_str();
        if !foldable_template(t) || !seen.contains_key(t) {
            keep[i] = true;
            seen.insert(t, ());
        }
    }

    let mut out = Vec::with_capacity(n / 2);
    let mut folded = 0usize;
    let mut i = 0;
    while i < n {
        if keep[i] {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        let mut counter = Counter::default();
        while i < n && !keep[i] {
            counter.add(&templates[i]);
            i += 1;
        }
        let run = &lines[start..i];
        let sorted = counter.sorted();
        let mut desc: Vec<String> = sorted
            .iter()
            .take(2)
            .map(|(t, c)| {
                let shown = clip(t, 70);
                let ell = if shown.len() < t.len() { "..." } else { "" };
                format!("{c}x \"{shown}{ell}\"")
            })
            .collect();
        if sorted.len() > 2 {
            desc.push(format!("{} more kinds", sorted.len() - 2));
        }
        let marker = format!("{FOLD_PREFIX}{} lines: {}]", run.len(), desc.join(", "));
        let run_bytes: usize = run.iter().map(|l| l.len() + 1).sum();
        if run.len() >= 2 && run_bytes > marker.len() + 1 {
            out.push(marker);
            folded += run.len();
        } else {
            out.extend(run.iter().map(|l| l.to_string()));
        }
    }
    (out, folded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_masks_numbers_and_values() {
        assert_eq!(
            template("2024-01-01T10:00:00Z INFO GET /api/users/42 200 id=abc"),
            "<*> INFO GET <*> <*> id=<*>"
        );
    }

    #[test]
    fn numbers_only_rows_are_not_foldable() {
        assert!(!foldable_template(&template("1, 2, 3")));
        assert!(!foldable_template(&template("| 2024 | 12.5 |")));
        assert!(foldable_template(&template("INFO cache hit key=9")));
    }

    #[test]
    fn dedup_counts() {
        let v: Vec<String> = ["a", "b", "b", "b", "b", "c", "", "", ""]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            dedup_adjacent(v),
            vec!["a", "b", "[folded 3 repeats of the line above]", "c", ""]
        );
    }

    #[test]
    fn log_fold_keeps_errors_and_frames() {
        let mut lines = Vec::new();
        for i in 0..200 {
            lines.push(format!(
                "2024-01-01 10:00:{i:02} INFO request served path=/x ms={i}"
            ));
            if i == 100 {
                lines.push("2024-01-01 10:01:40 ERROR boom happened".to_string());
                lines.push("    at handler (app.js:10:5)".to_string());
            }
        }
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        let (out, folded) = fold_log(&refs);
        assert!(folded > 150);
        assert!(out.iter().any(|l| l.contains("ERROR boom happened")));
        assert!(out.iter().any(|l| l.contains("at handler (app.js:10:5)")));
        assert!(out.iter().any(|l| l.starts_with("[folded ")));
    }
}
