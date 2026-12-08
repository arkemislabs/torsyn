//! The rule library: canonical, versioned state in a `library.json`.
//!
//! Two libraries make up what an agent sees:
//! * the project library, `<repo>/.torsyn/library.json`: the team's lessons, committed with the code;
//! * the personal library, `~/.torsyn/library.json` (or $TORSYN_HOME): your own lessons, in every project.
//!
//! Every rule is both a memory (retrievable text) and, when enforceable, an antibody (a check).
//! Superseding never deletes: the old rule gets `invalid_at` and `superseded_by` (bi-temporal,
//! as in Zep/Graphiti), so the history stays auditable in git.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::pyjson::{self, py_str};
use crate::pypath;
use crate::pytext;
use crate::timeutil;

pub const TORSYN_DIR: &str = ".torsyn";
pub const LIBRARY_FILE: &str = "library.json";
/// Folder under `.torsyn/` holding one file per librarian memory.
pub const MEMORY_DIR: &str = "memory";
pub const HOME_ENV: &str = "TORSYN_HOME";
/// Rule.scope of lessons in the personal library.
pub const PERSONAL: &str = "personal";
/// Local files that never belong in git. The first five lines are v0.5's; state.json* and events.jsonl
/// replace state.sqlite (kept so old checkouts stay clean); freeze.json is one person's edit boundary;
/// memory.cache is the local copy of the node files (see `node_cache`).
pub const GITIGNORE: &str =
    "state.sqlite*\nerrors.log\nconfig.json\nproposal*.json\ngraph.html\nstate.json*\nevents.jsonl\nfreeze.json\nmemory.cache\n";

/// enforced check (and retrievable memory)
pub const ACTIVE: &str = "active";
/// memory only: retrieved when relevant, never blocks
pub const GUIDANCE: &str = "guidance";
/// kept for audit, ignored at runtime
pub const INACTIVE: &str = "inactive";
pub const SUPERSEDED: &str = "superseded";

pub const LIVE_STATUSES: [&str; 2] = [ACTIVE, GUIDANCE];
/// how to act / what is true / what was chosen and why
pub const KINDS: [&str; 5] = ["rule", "fact", "decision", "attempt", "concept"];
/// how an attempt ended
pub const OUTCOMES: [&str; 3] = ["worked", "failed", "partial"];
/// the vocabulary of a link
pub const RELATIONS: [&str; 6] = [
    "about",
    "depends_on",
    "caused_by",
    "fixes",
    "see_also",
    "derived_from",
];

/// A typed edge from one memory to another, stored on the memory it starts from.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rel: String,
    pub to: String,
}

pub use crate::timeutil::{now_iso, parse_time};

/// `secrets.token_hex(4)`-style id: `r_` + 8 hex characters.
pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{:08x}", random_u32())
}

pub(crate) fn random_u32() -> u32 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.write_u32(std::process::id());
    let x = h.finish();
    (x ^ (x >> 32)) as u32
}

/// The file of one librarian memory in the project at `root`.
pub fn node_path(root: &Path, id: &str) -> PathBuf {
    root.join(TORSYN_DIR)
        .join(MEMORY_DIR)
        .join(format!("{id}.json"))
}

/// Where personal lessons and shared local state live: $TORSYN_HOME or ~/.torsyn.
pub fn home_dir() -> PathBuf {
    match std::env::var(HOME_ENV) {
        Ok(env) if !env.is_empty() => pypath::py_path(&env),
        _ => pypath::user_home()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(TORSYN_DIR),
    }
}

/// The user's home folder (and the filesystem root) are never a project, even with a .git (dotfiles),
/// and ~/.torsyn is the personal library, not a project's.
fn not_a_project(folder: &Path, user_home: Option<&Path>, torsyn_home: &Path) -> bool {
    folder.parent().is_none()
        || user_home.is_some_and(|h| pypath::path_eq(folder, h))
        || pypath::path_eq(&pypath::resolve(&folder.join(TORSYN_DIR)), torsyn_home)
}

