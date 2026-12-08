//! Port of tests/test_mcp.py and tests/test_propose.py: the MCP server the chat agent drives (protocol,
//! tools, a real stdio round trip) and `torsyn propose`, the CLI fallback with the same validation.

#[path = "support/mod.rs"]
mod support;

use std::path::Path;

use serde_json::{json, Value};
use support::*;
use torsyn::library::{Library, ACTIVE, GUIDANCE, INACTIVE, SUPERSEDED};
use torsyn::mcp::{Server, TOOLS};

fn good() -> Value {
    json!({
        "decision": "add",
        "reason": "user said never npm",
        "rules": [{
            "requirement": "Use pnpm, never npm install.",
            "kind": "rule",
            "importance": 0.5,
            "check": {
                "tools": ["Bash"],
                "match": [{"field": "command", "regex": r"\bnpm\s+(i|install|add)\b"}],
                "message": "Use pnpm add / pnpm install.",
            },
            "cases": [
                {"tool": "Bash", "command": "npm install dayjs", "expect": "violate"},
                {"tool": "Bash", "command": "cd web && npm i", "expect": "violate"},
                {"tool": "Bash", "command": "pnpm add dayjs", "expect": "comply"},
                {"tool": "Bash", "command": "npm run build", "expect": "comply"},
                {"tool": "Write", "file_path": "README.md", "content": "npm install", "expect": "na"},
            ],
        }],
    })
}

fn with(mut base: Value, extra: Value) -> Value {
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

fn call(s: &Server, name: &str, args: Value) -> (String, bool) {
    let out = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}}))
        .unwrap();
    let res = &out["result"];
    (
        res["content"][0]["text"].as_str().unwrap().to_string(),
        res["isError"].as_bool().unwrap(),
    )
}

fn deny_hook(project: &Path, command: &str) -> Value {
    let payload =
        json!({"cwd": s(project), "tool_name": "Bash", "tool_input": {"command": command}});
    run_hook("pre-tool-use", &payload).unwrap()
}

fn propose(project: &Path, payload: &Value, extra: &[&str]) -> (i32, String, String) {
    let root = s(project);
    let mut args = vec!["--root", root.as_str(), "propose"];
    args.extend_from_slice(extra);
    run_bin(&args, &payload.to_string(), None)
}

// ---------------------------------------------------------------- MCP (test_mcp.py)

