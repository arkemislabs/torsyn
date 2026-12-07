//! Tool-output shrinking for Torsyn.
//!
//! When an AI coding agent runs a command, the whole output enters its
//! context and is paid for on every later turn. [`shrink`] cuts long,
//! low-value output (passing tests, build noise, repeated log lines, unchanged
//! diff context, repeated search paths) deterministically and without a model.
//! The original goes into a [`Store`] so the agent can fetch it back, whole or
//! filtered by a query, through one MCP tool call (`torsyn_output`).
//!
//! Fail-closed: small input, file reads, "show everything" requests,
//! already-shrunk text, too-small savings and any internal panic all return
//! `None`, meaning "leave the output untouched".

mod build;
mod clean;
mod diff;
mod fold;
mod gitlog;
mod search;
mod secret;
mod store;
mod testrun;

use std::panic::{catch_unwind, AssertUnwindSafe};

pub use secret::looks_secret;
pub use store::Store;

/// What produced the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint<'a> {
    /// Agent tool name, e.g. `Bash`, `PowerShell`, `Grep`, `Read`.
    pub tool: &'a str,
    /// The shell command, when the tool ran one.
    pub command: Option<&'a str>,
    /// The user asked for the full output ("show the whole log"): pass through.
    pub exhaustive: bool,
}

/// A shrunk output. `text` is what the agent should see instead of the
/// original; append [`marker`] to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shrunk {
    pub text: String,
    /// Which compressor ran: `pytest`, `cargo-test`, `jest`, `vitest`,
    /// `go-test`, `junit`, `test`, `diff`, `git-log`, `search`, `build`,
    /// `log`, `repeats` or `clean`.
    pub kind: &'static str,
    pub original_bytes: usize,
    pub kept_bytes: usize,
}

/// Inputs smaller than this pass through untouched.
pub const MIN_INPUT_BYTES: usize = 512;
/// Shrunk text (plus the marker line) must be at most this percentage of
/// the original, i.e. save at least 25%.
pub const MAX_KEPT_PERCENT: usize = 75;
/// Bytes reserved for the marker line when judging the saving.
const MARKER_RESERVE: usize = 120;

/// Shrink `output` if that is clearly worthwhile; `None` = leave untouched.
/// Same input and hint always give byte-identical output.
pub fn shrink(output: &str, hint: &Hint) -> Option<Shrunk> {
    if hint.exhaustive
        || output.len() < MIN_INPUT_BYTES
        || is_file_read(hint)
        || already_shrunk(output)
    {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| shrink_inner(output, hint)))
        .ok()
        .flatten()
}

