//! The crew: playbooks for each kind of work and personas that review it, sized to the task.
//!
//! The agent sizes every request (0 answer, 1 change, 2 feature, 3 high stakes) and works at that size.
//! Nothing is loaded up front except a short card; a playbook or persona brief is fetched only when the
//! agent needs it (`torsyn_playbook`). Personas run as subagents where the tool has them (`torsyn setup`
//! installs `torsyn-<name>` agents for Claude Code and Codex); elsewhere the agent takes each role in turn.
//!
//! Built-in texts live in `crew/` and are compiled in. A team can add or replace one by putting a file
//! with the same name in `<repo>/.torsyn/playbooks/` (or `personas/`); a person in `~/.torsyn/...`.
//! Project beats personal beats built-in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::library::{home_dir, TORSYN_DIR};

pub const PLAYBOOKS: &[(&str, &str)] = &[
    ("think", include_str!("../crew/playbooks/think.md")),
    ("plan", include_str!("../crew/playbooks/plan.md")),
    ("build", include_str!("../crew/playbooks/build.md")),
    ("ui", include_str!("../crew/playbooks/ui.md")),
    ("react", include_str!("../crew/playbooks/react.md")),
    ("backend", include_str!("../crew/playbooks/backend.md")),
    ("debug", include_str!("../crew/playbooks/debug.md")),
    ("research", include_str!("../crew/playbooks/research.md")),
    ("tests", include_str!("../crew/playbooks/tests.md")),
    ("review", include_str!("../crew/playbooks/review.md")),
    ("qa", include_str!("../crew/playbooks/qa.md")),
    ("ship", include_str!("../crew/playbooks/ship.md")),
    ("docs", include_str!("../crew/playbooks/docs.md")),
    ("lean", include_str!("../crew/playbooks/lean.md")),
];

pub const PERSONAS: &[(&str, &str)] = &[
    ("skeptic", include_str!("../crew/personas/skeptic.md")),
    ("architect", include_str!("../crew/personas/architect.md")),
    (
        "correctness",
        include_str!("../crew/personas/correctness.md"),
    ),
    ("security", include_str!("../crew/personas/security.md")),
    (
        "performance",
        include_str!("../crew/personas/performance.md"),
    ),
    ("maintainer", include_str!("../crew/personas/maintainer.md")),
    ("design", include_str!("../crew/personas/design.md")),
    ("qa", include_str!("../crew/personas/qa.md")),
    ("researcher", include_str!("../crew/personas/researcher.md")),
    ("librarian", include_str!("../crew/personas/librarian.md")),
];

/// How every reviewer persona works and reports (appended to personas with `reports: findings`).
pub const FINDINGS: &str = include_str!("../crew/personas/_findings.md");

/// Marks the subagent files `torsyn setup` writes, so `--remove` deletes exactly those.
pub const MANAGED: &str = "managed by torsyn setup; `torsyn setup --remove` deletes this file";

/// The prefix of every installed persona subagent.
pub const AGENT_PREFIX: &str = "torsyn-";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Playbook,
    Persona,
}

impl Kind {
    fn dir(self) -> &'static str {
        match self {
            Kind::Playbook => "playbooks",
            Kind::Persona => "personas",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Doc {
    pub name: String,
    pub kind: Kind,
    pub title: String,
    pub when: String,
    pub personas: Vec<String>,
    pub description: String,
    /// Subagent tool list; None = inherit every tool.
    pub tools: Option<String>,
    /// Subagent model; None = the session's own.
    pub model: Option<String>,
    pub reports: String,
    pub body: String,
    /// "built-in", "personal" or "project".
    pub source: &'static str,
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
}

/// Front matter (`key: value` lines between `---` fences) and the body.
pub fn parse(name: &str, kind: Kind, text: &str, source: &'static str) -> Doc {
    let text = text.replace("\r\n", "\n");
    let mut meta: BTreeMap<String, String> = BTreeMap::new();
    let mut body = text.as_str();
    if let Some(rest) = text.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            for line in rest[..end].lines() {
                if let Some((k, v)) = line.split_once(':') {
                    meta.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
            body = rest[end + 4..].trim_start_matches(['-', '\n']);
        }
    }
    let list = |k: &str| -> Vec<String> {
        meta.get(k)
            .map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let tools = meta
        .get("tools")
        .filter(|t| !t.is_empty() && t.as_str() != "inherit")
        .cloned();
    Doc {
        name: name.to_string(),
        kind,
        title: meta
            .get("title")
            .cloned()
            .unwrap_or_else(|| name.to_string()),
        when: meta.get("when").cloned().unwrap_or_default(),
        personas: list("personas"),
        description: meta.get("description").cloned().unwrap_or_default(),
        tools,
        model: meta.get("model").filter(|m| !m.is_empty()).cloned(),
        reports: meta.get("reports").cloned().unwrap_or_default(),
        body: body.trim().to_string(),
        source,
    }
}

fn custom_dirs(kind: Kind, project: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut dirs = vec![(home_dir().join(kind.dir()), "personal")];
    if let Some(p) = project {
        dirs.push((p.join(TORSYN_DIR).join(kind.dir()), "project"));
    }
    dirs
}

/// Every playbook or persona the agent can use here: built-in, then personal, then project overrides.
pub fn load(kind: Kind, project: Option<&Path>) -> BTreeMap<String, Doc> {
    let builtin = match kind {
        Kind::Playbook => PLAYBOOKS,
        Kind::Persona => PERSONAS,
    };
    let mut docs: BTreeMap<String, Doc> = builtin
        .iter()
        .map(|(n, t)| (n.to_string(), parse(n, kind, t, "built-in")))
        .collect();
    for (dir, source) in custom_dirs(kind, project) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            let Some(stem) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if path.extension().and_then(|e| e.to_str()) != Some("md") || !valid_name(&stem) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                docs.insert(stem.clone(), parse(&stem, kind, &text, source));
            }
        }
    }
    docs
}

