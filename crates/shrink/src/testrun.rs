//! Test reports (pytest, cargo test/nextest, jest, vitest, mocha, go test,
//! JUnit/Maven, dotnet, unittest): passing/skipped test lines and build noise
//! are folded into counts; everything else (failures, tracebacks, captured
//! output, summaries, warnings) is kept verbatim.

use crate::build::build_noise;

/// Label for a line that only reports a passing/skipped test, or `None`.
pub fn test_noise(line: &str) -> Option<&'static str> {
    let t = line.trim_start();
    if t.is_empty() {
        return None;
    }
    // pytest -v: `tests/test_x.py::test_y PASSED [ 10%]`
    if t.contains("::") && !t.contains(" FAILED") && !t.contains(" ERROR") {
        if t.contains(" PASSED") || t.contains(" XPASS") {
            return Some("passed");
        }
        if t.contains(" SKIPPED") || t.contains(" XFAIL") {
            return Some("skipped");
        }
    }
    // pytest default progress: `tests/test_x.py ....s.  [ 40%]`
    if let Some((file, rest)) = t.split_once(' ') {
        if file.ends_with(".py") {
            let rest = rest.trim();
            let rest = match rest.rfind('[') {
                Some(i) if rest.ends_with("%]") => rest[..i].trim_end(),
                _ => rest,
            };
            if !rest.is_empty() && rest.bytes().all(|b| matches!(b, b'.' | b's' | b'x' | b'X')) {
                return Some("passed");
            }
        }
    }
    // cargo test / unittest: `test a::b ... ok`
    if t.ends_with(" ... ok") {
        return Some("passed");
    }
    if t.ends_with(" ... ignored") || t.contains(" ... ignored, ") || t.contains(" ... skipped") {
        return Some("skipped");
    }
    // cargo nextest
    if t.starts_with("PASS [") {
        return Some("passed");
    }
    if t.starts_with("SKIP [") {
        return Some("skipped");
    }
    // jest / vitest / mocha
    if t.starts_with('✓') || t.starts_with('√') || t.starts_with('✔') {
        return Some("passed");
    }
    if t.starts_with("○ skipped") || t.starts_with('↓') {
        return Some("skipped");
    }
    if line.starts_with("PASS ") {
        return Some("passed suites");
    }
    // go test
    if t.starts_with("=== RUN")
        || t.starts_with("=== PAUSE")
        || t.starts_with("=== CONT")
        || t.starts_with("=== NAME")
    {
        return Some("go run lines");
    }
    if t.starts_with("--- PASS:") {
        return Some("passed");
    }
    if t.starts_with("--- SKIP:") {
        return Some("skipped");
    }
    if line.starts_with("ok  ") || line.starts_with("ok\t") {
        return Some("passed packages");
    }
    if line.starts_with('?') && line.contains("[no test files]") {
        return Some("packages without tests");
    }
    // JUnit / Maven surefire
    if t.starts_with("[INFO] Running ") {
        return Some("running classes");
    }
    if t.starts_with("[INFO] Tests run:")
        && t.contains("Time elapsed")
        && t.contains("Failures: 0, Errors: 0")
    {
        return Some("passed classes");
    }
    // dotnet test
    if line.starts_with(' ') && t.starts_with("Passed ") {
        return Some("passed");
    }
    build_noise(line)
}

/// Guess the framework from the command (content decides between generic
/// runners such as `npm test`). `None`: not a test command.
pub fn framework(cmd: &str, text: &str) -> Option<&'static str> {
    let c = cmd.to_ascii_lowercase();
    if c.trim().is_empty() {
        return None;
    }
    if c.contains("pytest") || c.contains("py.test") {
        return Some("pytest");
    }
    if c.contains("cargo test") || c.contains("cargo nextest") {
        return Some("cargo-test");
    }
    if c.contains("vitest") {
        return Some("vitest");
    }
    if c.contains("jest") {
        return Some("jest");
    }
    if c.contains("go test") {
        return Some("go-test");
    }
    if (c.contains("mvn") || c.contains("gradle")) && c.contains("test") {
        return Some("junit");
    }
    let generic = [
        "npm test",
        "npm run test",
        "yarn test",
        "pnpm test",
        "bun test",
        "dotnet test",
        "unittest",
        "mocha",
        "tox",
        "nox",
        "make test",
        "ctest",
        "phpunit",
        "rspec",
        "node --test",
        "deno test",
    ];
    if generic.iter().any(|g| c.contains(g)) {
        return Some(from_content(text).unwrap_or("test"));
    }
    None
}

/// Guess the framework from the content alone.
pub fn from_content(text: &str) -> Option<&'static str> {
    if text.contains("test session starts") || text.contains("short test summary info") {
        return Some("pytest");
    }
    if text.contains("test result: ") && text.contains("running ") {
        return Some("cargo-test");
    }
    if text.contains("Test Suites:") {
        return Some("jest");
    }
    if text.contains(" Test Files ") {
        return Some("vitest");
    }
    if text.contains("--- FAIL:") || text.contains("=== RUN ") {
        return Some("go-test");
    }
    if text.contains("Tests run:") && text.contains("Failures:") {
        return Some("junit");
    }
    if text.contains("\nℹ tests ") && text.contains("\nℹ pass ") {
        return Some("test"); // node --test spec reporter
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passing_lines() {
        assert_eq!(
            test_noise("tests/test_a.py::test_ok PASSED                 [ 10%]"),
            Some("passed")
        );
        assert_eq!(
            test_noise("tests/test_a.py::test_bad FAILED                 [ 20%]"),
            None
        );
        assert_eq!(
            test_noise("tests/test_a.py ......s..   [ 30%]"),
            Some("passed")
        );
        assert_eq!(test_noise("tests/test_a.py ...F..   [ 30%]"), None);
        assert_eq!(test_noise("test parse::error_paths ... ok"), Some("passed"));
        assert_eq!(test_noise("test parse::bad ... FAILED"), None);
        assert_eq!(test_noise("  ✓ adds numbers (3 ms)"), Some("passed"));
        assert_eq!(test_noise("  ✕ subtracts (5 ms)"), None);
        assert_eq!(test_noise("--- PASS: TestX (0.00s)"), Some("passed"));
        assert_eq!(test_noise("--- FAIL: TestY (0.00s)"), None);
        assert_eq!(
            test_noise("ok  \texample.com/pkg\t0.01s"),
            Some("passed packages")
        );
        assert_eq!(test_noise("test result: ok. 3 passed; 0 failed"), None);
    }

    #[test]
    fn detects_frameworks() {
        assert_eq!(framework("python -m pytest -q", ""), Some("pytest"));
        assert_eq!(framework("npm test", "Test Suites: 1 failed"), Some("jest"));
        assert_eq!(framework("npm test", "nothing"), Some("test"));
        assert_eq!(framework("ls", "nothing"), None);
        assert_eq!(framework("", "test session starts"), None);
        assert_eq!(from_content("== test session starts =="), Some("pytest"));
    }
}
