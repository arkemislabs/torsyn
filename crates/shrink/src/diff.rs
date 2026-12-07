//! Unified diffs (`git diff`, `git show`, `git log -p`, `diff -u`): file and
//! hunk headers, every changed line and commit header are kept; long runs of
//! unchanged context are cut to `CONTEXT` lines on each side of a change;
//! hunks of lockfiles and minified/generated files are folded to counts.

use crate::fold::FOLD_PREFIX;

const CONTEXT: usize = 2;

const GENERATED: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "poetry.lock",
    "Pipfile.lock",
    "composer.lock",
    "Gemfile.lock",
    "go.sum",
    "uv.lock",
    "flake.lock",
    ".min.js",
    ".min.css",
    ".js.map",
    ".css.map",
    ".svg",
];

fn is_generated(path: &str) -> bool {
    GENERATED.iter().any(|g| path.ends_with(g))
}

/// `@@ -a,b +c,d @@` -> (old_count, new_count).
fn hunk_counts(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let end = rest.find(" @@")?;
    let mut parts = rest[..end].split(" +");
    let old = parts.next()?;
    let new = parts.next()?;
    let count = |s: &str| -> Option<usize> {
        match s.split_once(',') {
            Some((_, n)) => n.parse().ok(),
            None => s.parse::<usize>().ok().map(|_| 1),
        }
    };
    Some((count(old)?, count(new)?))
}

fn path_of(diff_git: &str) -> &str {
    // `diff --git a/x b/x` -> `x` (last " b/" wins)
    match diff_git.rfind(" b/") {
        Some(i) => &diff_git[i + 3..],
        None => diff_git.rsplit(' ').next().unwrap_or(""),
    }
}

pub struct DiffOut {
    pub lines: Vec<String>,
    pub folded: usize,
}

pub fn looks_like_diff(text: &str) -> bool {
    let mut files = 0;
    let mut hunks = 0;
    for l in text.lines() {
        if l.starts_with("diff --git ") || l.starts_with("+++ ") {
            files += 1;
        } else if l.starts_with("@@ -") {
            hunks += 1;
        }
        if files > 0 && hunks > 0 {
            return true;
        }
    }
    false
}

pub fn shrink_diff(lines: &[&str]) -> DiffOut {
    let mut out = DiffOut {
        lines: Vec::with_capacity(lines.len() / 2),
        folded: 0,
    };
    let mut generated = false;
    let mut gen_stats = (0usize, 0usize, 0usize); // hunks, added, removed
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("diff ")
            || (line.starts_with("--- ") && i + 1 < lines.len() && lines[i + 1].starts_with("+++ "))
        {
            flush_generated(&mut out, &mut gen_stats);
            generated = if line.starts_with("diff --git ") {
                is_generated(path_of(line))
            } else {
                false
            };
            if line.starts_with("--- ") {
                if let Some(p) = lines[i + 1].strip_prefix("+++ ") {
                    generated = is_generated(p.split('\t').next().unwrap_or(p));
                }
            }
            out.lines.push(line.to_string());
            i += 1;
            continue;
        }
        if line.starts_with("@@ ") {
            let end = hunk_end(lines, i);
            let body = &lines[i + 1..end];
            if generated {
                gen_stats.0 += 1;
                gen_stats.1 += body.iter().filter(|l| l.starts_with('+')).count();
                gen_stats.2 += body.iter().filter(|l| l.starts_with('-')).count();
                out.folded += body.len() + 1;
            } else {
                out.lines.push(line.to_string());
                emit_hunk(body, &mut out);
            }
            i = end;
            continue;
        }
        if !line.starts_with("index ")
            && !line.starts_with("+++ ")
            && !line.starts_with("--- ")
            && !line.contains(" mode ")
        {
            flush_generated(&mut out, &mut gen_stats);
        }
        out.lines.push(line.to_string());
        i += 1;
    }
    flush_generated(&mut out, &mut gen_stats);
    out
}

fn flush_generated(out: &mut DiffOut, s: &mut (usize, usize, usize)) {
    if s.0 > 0 {
        out.lines.push(format!(
            "{FOLD_PREFIX}lockfile/generated-file diff: {} hunk{}, +{} -{} lines]",
            s.0,
            if s.0 == 1 { "" } else { "s" },
            s.1,
            s.2
        ));
    }
    *s = (0, 0, 0);
}

