//! Local state in plain files (v0.5 kept it in `.torsyn/state.sqlite`):
//!
//! * `events.jsonl`: append-only log of blocks and warnings, one JSON object per line
//!   (`ts`, `rule_id`, `tool`, `decision`, `detail`). Each event is one `write` call on a file opened in
//!   append mode, so concurrent hooks interleave whole lines; a torn last line is skipped on read.
//! * `state.json`: usage marks (`usage`: rule id -> last_used, hits) and the once-per-session "seen"
//!   marks (`seen`: session id -> rule id -> time). Rewritten whole through a temp file and a rename, so
//!   a reader sees the old or the new file, never half of one. Two hooks updating it at the same moment
//!   can lose one mark (last writer wins); the file itself never breaks.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::error::Result;
use crate::library::atomic_write;

pub const STATE_FILE: &str = "state.json";
pub const EVENTS_FILE: &str = "events.jsonl";

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub ts: String,
    pub rule_id: String,
    pub tool: String,
    pub decision: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// rule id -> (last used, hits)
    pub usage: BTreeMap<String, (String, i64)>,
    /// session id -> rule id -> when it was shown
    pub seen: BTreeMap<String, BTreeMap<String, String>>,
    /// memory id -> when the librarian last verified it
    pub verified: BTreeMap<String, String>,
    /// memory id -> session id it came from
    pub origin: BTreeMap<String, String>,
    /// memory id -> times it was shown, newest last, at most `SHOWN_CAP`
    pub shown: BTreeMap<String, Vec<String>>,
    /// memory id -> Beta(alpha, beta) usefulness counts (absent means (1, 1))
    pub useful: BTreeMap<String, (f64, f64)>,
    /// session id -> how far its transcript has been digested
    pub digests: BTreeMap<String, Digest>,
    pub conflicts: Vec<Conflict>,
    /// the significance gate's last calibration
    pub gate: Option<GateCal>,
}

/// Most "shown" times kept per memory.
pub const SHOWN_CAP: usize = 50;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Digest {
    pub transcript: String,
    pub offset: u64,
    /// "claude" or "codex"
    pub agent: String,
    pub tools: u32,
    pub edits: u32,
    pub failures: u32,
    pub updated: String,
    /// transcript offset when the Stop hook last asked for a librarian (0: never)
    pub asked: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Conflict {
    pub ids: Vec<String>,
    pub note: String,
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GateCal {
    /// one Gumbel fit per query-length bucket: (upper end in distinct tokens, mu, beta)
    pub buckets: Vec<(usize, f64, f64)>,
    pub live: usize,
    pub at: String,
}

/// What happened to a memory that was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Helped,
    Ignored,
    Wrong,
}

fn str_map(v: &Value, key: &str) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    if let Some(Value::Object(o)) = v.get(key) {
        for (k, x) in o {
            m.insert(k.clone(), x.as_str().unwrap_or("").to_string());
        }
    }
    m
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn num_of(v: &Value, key: &str) -> u32 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0) as u32
}