fn ancestors(start: Option<&Path>) -> Vec<PathBuf> {
    let Some(start) = start else {
        return Vec::new();
    };
    if start.as_os_str().is_empty() {
        return Vec::new();
    }
    let p = pypath::resolve(start);
    let user_home = pypath::user_home().map(|h| pypath::resolve(&h));
    let torsyn_home = pypath::resolve(&home_dir());
    p.ancestors()
        .filter(|c| !not_a_project(c, user_home.as_deref(), &torsyn_home))
        .map(Path::to_path_buf)
        .collect()
}

/// Nearest folder at or above `start` holding a project `.torsyn/` (never the personal home).
pub fn find_project(start: Option<&Path>) -> Option<PathBuf> {
    ancestors(start)
        .into_iter()
        .find(|c| c.join(TORSYN_DIR).is_dir())
}

pub fn git_root(start: Option<&Path>) -> Option<PathBuf> {
    ancestors(start)
        .into_iter()
        .find(|c| c.join(".git").exists())
}

/// Where a project lesson goes: the existing project library, else the git repo's root.
pub fn project_for_writing(start: Option<&Path>) -> Option<PathBuf> {
    find_project(start).or_else(|| git_root(start))
}

pub fn ensure_project_dir(root: &Path) -> Result<PathBuf> {
    let d = root.join(TORSYN_DIR);
    fs::create_dir_all(&d)?;
    let gi = d.join(".gitignore");
    let have: Vec<String> = if gi.exists() {
        pytext::splitlines(&pytext::read_text(&gi)?)
    } else {
        Vec::new()
    };
    let missing: Vec<String> = pytext::splitlines(GITIGNORE)
        .into_iter()
        .filter(|line| !have.contains(line))
        .collect();
    if !missing.is_empty() {
        let all: Vec<String> = have.into_iter().chain(missing).collect();
        pytext::write_text(&gi, &(all.join("\n") + "\n"))?;
    }
    Ok(d)
}

// ---------------------------------------------------------------- Rule

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub id: String,
    pub requirement: String,
    /// "rule" (behavior), "fact" (knowledge), "decision" (a choice + why)
    pub kind: String,
    pub status: String,
    pub scope: String,
    pub rationale: String,
    /// 0..1, kept as written (an int stays an int in the file)
    pub importance: Value,
    /// "block" | "warn" (only for ACTIVE)
    pub mode: String,
    pub check: Option<Value>,
    pub cases: Vec<Value>,
    /// {"quote", "at", "by"}
    pub source: Value,
    pub created_at: String,
    pub updated_at: String,
    pub valid_from: String,
    pub invalid_at: Option<String>,
    pub superseded_by: Option<String>,
    /// the lesson stops applying at this time ("until the migration ships")
    pub expires_at: Option<String>,
    pub tags: Vec<String>,
    /// Write-time retrieval hints (LongMemEval-style key expansion).
    pub keywords: Vec<String>,
    /// Just-in-time recall at tool-call time: {"paths": [globs], "commands": [command words/prefixes]}
    pub triggers: Value,
    /// what an attempt came to: "worked" | "failed" | "partial" (attempts only)
    pub outcome: Option<String>,
    /// typed edges to other memories
    pub links: Vec<Link>,
    /// the node file this rule lives in (never serialized; None for library.json rules)
    pub home: Option<PathBuf>,
}

pub const RULE_FIELDS: [&str; 22] = [
    "id",
    "requirement",
    "kind",
    "status",
    "scope",
    "rationale",
    "importance",
    "mode",
    "check",
    "cases",
    "source",
    "created_at",
    "updated_at",
    "valid_from",
    "invalid_at",
    "superseded_by",
    "expires_at",
    "tags",
    "keywords",
    "triggers",
    "outcome",
    "links",
];

fn opt_string(v: &Option<String>) -> Value {
    v.as_ref()
        .map(|s| Value::String(s.clone()))
        .unwrap_or(Value::Null)
}

fn text_field(v: Option<&Value>, default: &str) -> String {
    match v {
        None | Some(Value::Null) => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => py_str(other),
    }
}