#[test]
fn handshake_and_tool_list() {
    let e = env();
    let s = Server::new(Some(e.project()));
    let init = s
        .handle(&json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                        "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t"}}}))
        .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("torsyn_record"));
    assert!(s
        .handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());
    let list = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        .unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "torsyn_record",
            "torsyn_list",
            "torsyn_search",
            "torsyn_show",
            "torsyn_retire",
            "torsyn_playbook",
            "torsyn_output",
            "torsyn_digest"
        ]
    );
    assert_eq!(
        s.handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}))
            .unwrap()["result"],
        json!({})
    );
    let unknown = s
        .handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "nope"}))
        .unwrap();
    assert_eq!(unknown["error"]["code"], -32601);
    // an old client gets a version we support
    let old = s
        .handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}))
        .unwrap();
    assert_eq!(old["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn every_tool_schema_is_valid_json_schema_shape() {
    for t in TOOLS {
        let spec = (t.spec)();
        assert_eq!(spec["name"], t.name);
        assert!(
            spec["inputSchema"]["type"] == "object"
                && !spec["description"].as_str().unwrap().is_empty()
        );
        serde_json::to_string(&spec).unwrap(); // serializable
    }
}

#[test]
fn record_saves_and_enforces() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let (text, err) = call(
        &s,
        "torsyn_record",
        with(
            good(),
            json!({"correction": "no, never npm install, we use pnpm"}),
        ),
    );
    assert!(
        !err && text.starts_with("SAVED to the project library") && text.contains("5 cases passed"),
        "{text}"
    );
    let lib = Library::load(&project).unwrap();
    assert_eq!(lib.rules.len(), 1);
    let rule = &lib.rules[0];
    assert!(
        rule.status == ACTIVE
            && rule.source["quote"]
                .as_str()
                .unwrap()
                .starts_with("no, never npm")
    );
    let out = deny_hook(&project, "npm i left-pad");
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(out["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .contains("torsyn_retire"));
}

#[test]
fn record_failure_explains_and_saves_nothing() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let mut bad = good();
    bad["rules"][0]["check"]["match"][0]["regex"] = json!("npm install");
    let (text, err) = call(&s, "torsyn_record", bad);
    assert!(err && text.contains("NOT SAVED") && text.contains("cd web && npm i"));
    assert!(Library::load(&project).unwrap().rules.is_empty());
}

#[test]
fn record_forgives_shapes_and_rejects_nonsense() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    // a single rule object instead of a list, single-escaped \b decoded as backspace
    let mut one = good()["rules"][0].clone();
    let bs = char::from(8u8);
    one["check"]["match"][0]["regex"] = json!(format!(r"{bs}npm\s+(i|install|add){bs}"));
    let (text, err) = call(&s, "torsyn_record", json!({"rules": one}));
    assert!(!err, "{text}");
    let lib = Library::load(&project).unwrap();
    assert_eq!(
        lib.rules[0].check.as_ref().unwrap()["match"][0]["regex"],
        r"\bnpm\s+(i|install|add)\b"
    );
    let cases = [
        (json!({}), "no rules"),
        (
            json!({"rules": [{"kind": "rule"}]}),
            "needs a \"requirement\"",
        ),
        (
            json!({"rules": [{"requirement": "x", "importance": "high"}]}),
            "importance",
        ),
        (
            json!({"rules": [{"requirement": "x"}], "decision": "maybe"}),
            "decision",
        ),
        (
            json!({"rules": [{"requirement": "x"}], "decision": "supersede"}),
            "target_rule_id",
        ),
        (
            json!({"rules": [{"requirement": "x"}], "decision": "supersede", "target_rule_id": "zz"}),
            "no live rule",
        ),
        (
            json!({"rules": [{"requirement": "x", "kind": "fact", "check": {"tools": ["Bash"], "match": []}}]}),
            "facts are memory only",
        ),
    ];
    for (args, msg) in cases {
        let (text, err) = call(&s, "torsyn_record", args.clone());
        assert!(
            err && text.contains("NOT SAVED") && text.contains(msg),
            "{args} -> {text}"
        );
    }
    let (_, err) = call(&s, "torsyn_record", json!("not an object"));
    assert!(err);
}

#[test]
fn record_memory_only_with_triggers_then_supersede_and_retire() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Never edit an applied migration; add a new one",
                          "triggers": {"paths": "migrations/**"}, "check": {}}]}),
    );
    assert!(!err && text.contains("memory only"), "{text}");
    assert!(
        text.contains("shown right before tool calls on: files migrations/**"),
        "{text}"
    );
    let lib = Library::load(&project).unwrap();
    assert_eq!(lib.rules.len(), 1);
    let rule = lib.rules[0].clone();
    assert!(rule.triggers == json!({"paths": ["migrations/**"]}) && rule.check.is_none());
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"decision": "supersede", "target_rule_id": rule.id,
               "rules": [{"requirement": "Applied migrations are frozen: add a new one"}]}),
    );
    assert!(
        !err && text.contains(&format!("replaced {}", rule.id)),
        "{text}"
    );
    let lib = Library::load(&project).unwrap();
    assert_eq!(lib.get(&rule.id).unwrap().status, SUPERSEDED);
    let new_id = lib.live()[0].id.clone();
    let (_, err) = call(
        &s,
        "torsyn_retire",
        json!({"id": new_id, "reason": "user: we squash migrations now"}),
    );
    assert!(
        !err && Library::load(&project)
            .unwrap()
            .get(&new_id)
            .unwrap()
            .status
            == INACTIVE
    );
    let (text, err) = call(&s, "torsyn_retire", json!({"id": new_id}));
    assert!(err && text.contains("no live rule"));
}