impl State {
    fn from_value(v: &Value) -> State {
        let mut st = State::default();
        if let Some(Value::Object(u)) = v.get("usage") {
            for (rid, rec) in u {
                let ts = rec
                    .get("last_used")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let hits = rec.get("hits").and_then(Value::as_i64).unwrap_or(0);
                st.usage.insert(rid.clone(), (ts, hits));
            }
        }
        if let Some(Value::Object(s)) = v.get("seen") {
            for (sid, marks) in s {
                let mut m = BTreeMap::new();
                if let Value::Object(marks) = marks {
                    for (rid, ts) in marks {
                        m.insert(rid.clone(), ts.as_str().unwrap_or("").to_string());
                    }
                }
                st.seen.insert(sid.clone(), m);
            }
        }
        st.verified = str_map(v, "verified");
        st.origin = str_map(v, "origin");
        if let Some(Value::Object(o)) = v.get("shown") {
            for (id, times) in o {
                let times = match times {
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|t| t.as_str().map(str::to_string))
                        .collect(),
                    _ => Vec::new(),
                };
                st.shown.insert(id.clone(), times);
            }
        }
        if let Some(Value::Object(o)) = v.get("useful") {
            for (id, ab) in o {
                if let Some([a, b]) = ab.as_array().map(Vec::as_slice) {
                    if let (Some(a), Some(b)) = (a.as_f64(), b.as_f64()) {
                        st.useful.insert(id.clone(), (a, b));
                    }
                }
            }
        }
        if let Some(Value::Object(o)) = v.get("digests") {
            for (sid, d) in o {
                st.digests.insert(
                    sid.clone(),
                    Digest {
                        transcript: str_of(d, "transcript"),
                        offset: d.get("offset").and_then(Value::as_u64).unwrap_or(0),
                        agent: str_of(d, "agent"),
                        tools: num_of(d, "tools"),
                        edits: num_of(d, "edits"),
                        failures: num_of(d, "failures"),
                        updated: str_of(d, "updated"),
                        asked: d.get("asked").and_then(Value::as_u64).unwrap_or(0),
                    },
                );
            }
        }
        if let Some(Value::Array(a)) = v.get("conflicts") {
            for c in a {
                let ids = match c.get("ids") {
                    Some(Value::Array(i)) => i
                        .iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect(),
                    _ => Vec::new(),
                };
                st.conflicts.push(Conflict {
                    ids,
                    note: str_of(c, "note"),
                    at: str_of(c, "at"),
                });
            }
        }
        // a calibration without `buckets` (the older single-fit shape) is dropped: it is refit
        if let Some(Value::Array(b)) = v.get("gate").and_then(|g| g.get("buckets")) {
            let g = &v["gate"];
            let buckets = b
                .iter()
                .filter_map(|e| match e.as_array().map(Vec::as_slice) {
                    Some([max, mu, beta]) => Some((
                        usize::try_from(max.as_u64()?).unwrap_or(usize::MAX),
                        mu.as_f64()?,
                        beta.as_f64()?,
                    )),
                    _ => None,
                })
                .collect();
            st.gate = Some(GateCal {
                buckets,
                live: g.get("live").and_then(Value::as_u64).unwrap_or(0) as usize,
                at: str_of(g, "at"),
            });
        }
        st
    }

    /// Record that a memory was shown, keeping the newest `SHOWN_CAP` times.
    pub fn mark_shown(&mut self, id: &str, at: &str) {
        let times = self.shown.entry(id.to_string()).or_default();
        times.push(at.to_string());
        if times.len() > SHOWN_CAP {
            let drop = times.len() - SHOWN_CAP;
            times.drain(..drop);
        }
    }

    /// Drop what is known about each id `drop` says yes to: its usage, seen marks, verification time,
    /// origin, shown times and usefulness counts.
    pub fn prune(&mut self, drop: impl Fn(&str) -> bool) {
        let keep = |id: &String| !drop(id.as_str());
        self.usage.retain(|id, _| keep(id));
        self.verified.retain(|id, _| keep(id));
        self.origin.retain(|id, _| keep(id));
        self.shown.retain(|id, _| keep(id));
        self.useful.retain(|id, _| keep(id));
        for marks in self.seen.values_mut() {
            marks.retain(|id, _| keep(id));
        }
        self.seen.retain(|_, marks| !marks.is_empty());
    }

    /// The newest time this state records for `id` (last used, verified, shown or seen), if any.
    pub fn last_touch(&self, id: &str) -> Option<crate::timeutil::Time> {
        let used = self.usage.get(id).map(|u| u.0.as_str());
        let verified = self.verified.get(id).map(String::as_str);
        let shown = self
            .shown
            .get(id)
            .and_then(|t| t.last())
            .map(String::as_str);
        let seen = self
            .seen
            .values()
            .filter_map(|m| m.get(id))
            .map(String::as_str);
        used.into_iter()
            .chain(verified)
            .chain(shown)
            .chain(seen)
            .filter_map(crate::timeutil::parse_time)
            .max()
    }

    /// Fold one outcome into a memory's usefulness counts.
    pub fn verdict(&mut self, id: &str, v: Verdict) {
        let ab = self.useful.entry(id.to_string()).or_insert((1.0, 1.0));
        match v {
            Verdict::Helped => ab.0 += 1.0,
            Verdict::Wrong => ab.1 += 1.0,
            Verdict::Ignored => ab.1 += 0.25,
        }
    }

    fn to_value(&self) -> Value {
        let mut usage = Map::new();
        for (rid, (ts, hits)) in &self.usage {
            usage.insert(
                rid.clone(),
                crate::pyjson::obj([
                    ("last_used", Value::String(ts.clone())),
                    ("hits", Value::from(*hits)),
                ]),
            );
        }
        let mut seen = Map::new();
        for (sid, marks) in &self.seen {
            let m: Map<String, Value> = marks
                .iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect();
            seen.insert(sid.clone(), Value::Object(m));
        }
        let strs = |m: &BTreeMap<String, String>| {
            Value::Object(
                m.iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            )
        };
        let shown: Map<String, Value> = self
            .shown
            .iter()
            .map(|(k, ts)| {
                let a = ts.iter().map(|t| Value::String(t.clone())).collect();
                (k.clone(), Value::Array(a))
            })
            .collect();
        let useful: Map<String, Value> = self
            .useful
            .iter()
            .map(|(k, (a, b))| (k.clone(), Value::from(vec![*a, *b])))
            .collect();
        let digests: Map<String, Value> = self
            .digests
            .iter()
            .map(|(k, d)| {
                let v = crate::pyjson::obj([
                    ("transcript", Value::String(d.transcript.clone())),
                    ("offset", Value::from(d.offset)),
                    ("agent", Value::String(d.agent.clone())),
                    ("tools", Value::from(d.tools)),
                    ("edits", Value::from(d.edits)),
                    ("failures", Value::from(d.failures)),
                    ("updated", Value::String(d.updated.clone())),
                    ("asked", Value::from(d.asked)),
                ]);
                (k.clone(), v)
            })
            .collect();
        let conflicts: Vec<Value> = self
            .conflicts
            .iter()
            .map(|c| {
                crate::pyjson::obj([
                    (
                        "ids",
                        Value::Array(c.ids.iter().map(|i| Value::String(i.clone())).collect()),
                    ),
                    ("note", Value::String(c.note.clone())),
                    ("at", Value::String(c.at.clone())),
                ])
            })
            .collect();
        let mut pairs = vec![
            ("torsyn_state", Value::from(1)),
            ("usage", Value::Object(usage)),
            ("seen", Value::Object(seen)),
            ("verified", strs(&self.verified)),
            ("origin", strs(&self.origin)),
            ("shown", Value::Object(shown)),
            ("useful", Value::Object(useful)),
            ("digests", Value::Object(digests)),
            ("conflicts", Value::Array(conflicts)),
        ];
        if let Some(g) = &self.gate {
            pairs.push((
                "gate",
                crate::pyjson::obj([
                    (
                        "buckets",
                        g.buckets
                            .iter()
                            .map(|(max, mu, beta)| {
                                Value::from(vec![
                                    Value::from(*max as u64),
                                    Value::from(*mu),
                                    Value::from(*beta),
                                ])
                            })
                            .collect(),
                    ),
                    ("live", Value::from(g.live as u64)),
                    ("at", Value::String(g.at.clone())),
                ]),
            ));
        }
        crate::pyjson::obj(pairs)
    }
}