fn opt_text_field(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(py_str(other)),
    }
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(items)) => items.iter().map(py_str).collect(),
        _ => Vec::new(),
    }
}

impl Rule {
    /// A rule with Python's defaults (guidance, repo scope, importance 0.5, timestamps now).
    pub fn new(id: impl Into<String>, requirement: impl Into<String>) -> Rule {
        let ts = now_iso();
        Rule {
            id: id.into(),
            requirement: requirement.into(),
            kind: "rule".into(),
            status: GUIDANCE.into(),
            scope: "repo".into(),
            rationale: String::new(),
            importance: pyjson::float_value(0.5),
            mode: "block".into(),
            check: None,
            cases: Vec::new(),
            source: Value::Object(Map::new()),
            created_at: ts.clone(),
            updated_at: ts.clone(),
            valid_from: ts,
            invalid_at: None,
            superseded_by: None,
            expires_at: None,
            tags: Vec::new(),
            keywords: Vec::new(),
            triggers: Value::Object(Map::new()),
            outcome: None,
            links: Vec::new(),
            home: None,
        }
    }

    pub fn importance_f64(&self) -> f64 {
        pyjson::py_float(&self.importance).unwrap_or(0.0)
    }

    pub fn set_importance(&mut self, f: f64) {
        self.importance = pyjson::float_value(f);
    }

    pub fn expired(&self) -> bool {
        match self.expires_at.as_deref().and_then(parse_time) {
            Some(end) => timeutil::now() >= end,
            None => false,
        }
    }

    pub fn live(&self) -> bool {
        LIVE_STATUSES.contains(&self.status.as_str())
            && self.invalid_at.is_none()
            && !self.expired()
    }

    pub fn enforced(&self) -> bool {
        self.live() && self.status == ACTIVE && self.check.is_some()
    }

    /// `triggers.get(key)` as a list (missing or not a list: empty).
    pub fn trigger_list(&self, key: &str) -> Vec<Value> {
        match pyjson::get(&self.triggers, key) {
            Some(Value::Array(a)) => a.clone(),
            Some(v) if pyjson::truthy(v) => pyjson::py_list(v).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// `rule.source.get("quote", "")`.
    pub fn quote(&self) -> Value {
        pyjson::get(&self.source, "quote")
            .cloned()
            .unwrap_or(Value::String(String::new()))
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), Value::String(self.id.clone()));
        m.insert(
            "requirement".into(),
            Value::String(self.requirement.clone()),
        );
        m.insert("kind".into(), Value::String(self.kind.clone()));
        m.insert("status".into(), Value::String(self.status.clone()));
        m.insert("scope".into(), Value::String(self.scope.clone()));
        m.insert("rationale".into(), Value::String(self.rationale.clone()));
        m.insert("importance".into(), self.importance.clone());
        m.insert("mode".into(), Value::String(self.mode.clone()));
        m.insert("check".into(), self.check.clone().unwrap_or(Value::Null));
        m.insert("cases".into(), Value::Array(self.cases.clone()));
        m.insert("source".into(), self.source.clone());
        m.insert("created_at".into(), Value::String(self.created_at.clone()));
        m.insert("updated_at".into(), Value::String(self.updated_at.clone()));
        m.insert("valid_from".into(), Value::String(self.valid_from.clone()));
        m.insert("invalid_at".into(), opt_string(&self.invalid_at));
        m.insert("superseded_by".into(), opt_string(&self.superseded_by));
        m.insert("expires_at".into(), opt_string(&self.expires_at));
        m.insert(
            "tags".into(),
            Value::Array(self.tags.iter().cloned().map(Value::String).collect()),
        );
        m.insert(
            "keywords".into(),
            Value::Array(self.keywords.iter().cloned().map(Value::String).collect()),
        );
        m.insert("triggers".into(), self.triggers.clone());
        if let Some(o) = &self.outcome {
            m.insert("outcome".into(), Value::String(o.clone()));
        }
        if !self.links.is_empty() {
            let links = self.links.iter().map(|l| {
                let mut e = Map::new();
                e.insert("rel".into(), Value::String(l.rel.clone()));
                e.insert("to".into(), Value::String(l.to.clone()));
                Value::Object(e)
            });
            m.insert("links".into(), Value::Array(links.collect()));
        }
        Value::Object(m)
    }

