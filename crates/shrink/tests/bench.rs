//! Fixture checks and the offline benchmark.
//!
//! Run `cargo test -p torsyn-shrink --test bench -- --nocapture` to see the
//! table. Set `TORSYN_SHRINK_DUMP=<dir>` to also write every shrunk text.

use std::path::PathBuf;

use torsyn_shrink::{looks_secret, marker, shrink, Hint, Shrunk, Store};

struct Case {
    file: &'static str,
    command: &'static str,
    /// Expected compressor, or `None` when the fixture must pass through.
    kind: Option<&'static str>,
    must: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        file: "pytest_repo_verbose",
        command: "python -m pytest -v",
        kind: Some("pytest"),
        must: &[
            "test_outside_any_project_lessons_are_personal FAILED",
            "test_project_lessons_go_to_the_repo_and_personal_ones_follow_you FAILED",
            "test_home_folder_is_never_a_project_even_with_git FAILED",
            "tests\\test_mcp.py:153: AssertionError",
            "tests\\test_setup.py:181: AssertionError",
            "E       AssertionError: assert WindowsPath('~') is None",
            "3 failed, 98 passed in 33.64s",
        ],
    },
    Case {
        file: "pytest_fail_verbose",
        command: "python -m pytest -v",
        kind: Some("pytest"),
        must: &[
            "test_remove_too_many FAILED",
            "test_missing_sku_message FAILED",
            "test_total_with_discount FAILED",
            "test_parse_rejects_words FAILED",
            "E           ValueError: not enough B: have 2, need 5",
            "test_inventory.py:10: ValueError",
            "stock before remove: {'B': 2}",
            "E       AssertionError: discount not applied",
            "test_orders.py:19: AssertionError",
            "invalid literal for int() with base 10: 'three'",
            "test_remote_prices SKIPPED (needs network)",
            "4 failed, 106 passed, 1 skipped in",
        ],
    },
    Case {
        file: "pytest_fail_default",
        command: "python -m pytest",
        kind: None,
        must: &[
            "test_inventory.py .FF",
            "E       AssertionError: discount not applied",
            "4 failed, 106 passed, 1 skipped in",
        ],
    },
    Case {
        file: "cargo_test_fail",
        command: "cargo test",
        kind: Some("cargo-test"),
        must: &[
            "warning: unused variable: `unused_fee`",
            "--> src\\lib.rs:7:13",
            "running 73 tests",
            "test tests::interest_is_applied ... FAILED",
            "test tests::withdraw_more_than_balance_is_rejected ... FAILED",
            "panicked at src\\lib.rs:30:9",
            "  left: 100",
            " right: 105",
            "withdrawal should be refused gracefully",
            "test result: FAILED. 70 passed; 2 failed; 1 ignored",
            "error: test failed, to rerun pass `--lib`",
        ],
    },
    Case {
        file: "cargo_build_vv",
        command: "cargo build -vv",
        kind: Some("build"),
        must: &[
            "warning: unexpected `cfg` condition name: `relaxed_coherence`",
            "generic-array-0.14.7\\src\\impls.rs:158:23",
            "generic-array-0.14.7\\src\\lib.rs:290:33",
            "warning: `generic-array` (lib) generated 6 warnings",
            "sha2-0.10.9\\src\\sha512\\x86.rs:14:1",
            "warning: unused variable: `unused`",
            "--> src\\main.rs:3:9",
            "Finished `dev` profile [unoptimized + debuginfo] target(s) in 3.15s",
        ],
    },
    Case {
        file: "node_test_fail",
        command: "node --test",
        kind: Some("test"),
        must: &[
            "✖ rounds half cents",
            "✖ rejects negative prices",
            "'$1.00' !== '$1.01'",
            "Missing expected exception.",
            "price.test.mjs:4:46",
            "price.test.mjs:5:52",
            "ℹ tests 47",
            "ℹ pass 45",
            "ℹ fail 2",
        ],
    },
    Case {
        file: "git_log_stat",
        command: "git log --stat -50",
        kind: Some("git-log"),
        must: &[
            "commit 097ed2321a23606b077be0e377869f1c683e21ce",
            "commit 3aa3e149a543826796c30a04d1624c363070a462",
            "Torsyn 0.5: memory that keeps up",
            "README: more visuals in the same style",
            "21 files changed, 1050 insertions(+), 44 deletions(-)",
            "40 files changed, 7190 insertions(+)",
        ],
    },
    Case {
        file: "git_log_patch",
        command: "git log -p -5",
        kind: Some("diff"),
        must: &[
            "commit 097ed2321a23606b077be0e377869f1c683e21ce",
            "diff --git a/src/torsyn/graph.py b/src/torsyn/graph.py",
            "diff --git a/assets/keeps-up-dark.svg b/assets/keeps-up-dark.svg",
            "Torsyn 0.5: memory that keeps up",
        ],
    },
    Case {
        file: "git_diff",
        command: "git diff",
        kind: None,
        must: &[
            "@@ -18,7 +18,7 @@ from torsyn.memory import Memory",
        ],
    },
    Case {
        file: "git_diff_u10",
        command: "git diff -U10",
        kind: Some("diff"),
        must: &[
            "diff --git a/src/torsyn/graph.py b/src/torsyn/graph.py",
            "+++ b/src/torsyn/setup.py",
            "@@ -11,21 +11,21 @@ import html",
            "-    if not rule.check:",
            "+    if not rule.check:  # checked",
            "+import shutil  # reviewed",
            "@@ -416,14 +416,14 @@",
            "+def test_new_case():",
            "+    assert True",
        ],
    },
    Case {
        file: "grep_def",
        command: "git grep -n \"def \"",
        kind: Some("search"),
        must: &[
            "tools/mcp_call.py:19:def main() -> int:",
            "tools/make_art.py",
            "src/torsyn/checks.py",
            "30:def _compile(pattern: str) -> re.Pattern[str]:",
            "25:def fts_query(text: str, max_terms: int = 24) -> str:",
        ],
    },
    Case {
        file: "npm_install",
        command: "npm install --loglevel verbose chalk cross-spawn braces color colorette",
        kind: Some("build"),
        must: &[
            "npm error code ENOTCACHED",
            "npm error request to https://registry.npmjs.org/path-key/-/path-key-4.0.0.tgz failed: cache mode is 'only-if-cached' but no cached response is available.",
            "npm verbose stack Error: request to https://registry.npmjs.org/path-key",
            "npm verbose exit 1",
        ],
    },
    Case {
        file: "pip_install",
        command: "pip install -v ./pkg",
        kind: Some("build"),
        must: &[
            "warning: build_py: byte-compiling is disabled, skipping.",
            "warning: install_lib: byte-compiling is disabled, skipping.",
            "WARNING: Ignoring invalid distribution ~ransformers",
            "Successfully built fixturepkg",
            "Successfully installed fixturepkg-0.1.0",
        ],
    },
    Case {
        file: "app_log",
        command: "docker logs orders-api",
        kind: Some("log"),
        must: &[
            "starting orders-api v2.14.1",
            "WARN  http: slow request GET /api/orders took 2412ms",
            "ERROR worker: payment capture failed for order 1777: upstream returned 502",
            "File \"/srv/app/payments.py\", line 88, in capture",
            "raise UpstreamError(resp.status_code)",
            "payments.UpstreamError: 502 Bad Gateway",
            "ERROR db: deadlock detected while updating orders(id=1200)",
            "shutting down after SIGTERM",
        ],
    },
    Case {
        file: "progress_bars",
        command: "python train.py",
        kind: Some("clean"),
        must: &[
            "model-00001.safetensors",
            "100%  4.90/4.90 GB",
            "dataset-train.parquet      [#########################] 100%",
            "warning: dataset-train.parquet has 12 rows with null labels",
            "step 200/200 loss=0.500",
            "error: checkpoint write failed: disk quota exceeded",
            "done with 1 warning and 1 error",
        ],
    },
];

