//! A session condensed into a small episode plus candidate memories, for the librarian.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use torsyn_shrink::looks_secret;

use crate::checks::{glob_candidates, normalize_path, path_matches_prepared};
use crate::error::{Error, Result};
use crate::library::{Library, Rule};
use crate::memory::{Memory, RetrieveOpts};
use crate::scale::consolidate;
use crate::scale::lsh::{jaccard, rule_text, shingles, signature, token_set, Lsh};
use crate::state::Store;
use crate::timeutil::now_iso;
use crate::transcript::{read_from, Item, MAX_BYTES};

/// The default most characters of an episode's text.
pub const DIGEST_CHARS: usize = 12_000;
const CANDIDATES: usize = 15;
const DUPLICATE_JACCARD: f64 = 0.9;
const REDACTED: &str = "[secret line removed]";

#[derive(Debug, Clone, Default)]
pub struct Episode {
    pub session: String,
    pub text: String,
    /// "id (kind) line"
    pub candidates: Vec<String>,
    pub duplicates: Vec<(String, String)>,
    /// groups of 5+ similar memories about one concept, for the librarian to merge
    pub clusters: Vec<Vec<String>>,
    /// transcript offset to store with `finish` once the episode is handled
    pub end: u64,
}

fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn tail(s: &str, n: usize) -> String {
    let len = s.chars().count();
    s.chars().skip(len.saturating_sub(n)).collect()
}

/// Every line that looks like a secret becomes `[secret line removed]`.
fn redact(text: &str) -> String {
    text.lines()
        .map(|l| if looks_secret(l) { REDACTED } else { l })
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_item(it: &Item) -> Item {
    match it {
        Item::User(t) => Item::User(redact(t)),
        Item::Assistant(t) => Item::Assistant(redact(t)),
        Item::Call { tool, arg } => Item::Call {
            tool: redact(tool),
            arg: redact(arg),
        },
        Item::Failed { tool, text } => Item::Failed {
            tool: redact(tool),
            text: redact(text),
        },
        Item::Edit { path } => Item::Edit { path: redact(path) },
    }
}

fn head_tail(s: &str, head: usize, tl: usize) -> String {
    if s.chars().count() <= head + tl {
        s.to_string()
    } else {
        format!("{} [...] {}", take(s, head), tail(s, tl))
    }
}

fn first_last_lines(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    if lines.len() <= 20 {
        return lines.join("\n");
    }
    format!(
        "{}\n[… {} lines elided]\n{}",
        lines[..10].join("\n"),
        lines.len() - 20,
        lines[lines.len() - 10..].join("\n")
    )
}

fn compose(items: &[Item], chars: usize) -> (String, Vec<String>) {
    let mut out: Vec<String> = Vec::new();
    let mut edited: Vec<String> = Vec::new();
    let mut failed_cmds: Vec<String> = Vec::new();
    let mut last_arg: HashMap<String, String> = HashMap::new();
    for it in items {
        // redact the raw text first, so every cut below only sees already-redacted lines
        let it = redact_item(it);
        match &it {
            Item::User(t) => out.push(format!("User: {}", take(t, 800))),
            Item::Assistant(t) => out.push(format!("Assistant: {}", head_tail(t, 300, 300))),
            Item::Call { tool, arg } => {
                last_arg.insert(tool.clone(), arg.clone());
                out.push(format!("{tool}: {}", take(&arg.replace('\n', " "), 160)));
            }
            Item::Failed { tool, text } => {
                out.push(format!("Failed {tool}:\n{}", first_last_lines(text)));
                if let Some(a) = last_arg.get(tool.as_str()) {
                    let c = take(&a.replace('\n', " "), 160);
                    if !failed_cmds.contains(&c) {
                        failed_cmds.push(c);
                    }
                }
            }
            Item::Edit { path } => {
                if !edited.contains(path) {
                    edited.push(path.clone());
                }
            }
        }
    }
    if !edited.is_empty() {
        out.push(format!("Files edited:\n{}", edited.join("\n")));
    }
    if !failed_cmds.is_empty() {
        out.push(format!("Failed commands:\n{}", failed_cmds.join("\n")));
    }
    let text = redact(&out.join("\n"));
    let text = if text.chars().count() > chars {
        tail(&text, chars)
    } else {
        text
    };
    (text, edited)
}

fn line_of(r: &Rule) -> String {
    let one: String = r
        .requirement
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    format!("{} ({}) {}", r.id, r.kind, take(&one, 200))
}

/// Live memories linked `about` a concept whose path globs cover one of the edited files.
fn concept_memories<'a>(lib: &'a Library, root: &Path, edited: &[String]) -> Vec<&'a Rule> {
    let files: Vec<String> = edited
        .iter()
        .map(|f| {
            let rel = Path::new(f).strip_prefix(root).unwrap_or(Path::new(f));
            normalize_path(&rel.to_string_lossy())
        })
        .collect();
    let live = lib.live();
    let mut covering: HashSet<&str> = HashSet::new();
    for c in live.iter().filter(|r| r.kind == "concept") {
        let globs: Vec<String> = c
            .trigger_list("paths")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .filter(|p| !p.trim().is_empty())
            .collect();
        if globs.is_empty() {
            continue;
        }
        let cands = glob_candidates(&globs);
        if files.iter().any(|f| path_matches_prepared(f, &cands)) {
            covering.insert(c.id.as_str());
        }
    }
    live.into_iter()
        .filter(|r| {
            r.kind != "concept"
                && r.links
                    .iter()
                    .any(|l| l.rel == "about" && covering.contains(l.to.as_str()))
        })
        .collect()
}