fn shrink_inner(output: &str, hint: &Hint) -> Option<Shrunk> {
    let cleaned = clean::preclean(output);
    let lines: Vec<&str> = cleaned.split('\n').collect();
    let cmd = hint.command.unwrap_or("");
    let (mut kind, out) = compress(&cleaned, &lines, cmd, hint.tool);
    let before = out.len();
    let out = fold::dedup_adjacent(out);
    if kind == "clean" && out.len() < before {
        kind = "repeats";
    }
    let text = out.join("\n");
    if text.trim().is_empty() {
        return None;
    }
    let kept = text.len();
    if (kept + MARKER_RESERVE) * 100 > output.len() * MAX_KEPT_PERCENT {
        return None;
    }
    Some(Shrunk {
        text,
        kind,
        original_bytes: output.len(),
        kept_bytes: kept,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Test(&'static str),
    Diff,
    GitLog,
    Search,
    Build,
    Log,
}

fn classify(text: &str, lines: &[&str], cmd: &str, tool: &str) -> Kind {
    let c = cmd.to_ascii_lowercase();
    let segs = segments(&c);
    let programs: Vec<&str> = segs.iter().filter_map(|s| s.first().copied()).collect();
    let git_sub = |sub: &str| {
        segs.iter().any(|s| {
            s.first() == Some(&"git")
                && s.iter().skip(1).find(|t| !t.starts_with('-')) == Some(&sub)
        })
    };
    // 1. by command
    if programs.iter().any(|p| {
        [
            "rg",
            "grep",
            "egrep",
            "fgrep",
            "ag",
            "ack",
            "findstr",
            "select-string",
            "sls",
        ]
        .contains(p)
    }) || git_sub("grep")
    {
        return Kind::Search;
    }
    if let Some(fw) = testrun::framework(cmd, text) {
        return Kind::Test(fw);
    }
    let patchy = segs.iter().any(|s| {
        s.iter()
            .any(|t| *t == "-p" || *t == "--patch" || *t == "-u")
    });
    let diff_cmd = git_sub("diff")
        || git_sub("show")
        || git_sub("format-patch")
        || (git_sub("stash") && patchy)
        || (git_sub("log") && patchy)
        || programs.contains(&"diff");
    if diff_cmd && diff::looks_like_diff(text) {
        return Kind::Diff;
    }
    if git_sub("log") {
        return if diff::looks_like_diff(text) {
            Kind::Diff
        } else {
            Kind::GitLog
        };
    }
    if is_build_cmd(&c) {
        return Kind::Build;
    }
    // 2. by tool
    let t = tool.to_ascii_lowercase();
    if t == "grep" || t.contains("search") {
        return Kind::Search;
    }
    // 3. by content
    if diff::looks_like_diff(text) {
        return Kind::Diff;
    }
    if let Some(fw) = testrun::from_content(text) {
        return Kind::Test(fw);
    }
    if gitlog::looks_like_log(text) {
        return Kind::GitLog;
    }
    if search::looks_like_search(lines) {
        return Kind::Search;
    }
    let non_empty = lines.iter().filter(|l| !l.trim().is_empty()).count().max(1);
    // final progress-bar states alone do not make output a build log
    let noisy = lines
        .iter()
        .filter(|l| build::build_noise(l).is_some_and(|k| k != "progress"))
        .count();
    if noisy * 5 >= non_empty {
        return Kind::Build;
    }
    Kind::Log
}

fn compress(text: &str, lines: &[&str], cmd: &str, tool: &str) -> (&'static str, Vec<String>) {
    match classify(text, lines, cmd, tool) {
        Kind::Test(fw) => (fw, fold::fold_runs(lines, testrun::test_noise).0),
        Kind::Build => ("build", fold::fold_runs(lines, build::build_noise).0),
        Kind::Diff => ("diff", diff::shrink_diff(lines).lines),
        Kind::GitLog => ("git-log", gitlog::shrink_log(lines).0),
        Kind::Search => ("search", search::shrink_search(lines).0),
        Kind::Log => {
            let (out, folded) = fold::fold_log(lines);
            (if folded > 0 { "log" } else { "clean" }, out)
        }
    }
}

const BUILD_PHRASES: &[&str] = &[
    " npm install ",
    " npm i ",
    " npm ci ",
    " npm update ",
    " pnpm install ",
    " pnpm i ",
    " pnpm add ",
    " yarn install ",
    " yarn add ",
    " bun install ",
    " pip install ",
    " pip3 install ",
    " -m pip install ",
    " uv pip ",
    " uv sync ",
    " uv add ",
    " poetry install ",
    " poetry add ",
    " pipenv install ",
    " conda install ",
    " cargo build ",
    " cargo check ",
    " cargo install ",
    " cargo clippy ",
    " cargo doc ",
    " cargo update ",
    " cargo fetch ",
    " cargo run ",
    " mvn ",
    " gradle ",
    " ./gradlew ",
    " gradlew ",
    " make ",
    " cmake ",
    " ninja ",
    " go build ",
    " go get ",
    " go mod ",
    " go install ",
    " bundle install ",
    " composer install ",
    " dotnet build ",
    " dotnet restore ",
    " apt-get install ",
    " apt install ",
    " brew install ",
    " npx tsc ",
    " tsc ",
];

fn is_build_cmd(c: &str) -> bool {
    let padded = format!(" {} ", c.replace(['\t', '\n'], " "));
    BUILD_PHRASES.iter().any(|p| padded.contains(p))
        || padded.trim_end().ends_with(" npm i")
        || padded.trim() == "yarn"
        || padded.trim() == "pnpm i"
}

/// Shell segments split on `&&`, `||`, `;`, `|` and newlines; each segment
/// is its tokens with leading env assignments and wrappers removed, and the
/// program reduced to its lowercase basename without `.exe`.
fn segments(cmd: &str) -> Vec<Vec<&str>> {
    let mut segs = Vec::new();
    for seg in cmd.split(['|', ';', '\n', '&']) {
        let mut toks: Vec<&str> = seg.split_whitespace().collect();
        while let Some(first) = toks.first() {
            let assign =
                first.contains('=') && !first.starts_with('-') && first.find('=').unwrap_or(0) > 0;
            if assign
                || ["sudo", "env", "time", "command", "exec", "nohup", "(", "{"].contains(first)
            {
                toks.remove(0);
            } else {
                break;
            }
        }
        if let Some(first) = toks.first_mut() {
            let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
            *first = base.strip_suffix(".exe").unwrap_or(base);
        }
        if !toks.is_empty() {
            segs.push(toks);
        }
    }
    segs
}

const READ_TOOLS: &[&str] = &[
    "read", "view", "edit", "write", "notebook", "fetch", "web", "open", "cat",
];

/// File reads are never shrunk: the agent may edit from exact text.
fn is_file_read(hint: &Hint) -> bool {
    let t = hint.tool.to_ascii_lowercase();
    if READ_TOOLS.iter().any(|k| t.contains(k)) {
        return true;
    }
    let Some(cmd) = hint.command else {
        return false;
    };
    let c = cmd.to_ascii_lowercase();
    segments(&c).iter().any(|s| segment_reads_file(s))
}

fn segment_reads_file(s: &[&str]) -> bool {
    let prog = s[0];
    let args: Vec<&str> = s[1..]
        .iter()
        .copied()
        .filter(|a| !a.starts_with('>') && !a.starts_with("2>"))
        .collect();
    let operands = || {
        args.iter()
            .filter(|a| !a.starts_with('-') && a.parse::<f64>().is_err())
            .count()
    };
    match prog {
        "cat" | "bat" | "batcat" | "less" | "more" | "nl" | "type" | "get-content" | "gc"
        | "xxd" | "hexdump" | "od" | "tac" | "view" | "highlight" | "pygmentize" => true,
        "head" | "tail" => operands() >= 1,
        "sed" | "awk" | "gawk" | "perl" | "cut" | "jq" | "yq" => operands() >= 2,
        "git" => {
            let sub = args
                .iter()
                .find(|a| !a.starts_with('-'))
                .copied()
                .unwrap_or("");
            sub == "blame"
                || sub == "cat-file"
                || (sub == "show" && args.iter().any(|a| a.contains(':') && !a.starts_with('-')))
        }
        _ => false,
    }
}

fn already_shrunk(output: &str) -> bool {
    output.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with(fold::FOLD_PREFIX) || t.starts_with("[torsyn: kept ")
    })
}

fn human(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < 10.0 * KB {
        format!("{:.1} KB", b / KB)
    } else if b < KB * KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{:.1} MB", b / KB / KB)
    }
}

