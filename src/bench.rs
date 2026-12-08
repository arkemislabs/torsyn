//! Hidden `torsyn bench <name>`: the Rust runners of v0.5's retrieval benchmarks (same data, same output).
//!
//! * `torsyn bench related [--dir BENCH]`: bench/run_related.py (the "already saved" note).
//! * `torsyn bench memory [--label NAME] [--verbose] [-k N] [--heldout [N]] [--expansions] [--dir BENCH]`:
//!   bench/run_bench.py (the v0.1 `--legacy` engine is not ported).
//!
//! * `torsyn bench scale [--sizes 100,1000,10000,100000] [--out FILE]`: retrieval at growing library sizes
//!   (seeded synthetic library: recall, false injections, injected tokens, latency, write time).
//!
//! BENCH defaults to ./bench, else the bench folder of the source tree this binary was built from.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::library::{Library, Link, Rule, RELATIONS};
use crate::memory::{rule_line, Memory, RetrieveOpts};
use crate::pyjson::{self, py_str, repr_list, repr_str};
use crate::pytext;
use crate::record::related_note;
use crate::scale::rng::XorShift;

macro_rules! say {
    ($w:expr, $($arg:tt)*) => {{ let _ = writeln!($w, $($arg)*); }};
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<TempDir> {
        let base = std::env::temp_dir();
        for _ in 0..100 {
            let p = base.join(format!("torsyn-bench-{}", crate::library::new_id("t")));
            if std::fs::create_dir(&p).is_ok() {
                return Ok(TempDir(p));
            }
        }
        Err(Error::runtime("could not create a temporary folder"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn load_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(&pytext::read_text(path)?)?)
}

fn field<'a>(v: &'a Value, k: &str) -> Result<&'a Value> {
    v.get(k).ok_or_else(|| Error::key(k))
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(py_str).collect(),
        _ => Vec::new(),
    }
}

fn bench_dir(given: Option<&str>) -> PathBuf {
    if let Some(g) = given {
        return PathBuf::from(g);
    }
    let local = PathBuf::from("bench");
    if local.join("memory_eval.json").is_file() {
        return local;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("bench")
}

fn memory_rule(m: &Value, full: bool) -> Result<Rule> {
    let mut r = Rule::new(py_str(field(m, "id")?), py_str(field(m, "requirement")?));
    r.kind = py_str(field(m, "kind")?);
    r.importance = field(m, "importance")?.clone();
    r.tags = str_list(m.get("tags"));
    if full {
        r.keywords = str_list(m.get("keywords"));
        r.triggers = m
            .get("triggers")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()));
    }
    Ok(r)
}

fn pct(x: f64) -> String {
    format!("{}%", pyjson::fmt_fixed(x * 100.0, 0))
}

pub fn related(dir: &Path, out: &mut dyn Write) -> Result<i32> {
    let mems = field(&load_json(&dir.join("memory_eval.json"))?, "memories")?.clone();
    let cases = field(&load_json(&dir.join("related_eval.json"))?, "cases")?.clone();
    let tmp = TempDir::new()?;
    std::env::set_var(crate::library::HOME_ENV, tmp.0.join("home"));
    let proj = tmp.0.join("proj");
    std::fs::create_dir_all(proj.join(".torsyn"))?;
    let mut lib = Library::load(&proj)?;
    for m in pyjson::py_list(&mems)? {
        lib.add(memory_rule(&m, false)?);
    }
    lib.save()?;
    let view = Library::view(Some(&proj))?;
    let (mut hits, mut updates, mut false_notes, mut new_topics, mut listed_total) =
        (0, 0, 0, 0, 0);
    let mut misses: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut noisy: Vec<(String, Vec<String>)> = Vec::new();
    let cases = pyjson::py_list(&cases)?;
    for c in &cases {
        let text = py_str(field(c, "new")?);
        let new = Rule::new("r_new", text.clone());
        let note = related_note(Some(&proj), &view, &[new]);
        let listed: Vec<String> = note
            .iter()
            .filter(|l| l.starts_with("- "))
            .filter_map(|l| pytext::split_ws(l).get(1).map(|s| s.to_string()))
            .collect();
        listed_total += listed.len();
        let want = c.get("updates").filter(|v| pyjson::truthy(v)).map(py_str);
        match want {
            Some(w) => {
                updates += 1;
                if listed.contains(&w) {
                    hits += 1;
                } else {
                    misses.push((text, w, listed));
                }
            }
            None => {
                new_topics += 1;
                if !listed.is_empty() {
                    false_notes += 1;
                    noisy.push((text, listed));
                }
            }
        }
    }
    say!(
        out,
        "updates found: {hits}/{updates} ({})",
        pct(hits as f64 / updates as f64)
    );
    say!(
        out,
        "false notes on new topics: {false_notes}/{new_topics} ({})",
        pct(false_notes as f64 / new_topics as f64)
    );
    say!(
        out,
        "lessons listed per note, on average: {}",
        pyjson::fmt_fixed(listed_total as f64 / cases.len() as f64, 2)
    );
    for (new, want, got) in misses {
        say!(
            out,
            "  missed {want}: {} -> {}",
            repr_str(&new),
            repr_list(&got)
        );
    }
    for (new, got) in noisy {
        say!(out, "  noisy: {} -> {}", repr_str(&new), repr_list(&got));
    }
    Ok(0)
}