    /// `Rule.from_dict`: unknown keys are ignored, missing ones take the defaults.
    pub fn from_value(v: &Value) -> Result<Rule> {
        let Some(d) = v.as_object() else {
            return Err(Error::type_error(format!(
                "Rule() argument after ** must be a mapping, not {}",
                pyjson::type_name(v)
            )));
        };
        let id = match d.get("id") {
            Some(x) => text_field(Some(x), ""),
            None => {
                return Err(Error::type_error(
                    "Rule.__init__() missing 1 required positional argument: 'id'",
                ))
            }
        };
        let requirement = match d.get("requirement") {
            Some(x) => text_field(Some(x), ""),
            None => {
                return Err(Error::type_error(
                    "Rule.__init__() missing 1 required positional argument: 'requirement'",
                ))
            }
        };
        let mut r = Rule::new(id, requirement);
        if let Some(x) = d.get("kind") {
            r.kind = text_field(Some(x), "rule");
        }
        if let Some(x) = d.get("status") {
            r.status = text_field(Some(x), GUIDANCE);
        }
        if let Some(x) = d.get("scope") {
            r.scope = text_field(Some(x), "repo");
        }
        if let Some(x) = d.get("rationale") {
            r.rationale = text_field(Some(x), "");
        }
        if let Some(x) = d.get("importance") {
            r.importance = x.clone();
        }
        if let Some(x) = d.get("mode") {
            r.mode = text_field(Some(x), "block");
        }
        if let Some(x) = d.get("check") {
            r.check = if x.is_null() { None } else { Some(x.clone()) };
        }
        if let Some(Value::Array(x)) = d.get("cases") {
            r.cases = x.clone();
        }
        if let Some(x) = d.get("source") {
            r.source = x.clone();
        }
        if let Some(x) = d.get("created_at") {
            r.created_at = text_field(Some(x), "");
        }
        if let Some(x) = d.get("updated_at") {
            r.updated_at = text_field(Some(x), "");
        }
        if let Some(x) = d.get("valid_from") {
            r.valid_from = text_field(Some(x), "");
        }
        r.invalid_at = opt_text_field(d.get("invalid_at"));
        r.superseded_by = opt_text_field(d.get("superseded_by"));
        r.expires_at = opt_text_field(d.get("expires_at"));
        if d.contains_key("tags") {
            r.tags = str_list(d.get("tags"));
        }
        if d.contains_key("keywords") {
            r.keywords = str_list(d.get("keywords"));
        }
        if let Some(x) = d.get("triggers") {
            r.triggers = x.clone();
        }
        r.outcome = opt_text_field(d.get("outcome"));
        if let Some(Value::Array(items)) = d.get("links") {
            r.links = items.iter().filter_map(link_of).collect();
        }
        Ok(r)
    }

    /// How many entries of the stored `links` are not a {"rel", "to"} pair of names (dropped on load).
    pub fn malformed_links(v: &Value) -> usize {
        match v.get("links") {
            Some(Value::Array(items)) => items.iter().filter(|i| link_of(i).is_none()).count(),
            _ => 0,
        }
    }
}

fn link_of(item: &Value) -> Option<Link> {
    let o = item.as_object()?;
    let name = |k: &str| match o.get(k) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    };
    Some(Link {
        rel: name("rel")?,
        to: name("to")?,
    })
}

/// Malformed links are dropped, not fatal: say so in `errors.log` next to the library.
fn log_malformed_links(dir: &Path, file: &Path, v: &Value) {
    let n = Rule::malformed_links(v);
    if n > 0 {
        let id = v.get("id").and_then(Value::as_str).unwrap_or("?");
        crate::hooks::log_error(
            dir,
            "malformed links dropped",
            &format!(
                "{}: {id}: {n} link(s) without a \"rel\" and \"to\"",
                pypath::display(file)
            ),
        );
    }
}