/// The state files of one folder (a project's `.torsyn/` or the personal home).
#[derive(Debug, Clone)]
pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    pub fn new(dir: &Path) -> Store {
        Store {
            dir: dir.to_path_buf(),
        }
    }

    pub fn state_path(&self) -> PathBuf {
        self.dir.join(STATE_FILE)
    }

    pub fn events_path(&self) -> PathBuf {
        self.dir.join(EVENTS_FILE)
    }

    /// The current state; a missing or unreadable file is an empty state.
    pub fn load(&self) -> State {
        match fs::read(self.state_path()) {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => State::from_value(&v),
                Err(_) => State::default(),
            },
            Err(_) => State::default(),
        }
    }

    /// Read, change, write back atomically.
    pub fn update(&self, change: impl FnOnce(&mut State)) -> Result<()> {
        let mut st = self.load();
        let before = st.clone();
        change(&mut st);
        if st == before {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let text = serde_json::to_string(&st.to_value())? + "\n";
        atomic_write(
            &self.dir,
            "state.json.",
            ".tmp",
            &self.state_path(),
            text.as_bytes(),
        )
    }

    pub fn append_event(&self, ev: &Event) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        let v = crate::pyjson::obj([
            ("ts", Value::String(ev.ts.clone())),
            ("rule_id", Value::String(ev.rule_id.clone())),
            ("tool", Value::String(ev.tool.clone())),
            ("decision", Value::String(ev.decision.clone())),
            ("detail", Value::String(ev.detail.clone())),
        ]);
        let line = serde_json::to_string(&v)? + "\n";
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.events_path())?;
        f.write_all(line.as_bytes())?;
        Ok(())
    }

    /// Every event, oldest first (unreadable lines skipped).
    pub fn events(&self) -> Vec<Event> {
        let Ok(bytes) = fs::read(self.events_path()) else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        text.lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|v| {
                let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
                Some(Event {
                    ts: s("ts")?,
                    rule_id: s("rule_id")?,
                    tool: s("tool").unwrap_or_default(),
                    decision: s("decision")?,
                    detail: s("detail").unwrap_or_default(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("torsyn-state-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn state_round_trips_new_fields() {
        let dir = tmp("roundtrip");
        let store = Store::new(&dir);
        let mut st = State::default();
        st.verified
            .insert("a".into(), "2026-12-08T10:00:00Z".into());
        st.origin.insert("a".into(), "sess-1".into());
        st.shown
            .insert("a".into(), vec!["2026-12-08T10:00:00Z".into()]);
        st.useful.insert("a".into(), (2.0, 1.25));
        st.digests.insert(
            "sess-1".into(),
            Digest {
                transcript: "t.jsonl".into(),
                offset: 42,
                agent: "claude".into(),
                tools: 9,
                edits: 3,
                failures: 1,
                updated: "2026-12-08T10:00:00Z".into(),
                asked: 40,
            },
        );
        st.conflicts.push(Conflict {
            ids: vec!["a".into(), "b".into()],
            note: "disagree".into(),
            at: "2026-12-08T10:00:00Z".into(),
        });
        st.gate = Some(GateCal {
            buckets: vec![(2, 0.5, 3.0), (usize::MAX, 0.25, 0.125)],
            live: 120,
            at: "2026-12-08T10:00:00Z".into(),
        });
        let want = st.clone();
        store.update(|s| *s = st).unwrap();
        assert_eq!(store.load(), want);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_state_file_loads() {
        let dir = tmp("old");
        let store = Store::new(&dir);
        fs::write(
            store.state_path(),
            r#"{"torsyn_state":1,"usage":{"r":{"last_used":"x","hits":2}},"seen":{"s":{"r":"t"}}}"#,
        )
        .unwrap();
        let st = store.load();
        assert_eq!(st.usage["r"], ("x".to_string(), 2));
        assert_eq!(st.seen["s"]["r"], "t");
        assert!(st.verified.is_empty() && st.origin.is_empty() && st.shown.is_empty());
        assert!(st.useful.is_empty() && st.digests.is_empty() && st.conflicts.is_empty());
        assert_eq!(st.gate, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_of_the_single_fit_shape_is_dropped() {
        let dir = tmp("oldgate");
        let store = Store::new(&dir);
        fs::write(
            store.state_path(),
            r#"{"torsyn_state":1,"gate":{"mu":0.5,"beta":3.0,"live":120,"at":"x"}}"#,
        )
        .unwrap();
        assert_eq!(store.load().gate, None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn shown_is_capped_at_50() {
        let mut st = State::default();
        for i in 0..60 {
            st.mark_shown("a", &format!("t{i:02}"));
        }
        let v = &st.shown["a"];
        assert_eq!(v.len(), 50);
        assert_eq!(v.first().unwrap(), "t10");
        assert_eq!(v.last().unwrap(), "t59");
    }

    #[test]
    fn verdict_updates_beta() {
        let mut st = State::default();
        st.verdict("a", Verdict::Helped);
        assert_eq!(st.useful["a"], (2.0, 1.0));
        st.verdict("a", Verdict::Wrong);
        assert_eq!(st.useful["a"], (2.0, 2.0));
        st.verdict("a", Verdict::Ignored);
        assert_eq!(st.useful["a"], (2.0, 2.25));
    }
}