/// Pairs among `subjects` (and the live library) whose word sets are at least 0.9 similar.
fn duplicate_pairs(lib: &Library, subjects: &[&Rule]) -> Vec<(String, String)> {
    let mut lsh = Lsh::new();
    let mut sets: HashMap<&str, HashSet<u64>> = HashMap::new();
    for r in lib.live() {
        let t = rule_text(r);
        let sh = shingles(&t);
        if sh.is_empty() {
            continue;
        }
        lsh.insert(&r.id, &signature(&sh));
        sets.insert(r.id.as_str(), token_set(&t));
    }
    let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for r in subjects {
        let sh = shingles(&rule_text(r));
        let Some(mine) = sets.get(r.id.as_str()) else {
            continue;
        };
        if sh.is_empty() {
            continue;
        }
        for other in lsh.candidates(&signature(&sh)) {
            if other == r.id {
                continue;
            }
            if sets
                .get(other.as_str())
                .is_some_and(|o| jaccard(mine, o) >= DUPLICATE_JACCARD)
            {
                let (a, b) = if r.id < other {
                    (r.id.clone(), other)
                } else {
                    (other, r.id.clone())
                };
                pairs.insert((a, b));
            }
        }
    }
    pairs.into_iter().collect()
}

/// The next episode: `session`, or the oldest session of this project with unread transcript.
/// `None` when nothing is pending.
pub fn episode(root: &Path, session: Option<&str>, chars: usize) -> Result<Option<Episode>> {
    let mut mem = Memory::new(Some(root));
    let state = Store::new(&mem.dir).load();
    let pending = |d: &crate::state::Digest| {
        std::fs::metadata(&d.transcript).is_ok_and(|m| m.len() != d.offset)
    };
    let (id, dg) = match session {
        Some(s) => match state.digests.get(s) {
            Some(d) if pending(d) => (s.to_string(), d.clone()),
            _ => return Ok(None),
        },
        None => {
            let mut all: Vec<_> = state.digests.iter().filter(|(_, d)| pending(d)).collect();
            all.sort_by(|a, b| a.1.updated.cmp(&b.1.updated).then_with(|| a.0.cmp(b.0)));
            match all.first() {
                Some((s, d)) => ((*s).clone(), (*d).clone()),
                None => return Ok(None),
            }
        }
    };
    let read = read_from(Path::new(&dg.transcript), dg.offset, MAX_BYTES, &dg.agent)?;
    let (text, edited) = compose(&read.items, chars);

    let lib = Library::view(Some(root))?;
    let opts = RetrieveOpts {
        budget_chars: usize::MAX / 4,
        include_archive: false,
        gate: false,
        session_id: None,
        seed: Some(1),
        // nobody saw these candidates: no shown marks
        record: false,
    };
    let hits = mem.retrieve_k(&lib, &text, &opts, CANDIDATES).hits;
    let mut subjects: Vec<&Rule> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for h in &hits {
        if seen.insert(h.rule.id.as_str()) {
            subjects.push(&h.rule);
        }
    }
    for r in concept_memories(&lib, root, &edited) {
        if seen.insert(r.id.as_str()) {
            subjects.push(r);
        }
    }
    Ok(Some(Episode {
        session: id,
        text,
        candidates: subjects.iter().map(|r| line_of(r)).collect(),
        duplicates: duplicate_pairs(&lib, &subjects),
        clusters: consolidate::clusters(&lib, consolidate::MIN_SIZE, consolidate::MIN_JACCARD),
        end: read.end,
    }))
}