// ---------------------------------------------------------------- Library

#[derive(Clone, Debug)]
pub struct Library {
    pub path: PathBuf,
    pub version: i64,
    pub rules: Vec<Rule>,
    pub readonly: bool,
}

impl Library {
    pub fn empty(path: PathBuf) -> Library {
        Library {
            path,
            version: 0,
            rules: Vec::new(),
            readonly: false,
        }
    }

    /// The project library of `root`: `library.json`, then the node files under `memory/` sorted by id.
    /// A node file that does not hold one rule object is skipped and logged to `errors.log`.
    pub fn load(root: &Path) -> Result<Library> {
        let mut lib = Self::from_file(&root.join(TORSYN_DIR).join(LIBRARY_FILE))?;
        lib.load_nodes(&root.join(TORSYN_DIR));
        Ok(lib)
    }

    /// The node files, through the local cache (`memory.cache`): while every file keeps its name, size
    /// and modification time, the cached copy is used and no node file is opened.
    fn load_nodes(&mut self, state: &Path) {
        let folder = state.join(MEMORY_DIR);
        let Ok(entries) = fs::read_dir(&folder) else {
            return;
        };
        let mut listing: Vec<(String, u64, u64)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                continue;
            }
            let (size, time) = entry.metadata().map_or((0, 0), |m| {
                let t = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as u64);
                (m.len(), t)
            });
            listing.push((name, size, time));
        }
        listing.sort();
        let parsed = match node_cache::read(state, &listing) {
            Some(cached) => cached,
            None => {
                let parsed = listing
                    .iter()
                    .map(|(name, _, _)| {
                        let file = folder.join(name);
                        let node: std::result::Result<Value, String> =
                            match pytext::read_text(&file) {
                                Ok(t) => serde_json::from_str::<Value>(&t)
                                    .map_err(|e| Error::from(e).qualified()),
                                Err(e) => Err(Error::from(e).qualified()),
                            };
                        (name.clone(), node)
                    })
                    .collect();
                node_cache::write(state, &listing, &parsed);
                parsed
            }
        };
        let mut have: std::collections::HashSet<String> =
            self.rules.iter().map(|r| r.id.clone()).collect();
        let mut nodes = Vec::new();
        for (name, node) in parsed {
            let file = folder.join(&name);
            let rule = node.and_then(|v| {
                if v.is_object() {
                    log_malformed_links(state, &file, &v);
                    Rule::from_value(&v).map_err(|e| e.qualified())
                } else {
                    Err(Error::runtime("not a JSON object").qualified())
                }
            });
            match rule {
                Ok(mut r) if !r.id.is_empty() && have.insert(r.id.clone()) => {
                    r.home = Some(file);
                    nodes.push(r);
                }
                other => crate::hooks::log_error(
                    state,
                    "memory node skipped",
                    &format!(
                        "{}: {}",
                        pypath::display(&file),
                        match other {
                            Ok(_) => "missing or duplicate id".to_string(),
                            Err(e) => e,
                        }
                    ),
                ),
            }
        }
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        self.rules.extend(nodes);
    }

    pub fn from_file(path: &Path) -> Result<Library> {
        if !path.exists() {
            return Ok(Self::empty(path.to_path_buf()));
        }
        let text = pytext::read_text(path)?;
        let data: Value = serde_json::from_str(&text)?;
        let Some(obj) = data.as_object() else {
            return Err(Error::new(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'get'",
                    pyjson::type_name(&data)
                ),
            ));
        };
        let version = match obj.get("version") {
            Some(v) => pyjson::py_int(v)?,
            None => 0,
        };
        let rules = match obj.get("rules") {
            Some(v) => {
                let items = pyjson::py_list(v)?;
                let dir = path.parent().unwrap_or(Path::new("."));
                for item in &items {
                    log_malformed_links(dir, path, item);
                }
                items
                    .iter()
                    .map(Rule::from_value)
                    .collect::<Result<Vec<_>>>()?
            }
            None => Vec::new(),
        };
        Ok(Library {
            path: path.to_path_buf(),
            version,
            rules,
            readonly: false,
        })
    }

    pub fn personal() -> Result<Library> {
        let mut lib = Self::from_file(&home_dir().join(LIBRARY_FILE))?;
        for r in &mut lib.rules {
            r.scope = PERSONAL.into();
        }
        Ok(lib)
    }

    /// Everything an agent in `project` sees: the project's lessons, then your personal ones.
    /// Read-only: changes go to the library a rule lives in (`owner`).
    pub fn view(project: Option<&Path>) -> Result<Library> {
        let own = match project {
            Some(p) => Self::load(p)?,
            None => Self::empty(home_dir().join(LIBRARY_FILE)),
        };
        let mine = Self::personal()?;
        let seen: std::collections::HashSet<&str> =
            own.rules.iter().map(|r| r.id.as_str()).collect();
        let extra: Vec<Rule> = mine
            .rules
            .iter()
            .filter(|r| !seen.contains(r.id.as_str()))
            .cloned()
            .collect();
        let mut rules = own.rules.clone();
        rules.extend(extra);
        Ok(Library {
            path: own.path.clone(),
            version: own.version + mine.version,
            rules,
            readonly: true,
        })
    }

    /// The library (project first, then personal) that holds `rule_id`.
    pub fn owner(project: Option<&Path>, rule_id: &str) -> Result<Option<Library>> {
        if let Some(p) = project {
            let lib = Self::load(p)?;
            if lib.get(rule_id).is_some() {
                return Ok(Some(lib));
            }
        }
        let lib = Self::personal()?;
        Ok(if lib.get(rule_id).is_some() {
            Some(lib)
        } else {
            None
        })
    }

    /// The `library.json` document: only the rules without a node file.
    pub fn to_value(&self) -> Value {
        pyjson::obj([
            ("torsyn", Value::from(1)),
            ("version", Value::from(self.version)),
            (
                "rules",
                Value::Array(
                    self.rules
                        .iter()
                        .filter(|r| r.home.is_none())
                        .map(Rule::to_value)
                        .collect(),
                ),
            ),
        ])
    }

    /// True when `library.json` already holds exactly these rules (then a node-only change leaves it alone).
    fn file_has_same_rules(&self) -> bool {
        let Ok(text) = pytext::read_text(&self.path) else {
            return false;
        };
        let Ok(old) = serde_json::from_str::<Value>(&text) else {
            return false;
        };
        old.get("rules") == self.to_value().get("rules")
    }

    /// Write the node files whose text changed (committed files change only with the memory); never
    /// `library.json`.
    pub fn save_nodes(&self) -> Result<()> {
        if self.readonly {
            return Err(Error::runtime(
                "a combined view cannot be saved; save the library the rule lives in",
            ));
        }
        for r in &self.rules {
            let Some(file) = &r.home else { continue };
            let text = pyjson::dumps_opts(&r.to_value(), Some(2), false, false) + "\n";
            if pytext::read_text(file).is_ok_and(|old| old == text) {
                continue;
            }
            let folder = file.parent().unwrap_or(Path::new("."));
            fs::create_dir_all(folder)?;
            atomic_write(folder, ".node.", ".tmp", file, text.as_bytes())?;
        }
        Ok(())
    }

    pub fn save(&mut self) -> Result<()> {
        self.save_nodes()?;
        let dir = self
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dir)?;
        // a save that only touched nodes leaves library.json (and its version) alone
        if self.rules.iter().any(|r| r.home.is_some()) && self.file_has_same_rules() {
            return Ok(());
        }
        self.version += 1;
        let text = pyjson::dumps_opts(&self.to_value(), Some(2), false, false) + "\n";
        // atomic write so a hook never reads a half-written file
        atomic_write(&dir, ".library.", ".tmp", &self.path, text.as_bytes())
    }

    // ---------- queries
    pub fn get(&self, rule_id: &str) -> Option<&Rule> {
        self.rules.iter().find(|r| r.id == rule_id)
    }

    pub fn get_mut(&mut self, rule_id: &str) -> Option<&mut Rule> {
        self.rules.iter_mut().find(|r| r.id == rule_id)
    }

    pub fn live(&self) -> Vec<&Rule> {
        self.rules.iter().filter(|r| r.live()).collect()
    }

    pub fn enforced(&self) -> Vec<&Rule> {
        self.rules.iter().filter(|r| r.enforced()).collect()
    }

    /// The versions this rule replaced, oldest first (each one's superseded_by points to the next).
    pub fn history(&self, rule_id: &str) -> Vec<&Rule> {
        let mut chain: Vec<&Rule> = Vec::new();
        let mut cur = rule_id.to_string();
        let mut seen = vec![rule_id.to_string()];
        loop {
            let prev = self.rules.iter().find(|r| {
                r.superseded_by.as_deref() == Some(cur.as_str()) && !seen.contains(&r.id)
            });
            match prev {
                None => {
                    chain.reverse();
                    return chain;
                }
                Some(p) => {
                    chain.push(p);
                    seen.push(p.id.clone());
                    cur = p.id.clone();
                }
            }
        }
    }

    pub fn retire(
        &mut self,
        rule_id: &str,
        reason: &str,
        replaced_by: Option<&str>,
    ) -> Result<&Rule> {
        let ts = now_iso();
        let rule = self.get_mut(rule_id).ok_or_else(|| Error::key(rule_id))?;
        rule.status = if replaced_by.is_some() {
            SUPERSEDED
        } else {
            INACTIVE
        }
        .into();
        rule.invalid_at = Some(ts.clone());
        rule.superseded_by = replaced_by.map(str::to_string);
        if !reason.is_empty() {
            rule.tags
                .push(pytext::take(&format!("retired: {reason}"), 200).to_string());
        }
        rule.updated_at = ts;
        Ok(rule)
    }

    // ---------- mutations (TellOnce-style resolution ops)
    pub fn add(&mut self, rule: Rule) -> &Rule {
        self.rules.push(rule);
        &self.rules[self.rules.len() - 1]
    }

    pub fn supersede(&mut self, old_id: &str, new_rule: Rule) -> Result<&Rule> {
        let ts = now_iso();
        let new_id = new_rule.id.clone();
        let old = self.get_mut(old_id).ok_or_else(|| Error::key(old_id))?;
        old.status = SUPERSEDED.into();
        old.invalid_at = Some(ts.clone());
        old.superseded_by = Some(new_id);
        old.updated_at = ts;
        self.rules.push(new_rule);
        Ok(&self.rules[self.rules.len() - 1])
    }

    /// `revise(rule_id, **changes)`: apply `change` and stamp updated_at.
    pub fn revise(&mut self, rule_id: &str, change: impl FnOnce(&mut Rule)) -> Result<&Rule> {
        let rule = self.get_mut(rule_id).ok_or_else(|| Error::key(rule_id))?;
        change(rule);
        rule.updated_at = now_iso();
        Ok(rule)
    }

    pub fn set_status(&mut self, rule_id: &str, status: &str) -> Result<&Rule> {
        let status = status.to_string();
        self.revise(rule_id, |r| r.status = status)
    }

    pub fn extend(&mut self, rules: impl IntoIterator<Item = Rule>) {
        self.rules.extend(rules);
    }
}