#[test]
fn record_takes_attempts_with_outcome_and_links_and_validates_them() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let kinds = TOOLS.iter().find(|t| t.name == "torsyn_record").unwrap();
    let schema = (kinds.spec)()["inputSchema"]["properties"]["rules"]["items"].clone();
    assert!(schema["properties"]["kind"]["enum"]
        .as_array()
        .unwrap()
        .contains(&json!("attempt")));
    assert!(
        schema["properties"]["outcome"].is_object() && schema["properties"]["links"].is_object()
    );
    // refused, nothing saved: an attempt without an outcome, a link to an unknown memory
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Retry the webhook with a fixed delay", "kind": "attempt"}]}),
    );
    assert!(err && text.contains("needs an outcome"), "{text}");
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Retry the webhook with a fixed delay", "kind": "attempt",
                          "outcome": "failed", "links": [{"rel": "see_also", "to": "r_nothere"}]}]}),
    );
    assert!(err && text.contains("r_nothere is unknown"), "{text}");
    assert!(Library::load(&project).unwrap().rules.is_empty());
    // saved with its outcome and links
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Webhook handlers must be idempotent",
                          "triggers": {"paths": ["src/pay/**"]}}]}),
    );
    assert!(!err, "{text}");
    let lesson = Library::load(&project).unwrap().rules[0].id.clone();
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Retry the webhook with a fixed delay", "kind": "attempt",
                          "outcome": "failed", "rationale": "duplicates kept coming",
                          "triggers": {"paths": ["src/pay/**"]},
                          "links": [{"rel": "see_also", "to": lesson}]}]}),
    );
    assert!(!err, "{text}");
    let lib = Library::load(&project).unwrap();
    let a = lib.rules.iter().find(|r| r.kind == "attempt").unwrap();
    assert_eq!(a.outcome.as_deref(), Some("failed"));
    assert_eq!(a.links.len(), 1);
    assert_eq!(a.links[0].to, lesson);
    // shown just in time on the next edit of a file it names
    let file = s_path(&project.join("src").join("pay").join("hook.rs"));
    let out = run_hook(
        "pre-tool-use",
        &json!({"cwd": s_path(&project), "session_id": "s9", "tool_name": "Edit",
                "tool_input": {"file_path": file, "old_string": "a", "new_string": "b"}}),
    )
    .unwrap();
    let c = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        c.contains(
            "tried Retry the webhook with a fixed delay: failed because duplicates kept coming"
        ),
        "{c}"
    );
}

fn s_path(p: &Path) -> String {
    support::s(p)
}

#[test]
fn dry_run_and_duplicates() {
    let e = env();
    let project = e.project();
    let s = Server::new(Some(project.clone()));
    let (text, err) = call(&s, "torsyn_record", with(good(), json!({"dry_run": true})));
    assert!(
        !err && text.contains("DRY RUN OK") && Library::load(&project).unwrap().rules.is_empty()
    );
    assert!(!call(&s, "torsyn_record", good()).1);
    let (text, err) = call(&s, "torsyn_record", good());
    assert!(err && text.contains("already says exactly this"));
}

#[test]
fn search_list_show() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut mig = rule("r_mig", "Run alembic for schema changes");
    mig.keywords = vec!["database migration".into()];
    let mut ui = rule("r_ui", "Components use Tailwind classes");
    ui.importance = torsyn::pyjson::float_value(0.9);
    lib.add(mig);
    lib.add(ui);
    lib.save().unwrap();
    let s = Server::new(Some(project));
    let (text, err) = call(
        &s,
        "torsyn_search",
        json!({"query": "database schema migration"}),
    );
    assert!(!err && text.starts_with("- r_mig (lesson)"));
    let (text, err) = call(&s, "torsyn_search", json!({"query": "kubernetes"}));
    assert!(!err && text.contains("No lesson"));
    assert!(call(&s, "torsyn_search", json!({"query": " "})).1);
    let (text, _) = call(&s, "torsyn_list", json!({}));
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[1] == "This project's rules:" && lines[2].starts_with("- r_ui"));
    assert!(text.contains("trust the repo"));
    let (text, err) = call(&s, "torsyn_show", json!({"id": "r_mig"}));
    let shown: Value = serde_json::from_str(&text).unwrap();
    assert!(
        !err && shown["requirement"]
            .as_str()
            .unwrap()
            .starts_with("Run alembic")
    );
    assert!(call(&s, "torsyn_show", json!({"id": "nope"})).1);
}