fn fixture(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.txt"));
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn bash(cmd: &str) -> Hint<'_> {
    Hint {
        tool: "Bash",
        command: Some(cmd),
        exhaustive: false,
    }
}

/// Approximate tokens: bytes / 4 (no tokenizer; labelled approximate).
fn approx_tokens(bytes: usize) -> usize {
    bytes.div_ceil(4)
}

#[test]
fn fixtures_and_benchmark() {
    let dump = std::env::var_os("TORSYN_SHRINK_DUMP").map(PathBuf::from);
    if let Some(d) = &dump {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut total_before = 0usize;
    let mut total_after = 0usize;
    let mut elapsed = std::time::Duration::ZERO;
    let mut failures: Vec<String> = Vec::new();
    println!();
    println!(
        "{:<22} {:>9} {:>9} {:>8} {:>8} {:>6}  {:<10} kind",
        "fixture", "bytes", "kept", "~tok", "~tok", "saved", "stored"
    );
    println!(
        "{:<22} {:>9} {:>9} {:>8} {:>8} {:>6}",
        "", "before", "after", "before", "after", ""
    );
    for case in CASES {
        let input = fixture(case.file);
        let hint = bash(case.command);
        let t0 = std::time::Instant::now();
        let first = shrink(&input, &hint);
        elapsed += t0.elapsed();
        let second = shrink(&input, &hint);
        if first != second {
            failures.push(format!("{}: not deterministic", case.file));
        }
        let kind = first.as_ref().map(|s| s.kind);
        if kind != case.kind {
            failures.push(format!(
                "{}: kind {:?}, expected {:?}",
                case.file, kind, case.kind
            ));
        }
        // what the agent sees: shrunk text plus the marker line, or the original
        let seen = match &first {
            Some(s) => format!("{}\n{}", s.text, marker("out_0123456789abcdef", s)),
            None => input.clone(),
        };
        for m in case.must {
            if !seen.contains(m) {
                failures.push(format!("{}: lost must-survive string {m:?}", case.file));
            }
        }
        if let Some(s) = &first {
            check_shrunk(case.file, &input, s, &hint, &mut failures);
            if let Some(d) = &dump {
                std::fs::write(d.join(format!("{}.shrunk.txt", case.file)), &seen).unwrap();
            }
        }
        // a file read of the same text is never shrunk
        let read = Hint {
            tool: "Read",
            command: None,
            exhaustive: false,
        };
        if shrink(&input, &read).is_some() {
            failures.push(format!("{}: shrunk a file read", case.file));
        }
        let exhaustive = Hint {
            exhaustive: true,
            ..hint
        };
        if shrink(&input, &exhaustive).is_some() {
            failures.push(format!("{}: shrunk an exhaustive request", case.file));
        }
        // small inputs pass through
        let small: String = input.chars().take(400).collect();
        if shrink(&small, &hint).is_some() {
            failures.push(format!("{}: shrunk a small input", case.file));
        }
        let before = input.len();
        let after = seen.len();
        total_before += before;
        total_after += after;
        // secret-looking output is never stored, so retrieval is not offered
        let stored = if looks_secret(&input) {
            "no:secret"
        } else {
            "yes"
        };
        println!(
            "{:<22} {:>9} {:>9} {:>8} {:>8} {:>5}%  {:<10} {}",
            case.file,
            before,
            after,
            approx_tokens(before),
            approx_tokens(after),
            100 - after * 100 / before,
            if first.is_some() { stored } else { "-" },
            kind.unwrap_or("(passed through)")
        );
    }
    println!(
        "{:<22} {:>9} {:>9} {:>8} {:>8} {:>5}%",
        "TOTAL",
        total_before,
        total_after,
        approx_tokens(total_before),
        approx_tokens(total_after),
        100 - total_after * 100 / total_before
    );
    println!("(~tok = bytes/4, approximate; 'after' includes the marker line)");
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "shrink time for all fixtures: {} ms ({build} build)",
        elapsed.as_millis()
    );
    assert!(
        failures.is_empty(),
        "fixture failures:\n{}",
        failures.join("\n")
    );
}