/// Built-in order first (the order of the lifecycle), then custom names alphabetically.
fn ordered_names(kind: Kind, docs: &BTreeMap<String, Doc>) -> Vec<String> {
    let builtin = match kind {
        Kind::Playbook => PLAYBOOKS,
        Kind::Persona => PERSONAS,
    };
    let mut names: Vec<String> = builtin.iter().map(|(n, _)| n.to_string()).collect();
    names.extend(
        docs.keys()
            .filter(|k| !names.contains(k))
            .cloned()
            .collect::<Vec<_>>(),
    );
    names
}

/// The short card shown at session start: how to size work and what exists. ~1.5k characters.
pub fn card(project: Option<&Path>) -> String {
    let playbooks = load(Kind::Playbook, project);
    let names = ordered_names(Kind::Playbook, &playbooks).join(", ");
    format!(
        "Torsyn crew: before you start, size the request and work at that size. You judge; the user saying \
\"quick\" or \"full crew\" overrides. Name the size in a few words (\"Size 2: plan, build, review\").\n\
0 Answer: questions, explanations, tiny or cosmetic edits. No playbook.\n\
1 Change: an ordinary change in one area. Follow the matching playbook; check your diff against it.\n\
2 Feature: new behaviour across files, or work that will ship. plan, build, review (one reviewer), qa if it runs.\n\
3 High stakes: auth, permissions, money, personal data, migrations, deleting data, concurrency, deploys, public \
APIs. think, plan (architect and skeptic), build, review (full panel at once), qa, ship.\n\
Playbooks (torsyn_playbook with a name): {names}.\n\
Personas run as torsyn-<name> subagents where your tool has them (start a panel's reviewers in parallel); \
otherwise take each role in its own pass (torsyn_playbook with the persona's name).\n\
Try before calling anything impossible (research playbook). Always lean: search before reading, read only what you need, answer first. torsyn_search before rediscovering \
a fact; record facts the next session will need."
    )
}

/// `torsyn_playbook` with no name: the card plus one line per playbook and persona.
pub fn menu(project: Option<&Path>) -> String {
    let mut out = vec![card(project), String::new(), "Playbooks:".to_string()];
    let playbooks = load(Kind::Playbook, project);
    for n in ordered_names(Kind::Playbook, &playbooks) {
        if let Some(d) = playbooks.get(&n) {
            out.push(format!("- {}: {}{}", d.name, d.when, tag(d)));
        }
    }
    out.push("Personas:".to_string());
    let personas = load(Kind::Persona, project);
    for n in ordered_names(Kind::Persona, &personas) {
        if let Some(d) = personas.get(&n) {
            out.push(format!("- {}: {}{}", d.name, d.title, tag(d)));
        }
    }
    out.join("\n")
}

fn tag(d: &Doc) -> String {
    if d.source == "built-in" {
        String::new()
    } else {
        format!(" ({})", d.source)
    }
}