#[test]
fn search_reports_hidden_count() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut strong = rule(
        "r_cache",
        "Docker compose builds use the shared cache volume",
    );
    strong.keywords = vec!["docker compose".into(), "build cache".into()];
    lib.add(strong);
    lib.add(rule(
        "r_root",
        "Containers in production run as a non-root user, docker or not, on servers and laptops alike",
    ));
    lib.add(rule("r_ui", "Components use Tailwind classes"));
    lib.save().unwrap();
    let s = Server::new(Some(project));
    let (text, err) = call(
        &s,
        "torsyn_search",
        json!({"query": "docker compose build cache"}),
    );
    assert!(!err && text.starts_with("- r_cache"), "{text}");
    assert!(!text.contains("r_root"), "{text}");
    assert!(
        text.ends_with("1 weaker match hidden; pass all=true"),
        "{text}"
    );
    let (text, err) = call(
        &s,
        "torsyn_search",
        json!({"query": "docker compose build cache", "all": true}),
    );
    assert!(
        !err && text.contains("r_cache") && text.contains("r_root"),
        "{text}"
    );
    assert!(!text.contains("hidden"), "{text}");
}

/// Lines that are memories (not the hidden note) and the hidden count, from torsyn_search output.
fn shown_and_hidden(text: &str) -> (usize, usize) {
    let shown = text.lines().filter(|l| l.starts_with("- ")).count();
    let hidden = text
        .lines()
        .find(|l| l.contains("hidden; pass all=true"))
        .map(|l| l.split(' ').next().unwrap().parse().unwrap())
        .unwrap_or(0);
    (shown, hidden)
}

#[test]
fn hidden_counts_only_the_gate_and_all_lifts_k() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    // twelve equally strong matches and three weak ones
    let topics = [
        "api",
        "billing",
        "search",
        "auth",
        "mailer",
        "worker",
        "reports",
        "uploads",
        "metrics",
        "gateway",
        "scheduler",
        "frontend",
    ];
    for (i, topic) in topics.iter().enumerate() {
        let mut r = rule(
            &format!("r_dock{i:02}"),
            &format!("Docker compose cache for the {topic} service build"),
        );
        r.keywords = vec!["docker compose".into()];
        lib.add(r);
    }
    for (i, place) in ["Lisbon", "Osaka", "Denver"].iter().enumerate() {
        lib.add(rule(
            &format!("r_weak{i}"),
            &format!("Servers and laptops in the {place} office also run docker sometimes, among many other things"),
        ));
    }
    lib.save().unwrap();
    let s = Server::new(Some(project));
    let q = "docker compose cache build";
    // k cuts the strong matches to 2: those are not "weaker", so only the weak ones count as hidden
    let (text, err) = call(&s, "torsyn_search", json!({"query": q, "k": 2}));
    let (shown, hidden) = shown_and_hidden(&text);
    assert!(!err && shown == 2, "{text}");
    assert!((1..=3).contains(&hidden), "{text}");
    // all=true lifts k (budget-limited) and shows at least the hidden ones more
    let (text, err) = call(
        &s,
        "torsyn_search",
        json!({"query": q, "k": 2, "all": true}),
    );
    let (all_shown, _) = shown_and_hidden(&text);
    assert!(!err && all_shown >= shown + hidden, "{text}");
    assert_eq!(all_shown, 15, "{text}");
}

