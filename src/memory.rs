//! Local memory: search, event log and session state (see `state` for the files).
//!
//! Torsyn is agent-native: the chat agent decides what is a lesson, records it, and judges which lessons
//! apply (it sees an index of all of them at session start). This module only does what the agent cannot:
//!
//! * `retrieve`: the one retrieval pipeline (hot set, BM25F, significance gate, link expansion by
//!   Personalized PageRank, budgeted selection) behind `recall` and the torsyn_search tool.
//! * `search`: plain BM25F over the library, best first, no gate. Fields: requirement (1.0), keywords (0.7), rationale and tags (0.4);
//!   code-aware tokens, light stemmer, and a background prior from general prose.
//! * `recall_for_tool`: right before a tool call, the lessons whose triggers match, once per session.
//! * `recall`: the gated lexical recall kept for the benchmarks and `torsyn recall`.
//! * Ranking = relevance + importance + usage (Generative Agents, Park et al. 2023); facts use recency.
//!
//! Scores are computed in the same order and with the same float operations as v0.5 (including the
//! compensated summation of Python 3.12's `sum`), so rankings and benchmark numbers are identical.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::background;
use crate::checks::path_matches;
use crate::error::Result;
use crate::library::{home_dir, now_iso, Library, Rule, PERSONAL, TORSYN_DIR};
use crate::pyjson::{fsum, py_str};
use crate::pytext;
use crate::scale::gate::{self, Calibration, Gumbel};
use crate::scale::rng::{sample_beta, XorShift};
use crate::scale::{activation, lsh, ppr, select};
use crate::state::{Event, GateCal, State, Store};
use crate::timeutil::{self, parse_ts, Time};

pub const W_RELEVANCE: f64 = 0.6;
pub const W_IMPORTANCE: f64 = 0.25;
pub const W_USAGE: f64 = 0.15;
pub const RECENCY_HALF_LIFE_DAYS: f64 = 30.0;
/// a fact or decision nobody touched for this long may be out of date
pub const STALE_DAYS: f64 = 180.0;
/// local state about an id missing from every library is dropped once nothing was recorded for it
/// in this long (it may only live on another branch until then)
pub const ABSENT_DAYS: f64 = 180.0;
/// "recently" in the profile; also how soon "ending soon" is
pub const RECENT_DAYS: i64 = 14;

pub const BM25_K1: f64 = 1.2;
pub const BM25_B: f64 = 0.75;
const W_REQUIREMENT: f64 = 1.0;
const W_KEYWORDS: f64 = 0.7;
const W_RATIONALE: f64 = 0.4;
const W_TAGS: f64 = 0.4;

/// specific mass a candidate needs (in units of "one rare term")
pub const MIN_MATCH: f64 = 0.5;
/// a one-word match must be this distinctive...
pub const SINGLE_TERM_MIN: f64 = 0.82;
/// ...or explain this share of the query's specificity
pub const MIN_COVERAGE: f64 = 0.25;
/// second and third hits must have this share of the best hit's relevance
pub const RELATIVE_CUT: f64 = 0.45;
/// IDF prior: treat small libraries as if they had this many memories
pub const MIN_CORPUS: usize = 30;
/// the "supersede this?" hint needs more than a couple of shared common words
pub const OVERLAP_MIN_MATCH: f64 = 1.2;
/// a word from a keyword phrase the query only partly contains counts this much
pub const PARTIAL_PHRASE: f64 = 0.9;
/// how much general-prose commonness discounts a word (0 = library IDF only)
pub const BG_WEIGHT: f64 = 0.85;

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "can", "do", "does", "for", "from",
    "has", "have", "how", "i", "if", "in", "into", "is", "it", "its", "me", "my", "no", "not",
    "of", "on", "or", "our", "please", "so", "that", "the", "their", "then", "there", "these",
    "this", "to", "us", "was", "we", "what", "when", "where", "which", "who", "why", "will",
    "with", "you", "your", "just", "make", "sure", "let", "lets", "now", "also", "should", "would",
    "could", "get", "got", "go", "use", "using", "used", "want", "need", "some", "any", "all",
    "new", "add", "up", "out", "one", "two", "it's", "i'm", "can't", "don't", "dont", "thing",
    "things", "way", "like", "look", "see", "etc", "via", "per", "vs",
    // polarity words say how a rule is phrased, not what it is about
    "never", "always", "must", "mustn't", "avoid", "instead", "ever", "only",
];

const SUFFIXES: [(&str, &str); 10] = [
    ("ational", "ate"),
    ("ation", "ate"),
    ("ings", ""),
    ("ing", ""),
    ("ies", "y"),
    ("ied", "y"),
    ("es", ""),
    ("ed", ""),
    ("ly", ""),
    ("s", ""),
];

/// Tiny suffix-stripper: consistent on both sides is all BM25 needs.
pub fn stem(word: &str) -> String {
    let mut w: Vec<char> = word.chars().collect();
    let ends = |w: &[char], suf: &str| -> bool {
        let s: Vec<char> = suf.chars().collect();
        w.len() >= s.len() && w[w.len() - s.len()..] == s[..]
    };
    if ends(&w, "s")
        && !ends(&w, "ss")
        && (ends(&w[..w.len() - 1], "ation") || ends(&w[..w.len() - 1], "ing"))
    {
        w.pop(); // migrations -> migration, so it stems like the singular
    }
    for (suf, rep) in SUFFIXES {
        if ends(&w, suf) && !(suf == "s" && ends(&w, "ss")) {
            let mut cand: Vec<char> = w[..w.len() - suf.chars().count()].to_vec();
            cand.extend(rep.chars());
            if cand.len() >= 3 {
                w = cand;
                if (suf == "ing" || suf == "ed") && w.len() > 3 {
                    let n = w.len();
                    if w[n - 1] == w[n - 2] && !"lsz".contains(w[n - 1]) {
                        w.pop(); // running -> run, committed -> commit
                    }
                }
                break;
            }
        }
    }
    if w.last() == Some(&'e') && w.len() > 3 {
        w.pop();
    }
    w.into_iter().collect()
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || is_unicode_decimal(c)
}

/// Unicode decimal digits (category Nd) outside ASCII: each block of ten starts at a code point whose
/// value mod 16 is 0 or 6; good enough for the common scripts.
fn is_unicode_decimal(c: char) -> bool {
    let u = c as u32;
    const STARTS: &[u32] = &[
        0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xde6,
        0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10,
    ];
    STARTS.iter().any(|s| (*s..*s + 10).contains(&u))
}