/// The episode as the librarian reads it: header, text, then candidates, duplicates and clusters.
pub fn render(ep: &Episode) -> String {
    let mut out = format!(
        "Session {} (to byte {})

{}",
        ep.session, ep.end, ep.text
    );
    if !ep.candidates.is_empty() {
        out.push_str(
            "

Candidate memories:",
        );
        for c in &ep.candidates {
            out.push_str(&format!(
                "
- {c}"
            ));
        }
    }
    if !ep.duplicates.is_empty() {
        out.push_str(
            "

Duplicates:",
        );
        for (x, y) in &ep.duplicates {
            out.push_str(&format!(
                "
- {x} = {y}"
            ));
        }
    }
    if !ep.clusters.is_empty() {
        out.push_str(
            "

Clusters (merge each into one shorter memory if you can):",
        );
        for c in &ep.clusters {
            out.push_str(&format!(
                "
- {}",
                c.join(", ")
            ));
        }
    }
    out
}

/// The error kind of a `done` whose end is not inside the session's transcript.
pub const BAD_END: &str = "BadEnd";

/// Mark `session` digested: up to `end` when given (the end of the episode that was served, so what
/// the session wrote since stays pending), else up to the end of its episode as read now. The stored
/// offset never moves past `end`, nor backwards. Returns the offset stored, None when nothing was left.
pub fn done(root: &Path, session: &str, end: Option<u64>) -> Result<Option<u64>> {
    let offset = check_done(root, session, end)?;
    let Some(end) = end else {
        return Ok(match episode(root, Some(session), DIGEST_CHARS)? {
            Some(ep) => {
                finish(root, &ep.session, ep.end)?;
                Some(ep.end)
            }
            None => None,
        });
    };
    if end <= offset {
        return Ok(None);
    }
    finish(root, session, end)?;
    Ok(Some(end))
}

/// What `done` checks before it writes anything: `session` is known and `end`, when given, is inside
/// its transcript. Returns the stored offset; a problem is a `BAD_END` error.
pub fn check_done(root: &Path, session: &str, end: Option<u64>) -> Result<u64> {
    let mem = Memory::new(Some(root));
    let Some(d) = Store::new(&mem.dir).load().digests.remove(session) else {
        return Err(Error::new(
            BAD_END,
            format!(
                "there is no session {session} to finish (use the id on the episode's first line)."
            ),
        ));
    };
    let len = std::fs::metadata(&d.transcript)
        .map(|m| m.len())
        .unwrap_or(0);
    match end {
        Some(end) if end > len => Err(Error::new(
            BAD_END,
            format!("end {end} is past the transcript of {session} ({len} bytes); pass the end the episode gave."),
        )),
        _ => Ok(d.offset),
    }
}

/// Store how far `session`'s transcript has been digested.
pub fn finish(root: &Path, session: &str, end: u64) -> Result<()> {
    let mem = Memory::new(Some(root));
    Store::new(&mem.dir).update(|s| {
        let d = s.digests.entry(session.to_string()).or_default();
        d.offset = end;
        // pending means real work since the last digest
        (d.tools, d.edits, d.failures) = (0, 0, 0);
        d.updated = now_iso();
    })
}