fn check_shrunk(name: &str, input: &str, s: &Shrunk, hint: &Hint, failures: &mut Vec<String>) {
    if s.original_bytes != input.len() || s.kept_bytes != s.text.len() {
        failures.push(format!("{name}: byte counts wrong"));
    }
    if s.kept_bytes >= s.original_bytes {
        failures.push(format!("{name}: did not shrink"));
    }
    // shrinking the shrunk text again must pass through or change nothing
    match shrink(&s.text, hint) {
        None => {}
        Some(again) if again.text == s.text => {}
        Some(_) => failures.push(format!("{name}: re-shrinking changed the shrunk text")),
    }
    let with_marker = format!("{}\n{}", s.text, marker("out_0123456789abcdef", s));
    if shrink(&with_marker, hint).is_some() {
        failures.push(format!("{name}: re-shrank text carrying a marker"));
    }
}

#[test]
fn store_roundtrip_on_fixture() {
    let dir = std::env::temp_dir().join(format!("torsyn-shrink-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Store::open(&dir).unwrap();
    let input = fixture("pytest_fail_verbose");
    assert!(!torsyn_shrink::looks_secret(&input));
    let h = store.put(&input).unwrap();
    assert_eq!(store.put(&input).unwrap(), h);
    assert_eq!(store.get(&h, None).unwrap(), input);
    let hits = store.get(&h, Some("assertionerror")).unwrap();
    assert!(!hits.is_empty());
    assert!(hits
        .lines()
        .all(|l| l.to_lowercase().contains("assertionerror")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn small_framework_samples() {
    // jest
    let mut jest =
        String::from("PASS src/a.test.js\nPASS src/b.test.js\nFAIL src/c.test.js\n  calc\n");
    for i in 0..40 {
        jest.push_str(&format!("    ✓ adds case {i} (1 ms)\n"));
    }
    jest.push_str("    ✕ divides by zero (4 ms)\n\n  ● calc › divides by zero\n\n    expect(received).toThrow()\n\n      at Object.<anonymous> (src/c.test.js:12:5)\n\nTest Suites: 1 failed, 2 passed, 3 total\nTests:       1 failed, 40 passed, 41 total\n");
    let s = shrink(&jest, &bash("npx jest")).unwrap();
    assert_eq!(s.kind, "jest");
    for m in [
        "✕ divides by zero",
        "● calc › divides by zero",
        "src/c.test.js:12:5",
        "Tests:       1 failed, 40 passed, 41 total",
        "FAIL src/c.test.js",
    ] {
        assert!(s.text.contains(m), "jest lost {m}");
    }
    // go test
    let mut go = String::new();
    for i in 0..40 {
        go.push_str(&format!(
            "=== RUN   TestParse{i}\n--- PASS: TestParse{i} (0.00s)\n"
        ));
    }
    go.push_str("=== RUN   TestBad\n    parse_test.go:42: got 3, want 4\n--- FAIL: TestBad (0.00s)\nFAIL\nFAIL\texample.com/parse\t0.01s\n");
    let s = shrink(&go, &bash("go test ./...")).unwrap();
    assert_eq!(s.kind, "go-test");
    for m in [
        "parse_test.go:42: got 3, want 4",
        "--- FAIL: TestBad",
        "FAIL\texample.com/parse",
    ] {
        assert!(s.text.contains(m), "go lost {m}");
    }
    // maven surefire
    let mut mvn = String::new();
    for i in 0..30 {
        mvn.push_str(&format!("[INFO] Running com.acme.Case{i}Test\n[INFO] Tests run: 3, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.01 s - in com.acme.Case{i}Test\n"));
    }
    mvn.push_str("[ERROR] Tests run: 2, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.02 s <<< FAILURE! - in com.acme.BadTest\n[ERROR] com.acme.BadTest.sums  Time elapsed: 0.01 s  <<< FAILURE!\norg.opentest4j.AssertionFailedError: expected: <4> but was: <5>\n\tat com.acme.BadTest.sums(BadTest.java:17)\n[INFO] Results:\n[ERROR] Tests run: 92, Failures: 1, Errors: 0, Skipped: 0\n");
    let s = shrink(&mvn, &bash("mvn test")).unwrap();
    assert_eq!(s.kind, "junit");
    for m in [
        "BadTest.java:17",
        "expected: <4> but was: <5>",
        "Tests run: 92, Failures: 1",
    ] {
        assert!(s.text.contains(m), "junit lost {m}");
    }
}