#[test]
fn outside_any_project_lessons_are_personal() {
    let e = env();
    e.chdir(&e.tmp); // no git repo, no .torsyn
    let s = Server::new(None);
    let (text, err) = call(&s, "torsyn_list", json!({}));
    assert!(!err && text.contains("No lessons yet"));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"rules": [{"requirement": "Answer in short sentences"}]}),
    );
    assert!(!err && text.contains("personal library"), "{text}");
    assert_eq!(
        Library::personal().unwrap().rules[0].requirement,
        "Answer in short sentences"
    );
    assert!(!e.tmp.join(".torsyn").exists()); // nothing written into a random folder
    let (text, _) = call(&s, "torsyn_list", json!({}));
    assert!(text.contains("(lesson, personal) Answer in short sentences"));
}

#[test]
fn project_lessons_go_to_the_repo_and_personal_ones_follow_you() {
    let e = env();
    let repo = e.tmp.join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let other = e.tmp.join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let s = Server::new(None);
    let (text, err) = call(
        &s,
        "torsyn_record",
        with(good(), json!({"project_dir": s_(&repo.join("src"))})),
    );
    assert!(!err && text.contains("project library"), "{text}");
    assert!(repo.join(".torsyn").join("library.json").exists());
    assert!(read(&repo.join(".torsyn").join(".gitignore")).contains("state.sqlite"));
    let (text, err) = call(
        &s,
        "torsyn_record",
        json!({"scope": "personal", "project_dir": s_(&repo), "rules": [{"requirement": "Explain changes in plain words"}]}),
    );
    assert!(!err && text.contains("personal library"));
    // in another repo: the personal lesson shows, the first repo's lesson does not
    let (text, _) = call(&s, "torsyn_list", json!({"project_dir": s_(&other)}));
    assert!(text.contains("Explain changes in plain words") && !text.contains("pnpm"));
    // retire finds a personal lesson from anywhere
    let rid = Library::personal().unwrap().rules[0].id.clone();
    let (_, err) = call(
        &s,
        "torsyn_retire",
        json!({"id": rid, "project_dir": s_(&other)}),
    );
    assert!(!err && Library::personal().unwrap().rules[0].status == INACTIVE);
}

fn s_(p: &Path) -> String {
    s(p)
}