struct Row {
    q: String,
    got: Vec<String>,
    gold: Vec<String>,
    first: Option<usize>,
}

pub struct MemoryArgs {
    pub label: String,
    pub verbose: bool,
    pub k: usize,
    pub heldout: u8,
    pub expansions: bool,
}

pub fn memory(dir: &Path, a: &MemoryArgs, out: &mut dyn Write) -> Result<i32> {
    let mut ev = load_json(&dir.join("memory_eval.json"))?;
    if a.heldout > 0 {
        let name = match a.heldout {
            1 => "memory_eval_heldout.json",
            2 => "memory_eval_heldout2.json",
            3 => "memory_eval_heldout3.json",
            4 => "memory_eval_heldout4.json",
            n => return Err(Error::key(&n.to_string())),
        };
        let q = field(&load_json(&dir.join(name))?, "queries")?.clone();
        if let Value::Object(m) = &mut ev {
            m.insert("queries".into(), q);
        }
    }
    if a.expansions {
        let exp = load_json(&dir.join("expansions.json"))?;
        if let Some(Value::Array(mems)) = ev.get_mut("memories") {
            for m in mems.iter_mut() {
                let id = m.get("id").map(py_str).unwrap_or_default();
                if let (Some(Value::Object(extra)), Value::Object(mm)) = (exp.get(&id), &mut *m) {
                    for (k, v) in extra {
                        mm.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }
    let tmp = TempDir::new()?;
    std::env::set_var(crate::library::HOME_ENV, tmp.0.join("home"));
    let root = tmp.0.join("proj");
    std::fs::create_dir_all(root.join(".torsyn"))?;
    let mut lib = Library::load(&root)?;
    for m in pyjson::py_list(field(&ev, "memories")?)? {
        lib.add(memory_rule(&m, true)?);
    }
    lib.save()?;
    let mut mem = Memory::new(Some(&root));
    let (mut prompt, mut tool, mut none): (Vec<Row>, Vec<Row>, Vec<Row>) = (vec![], vec![], vec![]);
    let t0 = Instant::now();
    let mut n = 0usize;
    let no_exclude = HashSet::new();
    for q in pyjson::py_list(field(&ev, "queries")?)? {
        let is_tool = q.get("tool").is_some();
        let got: Vec<String> = if is_tool {
            let input = field(&q, "input")?;
            mem.recall_for_tool(
                &lib,
                &py_str(field(&q, "tool")?),
                input,
                a.k,
                None,
                &no_exclude,
            )
            .into_iter()
            .map(|h| h.rule.id)
            .collect()
        } else {
            mem.recall_simple(&lib, &py_str(field(&q, "q")?), a.k)
                .into_iter()
                .map(|h| h.rule.id)
                .collect()
        };
        n += 1;
        let mut gold = str_list(q.get("gold"));
        gold.sort();
        gold.dedup();
        let first = got.iter().position(|g| gold.contains(g)).map(|i| i + 1);
        let label = match q.get("q").filter(|v| pyjson::truthy(v)) {
            Some(v) => py_str(v),
            None => format!(
                "{} {}",
                py_str(field(&q, "tool")?),
                pytext::take(&pyjson::dumps(field(&q, "input")?), 60)
            ),
        };
        let row = Row {
            q: label,
            got,
            gold,
            first,
        };
        if row.gold.is_empty() {
            none.push(row);
        } else if is_tool {
            tool.push(row);
        } else {
            prompt.push(row);
        }
    }
    let ms = t0.elapsed().as_secs_f64() * 1000.0 / n.max(1) as f64;
    let k = a.k;
    let summarize = |name: &str, items: &[&Row]| -> String {
        if items.is_empty() {
            return format!("{name:7} (none)");
        }
        let len = items.len() as f64;
        let hit = items.iter().filter(|r| r.first.is_some()).count() as f64 / len;
        let inter: usize = items
            .iter()
            .map(|r| {
                r.got
                    .iter()
                    .collect::<HashSet<_>>()
                    .iter()
                    .filter(|g| r.gold.contains(g))
                    .count()
            })
            .sum();
        let gold_total: usize = items.iter().map(|r| r.gold.len()).sum();
        let rec = inter as f64 / gold_total as f64;
        let mrr = pyjson::fsum(items.iter().filter_map(|r| r.first).map(|f| 1.0 / f as f64)) / len;
        let noise_total: usize = items
            .iter()
            .map(|r| {
                r.got
                    .iter()
                    .collect::<HashSet<_>>()
                    .iter()
                    .filter(|g| !r.gold.contains(g))
                    .count()
            })
            .sum();
        let noise = noise_total as f64 / len;
        format!(
            "{name:7} n={:2}  hit@{k}={}  recall@{k}={}  MRR={}  noise={}",
            items.len(),
            pyjson::fmt_fixed(hit, 2),
            pyjson::fmt_fixed(rec, 2),
            pyjson::fmt_fixed(mrr, 2),
            pyjson::fmt_fixed(noise, 2)
        )
    };
    let p: Vec<&Row> = prompt.iter().collect();
    let t: Vec<&Row> = tool.iter().collect();
    let all: Vec<&Row> = prompt.iter().chain(tool.iter()).collect();
    let mut lines = vec![
        format!("== {} ==", a.label),
        summarize("prompt", &p),
        summarize("tool", &t),
        summarize("all", &all),
    ];
    let false_inj =
        none.iter().filter(|r| !r.got.is_empty()).count() as f64 / none.len().max(1) as f64;
    lines.push(format!(
        "no-answer n={}  false-injection={}   latency={} ms/query",
        none.len(),
        pyjson::fmt_fixed(false_inj, 2),
        pyjson::fmt_fixed(ms, 1)
    ));
    say!(out, "{}", lines.join("\n"));
    if a.verbose {
        for r in prompt.iter().chain(tool.iter()).chain(none.iter()) {
            let mark = if r.first.is_some() || (r.gold.is_empty() && r.got.is_empty()) {
                "ok  "
            } else {
                "MISS"
            };
            say!(
                out,
                "  {mark} {:70} gold={} got={}",
                pytext::take(&r.q, 70),
                repr_list(&r.gold),
                repr_list(&r.got)
            );
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------- bench scale
//
// Needles (a unique fact plus a query of two of its rare words and one same-area word it lacks):
// * `recall_at_5`: needles a day or two old, through the prompt pipeline (hot set, gate, 4,000
//   characters, recorded); at large sizes their freshness keeps them in the hot set.
// * `recall_at_5_archive`: those same needles with the archive searched too (no recording).
// * `recall_at_5_stale`: a second set of needles aged 0-180 days like the rest of the library, through
//   the prompt pipeline without recording; it shows whether an old memory is still found.

const AREAS: usize = 40;
const AREA_WORDS: usize = 60;
const SCALE_SEED: u64 = 0x5EED_1802;
/// The character budget of an MCP recall: 4,000.
const SCALE_BUDGET: usize = 4000;
const COMMON: [&str; 40] = [
    "config", "build", "test", "error", "check", "file", "run", "update", "handle", "value",
    "request", "result", "state", "name", "list", "output", "input", "path", "version", "log",
    "retry", "cache", "parse", "token", "format", "load", "write", "merge", "flag", "setup",
    "return", "option", "default", "message", "field", "order", "case", "size", "limit", "start",
];
const OFFTOPIC: [&str; 60] = [
    "garden",
    "violin",
    "harvest",
    "lantern",
    "glacier",
    "orchard",
    "compass",
    "pottery",
    "sailing",
    "mountain",
    "bakery",
    "festival",
    "painting",
    "journey",
    "village",
    "thunder",
    "blossom",
    "carnival",
    "meadow",
    "fisherman",
    "kitchen",
    "holiday",
    "library",
    "museum",
    "traveler",
    "weather",
    "morning",
    "sunset",
    "recipe",
    "concert",
    "teacher",
    "bicycle",
    "cottage",
    "river",
    "winter",
    "summer",
    "marathon",
    "chocolate",
    "theatre",
    "puppet",
    "balloon",
    "lighthouse",
    "tailor",
    "canoe",
    "pepper",
    "velvet",
    "harbor",
    "picnic",
    "sparrow",
    "blanket",
    "cinnamon",
    "dolphin",
    "tulip",
    "voyage",
    "bonfire",
    "quilt",
    "whistle",
    "marble",
    "pancake",
    "forest",
];

/// A pronounceable, unique, suffix-free made-up word for an index (no real word, no stemming clash).
fn synth(i: usize) -> String {
    const C: &[u8] = b"bdfgklmnprtvz";
    const V: &[u8] = b"aeiou";
    const END: &[u8] = b"kmptvz";
    let mut n = i;
    let mut w = String::new();
    for _ in 0..3 {
        w.push(C[n % C.len()] as char);
        n /= C.len();
        w.push(V[n % V.len()] as char);
        n /= V.len();
    }
    w.push(END[n % END.len()] as char);
    w
}

fn pick(rng: &mut XorShift, n: usize) -> usize {
    ((rng.next_f64() * n as f64) as usize).min(n - 1)
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn rounded(x: f64, places: i32) -> Value {
    let f = 10f64.powi(places);
    serde_json::json!((x * f).round() / f)
}

fn tokens_of(hits: &[crate::memory::Hit]) -> usize {
    hits.iter()
        .map(|h| rule_line(&h.rule).chars().count() + 1)
        .sum::<usize>()
        .div_ceil(4)
}

/// The seeded library of `size` items plus its query sets.
struct ScaleData {
    rules: Vec<Rule>,
    /// (query, id of the item it should find)
    needles: Vec<(String, String)>,
    /// the same kind of needles, aged like the rest of the library
    stale: Vec<(String, String)>,
    nothing: Vec<String>,
    common: Vec<String>,
    long: Vec<String>,
}

fn scale_data(size: usize) -> ScaleData {
    let mut rng = XorShift::new(SCALE_SEED ^ size as u64);
    let n_needles = (size / 2).min(100);
    let area_word = |a: usize, j: usize| synth(a * AREA_WORDS + j);
    let rare_base = AREAS * AREA_WORDS;
    let free_base = rare_base + 6 * 100 + 10;
    let ids: Vec<String> = (0..size).map(|i| format!("b_{i:06x}")).collect();
    let mut area_members: Vec<Vec<usize>> = vec![Vec::new(); AREAS];
    let mut rules: Vec<Rule> = Vec::with_capacity(size);
    let mut needles: Vec<(String, String)> = Vec::new();
    let step = size / n_needles;
    let needle_at: HashSet<usize> = (0..n_needles).map(|n| n * step).collect();
    let stale_at: HashSet<usize> = (0..n_needles).map(|n| n * step + step / 2).collect();
    let mut stale: Vec<(String, String)> = Vec::new();
    let day = |d: f64| {
        crate::timeutil::isoformat(
            &(crate::timeutil::now() - chrono::Duration::seconds((d * 86400.0) as i64)),
        )
    };
    for (i, id) in ids.iter().enumerate() {
        let a = pick(&mut rng, AREAS);
        let w: Vec<String> = (0..4)
            .map(|_| area_word(a, pick(&mut rng, AREA_WORDS)))
            .collect();
        let (c1, c2, c3) = (
            COMMON[pick(&mut rng, COMMON.len())],
            COMMON[pick(&mut rng, COMMON.len())],
            COMMON[pick(&mut rng, COMMON.len())],
        );
        let is_needle = needle_at.contains(&i);
        let is_stale = stale_at.contains(&i);
        let (kind, text, outcome) = if is_needle || is_stale {
            let k = if is_needle {
                needles.len()
            } else {
                200 + stale.len()
            };
            let (r1, r2) = (synth(rare_base + 2 * k), synth(rare_base + 2 * k + 1));
            // the query: two rare words and one word of the same area that the item does not use
            let para = (0..AREA_WORDS)
                .map(|j| area_word(a, j))
                .find(|x| !w.contains(x))
                .unwrap_or_default();
            let q = (format!("{r1} {r2} {para}"), id.clone());
            if is_needle {
                needles.push(q);
            } else {
                stale.push(q);
            }
            (
                "fact",
                format!("The {} {r1} {c1} uses {} for {r2} {}.", w[0], w[1], w[2]),
                None,
            )
        } else {
            match pick(&mut rng, 5) {
                0 | 1 => (
                    "rule",
                    format!(
                        "Always {c1} the {} {} before {c2} {}, because {} {c3} breaks.",
                        w[0], w[1], w[2], w[3]
                    ),
                    None,
                ),
                2 | 3 => (
                    "fact",
                    format!(
                        "The {} {} {c1} uses {} for {c2} {}.",
                        w[0], w[1], w[2], w[3]
                    ),
                    None,
                ),
                _ => (
                    "attempt",
                    format!(
                        "Tried {c1} the {} {} with {}; {c2} {}.",
                        w[0], w[1], w[2], w[3]
                    ),
                    Some(["worked", "failed", "partial"][pick(&mut rng, 3)].to_string()),
                ),
            }
        };
        let mut r = Rule::new(id.clone(), text);
        r.kind = kind.into();
        r.outcome = outcome;
        r.importance = serde_json::json!(0.5);
        // fresh needles are a day or two old; stale needles and the rest are up to half a year old
        let age = if is_needle {
            rng.next_f64() * 2.0
        } else {
            rng.next_f64() * 180.0
        };
        let ts = day(age);
        r.created_at = ts.clone();
        r.updated_at = ts.clone();
        r.valid_from = ts;
        for _ in 0..2 {
            if !area_members[a].is_empty() {
                let to = ids[area_members[a][pick(&mut rng, area_members[a].len())]].clone();
                let rel = RELATIONS[pick(&mut rng, RELATIONS.len())].to_string();
                r.links.push(Link { rel, to });
            }
        }
        area_members[a].push(i);
        rules.push(r);
    }
    // the plan's irrelevant set: words that no item holds
    let nothing: Vec<String> = (0..200)
        .map(|_| {
            (0..6)
                .map(|_| synth(free_base + pick(&mut rng, 50_000)))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    // the library's common words: the most frequent ones across areas, 6 per query
    let mut freq: HashMap<&str, usize> = HashMap::new();
    for r in &rules {
        for t in r.requirement.split(|c: char| !c.is_alphanumeric()) {
            if let Some(c) = COMMON.iter().find(|c| c.eq_ignore_ascii_case(t)) {
                *freq.entry(c).or_default() += 1;
            }
        }
    }
    let mut top: Vec<(&str, usize)> = freq.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let top: Vec<&str> = top.into_iter().take(20).map(|x| x.0).collect();
    let common: Vec<String> = (0..200)
        .map(|_| {
            (0..6)
                .map(|_| top[pick(&mut rng, top.len())])
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let long: Vec<String> = (0..200)
        .map(|_| {
            let n = 40 + pick(&mut rng, 21);
            (0..n)
                .map(|_| OFFTOPIC[pick(&mut rng, OFFTOPIC.len())])
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    ScaleData {
        rules,
        needles,
        stale,
        nothing,
        common,
        long,
    }
}

/// One row of the scaling table for a library of `size` items (deterministic for a given size).
pub fn scale_row(size: usize) -> Result<Value> {
    let data = scale_data(size);
    let tmp = TempDir::new()?;
    std::env::set_var(crate::library::HOME_ENV, tmp.0.join("home"));
    let root = tmp.0.join("proj");
    std::fs::create_dir_all(root.join(".torsyn"))?;
    let mut lib = Library::load(&root)?;
    for r in data.rules {
        lib.add(r);
    }
    lib.save()?;
    let lib = Library::view(Some(&root))?;
    let mut mem = Memory::new(Some(&root));
    // as the MCP recall asks: gate on, hot set only, recorded
    let opts = RetrieveOpts {
        budget_chars: SCALE_BUDGET,
        include_archive: false,
        gate: true,
        session_id: None,
        seed: Some(SCALE_SEED),
        record: true,
    };
    let archive = RetrieveOpts {
        include_archive: true,
        record: false,
        ..opts.clone()
    };
    // the first query pays for the one-time gate calibration; the rest are measured warm
    let first = data
        .needles
        .first()
        .map_or("config build", |q| q.0.as_str());
    let t0 = Instant::now();
    mem.retrieve_k(&lib, first, &opts, 5);
    let first_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // old memories: the stale needles go through the same pipeline without recording anything, and
    // before the fresh pass records its queries
    let stale_found = data
        .stale
        .iter()
        .filter(|(q, gold)| {
            let no_record = RetrieveOpts {
                record: false,
                ..opts.clone()
            };
            let got = mem.retrieve_k(&lib, q, &no_record, 5);
            got.hits.iter().any(|h| h.rule.id == *gold)
        })
        .count();

    let (mut lat, mut toks) = (Vec::new(), Vec::new());
    let mut needle_toks: Vec<f64> = Vec::new();
    let (mut found, mut found_archive, mut injected, mut injected_gold) = (0usize, 0, 0, 0);
    for (q, gold) in &data.needles {
        let t = Instant::now();
        let got = mem.retrieve_k(&lib, q, &opts, 5);
        lat.push(t.elapsed().as_secs_f64() * 1000.0);
        toks.push(tokens_of(&got.hits));
        needle_toks.push(tokens_of(&got.hits) as f64);
        injected += got.hits.len();
        injected_gold += got.hits.iter().filter(|h| h.rule.id == *gold).count();
        found += got.hits.iter().any(|h| h.rule.id == *gold) as usize;
        found_archive += mem
            .retrieve_k(&lib, q, &archive, 5)
            .hits
            .iter()
            .any(|h| h.rule.id == *gold) as usize;
    }
    let mut false_rate = |set: &[String]| -> f64 {
        let mut bad = 0usize;
        for q in set {
            let t = Instant::now();
            let got = mem.retrieve_k(&lib, q, &opts, 5);
            lat.push(t.elapsed().as_secs_f64() * 1000.0);
            toks.push(tokens_of(&got.hits));
            bad += !got.hits.is_empty() as usize;
        }
        bad as f64 / set.len().max(1) as f64
    };
    let f_nothing = false_rate(&data.nothing);
    let f_common = false_rate(&data.common);
    let f_long = false_rate(&data.long);

    // writing a memory the way the librarian does: it reloads the library and saves a node file
    let mut writes = Vec::new();
    for n in 0..10 {
        let op = serde_json::json!({"op": "create", "memory": {
            "kind": "fact",
            "requirement": format!(
                "Write probe {n}: {} {} stays {}.",
                synth(900_000 + n),
                synth(910_000 + n),
                synth(920_000 + n)
            ),
        }});
        let t = Instant::now();
        crate::librarian::apply(&root, "bench-scale", &[op])?;
        writes.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let nq = data.needles.len().max(1) as f64;
    Ok(serde_json::json!({
        "size": size,
        "needles": data.needles.len(),
        "recall_at_5": rounded(found as f64 / nq, 3),
        "recall_at_5_archive": rounded(found_archive as f64 / nq, 3),
        "recall_at_5_stale": rounded(stale_found as f64 / data.stale.len().max(1) as f64, 3),
        "precision_injected": rounded(injected_gold as f64 / injected.max(1) as f64, 3),
        "false_injection_rate": rounded(f_nothing, 3),
        "false_injection_common": rounded(f_common, 3),
        "false_injection_long": rounded(f_long, 3),
        "tokens_injected_p50": percentile(&mut needle_toks, 0.5),
        "tokens_injected_max": toks.iter().copied().max().unwrap_or(0),
        "token_budget": SCALE_BUDGET / 4,
        "latency_ms_p50": rounded(percentile(&mut lat.clone(), 0.5), 2),
        "latency_ms_p95": rounded(percentile(&mut lat, 0.95), 2),
        "first_query_ms": rounded(first_ms, 1),
        "write_ms_p50": rounded(percentile(&mut writes, 0.5), 2),
    }))
}

/// `torsyn bench scale`: one JSON row per size on stdout (and saved to `--out`).
pub fn scale(sizes: &[usize], out_file: Option<&str>, out: &mut dyn Write) -> Result<i32> {
    let mut rows = Vec::new();
    for &n in sizes {
        let row = scale_row(n)?;
        say!(out, "{row}");
        rows.push(row);
    }
    if let Some(f) = out_file {
        if let Some(parent) = Path::new(f).parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(f, serde_json::to_string_pretty(&rows)? + "\n")?;
    }
    Ok(0)
}

fn usage(err: &mut dyn Write) -> i32 {
    say!(
        err,
        "usage: torsyn bench related [--dir BENCH]\n       torsyn bench memory [--label NAME] [--verbose] [-k N] \
         [--heldout [N]] [--expansions] [--dir BENCH]\n       torsyn bench scale [--sizes 100,1000,10000,100000] [--out FILE]"
    );
    2
}

pub fn main(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(name) = argv.first() else {
        return usage(err);
    };
    let mut dir: Option<String> = None;
    let mut sizes: Vec<usize> = vec![100, 1000, 10000, 100000];
    let mut out_file: Option<String> = None;
    let mut a = MemoryArgs {
        label: "current".into(),
        verbose: false,
        k: 5,
        heldout: 0,
        expansions: false,
    };
    let mut i = 1;
    while i < argv.len() {
        let t = argv[i].as_str();
        let next = argv.get(i + 1).cloned();
        match t {
            "--dir" | "--label" | "-k" | "--sizes" | "--out" => {
                let Some(v) = next else {
                    return usage(err);
                };
                match t {
                    "--dir" => dir = Some(v),
                    "--out" => out_file = Some(v),
                    "--sizes" => {
                        let parsed: Option<Vec<usize>> =
                            v.split(',').map(|x| x.trim().parse().ok()).collect();
                        match parsed {
                            Some(p) if !p.is_empty() && p.iter().all(|n| *n > 0) => sizes = p,
                            _ => return usage(err),
                        }
                    }
                    "--label" => a.label = v,
                    _ => match v.parse() {
                        Ok(k) => a.k = k,
                        Err(_) => return usage(err),
                    },
                }
                i += 2;
            }
            "--verbose" => {
                a.verbose = true;
                i += 1;
            }
            "--expansions" => {
                a.expansions = true;
                i += 1;
            }
            "--heldout" => match next.as_deref().and_then(|v| v.parse::<u8>().ok()) {
                Some(n) => {
                    a.heldout = n;
                    i += 2;
                }
                None => {
                    a.heldout = 1;
                    i += 1;
                }
            },
            _ => return usage(err),
        }
    }
    let dir = bench_dir(dir.as_deref());
    let res = match name.as_str() {
        "related" => related(&dir, out),
        "memory" => memory(&dir, &a, out),
        "scale" => scale(&sizes, out_file.as_deref(), out),
        _ => return usage(err),
    };
    match res {
        Ok(c) => c,
        Err(e) => {
            say!(err, "torsyn bench: {}", e.qualified());
            1
        }
    }
}
