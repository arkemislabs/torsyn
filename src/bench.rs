//! Hidden `torsyn bench <name>`: the Rust runners of v0.5's retrieval benchmarks (same data, same output).
//!
//! * `torsyn bench related [--dir BENCH]`: bench/run_related.py (the "already saved" note).
//! * `torsyn bench memory [--label NAME] [--verbose] [-k N] [--heldout [N]] [--expansions] [--dir BENCH]`:
//!   bench/run_bench.py (the v0.1 `--legacy` engine is not ported).
//!
//! BENCH defaults to ./bench, else the bench folder of the source tree this binary was built from.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::library::{Library, Rule};
use crate::memory::Memory;
use crate::pyjson::{self, py_str, repr_list, repr_str};
use crate::pytext;
use crate::record::related_note;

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

fn usage(err: &mut dyn Write) -> i32 {
    say!(
        err,
        "usage: torsyn bench related [--dir BENCH]\n       torsyn bench memory [--label NAME] [--verbose] [-k N] \
         [--heldout [N]] [--expansions] [--dir BENCH]"
    );
    2
}

pub fn main(argv: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(name) = argv.first() else {
        return usage(err);
    };
    let mut dir: Option<String> = None;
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
            "--dir" | "--label" | "-k" => {
                let Some(v) = next else {
                    return usage(err);
                };
                match t {
                    "--dir" => dir = Some(v),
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