/// Index one past the last body line of the hunk starting at `start`.
fn hunk_end(lines: &[&str], start: usize) -> usize {
    let mut i = start + 1;
    if let Some((mut old, mut new)) = hunk_counts(lines[start]) {
        while i < lines.len() && (old > 0 || new > 0) {
            let l = lines[i];
            match l.as_bytes().first() {
                Some(b'+') => new = new.saturating_sub(1),
                Some(b'-') => old = old.saturating_sub(1),
                Some(b'\\') => {}
                Some(b' ') | None => {
                    old = old.saturating_sub(1);
                    new = new.saturating_sub(1);
                }
                _ => break, // malformed: stop at the first non-diff line
            }
            i += 1;
        }
        // "\ No newline at end of file" may trail the last line
        while i < lines.len() && lines[i].starts_with('\\') {
            i += 1;
        }
        return i;
    }
    while i < lines.len()
        && matches!(
            lines[i].as_bytes().first(),
            Some(b'+' | b'-' | b' ' | b'\\')
        )
    {
        if lines[i].starts_with("diff ")
            || (lines[i].starts_with("--- ")
                && lines.get(i + 1).is_some_and(|n| n.starts_with("+++ ")))
        {
            break;
        }
        i += 1;
    }
    i
}

fn is_context(l: &str) -> bool {
    l.is_empty() || l.starts_with(' ')
}

fn emit_hunk(body: &[&str], out: &mut DiffOut) {
    let n = body.len();
    let mut i = 0;
    while i < n {
        if !is_context(body[i]) {
            out.lines.push(body[i].to_string());
            i += 1;
            continue;
        }
        let start = i;
        while i < n && is_context(body[i]) {
            i += 1;
        }
        let run = &body[start..i];
        let before_change = start > 0; // a change precedes this run
        let after_change = i < n; // a change follows this run
        let head = if before_change { CONTEXT } else { 0 };
        let tail = if after_change { CONTEXT } else { 0 };
        if run.len() >= head + tail + 3 {
            out.lines.extend(run[..head].iter().map(|l| l.to_string()));
            let dropped = run.len() - head - tail;
            out.lines
                .push(format!("{FOLD_PREFIX}{dropped} unchanged lines]"));
            out.folded += dropped;
            out.lines
                .extend(run[run.len() - tail..].iter().map(|l| l.to_string()));
        } else {
            out.lines.extend(run.iter().map(|l| l.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts() {
        assert_eq!(hunk_counts("@@ -1,7 +1,8 @@ fn main()"), Some((7, 8)));
        assert_eq!(hunk_counts("@@ -3 +3 @@"), Some((1, 1)));
        assert_eq!(hunk_counts("@@ -0,0 +1 @@"), Some((0, 1)));
    }

    #[test]
    fn folds_long_context_keeps_changes() {
        let mut d = vec![
            "diff --git a/x.py b/x.py",
            "--- a/x.py",
            "+++ b/x.py",
            "@@ -1,21 +1,21 @@",
        ];
        let ctx: Vec<String> = (0..10).map(|i| format!(" line {i}")).collect();
        for c in &ctx {
            d.push(c);
        }
        d.push("-old");
        d.push("+new");
        for c in &ctx {
            d.push(c);
        }
        let out = shrink_diff(&d);
        assert!(out.lines.contains(&"-old".to_string()));
        assert!(out.lines.contains(&"+new".to_string()));
        assert!(out.lines.contains(&" line 8".to_string()));
        assert!(out.lines.contains(&" line 1".to_string()));
        assert!(!out.lines.contains(&" line 5".to_string()));
        assert_eq!(out.folded, 16);
    }

    #[test]
    fn lockfile_hunks_fold() {
        let d = vec![
            "diff --git a/Cargo.lock b/Cargo.lock",
            "--- a/Cargo.lock",
            "+++ b/Cargo.lock",
            "@@ -1,2 +1,2 @@",
            "-version = \"1\"",
            "+version = \"2\"",
            " x",
            "diff --git a/src/a.rs b/src/a.rs",
        ];
        let out = shrink_diff(&d);
        assert!(out
            .lines
            .iter()
            .any(|l| l.contains("lockfile/generated-file diff: 1 hunk, +1 -1 lines")));
        assert_eq!(
            out.lines.last().unwrap(),
            "diff --git a/src/a.rs b/src/a.rs"
        );
    }
}