/// The full text of one playbook or persona brief, ready for the agent. None if there is no such name.
pub fn text(name: &str, project: Option<&Path>) -> Option<String> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(d) = load(Kind::Playbook, project).remove(&name) {
        let mut out = format!("{}\n\nWhen: {}", d.body, d.when);
        if !d.personas.is_empty() {
            let agents: Vec<String> = d
                .personas
                .iter()
                .map(|p| format!("{AGENT_PREFIX}{p}"))
                .collect();
            out.push_str(&format!(
                "\nPersonas: {}. Run them as subagents where your tool has them (in parallel for a panel), with \
the same brief each; otherwise call torsyn_playbook with each persona's name and do one pass per role.",
                agents.join(", ")
            ));
        }
        return Some(out);
    }
    load(Kind::Persona, project)
        .remove(&name)
        .map(|d| persona_prompt(&d))
}

/// A persona's full instructions (its brief plus the shared reviewer rules where it reports findings).
pub fn persona_prompt(d: &Doc) -> String {
    if d.reports == "findings" {
        format!("{}\n\n{}", d.body, FINDINGS.trim())
    } else {
        d.body.clone()
    }
}

/// The Claude Code subagent file for a persona (`~/.claude/agents/torsyn-<name>.md`).
pub fn claude_agent(d: &Doc) -> String {
    let mut fm = vec![
        "---".to_string(),
        format!("name: {AGENT_PREFIX}{}", d.name),
        format!("description: {}", one_line(&d.description)),
    ];
    if let Some(t) = &d.tools {
        fm.push(format!("tools: {t}"));
    }
    if let Some(m) = &d.model {
        fm.push(format!("model: {}", one_line(m)));
    }
    fm.push("---".to_string());
    format!(
        "{}\n<!-- {MANAGED} -->\n{}\n",
        fm.join("\n"),
        persona_prompt(d)
    )
}

/// The Codex custom agent file for a persona (`~/.codex/agents/torsyn-<name>.toml`).
pub fn codex_agent(d: &Doc) -> String {
    let model = d
        .model
        .as_ref()
        .map(|m| format!("model = {}\n", toml_basic(&one_line(m))))
        .unwrap_or_default();
    format!(
        "# {MANAGED}\nname = {}\ndescription = {}\n{model}developer_instructions = {}\n",
        toml_basic(&format!("{AGENT_PREFIX}{}", d.name)),
        toml_basic(&one_line(&d.description)),
        toml_multiline(&persona_prompt(d))
    )
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn toml_basic(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_multiline(s: &str) -> String {
    if !s.contains("'''") {
        return format!("'''\n{s}\n'''");
    }
    let escaped = s.replace('\\', "\\\\").replace("\"\"\"", "\\\"\\\"\\\"");
    format!("\"\"\"\n{escaped}\n\"\"\"")
}

/// Whether a file in an agents folder is one `torsyn setup` wrote.
pub fn is_managed(path: &Path) -> bool {
    let name_ok = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with(AGENT_PREFIX));
    name_ok
        && std::fs::read_to_string(path)
            .map(|t| t.contains(MANAGED))
            .unwrap_or(false)
}

/// The personas to install as subagents: built-in plus the user's personal ones (project personas stay
/// in their repo and are reached through torsyn_playbook).
pub fn installable_personas() -> Vec<Doc> {
    let docs = load(Kind::Persona, None);
    ordered_names(Kind::Persona, &docs)
        .into_iter()
        .filter_map(|n| docs.get(&n).cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_parse_with_titles_and_when() {
        for (n, t) in PLAYBOOKS {
            let d = parse(n, Kind::Playbook, t, "built-in");
            assert!(!d.when.is_empty() && !d.body.starts_with("---"), "{n}");
            for p in &d.personas {
                assert!(
                    PERSONAS.iter().any(|(q, _)| q == p),
                    "{n} names unknown persona {p}"
                );
            }
        }
        for (n, t) in PERSONAS {
            let d = parse(n, Kind::Persona, t, "built-in");
            assert!(!d.description.is_empty() && !d.body.is_empty(), "{n}");
        }
    }

    #[test]
    fn card_fits_the_session_budget() {
        let c = card(None);
        assert!(c.len() < 1800, "{}", c.len());
        assert!(c.contains("review") && c.contains("3 High stakes"));
    }

    #[test]
    fn codex_toml_escapes() {
        let d = parse(
            "x",
            Kind::Persona,
            "---\ndescription: say \"hi\"\n---\nbody with ''' inside and \\ slash",
            "built-in",
        );
        let t = codex_agent(&d);
        assert!(t.contains("description = \"say \\\"hi\\\"\""));
        assert!(t.contains("\"\"\"\nbody with ''' inside and \\\\ slash\n\"\"\""));
    }

    #[test]
    fn names_are_checked() {
        assert!(
            valid_name("react-native")
                && !valid_name("../x")
                && !valid_name("A")
                && !valid_name("")
        );
    }
}