#[test]
fn stdio_round_trip() {
    // As Claude Code runs it: a subprocess speaking newline-delimited JSON-RPC, garbage included.
    let e = env();
    let project = e.project();
    let msgs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}})
            .to_string(),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
        "this is not json".to_string(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "torsyn_record", "arguments": good()}})
            .to_string(),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "torsyn_list", "arguments": {}}})
            .to_string(),
    ];
    let stdin = msgs.join("\n") + "\n";
    // started in a subfolder: finds the root
    let (code, out, err) = run_bin(&["mcp"], &stdin, Some(&project.join(".torsyn")));
    assert_eq!(code, 0, "{err}");
    let replies: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let ids: Vec<Value> = replies
        .iter()
        .map(|r| r.get("id").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(ids, [json!(1), Value::Null, json!(2), json!(3)]);
    assert_eq!(replies[1]["error"]["code"], -32700);
    assert_eq!(replies[2]["result"]["isError"], false);
    assert!(replies[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Use pnpm"));
}

// ---------------------------------------------------------------- propose (test_propose.py)

#[test]
fn valid_proposal_is_saved_and_enforced() {
    let e = env();
    let project = e.project();
    let (code, out, err) = propose(&project, &good(), &[]);
    assert_eq!(code, 0, "{out}{err}");
    let lib = Library::load(&project).unwrap();
    assert_eq!(lib.rules.len(), 1);
    assert!(lib.rules[0].status == ACTIVE && lib.rules[0].source["by"] == "agent");
    assert_eq!(
        deny_hook(&project, "npm install left-pad")["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );
}

#[test]
fn failing_check_is_refused_with_reasons() {
    let e = env();
    let project = e.project();
    let mut bad = good();
    bad["rules"][0]["check"]["match"][0]["regex"] = json!("npm install"); // misses `npm i`
    let (code, _, err) = propose(&project, &bad, &[]);
    assert!(code == 1 && err.contains("NOT SAVED") && err.contains("cd web && npm i"));
    assert!(Library::load(&project).unwrap().rules.is_empty());
}

#[test]
fn fact_without_check_becomes_memory() {
    let e = env();
    let project = e.project();
    let (code, _, _) = propose(
        &project,
        &json!({"rules": [{"requirement": "Staging DB is read-only on Fridays", "kind": "fact"}]}),
        &[],
    );
    assert_eq!(code, 0);
    let lib = Library::load(&project).unwrap();
    assert!(lib.rules.len() == 1 && lib.rules[0].status == GUIDANCE && lib.rules[0].kind == "fact");
}

#[test]
fn supersede_via_propose() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    lib.add(rule("r_yarn", "Use yarn for packages"));
    lib.save().unwrap();
    let prop = with(
        good(),
        json!({"decision": "supersede", "target_rule_id": "r_yarn"}),
    );
    assert_eq!(propose(&project, &prop, &[]).0, 0);
    let lib = Library::load(&project).unwrap();
    assert!(lib.get("r_yarn").unwrap().status == SUPERSEDED && lib.live().len() == 1);
}

#[test]
fn single_escaped_regex_is_repaired() {
    // what arrives after a shell halves the backslashes: "\bnpm\s+..." with ONE backslash each
    let e = env();
    let project = e.project();
    let raw = good().to_string().replace(r"\\", r"\");
    assert!(raw.contains(r#""\bnpm\s+(i|install|add)\b""#));
    let (code, out, err) = run_bin(&["--root", &s(&project), "propose"], &raw, None);
    assert_eq!(code, 0, "{out}{err}");
    let lib = Library::load(&project).unwrap();
    assert_eq!(
        lib.rules[0].check.as_ref().unwrap()["match"][0]["regex"],
        r"\bnpm\s+(i|install|add)\b"
    );
}

#[test]
fn multiedit_cases_and_relaxed_coverage() {
    let e = env();
    let project = e.project();
    let prop = json!({"rules": [{
    "requirement": "Never hand-edit migrations/",
    "check": {"tools": ["Write", "Edit", "MultiEdit"], "match": [{"field": "file_path", "regex": "(^|/)migrations/"}]},
    "cases": [
        {"tool": "MultiEdit", "file_path": "migrations/env.py", "content": "x=1", "expect": "violate"},
        {"tool": "Edit", "file_path": "app/migrations/v1.py", "content": "y", "expect": "violate"},
        {"tool": "Write", "file_path": "src/models.py", "content": "z", "expect": "comply"},
        {"tool": "Bash", "command": "alembic revision --autogenerate", "expect": "na"},
    ]}]});
    let (code, out, err) = propose(&project, &prop, &[]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(Library::load(&project).unwrap().rules[0].status, ACTIVE);
}

#[test]
fn trailing_comma_repair_keeps_regex_quantifiers() {
    let (data, _) = torsyn::compiler::loads_proposal(
        r#"{"rules": [{"regex": "[a-z0-9]{12,}", "x": [1, 2,],},]}"#,
    )
    .unwrap();
    assert_eq!(
        data,
        json!({"rules": [{"regex": "[a-z0-9]{12,}", "x": [1, 2]}]})
    );
}

#[test]
fn duplicate_requirement_is_refused() {
    let e = env();
    let project = e.project();
    assert_eq!(propose(&project, &good(), &[]).0, 0);
    let (code, _, err) = propose(&project, &good(), &[]);
    assert!(code == 1 && err.contains("already says exactly this"));
    assert_eq!(Library::load(&project).unwrap().rules.len(), 1);
}

#[test]
fn dry_run_saves_nothing_and_shows_the_check() {
    let e = env();
    let project = e.project();
    let (code, out, _) = propose(&project, &good(), &["--dry-run"]);
    assert!(
        code == 0 && out.contains("5 cases passed") && out.contains(r"\bnpm\s+(i|install|add)\b")
    );
    assert!(Library::load(&project).unwrap().rules.is_empty());
}

#[test]
fn success_output_shows_cases_and_stored_regex() {
    let e = env();
    let project = e.project();
    let (_, out, _) = propose(&project, &good(), &[]);
    assert!(
        out.contains("5 cases passed (2 violate, 3 ok)") && out.contains("fires if command =~")
    );
}

#[test]
fn anchor_without_multiline_warns() {
    let e = env();
    let project = e.project();
    let rule = json!({
        "requirement": "Never import jwt directly",
        "check": {"tools": ["Write"], "match": [{"field": "content", "regex": r"^import jwt"}]},
        "cases": [
            {"tool": "Write", "file_path": "a.py", "content": "import jwt", "expect": "violate"},
            {"tool": "Write", "file_path": "b.py", "content": "import jwt\nx = 1", "expect": "violate"},
            {"tool": "Write", "file_path": "c.py", "content": "import os", "expect": "ok"},
            {"tool": "Write", "file_path": "d.py", "content": "x = 1", "expect": "ok"},
        ],
    });
    let (code, out, _) = propose(&project, &json!({"decision": "add", "rules": [rule]}), &[]);
    assert!(code == 0 && out.contains("(?m)"));
}

#[test]
fn when_path_glob_form_is_kept() {
    let e = env();
    let project = e.project();
    let mut rule = good()["rules"][0].clone();
    rule["check"] = json!({"tools": ["Write"], "when": {"path_glob": ["src/**"]},
                           "match": [{"field": "content", "regex": r"print\("}]});
    rule["requirement"] = json!("No print in src");
    rule["cases"] = json!([
        {"tool": "Write", "file_path": "src/a.py", "content": "print(1)", "expect": "violate"},
        {"tool": "Write", "file_path": "src/b/c.py", "content": "print(2)", "expect": "violate"},
        {"tool": "Write", "file_path": "tests/a.py", "content": "print(1)", "expect": "ok"},
        {"tool": "Write", "file_path": "src/a.py", "content": "log(1)", "expect": "ok"},
    ]);
    assert_eq!(
        propose(&project, &json!({"decision": "add", "rules": [rule]}), &[]).0,
        0
    );
    assert_eq!(
        Library::load(&project).unwrap().rules[0]
            .check
            .as_ref()
            .unwrap()["when"],
        json!({"path_glob": ["src/**"]})
    );
}

// ---------------------------------------------------------------- concepts and attempts

fn area_library(project: &Path) {
    use torsyn::library::Link;
    let mut lib = Library::load(project).unwrap();
    let mut c = rule("c_pay", "payments: Stripe webhooks");
    c.kind = "concept".into();
    c.triggers = json!({"paths": ["src/pay/**"]});
    lib.add(c);
    let mut linked = rule("r_idem", "Webhook handlers must be idempotent");
    linked.links = vec![Link {
        rel: "about".into(),
        to: "c_pay".into(),
    }];
    lib.add(linked);
    let mut dec = rule("d_stripe", "We chose Stripe over Adyen for fees");
    dec.kind = "decision".into();
    dec.triggers = json!({"paths": ["src/pay/stripe.rs"]});
    lib.add(dec);
    let mut a = rule("a_retry", "Retry webhooks with a fixed delay");
    a.kind = "attempt".into();
    a.outcome = Some("failed".into());
    a.rationale = "duplicates kept coming".into();
    a.links = vec![Link {
        rel: "about".into(),
        to: "c_pay".into(),
    }];
    lib.add(a);
    lib.add(rule("r_ui", "Components use Tailwind classes"));
    lib.save().unwrap();
}

#[test]
fn show_concept_lists_neighbourhood() {
    let e = env();
    let project = e.project();
    area_library(&project);
    let s = Server::new(Some(project));
    let (text, err) = call(&s, "torsyn_show", json!({"id": "c_pay"}));
    assert!(!err, "{text}");
    let shown: Value = serde_json::from_str(&text).unwrap();
    let area: Vec<&str> = shown["in_this_area"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(area.len(), 3, "{area:?}");
    assert!(area.iter().any(|l| l.starts_with("- r_idem (lesson)")));
    assert!(area.iter().any(|l| l.starts_with("- d_stripe (decision)")));
    assert!(area
        .iter()
        .any(|l| l.starts_with("- a_retry (attempt, failed)")));
    // a lesson shows no area
    let (text, _) = call(&s, "torsyn_show", json!({"id": "r_ui"}));
    assert!(!text.contains("in_this_area"));
}

#[test]
fn list_hides_attempts_unless_all() {
    let e = env();
    let project = e.project();
    area_library(&project);
    let s = Server::new(Some(project));
    let (text, _) = call(&s, "torsyn_list", json!({}));
    assert!(
        text.contains("r_idem") && text.contains("d_stripe"),
        "{text}"
    );
    assert!(
        !text.contains("a_retry") && !text.contains("c_pay"),
        "{text}"
    );
    let (text, _) = call(&s, "torsyn_list", json!({"all": true}));
    assert!(text.contains("- a_retry (attempt, failed)"), "{text}");
    assert!(text.contains("- c_pay (concept)"), "{text}");
}

#[test]
fn search_says_when_only_older_memories_match() {
    let e = env();
    let project = e.project();
    let mut lib = Library::load(&project).unwrap();
    let mut old = rule("r_old", "The zebracorn importer needs the legacy flag");
    for t in [
        &mut old.created_at,
        &mut old.updated_at,
        &mut old.valid_from,
    ] {
        *t = "2020-01-01T00:00:00Z".into();
    }
    lib.add(old);
    lib.add(rule("r_new1", "Run the tests before saying done"));
    lib.add(rule("r_new2", "Keep commits small"));
    lib.save().unwrap();
    // hot_max comes from the config: the two newest form the hot set
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"hot_max": 2}"#,
    );
    let s = Server::new(Some(project.clone()));
    let spec = TOOLS.iter().find(|t| t.name == "torsyn_search").unwrap();
    assert!(
        (spec.spec)()["inputSchema"]["properties"]["all"]["description"]
            .as_str()
            .unwrap()
            .contains("older memories")
    );
    let (text, err) = call(&s, "torsyn_search", json!({"query": "zebracorn importer"}));
    assert!(!err, "{text}");
    assert!(
        text.contains("1 older memory matches") && text.contains("all=true"),
        "{text}"
    );
    assert!(!text.contains("No lesson mentions"), "{text}");
    let (text, _) = call(
        &s,
        "torsyn_search",
        json!({"query": "zebracorn importer", "all": true}),
    );
    assert!(text.contains("r_old"), "{text}");
    // nothing anywhere: the plain answer
    let (text, _) = call(&s, "torsyn_search", json!({"query": "quokka"}));
    assert!(text.contains("No lesson mentions"), "{text}");
}

#[test]
fn digest_chars_comes_from_the_config() {
    let e = env();
    let project = e.project();
    let t = project.join("t.jsonl");
    let mut body = String::new();
    for i in 0..20 {
        body += &format!(
            "{}\n",
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": format!("b{i}"), "name": "Bash",
                 "input": {"command": format!("cargo test --package part{i}")}}]}})
        );
    }
    std::fs::write(&t, &body).unwrap();
    torsyn::state::Store::new(&project.join(".torsyn"))
        .update(|st| {
            st.digests.insert(
                "s1".into(),
                torsyn::state::Digest {
                    transcript: s(&t),
                    agent: "claude".into(),
                    ..Default::default()
                },
            );
        })
        .unwrap();
    write(
        &project.join(".torsyn").join("config.json"),
        r#"{"digest_chars": 200}"#,
    );
    let srv = Server::new(Some(project.clone()));
    let (text, err) = call(&srv, "torsyn_digest", json!({"session": "s1"}));
    assert!(!err, "{text}");
    assert!(text.contains("part0") && !text.contains("part19"), "{text}");
    assert!(text.contains(torsyn::digest::MORE), "{text}");
}