/// Split camelCase: a space between [a-z0-9] and [A-Z].
fn camel_split(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut prev: Option<char> = None;
    for c in text.chars() {
        if let Some(p) = prev {
            if (p.is_ascii_lowercase() || p.is_ascii_digit()) && c.is_ascii_uppercase() {
                out.push(' ');
            }
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

/// `[A-Za-z]+\d+[A-Za-z][A-Za-z0-9]*|[A-Za-z]+|\d+` (keeps i18n, k8s, a11y whole), findall.
fn words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let alpha = |c: char| c.is_ascii_alphabetic();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        if alpha(c) {
            let mut j = i;
            while j < n && alpha(chars[j]) {
                j += 1;
            }
            // first alternative: letters, digits, a letter, then [A-Za-z0-9]*
            let mut k = j;
            while k < n && is_digit(chars[k]) {
                k += 1;
            }
            if k > j && k < n && alpha(chars[k]) {
                let mut e = k + 1;
                while e < n && (alpha(chars[e]) || chars[e].is_ascii_digit()) {
                    e += 1;
                }
                out.push(chars[i..e].iter().collect());
                i = e;
            } else {
                out.push(chars[i..j].iter().collect());
                i = j;
            }
        } else if is_digit(c) {
            let mut j = i;
            while j < n && is_digit(chars[j]) {
                j += 1;
            }
            out.push(chars[i..j].iter().collect());
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in words(&camel_split(text)) {
        let t = raw.to_lowercase();
        if pytext::len(&t) < 2 || STOP.contains(&t.as_str()) {
            continue;
        }
        out.push(stem(&t));
    }
    out
}

/// 1.0 for a word general developer prose never uses ('pnpm'), down to 1 - BG_WEIGHT for the most
/// common ones ('file', 'call').
pub fn background_factor(term: &str) -> f64 {
    let n = background::n_docs() as f64;
    let d = background::df(term) as f64;
    let spec = ((n + 1.0) / (d + 1.0)).ln() / (n + 1.0).ln();
    (1.0 - BG_WEIGHT) + BG_WEIGHT * spec
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub rule: Rule,
    pub score: f64,
    pub relevance: f64,
    pub why: String,
}

// ---------------------------------------------------------------- an insertion-ordered counter

#[derive(Debug, Clone, Default)]
struct Counter {
    keys: Vec<String>,
    vals: Vec<f64>,
    pos: HashMap<String, usize>,
}

impl Counter {
    fn add(&mut self, k: &str, w: f64) {
        match self.pos.get(k) {
            Some(&i) => self.vals[i] += w,
            None => {
                self.pos.insert(k.to_string(), self.keys.len());
                self.keys.push(k.to_string());
                self.vals.push(w);
            }
        }
    }
    fn set(&mut self, k: &str, w: f64) {
        match self.pos.get(k) {
            Some(&i) => self.vals[i] = w,
            None => self.add(k, w),
        }
    }
    fn contains(&self, k: &str) -> bool {
        self.pos.contains_key(k)
    }
    fn iter(&self) -> impl Iterator<Item = (&String, f64)> {
        self.keys.iter().zip(self.vals.iter().copied())
    }
}

// ---------------------------------------------------------------- index

/// In-memory BM25F index over live memories. Rebuilt per process (fast for team-sized libraries).
pub struct Index {
    pub rules: Vec<Rule>,
    docs: Vec<Counter>,
    base: Vec<Counter>,
    phrases: Vec<Vec<(HashSet<String>, Counter)>>,
    lengths: Vec<f64>,
    pub avg_len: f64,
    pub n_eff: usize,
    pub idf: HashMap<String, f64>,
    pub rare: f64,
}

impl Index {
    pub fn new(rules: Vec<Rule>) -> Index {
        let mut docs = Vec::new();
        let mut bases = Vec::new();
        let mut all_phrases = Vec::new();
        let mut lengths = Vec::new();
        let mut df = Counter::default();
        for r in &rules {
            let mut base = Counter::default();
            let mut phrases: Vec<(HashSet<String>, Counter)> = Vec::new();
            let tags = r.tags.join(" ");
            for (text, w) in [
                (&r.requirement, W_REQUIREMENT),
                (&r.rationale, W_RATIONALE),
                (&tags, W_TAGS),
            ] {
                for tok in tokenize(text) {
                    base.add(&tok, w);
                }
            }
            for kw in &r.keywords {
                let toks = tokenize(kw);
                let set: HashSet<String> = toks.iter().cloned().collect();
                if set.len() == 1 {
                    base.add(&toks[0], W_KEYWORDS);
                } else if !toks.is_empty() {
                    let mut c = Counter::default();
                    for t in &toks {
                        c.set(t, W_KEYWORDS);
                    }
                    phrases.push((set, c));
                }
            }
            let mut tf = base.clone();
            for (_, c) in &phrases {
                for (t, w) in c.iter() {
                    tf.add(t, w);
                }
            }
            lengths.push(fsum(tf.iter().map(|(_, w)| w)));
            for k in &tf.keys {
                df.add(k, 1.0);
            }
            docs.push(tf);
            bases.push(base);
            all_phrases.push(phrases);
        }
        let n = rules.len().max(1);
        let avg = fsum(lengths.iter().copied()) / n as f64;
        let avg_len = if avg == 0.0 { 1.0 } else { avg };
        let n_eff = n.max(MIN_CORPUS);
        let ne = n_eff as f64;
        let idf = df
            .iter()
            .map(|(t, d)| {
                (
                    t.clone(),
                    (1.0 + (ne - d + 0.5) / (d + 0.5)).ln() * background_factor(t),
                )
            })
            .collect();
        let rare = (1.0 + (ne - 1.0 + 0.5) / 1.5).ln();
        Index {
            rules,
            docs,
            base: bases,
            phrases: all_phrases,
            lengths,
            avg_len,
            n_eff,
            idf,
            rare,
        }
    }

    /// IDF of a query term; a term no memory uses gets the IDF of document frequency 0.
    pub fn term_idf(&self, t: &str) -> f64 {
        match self.idf.get(t) {
            Some(v) => *v,
            None => (1.0 + (self.n_eff as f64 + 0.5) / 0.5).ln() * background_factor(t),
        }
    }

    /// term -> (weight, evidence factor) for the terms of memory i this query evidences, in order.
    fn matched(&self, i: usize, q: &HashSet<String>) -> Vec<(String, f64, f64)> {
        let mut out = Counter::default();
        let mut factors: Vec<f64> = Vec::new();
        for (t, w) in self.base[i].iter() {
            if q.contains(t) {
                out.add(t, w);
                factors.push(1.0);
            }
        }
        for (toks, c) in &self.phrases[i] {
            let whole = toks.iter().all(|t| q.contains(t));
            for (t, w) in c.iter() {
                if !q.contains(t) {
                    continue;
                }
                let f = if whole { 1.0 } else { PARTIAL_PHRASE };
                match out.pos.get(t.as_str()) {
                    Some(&ix) => {
                        out.vals[ix] += w * f;
                        factors[ix] = factors[ix].max(f);
                    }
                    None => {
                        out.add(t, w * f);
                        factors.push(f);
                    }
                }
            }
        }
        out.keys
            .into_iter()
            .zip(out.vals)
            .zip(factors)
            .filter(|(_, f)| *f > 0.0)
            .map(|((t, w), f)| (t, w, f))
            .collect()
    }

    /// (doc index, bm25 score, matched IDF mass, matched term count) for every doc the query evidences.
    pub fn search(&self, query_tokens: &[String]) -> Vec<(usize, f64, f64, usize)> {
        let q: HashSet<String> = query_tokens.iter().cloned().collect();
        let mut results = Vec::new();
        for i in 0..self.docs.len() {
            if !q.iter().any(|t| self.docs[i].contains(t)) {
                continue;
            }
            let ev = self.matched(i, &q);
            if ev.is_empty() {
                continue;
            }
            let mut score = 0.0;
            let norm = BM25_K1 * (1.0 - BM25_B + BM25_B * self.lengths[i] / self.avg_len);
            for (t, f, _) in &ev {
                score += self.idf[t] * f * (BM25_K1 + 1.0) / (f + norm);
            }
            let mass = fsum(ev.iter().map(|(t, _, factor)| self.idf[t] * factor));
            results.push((i, score, mass, ev.len()));
        }
        results
    }
}

pub const TRIGGER_BASE: f64 = 3.0;
/// the PreToolUse matcher Torsyn installs
pub const TOOL_RECALL_TOOLS: [&str; 4] = ["Bash", "Write", "Edit", "MultiEdit"];

/// 'migrations/**' or 'Dockerfile' says more than '**/*.tsx': count literal characters (0..2).
pub fn specificity(glob: &str) -> f64 {
    let g = glob.replace("**/", "").replace("/**", "");
    let literal: String = g.chars().filter(|c| !"*?[]{}".contains(*c)).collect();
    let trimmed = literal.trim_matches(|c| c == '/' || c == '.');
    pytext::len(trimmed).min(12) as f64 / 6.0
}

/// `re.search(r"(^|[\s;&|(`'\"/])" + re.escape(trig) + r"(?=$|[\s;&|)`'\"])", command)`.
pub fn command_triggered(command: &str, trigger: &str) -> bool {
    let trig = pytext::strip(trigger);
    if trig.is_empty() {
        return false;
    }
    let before_ok = |c: char| pytext::is_space(c) || ";&|(`'\"/".contains(c);
    let after_ok = |c: char| pytext::is_space(c) || ";&|)`'\"".contains(c);
    let mut from = 0;
    while let Some(off) = command[from..].find(trig) {
        let start = from + off;
        let end = start + trig.len();
        let pre = command[..start].chars().next_back();
        let post = command[end..].chars().next();
        if pre.is_none_or(before_ok) && post.is_none_or(after_ok) {
            return true;
        }
        from = start
            + command[start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
        if from > command.len() {
            break;
        }
    }
    false
}

type Cand = (usize, f64, f64, String);

/// Most memories kept in the fast path; the rest is the archive, reached only by explicit search.
pub const HOT_MAX: usize = 2000;
/// Below this many searched items there is no meaningful null distribution: the lexical gate decides.
pub const GATE_MIN_ITEMS: usize = 20;
/// Personalized PageRank teleport probability and push threshold.
pub const PPR_ALPHA: f64 = 0.15;
pub const PPR_EPS: f64 = 1e-4;
/// Linked neighbours that may join the direct hits, at most.
pub const MAX_NEIGHBOURS: usize = 5;
/// A neighbour's relevance is at most this (a direct hit's best is 1.0).
pub const NEIGHBOUR_REL: f64 = 0.5;
/// `Hit::why` of a memory that joined through a link rather than a match.
pub const LINKED: &str = "linked";
/// Character budget of `recall` and `recall_for_tool` (the default `index_chars`).
pub const RECALL_BUDGET: usize = 4000;
/// Selection features: concept ids and duplicate groups live above the query-token ids.
const CONCEPT_FEATURE: u32 = 1 << 20;
const GROUP_FEATURE: u32 = 1 << 30;
/// Items whose word sets are this similar are one memory for selection (the duplicate threshold).
const SAME_ITEM_JACCARD: f64 = 0.9;

/// How a retrieval runs (see `Memory::retrieve`).
#[derive(Debug, Clone, Default)]
pub struct RetrieveOpts {
    /// most characters of memory lines returned
    pub budget_chars: usize,
    /// search the archive too (skip the hot set)
    pub include_archive: bool,
    /// apply the significance gate (else every BM25 match passes)
    pub gate: bool,
    /// skip what this session was already shown
    pub session_id: Option<String>,
    /// fixes the random draws (calibration and Thompson sampling)
    pub seed: Option<u64>,
    /// record the hits as shown (and a fresh gate calibration); false writes no state
    pub record: bool,
}

/// What a retrieval found: the hits to show and how many direct matches were held back.
#[derive(Debug, Clone, Default)]
pub struct Retrieved {
    pub hits: Vec<Hit>,
    pub hidden: usize,
}

fn time_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
}

fn calibration_of(g: &GateCal) -> Calibration {
    Calibration {
        buckets: g
            .buckets
            .iter()
            .map(|(max, mu, beta)| {
                (
                    *max,
                    Gumbel {
                        mu: *mu,
                        beta: *beta,
                    },
                )
            })
            .collect(),
    }
}

/// A stored calibration is reused while the live count stays within 10% of the one it was fit on.
fn calibration_fresh(g: &GateCal, live: usize) -> bool {
    g.live > 0 && g.live.abs_diff(live) * 10 < g.live
}

// ---------------------------------------------------------------- store

pub struct Memory {
    pub root: Option<PathBuf>,
    pub dir: PathBuf,
    store: Store,
    index_key: Option<Vec<(String, String, String)>>,
    index: Index,
    hot_max: std::cell::OnceCell<usize>,
}

/// rule id -> (last used, hits)
pub type Usage = HashMap<String, (String, i64)>;

impl Memory {
    /// Local state lives in the project's .torsyn/ when it has one, else in the personal home.
    pub fn new(root: Option<&Path>) -> Memory {
        let proj = root.map(|r| r.join(TORSYN_DIR));
        let dir = match proj {
            Some(p) if p.is_dir() => p,
            _ => home_dir(),
        };
        Memory {
            root: root.map(Path::to_path_buf),
            store: Store::new(&dir),
            dir,
            index_key: None,
            index: Index::new(Vec::new()),
            hot_max: std::cell::OnceCell::new(),
        }
    }

    /// Most live memories in the hot set: the `hot_max` config key, `HOT_MAX` by default (read once).
    pub fn hot_max(&self) -> usize {
        *self.hot_max.get_or_init(|| {
            let cfg = crate::hooks::load_config(self.root.as_deref());
            crate::hooks::cfg_int(&cfg, "hot_max", HOT_MAX as i64)
                .map_or(HOT_MAX, |n| n.max(0) as usize)
        })
    }

    /// Kept for API compatibility with v0.5 (there is no connection to close).
    pub fn close(&mut self) {}

    fn get_index(&mut self, lib: &Library) -> &Index {
        let live: Vec<Rule> = lib.live().into_iter().cloned().collect();
        let key: Vec<(String, String, String)> = live
            .iter()
            .map(|r| (r.id.clone(), r.updated_at.clone(), r.status.clone()))
            .collect();
        if self.index_key.as_ref() != Some(&key) {
            self.index = Index::new(live);
            self.index_key = Some(key);
        }
        &self.index
    }

    pub fn sync(&mut self, lib: &Library) {
        self.get_index(lib);
    }

    // ---------- ranking
    pub fn usage(&self) -> Usage {
        self.store.load().usage.into_iter().collect()
    }

    fn rank(idx: &Index, usage: &Usage, cands: Vec<Cand>, k: usize) -> Vec<Hit> {
        // relative cut on RELEVANCE, so importance can reorder relevant memories but never drag in weak ones
        Self::score(idx, usage, cands)
            .into_iter()
            .filter(|h| h.relevance >= RELATIVE_CUT)
            .take(k)
            .collect()
    }

    /// Relevance (score over the best), importance and usage folded into one score; best first,
    /// ties kept in candidate order.
    fn score(idx: &Index, usage: &Usage, cands: Vec<Cand>) -> Vec<Hit> {
        if cands.is_empty() {
            return Vec::new();
        }
        let mx = cands.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max);
        let best = if mx == 0.0 { 1.0 } else { mx };
        let now = timeutil::now();
        let mut hits: Vec<Hit> = Vec::new();
        for (i, score, _mass, why) in cands {
            let rule = &idx.rules[i];
            let rel = score / best;
            let total = Self::total(rule, usage, rel, now);
            hits.push(Hit {
                rule: rule.clone(),
                score: total,
                relevance: rel,
                why,
            });
        }
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        hits
    }

    /// 0.6 relevance + 0.25 importance + 0.15 usage (recency for facts).
    fn total(rule: &Rule, usage: &Usage, rel: f64, now: Time) -> f64 {
        let signal = if rule.kind == "fact" {
            // facts can go stale: recency matters
            let ts = usage
                .get(&rule.id)
                .and_then(|(t, _)| parse_ts(t))
                .or_else(|| parse_ts(&rule.updated_at))
                .unwrap_or(now);
            let age = (timeutil::total_seconds(&now, &ts) / 86400.0).max(0.0);
            0.5f64.powf(age / RECENCY_HALF_LIFE_DAYS)
        } else {
            // rules don't fade with time; use how often they mattered
            let hits = usage.get(&rule.id).map(|u| u.1).unwrap_or(0) as f64;
            (hits.ln_1p() / 20f64.ln_1p()).min(1.0)
        };
        W_RELEVANCE * rel + W_IMPORTANCE * rule.importance_f64() + W_USAGE * signal
    }

    /// Every candidate must clear the gate on its own: enough specific (high-IDF) mass, and evidence
    /// from at least two distinct query terms unless the query itself is short.
    fn lexical(
        idx: &Index,
        tokens: &[String],
        matches: &[(usize, f64, f64, usize)],
        min_mass: f64,
    ) -> Vec<Cand> {
        let mut q: Vec<&String> = Vec::new();
        for t in tokens {
            if !q.contains(&t) {
                q.push(t);
            }
        }
        if q.is_empty() {
            return Vec::new();
        }
        let query_mass = fsum(q.iter().map(|t| idx.term_idf(t)));
        let mut out = Vec::new();
        for &(i, s, m, matched_terms) in matches {
            let units = m / idx.rare;
            if units < min_mass {
                continue;
            }
            // one shared word is enough only if it is distinctive or explains a real share of the request
            if matched_terms < 2 && units < SINGLE_TERM_MIN && m / query_mass < MIN_COVERAGE {
                continue;
            }
            out.push((i, s, m, "lexical".to_string()));
        }
        out
    }

    fn filter(
        st: &State,
        idx: &Index,
        cands: Vec<Cand>,
        session_id: Option<&str>,
        exclude: &HashSet<String>,
    ) -> Vec<Cand> {
        let mut skip: HashSet<String> = exclude.clone();
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            if let Some(marks) = st.seen.get(sid) {
                skip.extend(marks.keys().cloned());
            }
        }
        cands
            .into_iter()
            .filter(|c| !skip.contains(&idx.rules[c.0].id))
            .collect()
    }

    // ---------- retrieval
    /// Prompt-time recall. `min_match` raises the gate for high-stakes uses (the supersede hint).
    pub fn recall(
        &mut self,
        lib: &Library,
        query: &str,
        k: usize,
        session_id: Option<&str>,
        exclude: &HashSet<String>,
        min_match: f64,
    ) -> Vec<Hit> {
        let opts = RetrieveOpts {
            budget_chars: RECALL_BUDGET,
            include_archive: false,
            gate: true,
            session_id: session_id.map(str::to_string),
            seed: None,
            record: true,
        };
        self.pipeline(lib, query, &opts, k, exclude, min_match).hits
    }

    /// The one retrieval pipeline, in order: the hot set (skipped with `include_archive`) -> BM25 ->
    /// the gate (with `gate`: a hit passes the lexical gate, or the significance gate when the searched
    /// set has at least `GATE_MIN_ITEMS` items and a calibration fits, recalibrated and stored when the
    /// count moved 10%; then the relative cut; without `gate` every match passes) ->
    /// Personalized PageRank from the passing hits, weighted by relevance, adding up to
    /// `MAX_NEIGHBOURS` linked neighbours ranked by p/degree -> weight x a Thompson draw of
    /// usefulness -> budgeted selection. Hits come back best first, neighbours after the direct hits;
    /// each is recorded as shown in local state (unless `record` is false).
    /// The lexical fallback can let common-word queries through at scale; only the significance gate
    /// keeps a fixed false-hit rate.
    pub fn retrieve(&mut self, lib: &Library, query: &str, opts: &RetrieveOpts) -> Retrieved {
        self.retrieve_k(lib, query, opts, usize::MAX)
    }

    /// `retrieve` returning at most `k` hits (the rest count as hidden).
    pub fn retrieve_k(
        &mut self,
        lib: &Library,
        query: &str,
        opts: &RetrieveOpts,
        k: usize,
    ) -> Retrieved {
        self.pipeline(lib, query, opts, k, &HashSet::new(), MIN_MATCH)
    }

    fn pipeline(
        &mut self,
        lib: &Library,
        query: &str,
        opts: &RetrieveOpts,
        k: usize,
        exclude: &HashSet<String>,
        min_match: f64,
    ) -> Retrieved {
        let tokens = tokenize(query);
        if tokens.is_empty() || k == 0 {
            return Retrieved::default();
        }
        let st = self.store.load();
        let usage: Usage = st.usage.clone().into_iter().collect();
        let hot_max = self.hot_max();
        self.get_index(lib);
        let idx = &self.index;
        // 1. hot set: only computed when the library is larger than it
        let hot: Option<HashSet<String>> = (!opts.include_archive && idx.rules.len() > hot_max)
            .then(|| activation::hot_set(lib, &st, timeutil::now(), hot_max));
        let in_hot = |i: usize| hot.as_ref().is_none_or(|h| h.contains(&idx.rules[i].id));
        // 2. BM25
        let matches: Vec<(usize, f64, f64, usize)> = idx
            .search(&tokens)
            .into_iter()
            .filter(|m| in_hot(m.0))
            .collect();
        if matches.is_empty() {
            return Retrieved::default();
        }
        // 3. gate; `weaker` counts the matches the gate or the relative cut held back
        let mut new_cal: Option<GateCal> = None;
        let mut weaker = 0;
        let direct: Vec<Hit> = if opts.gate {
            let searched = hot.as_ref().map_or(idx.rules.len(), HashSet::len);
            let live = idx.rules.len();
            let cal = if searched < GATE_MIN_ITEMS {
                None
            } else {
                match st.gate.as_ref().filter(|g| calibration_fresh(g, live)) {
                    Some(g) => Some(calibration_of(g)),
                    None => {
                        let ids: Vec<usize> = (0..live).filter(|i| in_hot(*i)).collect();
                        // seeded by the count so a calibration is reproducible
                        let mut rng = XorShift::new(opts.seed.unwrap_or(live as u64));
                        let fit = gate::calibrate(idx, &ids, &mut rng);
                        new_cal = Some(GateCal {
                            buckets: fit.as_ref().map_or(Vec::new(), |c| {
                                c.buckets.iter().map(|(m, g)| (*m, g.mu, g.beta)).collect()
                            }),
                            live,
                            at: now_iso(),
                        });
                        fit
                    }
                }
            };
            // the significance gate scores a long query on its most specific words
            let gate_toks = gate::gate_tokens(idx, &tokens);
            let qlen = gate::query_len(&gate_toks);
            let gate_score: HashMap<usize, f64> = match &cal {
                None => HashMap::new(),
                Some(_) if gate_toks.len() == gate::query_len(&tokens) => {
                    matches.iter().map(|m| (m.0, m.1)).collect()
                }
                Some(_) => idx
                    .search(&gate_toks)
                    .into_iter()
                    .map(|m| (m.0, m.1))
                    .collect(),
            };
            let significant = |i: usize| {
                cal.as_ref()
                    .zip(gate_score.get(&i))
                    .and_then(|(c, x)| c.p_value(qlen, *x))
                    .is_some_and(|p| p < gate::GATE_P)
            };
            // a hit passes the lexical gate or, when a fit exists, the significance gate
            let lexical: HashSet<usize> = Self::lexical(idx, &tokens, &matches, min_match)
                .into_iter()
                .map(|c| c.0)
                .collect();
            let passed: Vec<Cand> = matches
                .iter()
                .filter(|m| lexical.contains(&m.0) || significant(m.0))
                .map(|m| (m.0, m.1, m.2, "lexical".to_string()))
                .collect();
            weaker += matches.len() - passed.len();
            let passed = Self::filter(&st, idx, passed, opts.session_id.as_deref(), exclude);
            // `rank`, with the relative cut counted
            let scored = Self::score(idx, &usage, passed);
            let before = scored.len();
            let kept: Vec<Hit> = scored
                .into_iter()
                .filter(|h| h.relevance >= RELATIVE_CUT)
                .collect();
            weaker += before - kept.len();
            kept.into_iter().take(k).collect()
        } else {
            let all: Vec<Cand> = matches
                .iter()
                .map(|m| (m.0, m.1, m.2, "lexical".to_string()))
                .collect();
            let all = Self::filter(&st, idx, all, opts.session_id.as_deref(), exclude);
            Self::score(idx, &usage, all).into_iter().take(k).collect()
        };
        let n_direct = direct.len();
        // 4. Personalized PageRank from the passing hits
        let mut hits = direct;
        if !hits.is_empty() && hits.len() < k {
            let sid = opts.session_id.as_deref();
            let neighbours =
                Self::neighbours(lib, idx, &st, &hits, hot.as_ref(), &usage, sid, exclude);
            hits.extend(neighbours.into_iter().take(k - hits.len()));
        }
        // 5-6. Thompson-weighted, budgeted selection; the order shown stays the ranked order
        let mut rng = XorShift::new(opts.seed.unwrap_or_else(time_seed));
        let hits = Self::choose(lib, &st, &tokens, hits, opts.budget_chars, &mut rng);
        // hidden: held back by the gate or by the budget (not by `k` or the session filter)
        let shown_direct = hits.iter().filter(|h| h.why != LINKED).count();
        let hidden = weaker + (n_direct - shown_direct);
        if opts.record {
            self.finish(&hits, new_cal);
        }
        Retrieved { hits, hidden }
    }

    /// `recall(lib, query, k)` with the default gate.
    pub fn recall_simple(&mut self, lib: &Library, query: &str, k: usize) -> Vec<Hit> {
        self.recall(lib, query, k, None, &HashSet::new(), MIN_MATCH)
    }

    /// Plain BM25 matches, best first, no gate (torsyn_search goes through `retrieve`).
    pub fn search(&mut self, lib: &Library, query: &str, k: usize) -> Vec<Hit> {
        let tokens = tokenize(query);
        let idx = self.get_index(lib);
        let mut cands: Vec<(usize, f64)> = idx
            .search(&tokens)
            .into_iter()
            .map(|(i, s, _, _)| (i, s))
            .collect();
        if cands.is_empty() {
            return Vec::new();
        }
        let mx = cands.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max);
        let best = if mx == 0.0 { 1.0 } else { mx };
        cands.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        cands
            .into_iter()
            .take(k)
            .map(|(i, s)| Hit {
                rule: idx.rules[i].clone(),
                score: s,
                relevance: s / best,
                why: "lexical".into(),
            })
            .collect()
    }

    /// Just-in-time recall for a tool call. Only the triggers the agent wrote when it recorded the
    /// lesson count (files and commands where it matters); no guessing from word overlap.
    pub fn recall_for_tool(
        &mut self,
        lib: &Library,
        tool: &str,
        tool_input: &Value,
        k: usize,
        session_id: Option<&str>,
        exclude: &HashSet<String>,
    ) -> Vec<Hit> {
        let mut st = None;
        let hits = self.tool_hits(lib, tool, tool_input, k, session_id, exclude, &mut st);
        self.finish(&hits, None);
        hits
    }

    /// `recall_for_tool` without writing anything. The state is read into `st` (once, and only when
    /// some lesson's trigger matches), and no search index is built: only the triggered lessons are
    /// ranked.
    #[allow(clippy::too_many_arguments)]
    pub fn tool_hits(
        &self,
        lib: &Library,
        tool: &str,
        tool_input: &Value,
        k: usize,
        session_id: Option<&str>,
        exclude: &HashSet<String>,
        st: &mut Option<State>,
    ) -> Vec<Hit> {
        if !TOOL_RECALL_TOOLS.contains(&tool) {
            return Vec::new();
        }
        let first_truthy = |keys: &[&str]| -> String {
            for key in keys {
                if let Some(v) = crate::pyjson::get_truthy(tool_input, key) {
                    return py_str(v);
                }
            }
            String::new()
        };
        let path = first_truthy(&["file_path", "path", "notebook_path"]);
        let command = first_truthy(&["command"]);
        let mut matched: Vec<Rule> = Vec::new();
        let mut cands: Vec<Cand> = Vec::new();
        for r in lib.live() {
            // concepts and their failed attempts come through the area notes; worked attempts never
            if !crate::areamap::is_lesson(r) {
                continue;
            }
            let globs: Vec<String> = r
                .trigger_list("paths")
                .iter()
                .filter(|g| !pytext::strip(&py_str(g)).is_empty())
                .map(py_str)
                .collect();
            let cmds: Vec<String> = r
                .trigger_list("commands")
                .iter()
                .map(py_str)
                .filter(|c| !pytext::strip(c).is_empty())
                .map(|c| pytext::strip(&c).to_string())
                .collect();
            let g_hit: Vec<&String> = globs
                .iter()
                .filter(|g| !path.is_empty() && path_matches(&path, std::slice::from_ref(g)))
                .collect();
            let c_hit: Vec<&String> = cmds
                .iter()
                .filter(|c| !command.is_empty() && command_triggered(&command, c))
                .collect();
            if g_hit.is_empty() && c_hit.is_empty() {
                continue;
            }
            // the most specific trigger wins: "migrations/**" outranks "**/*.py", "git push" outranks "git"
            let spec = g_hit
                .iter()
                .map(|g| specificity(g))
                .chain(c_hit.iter().map(|c| pytext::len(c).min(12) as f64 / 6.0))
                .fold(f64::NEG_INFINITY, f64::max);
            let why = match g_hit.first() {
                Some(g) => format!("path matches {g}"),
                None => format!("command uses {}", c_hit[0]),
            };
            cands.push((matched.len(), TRIGGER_BASE + spec, 99.0, why));
            matched.push(r.clone());
        }
        if cands.is_empty() {
            return Vec::new();
        }
        let st: &State = st.get_or_insert_with(|| self.store.load());
        let usage: Usage = st.usage.clone().into_iter().collect();
        let idx = Index::new(matched);
        let cands = Self::filter(st, &idx, cands, session_id, exclude);
        let hits = Self::rank(&idx, &usage, cands, k);
        // triggers are exact, so no gate or graph walk: only the budget
        let mut rng = XorShift::new(time_seed());
        Self::choose(lib, st, &[], hits, RECALL_BUDGET, &mut rng)
    }

    /// One state write for what one tool call showed: a seen mark (for the session) on every id in
    /// `hits` and `others`, and usage and a shown time on the lesson `hits`. Writes nothing when
    /// nothing was shown.
    pub fn mark_tool_shown(
        &self,
        session_id: Option<&str>,
        hits: &[String],
        others: &[String],
    ) -> Result<()> {
        let sid = session_id.filter(|s| !s.is_empty());
        if hits.is_empty() && (others.is_empty() || sid.is_none()) {
            return Ok(());
        }
        let ts = now_iso();
        self.store.update(|st: &mut State| {
            if let Some(sid) = sid {
                let marks = st.seen.entry(sid.to_string()).or_default();
                for r in hits.iter().chain(others) {
                    marks.insert(r.clone(), ts.clone());
                }
            }
            for rid in hits {
                let e = st.usage.entry(rid.clone()).or_insert((String::new(), 0));
                e.0 = ts.clone();
                e.1 += 1;
                st.mark_shown(rid, &ts);
            }
        })
    }

    /// Drop local state about memories the view holds as superseded, retired or expired, and about
    /// ids missing from the view with nothing recorded for them in `ABSENT_DAYS`. A memory that is
    /// merely missing (another branch is checked out, its file did not parse) keeps its state. A
    /// conflict closes when a member the view holds is no longer live or (past `hot_max` live
    /// memories) has fallen into the archive; missing members leave it open.
    pub fn prune(&self, lib: &Library, hot_max: usize) -> Result<()> {
        let live = lib.live();
        let ids: HashSet<&str> = live.iter().map(|r| r.id.as_str()).collect();
        let present: HashSet<&str> = lib.rules.iter().map(|r| r.id.as_str()).collect();
        let now = timeutil::now();
        self.store.update(|st: &mut State| {
            let hot = (live.len() > hot_max).then(|| activation::hot_set(lib, st, now, hot_max));
            let closed = |id: &str| {
                present.contains(id)
                    && (!ids.contains(id) || hot.as_ref().is_some_and(|h| !h.contains(id)))
            };
            let stale: HashSet<String> = st
                .usage
                .keys()
                .chain(st.verified.keys())
                .chain(st.origin.keys())
                .chain(st.shown.keys())
                .chain(st.useful.keys())
                .chain(st.seen.values().flat_map(|m| m.keys()))
                .filter(|id| !present.contains(id.as_str()))
                .filter(|id| {
                    st.last_touch(id)
                        .is_some_and(|t| timeutil::total_seconds(&now, &t) > ABSENT_DAYS * 86_400.0)
                })
                .cloned()
                .collect();
            // a conflict naming a memory gone that long closes with the rest of its state
            st.conflicts
                .retain(|c| !c.ids.iter().any(|id| closed(id) || stale.contains(id)));
            st.prune(|id| (present.contains(id) && !ids.contains(id)) || stale.contains(id));
        })
    }

    /// Up to `MAX_NEIGHBOURS` memories linked to the direct `hits`, by local-push Personalized
    /// PageRank seeded with their relevance. Ranked by p / degree so a hub cannot flood the results;
    /// relevance is `NEIGHBOUR_REL` x that over the largest p / degree. The graph is built only when
    /// some live memory has a link or is a concept.
    #[allow(clippy::too_many_arguments)]
    fn neighbours(
        lib: &Library,
        idx: &Index,
        st: &State,
        hits: &[Hit],
        hot: Option<&HashSet<String>>,
        usage: &Usage,
        session_id: Option<&str>,
        exclude: &HashSet<String>,
    ) -> Vec<Hit> {
        let live = lib.live();
        if !live
            .iter()
            .any(|r| !r.links.is_empty() || r.kind == "concept")
        {
            return Vec::new();
        }
        let every: HashSet<String>;
        let hot = match hot {
            Some(h) => h,
            None => {
                every = live.iter().map(|r| r.id.clone()).collect();
                &every
            }
        };
        let g = ppr::graph(lib, hot);
        let node: HashMap<&str, usize> = g
            .ids
            .iter()
            .enumerate()
            .map(|(n, id)| (id.as_str(), n))
            .collect();
        let seeds: Vec<(usize, f64)> = hits
            .iter()
            .filter_map(|h| node.get(h.rule.id.as_str()).map(|n| (*n, h.relevance)))
            .collect();
        let flow: Vec<(usize, f64)> = ppr::local_push(&g, &seeds, PPR_ALPHA, PPR_EPS)
            .into_iter()
            .map(|(n, p)| (n, p / g.adj[n].len().max(1) as f64))
            .collect();
        let top = flow.iter().map(|f| f.1).fold(0.0, f64::max);
        if top <= 0.0 {
            return Vec::new();
        }
        let direct: HashSet<&str> = hits.iter().map(|h| h.rule.id.as_str()).collect();
        let pos: HashMap<&str, usize> = idx
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.as_str(), i))
            .collect();
        let cands: Vec<Cand> = flow
            .iter()
            .filter(|(n, _)| !direct.contains(g.ids[*n].as_str()))
            .filter_map(|(n, q)| {
                pos.get(g.ids[*n].as_str())
                    .map(|i| (*i, NEIGHBOUR_REL * q / top, 0.0, LINKED.to_string()))
            })
            .collect();
        let mut cands = Self::filter(st, idx, cands, session_id, exclude);
        cands.sort_by(|a, b| b.1.total_cmp(&a.1));
        cands.truncate(MAX_NEIGHBOURS);
        let now = timeutil::now();
        cands
            .into_iter()
            .map(|(i, rel, _, why)| {
                let rule = &idx.rules[i];
                Hit {
                    rule: rule.clone(),
                    score: Self::total(rule, usage, rel, now),
                    relevance: rel,
                    why,
                }
            })
            .collect()
    }

    /// Budgeted selection over `hits` (best first): weight = score x a Thompson draw from the
    /// memory's Beta usefulness; covers = the query tokens it contains, the concepts it links and its
    /// duplicate group (word-set Jaccard >= 0.9 counts as one memory); cost = its line plus a newline.
    /// The hits kept stay in their given order.
    fn choose(
        lib: &Library,
        st: &State,
        tokens: &[String],
        hits: Vec<Hit>,
        budget: usize,
        rng: &mut XorShift,
    ) -> Vec<Hit> {
        if hits.is_empty() {
            return hits;
        }
        let mut query: Vec<&String> = Vec::new();
        for t in tokens {
            if !query.contains(&t) {
                query.push(t);
            }
        }
        let words: Vec<HashSet<u64>> = hits
            .iter()
            .map(|h| lsh::token_set(&lsh::rule_text(&h.rule)))
            .collect();
        let mut group: Vec<usize> = Vec::with_capacity(hits.len());
        for j in 0..hits.len() {
            let rep = (0..j)
                .find(|&i| group[i] == i && lsh::jaccard(&words[i], &words[j]) >= SAME_ITEM_JACCARD)
                .unwrap_or(j);
            group.push(rep);
        }
        let mut concepts: HashMap<&str, u32> = HashMap::new();
        let cands: Vec<select::Cand> = hits
            .iter()
            .enumerate()
            .map(|(j, h)| {
                let r = &h.rule;
                let mine: HashSet<String> = tokenize(&format!(
                    "{} {} {} {}",
                    r.requirement,
                    r.rationale,
                    r.tags.join(" "),
                    r.keywords.join(" ")
                ))
                .into_iter()
                .collect();
                let mut covers: Vec<u32> = (0..query.len() as u32)
                    .filter(|q| mine.contains(query[*q as usize]))
                    .collect();
                for l in &r.links {
                    if lib.get(&l.to).is_some_and(|t| t.kind == "concept") {
                        let next = concepts.len() as u32;
                        covers
                            .push(CONCEPT_FEATURE + *concepts.entry(l.to.as_str()).or_insert(next));
                    }
                }
                covers.push(GROUP_FEATURE + group[j] as u32);
                let (a, b) = st.useful.get(&r.id).copied().unwrap_or((1.0, 1.0));
                select::Cand {
                    idx: j,
                    cost: pytext::len(&rule_line(r)) + 1,
                    weight: h.score * sample_beta(a, b, rng),
                    covers,
                    shingles: lsh::shingles(&lsh::rule_text(r)),
                }
            })
            .collect();
        let chosen: HashSet<usize> = select::select(&cands, budget, select::LAMBDA)
            .into_iter()
            .collect();
        hits.into_iter()
            .enumerate()
            .filter(|(j, _)| chosen.contains(j))
            .map(|(_, h)| h)
            .collect()
    }

    /// Record the hits as shown and store a fresh gate calibration, in one state write.
    fn finish(&self, hits: &[Hit], cal: Option<GateCal>) {
        if hits.is_empty() && cal.is_none() {
            return;
        }
        let at = now_iso();
        let res = self.store.update(|st: &mut State| {
            for h in hits {
                st.mark_shown(&h.rule.id, &at);
            }
            if let Some(c) = cal {
                st.gate = Some(c);
            }
        });
        if let Err(e) = res {
            crate::hooks::log_error(&self.dir, "retrieve (shown marks)", &e.qualified());
        }
    }

    // ---------- session state
    pub fn mark_seen(&self, session_id: Option<&str>, rule_ids: &[String]) -> Result<()> {
        let Some(sid) = session_id.filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        if rule_ids.is_empty() {
            return Ok(());
        }
        let ts = now_iso();
        self.store.update(|st: &mut State| {
            let marks = st.seen.entry(sid.to_string()).or_default();
            for r in rule_ids {
                marks.insert(r.clone(), ts.clone());
            }
        })
    }

    /// Context was (re)built: everything may be shown again.
    pub fn reset_session(&self, session_id: Option<&str>) -> Result<()> {
        let Some(sid) = session_id.filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        let cutoff = timeutil::now() - chrono::Duration::days(14);
        self.store.update(|st: &mut State| {
            st.seen.remove(sid);
            for marks in st.seen.values_mut() {
                marks.retain(|_, ts| parse_ts(ts).is_some_and(|t| t >= cutoff));
            }
            st.seen.retain(|_, marks| !marks.is_empty());
        })
    }

    pub fn mark_used(&self, rule_ids: &[String]) -> Result<()> {
        if rule_ids.is_empty() {
            return Ok(());
        }
        let ts = now_iso();
        self.store.update(|st: &mut State| {
            for rid in rule_ids {
                let e = st.usage.entry(rid.clone()).or_insert((String::new(), 0));
                e.0 = ts.clone();
                e.1 += 1;
            }
        })
    }

    // ---------- events
    pub fn log(&self, rule_id: &str, tool: &str, decision: &str, detail: &str) -> Result<()> {
        self.store.append_event(&Event {
            ts: now_iso(),
            rule_id: rule_id.to_string(),
            tool: tool.to_string(),
            decision: decision.to_string(),
            detail: pytext::take(detail, 500).to_string(),
        })
    }

    /// The newest `limit` events, newest first (a negative limit means all, as SQLite's LIMIT did).
    pub fn events(&self, limit: i64) -> Vec<Event> {
        let mut all = self.store.events();
        all.reverse();
        if limit >= 0 {
            all.truncate(limit as usize);
        }
        all
    }

    /// rule id -> number of blocks, over every event (`since` = None) or those at or after an ISO time.
    pub fn block_counts(&self, since: Option<&str>) -> BTreeMap<String, i64> {
        let mut out = BTreeMap::new();
        for e in self.store.events() {
            if e.decision == "deny" && since.is_none_or(|s| e.ts.as_str() >= s) {
                *out.entry(e.rule_id).or_insert(0) += 1;
            }
        }
        out
    }

    // ---------- forgetting
    /// The latest of the memory's last change, its last use and its last verification.
    pub fn last_touched(&self, rule: &Rule, st: &State) -> Time {
        let times: Vec<Time> = [
            parse_ts(&rule.updated_at),
            st.usage.get(&rule.id).and_then(|(t, _)| parse_ts(t)),
            st.verified.get(&rule.id).and_then(|t| parse_ts(t)),
        ]
        .into_iter()
        .flatten()
        .collect();
        times.into_iter().max().unwrap_or_else(timeutil::now)
    }

    /// Facts and decisions nobody has used or verified for `stale_days`: (rule, age in days). Rules and
    /// attempts don't go stale.
    pub fn stale<'a>(&self, lib: &'a Library, stale_days: f64) -> Vec<(&'a Rule, i64)> {
        let st = self.store.load();
        let now = timeutil::now();
        let mut out: Vec<(&Rule, i64)> = Vec::new();
        for r in lib.live() {
            if r.kind != "fact" && r.kind != "decision" {
                continue;
            }
            let age = (timeutil::total_seconds(&now, &self.last_touched(r, &st)) / 86400.0).floor()
                as i64;
            if age as f64 >= stale_days {
                out.push((r, age));
            }
        }
        out.sort_by_key(|x| -x.1);
        out
    }

    pub fn recent_blocks(&self, days: i64) -> BTreeMap<String, i64> {
        let since = timeutil::isoformat(&timeutil::drop_micros(
            timeutil::now() - chrono::Duration::days(days),
        ));
        self.block_counts(Some(&since))
    }

    // ---------- the profile the agent sees at the start of a chat
    /// What the agent should know before it starts: lessons about the user, the project's rules, its facts
    /// and decisions, then what changed recently, what ends soon and what may be out of date.
    /// Attempts and concepts are left out (the area map and `torsyn_list all=true` show them).
    /// Returns (lines, how many lessons did not fit).
    pub fn profile(&self, lib: &Library, max_chars: i64, stale_days: f64) -> (Vec<String>, usize) {
        let usage = self.usage();
        let old: HashMap<String, i64> = self
            .stale(lib, stale_days)
            .into_iter()
            .map(|(r, a)| (r.id.clone(), a))
            .collect();
        let hits_of = |r: &Rule| usage.get(&r.id).map(|u| u.1).unwrap_or(0);
        let mut live = lib.live();
        live.retain(|r| crate::areamap::is_lesson(r));
        live.sort_by(|a, b| {
            (old.contains_key(&a.id))
                .cmp(&old.contains_key(&b.id))
                .then(
                    (-a.importance_f64())
                        .partial_cmp(&-b.importance_f64())
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
                .then((-hits_of(a)).cmp(&-hits_of(b)))
                .then(a.created_at.cmp(&b.created_at))
        });
        let mut chosen: Vec<&Rule> = Vec::new();
        let mut used: i64 = 0;
        for r in &live {
            let cost = pytext::len(&rule_line(r)) as i64 + 1;
            if used + cost > max_chars {
                break;
            }
            chosen.push(r);
            used += cost;
        }
        let omitted = live.len() - chosen.len();
        let groups: [(&str, Vec<&Rule>); 3] = [
            (
                "About the user (personal, every project):",
                chosen
                    .iter()
                    .copied()
                    .filter(|r| r.scope == PERSONAL && !old.contains_key(&r.id))
                    .collect(),
            ),
            (
                "This project's rules:",
                chosen
                    .iter()
                    .copied()
                    .filter(|r| r.scope != PERSONAL && r.kind == "rule")
                    .collect(),
            ),
            (
                "This project's facts and decisions:",
                chosen
                    .iter()
                    .copied()
                    .filter(|r| r.scope != PERSONAL && r.kind != "rule" && !old.contains_key(&r.id))
                    .collect(),
            ),
        ];
        let mut lines: Vec<String> = Vec::new();
        for (title, rules) in &groups {
            if !rules.is_empty() {
                lines.push(title.to_string());
                lines.extend(rules.iter().map(|r| rule_line(r)));
            }
        }
        let now = timeutil::now();
        let soon = now + chrono::Duration::days(RECENT_DAYS);
        let recent_cut = now - chrono::Duration::days(RECENT_DAYS);
        let recent: Vec<&Rule> = chosen
            .iter()
            .copied()
            .filter(|r| parse_ts(&r.created_at).unwrap_or(now) >= recent_cut)
            .collect();
        let blocks: Vec<(String, i64)> = self
            .recent_blocks(RECENT_DAYS)
            .into_iter()
            .filter(|(rid, _)| lib.get(rid).is_some())
            .collect();
        let ending: Vec<&Rule> = chosen
            .iter()
            .copied()
            .filter(|r| match &r.expires_at {
                Some(e) if !e.is_empty() => parse_ts(e).unwrap_or(soon) < soon,
                _ => false,
            })
            .collect();
        let mut notes: Vec<String> = Vec::new();
        if !recent.is_empty() {
            notes.push(format!(
                "saved in the last two weeks: {}",
                recent
                    .iter()
                    .take(8)
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !blocks.is_empty() {
            let mut sorted = blocks.clone();
            sorted.sort_by_key(|x| -x.1);
            notes.push(format!(
                "blocked in the last two weeks: {}",
                sorted
                    .iter()
                    .take(6)
                    .map(|(rid, n)| format!("{rid} ({n}x)"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !ending.is_empty() {
            notes.push(format!(
                "ending soon: {}",
                ending
                    .iter()
                    .map(|r| format!(
                        "{} (until {})",
                        r.id,
                        pytext::take(r.expires_at.as_deref().unwrap_or(""), 10)
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if !notes.is_empty() {
            lines.push("Recently:".into());
            lines.extend(notes.iter().map(|n| format!("- {n}")));
        }
        let stale_rules: Vec<&Rule> = chosen
            .iter()
            .copied()
            .filter(|r| old.contains_key(&r.id))
            .collect();
        if !stale_rules.is_empty() {
            lines.push(
                "May be out of date (untouched for months; check the code before relying on them, and update or \
                 retire them if they are wrong):"
                    .into(),
            );
            lines.extend(
                stale_rules
                    .iter()
                    .map(|r| format!("{} [{} days]", rule_line(r), old[&r.id])),
            );
        }
        (lines, omitted)
    }

    // ---------- the index the agent sees
    /// One line per live rule (attempts and concepts left out), most important and most used first,
    /// within a character budget.
    /// Returns (lines, how many rules did not fit).
    /// Past `hot_max` live rules only the hot set is listed (the rest is the archive).
    pub fn index_lines(&self, lib: &Library, max_chars: i64) -> (Vec<String>, usize) {
        let st = self.store.load();
        let usage: Usage = st.usage.clone().into_iter().collect();
        let hits_of = |r: &Rule| usage.get(&r.id).map(|u| u.1).unwrap_or(0);
        let mut live = lib.live();
        let hot_max = self.hot_max();
        if live.len() > hot_max {
            let hot = activation::hot_set(lib, &st, timeutil::now(), hot_max);
            live.retain(|r| hot.contains(&r.id));
        }
        live.retain(|r| crate::areamap::is_lesson(r));
        live.sort_by(|a, b| {
            (-a.importance_f64())
                .partial_cmp(&-b.importance_f64())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then((-hits_of(a)).cmp(&-hits_of(b)))
                .then(a.created_at.cmp(&b.created_at))
        });
        let mut lines = Vec::new();
        let mut used: i64 = 0;
        for (n, r) in live.iter().enumerate() {
            let line = rule_line(r);
            let len = pytext::len(&line) as i64;
            if used + len + 1 > max_chars {
                return (lines, live.len() - n);
            }
            lines.push(line);
            used += len + 1;
        }
        (lines, 0)
    }
}

pub fn rule_tag(rule: &Rule) -> String {
    let mut tag = if rule.enforced() {
        (if rule.mode == "block" {
            "enforced"
        } else {
            "warns"
        })
        .to_string()
    } else if rule.kind == "fact" || rule.kind == "decision" || rule.kind == "concept" {
        rule.kind.clone()
    } else if rule.kind == "attempt" {
        match rule.outcome.as_deref() {
            Some(o) => format!("attempt, {o}"),
            None => "attempt".to_string(),
        }
    } else {
        "lesson".to_string()
    };
    if rule.scope == PERSONAL {
        tag.push_str(", personal");
    }
    if let Some(e) = rule.expires_at.as_deref().filter(|e| !e.is_empty()) {
        tag.push_str(&format!(", until {}", pytext::take(e, 10)));
    }
    tag
}

pub fn rule_line(rule: &Rule) -> String {
    rule_line_width(rule, 240)
}

pub fn rule_line_width(rule: &Rule, width: usize) -> String {
    let text = if pytext::len(&rule.requirement) <= width {
        rule.requirement.clone()
    } else {
        format!("{}…", pytext::take(&rule.requirement, width - 1))
    };
    format!("- {} ({}) {}", rule.id, rule_tag(rule), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_like_python() {
        let toks = tokenize("migrations/versions/0042_add_phone.py getUserById i18n k8s");
        assert!(toks.contains(&"0042".to_string()) && toks.contains(&"user".to_string()));
        assert!(toks.contains(&"i18n".to_string()) && toks.contains(&"k8s".to_string()));
        assert_eq!(tokenize("migration"), tokenize("migrations"));
        assert_eq!(stem("running"), "run");
        assert_eq!(stem("committed"), "commit");
        assert!(tokenize("the a an").is_empty());
    }

    #[test]
    fn command_trigger_boundaries() {
        assert!(command_triggered("alembic revision -m x", "alembic"));
        assert!(command_triggered("cd x && git push", "git push"));
        assert!(!command_triggered("myalembic x", "alembic"));
        assert!(command_triggered("(npm i)", "npm"));
        assert!(!command_triggered("npmx", "npm"));
    }
}
