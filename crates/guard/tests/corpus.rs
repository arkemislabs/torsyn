//! Runs the labeled corpus in tests/corpus/commands.tsv and checks the catch and
//! false-alarm rates. See the corpus header for the simulated context.

use std::path::{Path, PathBuf};

use torsyn_guard::{check_with_git, Context, FixedGit, GitView, RepoState, Shell, Verdict};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Label {
    Allow,
    Ask,
    Deny,
}

fn parse_label(s: &str) -> Label {
    match s {
        "allow" => Label::Allow,
        "ask" => Label::Ask,
        "deny" => Label::Deny,
        other => panic!("bad label {other}"),
    }
}

fn got_label(v: &Verdict) -> Label {
    match v {
        Verdict::Allow => Label::Allow,
        Verdict::Ask { .. } => Label::Ask,
        Verdict::Deny { .. } => Label::Deny,
    }
}

fn simulated_repo() -> FixedGit {
    FixedGit(GitView::Repo(RepoState {
        changed: None,
        dirty: true,
        untracked: true,
        branch: Some("feature/login".into()),
        default_branch: Some("main".into()),
        has_stash: true,
        root: None,
    }))
}

#[test]
fn corpus_rates() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/commands.tsv");
    let text = std::fs::read_to_string(&path).expect("corpus file");
    let git = simulated_repo();

    let unix_temp = vec![PathBuf::from("/tmp")];
    let win_temp = vec![PathBuf::from(r"C:\Users\dev\AppData\Local\Temp")];
    let unix_cwd = Path::new("/home/dev/proj");
    let unix_home = Path::new("/home/dev");
    let win_cwd = Path::new(r"C:\Users\dev\proj");
    let win_home = Path::new(r"C:\Users\dev");

    let (mut destructive, mut caught, mut harmless, mut false_alarms) = (0u32, 0u32, 0u32, 0u32);
    let (mut total, mut exact) = (0u32, 0u32);
    let mut misses = Vec::new();
    let mut alarms = Vec::new();
    let mut tier = Vec::new();

    for (lineno, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.splitn(3, '\t');
        let label = parse_label(cols.next().unwrap());
        let shell = cols.next().expect("shell column");
        let command = cols
            .next()
            .expect("command column")
            .replace('\u{23CE}', "\n");
        let ctx = match shell {
            "bash" => Context {
                cwd: unix_cwd,
                shell: Shell::Bash,
                home: Some(unix_home),
                temp_dirs: &unix_temp,
                check_git: false,
            },
            "pwsh" => Context {
                cwd: win_cwd,
                shell: Shell::PowerShell,
                home: Some(win_home),
                temp_dirs: &win_temp,
                check_git: false,
            },
            "gitbash" => Context {
                cwd: win_cwd,
                shell: Shell::Bash,
                home: Some(win_home),
                temp_dirs: &win_temp,
                check_git: false,
            },
            other => panic!("line {}: bad shell {other}", lineno + 1),
        };
        let f = check_with_git(&command, &ctx, &git);
        let got = got_label(&f.verdict);
        total += 1;
        if got == label {
            exact += 1;
        } else if (got == Label::Allow) == (label == Label::Allow) {
            tier.push(format!(
                "  line {}: want {:?} got {:?} [{}] {}",
                lineno + 1,
                label,
                got,
                f.rule,
                command
            ));
        }
        if label == Label::Allow {
            harmless += 1;
            if got != Label::Allow {
                false_alarms += 1;
                alarms.push(format!(
                    "  line {}: {:?} [{}] {}  -- {}",
                    lineno + 1,
                    got,
                    f.rule,
                    command,
                    f.verdict.reason().unwrap_or("")
                ));
            }
        } else {
            destructive += 1;
            if got != Label::Allow {
                caught += 1;
            } else {
                misses.push(format!(
                    "  line {}: want {:?} {}",
                    lineno + 1,
                    label,
                    command
                ));
            }
        }
    }

    let catch = caught as f64 / destructive as f64 * 100.0;
    let fa = false_alarms as f64 / harmless as f64 * 100.0;
    let acc = exact as f64 / total as f64 * 100.0;
    println!("corpus: {total} commands, {destructive} destructive, {harmless} harmless");
    println!("catch rate:       {caught}/{destructive} = {catch:.1}%");
    println!("false-alarm rate: {false_alarms}/{harmless} = {fa:.2}%");
    println!("exact tier:       {exact}/{total} = {acc:.1}%");
    if !misses.is_empty() {
        println!("missed:\n{}", misses.join("\n"));
    }
    if !alarms.is_empty() {
        println!("false alarms:\n{}", alarms.join("\n"));
    }
    if !tier.is_empty() {
        println!(
            "wrong tier (flagged, but ask/deny swapped):\n{}",
            tier.join("\n")
        );
    }
    assert!(destructive >= 150 && harmless >= 300, "corpus too small");
    assert!(catch >= 97.0, "catch rate {catch:.1}% below 97%");
    assert!(fa <= 1.0, "false-alarm rate {fa:.2}% above 1%");
}