/// The local cache of the node files, keyed by the memory folder's listing (name, size, modification
/// time of every `*.json`). It is written only where `.torsyn/.gitignore` already ignores it.
mod node_cache {
    use std::path::Path;

    use serde_json::{json, Value};

    pub const FILE: &str = "memory.cache";

    /// Per file: its name and its JSON, or why it could not be read.
    pub type Parsed = Vec<(String, std::result::Result<Value, String>)>;

    fn key(listing: &[(String, u64, u64)]) -> Value {
        listing.iter().map(|(n, s, t)| json!([n, s, t])).collect()
    }

    pub fn read(state: &Path, listing: &[(String, u64, u64)]) -> Option<Parsed> {
        let bytes = std::fs::read(state.join(FILE)).ok()?;
        let mut v: Value = serde_json::from_slice(&bytes).ok()?;
        if v.get("files")? != &key(listing) {
            return None;
        }
        let Value::Array(nodes) = v.get_mut("nodes")?.take() else {
            return None;
        };
        nodes
            .into_iter()
            .map(|mut n| {
                let name = n.get("name")?.as_str()?.to_string();
                Some(match n.get_mut("node") {
                    Some(node) => (name, Ok(node.take())),
                    None => (name, Err(n.get("error")?.as_str()?.to_string())),
                })
            })
            .collect()
    }