fn describe(kind: &str) -> &'static str {
    match kind {
        "pytest" => "pytest summary + failures",
        "cargo-test" => "cargo test summary + failures",
        "jest" => "jest summary + failures",
        "vitest" => "vitest summary + failures",
        "go-test" => "go test failures + summary",
        "junit" => "JUnit summary + failures",
        "test" => "test summary + failures",
        "diff" => "diff, unchanged context folded",
        "git-log" => "git log, long file lists folded",
        "search" => "search hits grouped by file",
        "build" => "build/install noise folded",
        "log" => "log, repeated lines folded",
        "repeats" => "repeated lines folded",
        _ => "terminal redraws removed",
    }
}

/// The one line to append to the shrunk text, telling the agent what was
/// kept and how to get the rest back.
pub fn marker(handle: &str, shrunk: &Shrunk) -> String {
    format!(
        "[torsyn: kept {} of {} ({}). Full output: torsyn_output id={}]",
        human(shrunk.kept_bytes),
        human(shrunk.original_bytes),
        describe(shrunk.kind),
        handle
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash<'a>(cmd: &'a str) -> Hint<'a> {
        Hint {
            tool: "Bash",
            command: Some(cmd),
            exhaustive: false,
        }
    }

    fn pytest_pass(n: usize) -> String {
        let mut s = String::from("============ test session starts ============\nplatform linux -- Python 3.12\ncollected 300 items\n\n");
        for i in 0..n {
            s.push_str(&format!(
                "tests/test_mod.py::test_case_{i} PASSED                       [{:3}%]\n",
                i * 100 / n
            ));
        }
        s.push_str(&format!(
            "\n============ {n} passed in 1.23s ============\n"
        ));
        s
    }

    #[test]
    fn small_input_passes_through() {
        assert!(shrink("error: x\n", &bash("cargo build")).is_none());
    }

    #[test]
    fn exhaustive_and_file_reads_pass_through() {
        let big = pytest_pass(200);
        assert!(shrink(&big, &bash("pytest -v")).is_some());
        assert!(shrink(
            &big,
            &Hint {
                exhaustive: true,
                ..bash("pytest -v")
            }
        )
        .is_none());
        assert!(shrink(
            &big,
            &Hint {
                tool: "Read",
                command: None,
                exhaustive: false
            }
        )
        .is_none());
        assert!(shrink(&big, &bash("cat build.log")).is_none());
        assert!(shrink(&big, &bash("tail -n 400 test.log")).is_none());
        assert!(shrink(&big, &bash("Get-Content out.txt")).is_none());
        assert!(shrink(&big, &bash("git show HEAD:tests/out.txt")).is_none());
        assert!(shrink(&big, &bash("pytest -v 2>&1 | tail -400")).is_some());
    }

    #[test]
    fn pytest_keeps_summary() {
        let s = shrink(&pytest_pass(200), &bash("python -m pytest -v")).unwrap();
        assert_eq!(s.kind, "pytest");
        assert!(s.text.contains("200 passed in 1.23s"));
        assert!(s.text.contains("[folded 200 lines: 200 passed]"));
        assert!(s.kept_bytes * 10 < s.original_bytes);
    }

    #[test]
    fn deterministic_and_not_reshrunk() {
        let input = pytest_pass(300);
        let a = shrink(&input, &bash("pytest")).unwrap();
        let b = shrink(&input, &bash("pytest")).unwrap();
        assert_eq!(a, b);
        assert!(shrink(&a.text, &bash("pytest")).is_none());
    }

    #[test]
    fn marker_shape() {
        let s = Shrunk {
            text: String::new(),
            kind: "pytest",
            original_bytes: 48 * 1024,
            kept_bytes: 3174,
        };
        assert_eq!(
            marker("out_0123456789abcdef", &s),
            "[torsyn: kept 3.1 KB of 48 KB (pytest summary + failures). Full output: torsyn_output id=out_0123456789abcdef]"
        );
    }

    #[test]
    fn unique_lines_pass_through() {
        let text: String = (0..100)
            .map(|i| format!("{i} distinct words number {}\n", "x".repeat(i % 7)))
            .collect();
        let text: String = text
            .lines()
            .enumerate()
            .map(|(i, l)| {
                format!(
                    "{l} {}\n",
                    ["alpha", "beta", "gamma", "delta"][i % 4].repeat(i)
                )
            })
            .collect();
        assert!(shrink(&text, &bash("python report.py")).is_none());
    }

    #[test]
    fn numeric_table_is_not_folded() {
        let text: String = (0..400)
            .map(|i| format!("{i},{},{}\n", i * 2, i * 3))
            .collect();
        assert!(shrink(&text, &bash("python dump.py")).is_none());
    }

    #[test]
    fn segments_strip_wrappers() {
        let s = segments("cd x && RUST_LOG=1 /usr/bin/cargo.exe test | tail -5");
        assert_eq!(s[1], vec!["cargo", "test"]);
        assert_eq!(s[2], vec!["tail", "-5"]);
    }
}
