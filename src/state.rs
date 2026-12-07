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
        st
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
        crate::pyjson::obj([
            ("torsyn_state", Value::from(1)),
            ("usage", Value::Object(usage)),
            ("seen", Value::Object(seen)),
        ])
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