    pub fn write(state: &Path, listing: &[(String, u64, u64)], parsed: &Parsed) {
        let ignored = crate::pytext::read_text(&state.join(".gitignore"))
            .is_ok_and(|t| t.lines().any(|l| l.trim() == FILE));
        if !ignored {
            return;
        }
        let nodes: Vec<Value> = parsed
            .iter()
            .map(|(name, node)| match node {
                Ok(v) => json!({"name": name, "node": v}),
                Err(e) => json!({"name": name, "error": e}),
            })
            .collect();
        let doc = json!({"torsyn_cache": 1, "files": key(listing), "nodes": nodes});
        let Ok(text) = serde_json::to_string(&doc) else {
            return;
        };
        let _ = super::atomic_write(
            state,
            ".memory.",
            ".tmp",
            &state.join(FILE),
            text.as_bytes(),
        );
    }
}

/// Write `bytes` to a temp file next to `target`, then rename it over `target` (retrying briefly when
/// another process holds the target on Windows). The temp file never survives a failure.
pub fn atomic_write(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    target: &Path,
    bytes: &[u8],
) -> Result<()> {
    use std::io::Write;
    let tmp = loop {
        let cand = dir.join(format!("{prefix}{:08x}{suffix}", random_u32()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(mut f) => {
                let res = f.write_all(bytes).and_then(|_| f.flush());
                drop(f);
                if let Err(e) = res {
                    let _ = fs::remove_file(&cand);
                    return Err(e.into());
                }
                break cand;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let mut last = None;
    for attempt in 0..20 {
        match fs::rename(&tmp, target) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(2 + attempt * 3));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(last
        .map(Error::from)
        .unwrap_or_else(|| Error::runtime("rename failed")))
}

/// Checks a memory before it is written: `view` is every memory the rule may link to.
/// Returns a specific message for the first problem found.
pub fn validate_memory(view: &Library, rule: &Rule) -> std::result::Result<(), String> {
    match (rule.kind.as_str(), rule.outcome.as_deref()) {
        ("attempt", None) => {
            return Err(format!(
                "{}: an attempt needs an outcome ({}).",
                rule.id,
                OUTCOMES.join(", ")
            ))
        }
        (_, Some(o)) if !OUTCOMES.contains(&o) => {
            return Err(format!(
                "{}: unknown outcome {o:?}; use {}.",
                rule.id,
                OUTCOMES.join(", ")
            ))
        }
        _ => {}
    }
    if rule.kind == "concept" && rule.trigger_list("paths").is_empty() {
        return Err(format!(
            "{}: a concept needs at least one path glob in triggers.paths.",
            rule.id
        ));
    }
    for l in &rule.links {
        if !RELATIONS.contains(&l.rel.as_str()) {
            return Err(format!(
                "{}: unknown relation {:?}; use {}.",
                rule.id,
                l.rel,
                RELATIONS.join(", ")
            ));
        }
        if l.to == rule.id {
            return Err(format!("{}: a memory cannot link to itself.", rule.id));
        }
        let Some(target) = view.get(&l.to) else {
            return Err(format!("{}: link target {} is unknown.", rule.id, l.to));
        };
        if !target.live() {
            return Err(format!(
                "{}: link target {} is not live (superseded, retired or expired).",
                rule.id, l.to
            ));
        }
        if rule.scope == "personal" && target.scope != "personal" {
            return Err(format!(
                "{}: a personal memory cannot link to {}, a project memory.",
                rule.id, l.to
            ));
        }
    }
    Ok(())
}
