//! Package-manager and build noise: download/compile/progress lines from
//! cargo, npm/pnpm/yarn, pip/setuptools, maven/gradle. Warnings and errors
//! are never noise.

use crate::fold::{contains_ci, is_important};

const CARGO_VERBS: &[&str] = &[
    "Compiling",
    "Checking",
    "Downloaded",
    "Downloading",
    "Fresh",
    "Dirty",
    "Blocking",
    "Locking",
    "Adding",
    "Updating",
    "Unpacking",
    "Packaging",
    "Documenting",
    "Building",
    "Installing",
    "Installed",
    "Replacing",
    "Removed",
    "Packaged",
    "Verifying",
    "Uploading",
    "Archiving",
];

const PIP_PREFIXES: &[&str] = &[
    "Collecting ",
    "Using cached ",
    "Requirement already satisfied",
    "Requirement already up-to-date",
    "Obtaining ",
    "Processing ",
    "Installing build dependencies",
    "Getting requirements to build",
    "Preparing metadata",
    "Preparing wheel metadata",
    "Building wheel",
    "Building wheels for collected packages",
    "Created wheel",
    "Stored in directory",
    "Looking in indexes",
    "Looking in links",
    "Installing collected packages",
    "Running command ",
    "Using pip ",
    "Link requires",
    "Skipping link",
    "Found link",
    "Source in ",
    "Removed build tracker",
    "Created temporary directory",
    "Initialized build tracking",
    "Created build tracker",
    "Entered build tracker",
    "Non-user install",
    "Defaulting to user installation",
    "Ignoring indexes",
    "Fetched page",
    "Getting page",
    "Starting new HTTPS connection",
    "Found index url",
    "Skipping because",
    "Given no hashes",
    "Added ",
    "Building editable for",
    "Created wheel for",
    "Attempting uninstall",
    "Found existing installation",
    "Uninstalling ",
    "Successfully uninstalled",
    "Will install",
    "Copying ",
    "Destination directory",
    "Removing source in",
    "Running setup.py",
];

const SETUPTOOLS_PREFIXES: &[&str] = &[
    "copying ",
    "creating ",
    "writing ",
    "adding '",
    "reading manifest",
    "removing ",
    "installing to ",
    "Copying ",
    "byte-compiling ",
    "warning: no files found matching",
];

const DOWNLOAD_PREFIXES: &[&str] = &[
    "[INFO] Downloading from",
    "[INFO] Downloaded from",
    "Downloading from ",
    "Downloaded from ",
    "Download https://",
    "Download http://",
    "Downloading https://",
    "Downloading http://",
];

/// Label for a build/install noise line, or `None` to keep it.
pub fn build_noise(line: &str) -> Option<&'static str> {
    let t = line.trim_start();
    if t.is_empty() {
        return None;
    }
    // Strong patterns: noise even when a crate name contains "error".
    let first = t.split_whitespace().next().unwrap_or("");
    if CARGO_VERBS.contains(&first) && t.len() > first.len() {
        return Some(match first {
            "Compiling" | "Checking" | "Documenting" | "Building" => "compiling",
            "Downloaded" | "Downloading" | "Unpacking" => "downloads",
            "Fresh" | "Dirty" => "fresh/dirty",
            _ => "cargo steps",
        });
    }
    if t.starts_with("Running `") || t.starts_with("Running \"") {
        return Some("compiler invocations");
    }
    if t.starts_with("Progress: resolved") || is_progress_bar(t) {
        return Some("progress");
    }
    for p in DOWNLOAD_PREFIXES {
        if t.starts_with(p) {
            return Some("downloads");
        }
    }
    // Weak patterns: yield to anything that looks like a warning or error.
    let npm_keep = [
        "npm verbose stack",
        "npm verb stack",
        "npm verbose exit",
        "npm verb exit",
    ];
    if is_important(line) || npm_keep.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    if t.starts_with("npm http")
        || t.starts_with("npm timing")
        || t.starts_with("npm sill")
        || t.starts_with("npm verb")
        || t.starts_with("npm info")
        || t.starts_with("npm notice")
    {
        return Some("npm log");
    }
    for p in PIP_PREFIXES {
        if t.starts_with(p) {
            return Some("pip steps");
        }
    }
    if let Some(cmd) = t.strip_prefix("running ") {
        // setuptools: `running build_py`; not `running 73 tests`
        if !cmd.is_empty() && cmd.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            return Some("setup steps");
        }
        return None;
    }
    for p in SETUPTOOLS_PREFIXES {
        if t.starts_with(p) {
            return Some("setup steps");
        }
    }
    if is_build_script_line(t) {
        return Some("build-script output");
    }
    None
}

/// `[serde 1.0.200] cargo:rerun-if-changed=build.rs` (cargo -vv).
fn is_build_script_line(t: &str) -> bool {
    if !t.starts_with('[') {
        return false;
    }
    let Some(close) = t.find("] ") else {
        return false;
    };
    let inner = &t[1..close];
    let mut parts = inner.split(' ');
    let (Some(name), Some(ver), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !name.is_empty() && ver.bytes().next().is_some_and(|b| b.is_ascii_digit()) && ver.contains('.')
}

/// Lines that are mostly a drawn bar: `━━━━━━ 1.2/3.4 MB 5.0 MB/s` or
/// `[#####     ] 50%`.
fn is_progress_bar(t: &str) -> bool {
    let bar = t
        .chars()
        .filter(|c| {
            matches!(
                c,
                '━' | '█'
                    | '▉'
                    | '▊'
                    | '▋'
                    | '▌'
                    | '▍'
                    | '▎'
                    | '▏'
                    | '░'
                    | '▒'
                    | '▓'
                    | '╸'
                    | '╺'
                    | '■'
            )
        })
        .count();
    if bar >= 5 {
        return true;
    }
    let hashes = t.bytes().filter(|b| *b == b'#' || *b == b'=').count();
    hashes >= 10 && t.contains('%') && !contains_ci(t, "error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_noise() {
        assert_eq!(
            build_noise("   Compiling thiserror v1.0.69"),
            Some("compiling")
        );
        assert_eq!(
            build_noise("     Running `rustc --crate-name x --cap-lints warn`"),
            Some("compiler invocations")
        );
        assert_eq!(
            build_noise("[serde 1.0.219] cargo:rerun-if-changed=build.rs"),
            Some("build-script output")
        );
        assert_eq!(build_noise("[serde 1.0.219] cargo:warning=oops"), None);
        assert_eq!(build_noise("warning: unused variable: `x`"), None);
        assert_eq!(
            build_noise("    Finished `dev` profile [unoptimized] target(s) in 1.2s"),
            None
        );
        assert_eq!(
            build_noise("     Running unittests src/lib.rs (target/debug/deps/x-1)"),
            None
        );
    }

    #[test]
    fn pip_noise() {
        assert_eq!(build_noise("Collecting requests"), Some("pip steps"));
        assert_eq!(
            build_noise("   ━━━━━━━━━━━━━━━━━━━━ 1.2/1.2 MB 3.0 MB/s eta 0:00:00"),
            Some("progress")
        );
        assert_eq!(build_noise("ERROR: Could not find a version"), None);
        assert_eq!(build_noise("Successfully installed foo-1.0"), None);
        assert_eq!(build_noise("  running build_py"), Some("setup steps"));
        assert_eq!(build_noise("running 73 tests"), None);
    }
}
