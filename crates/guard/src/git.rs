//! Repository state for the git rules: one `git status` call, plus a few file reads.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the git rules need to know about a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoState {
    /// Tracked files with uncommitted changes (staged or not), relative to the repo root,
    /// `/`-separated. `None` means "dirty, paths not known".
    pub changed: Option<Vec<String>>,
    /// True if any tracked file has uncommitted changes.
    pub dirty: bool,
    /// True if there are untracked (not ignored) files.
    pub untracked: bool,
    /// The checked-out branch, if any.
    pub branch: Option<String>,
    /// The remote's default branch (from refs/remotes/origin/HEAD), if known.
    pub default_branch: Option<String>,
    /// A stash exists.
    pub has_stash: bool,
    /// The repository's top-level folder.
    pub root: Option<PathBuf>,
}

/// The answer a probe gives for a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitView {
    /// Not inside a git repository.
    NotRepo,
    /// The check was skipped (`check_git = false`): treated as a clean tree.
    Skipped,
    /// Git could not be asked (timeout, error, unknown folder): treated as possibly dirty.
    Unknown,
    /// The repository's state.
    Repo(RepoState),
}

/// Supplies repository state. The real one runs `git status`; tests inject their own.
pub trait GitProbe {
    fn view(&self, dir: &Path) -> GitView;
}

/// Never runs git: every folder reads as skipped.
pub struct NoGit;

impl GitProbe for NoGit {
    fn view(&self, _dir: &Path) -> GitView {
        GitView::Skipped
    }
}

/// A fixed answer for every folder (tests, corpus runs).
pub struct FixedGit(pub GitView);

impl GitProbe for FixedGit {
    fn view(&self, _dir: &Path) -> GitView {
        self.0.clone()
    }
}

/// Runs `git status --porcelain=v1 -b -z` once per folder, with a timeout.
pub struct RealGit {
    pub timeout: Duration,
}

impl Default for RealGit {
    fn default() -> Self {
        RealGit {
            timeout: Duration::from_millis(1500),
        }
    }
}

fn find_git_dir(start: &Path) -> Option<(PathBuf, PathBuf)> {
    // Returns (work tree root, git dir).
    let mut cur = Some(start);
    let mut steps = 0;
    while let Some(dir) = cur {
        steps += 1;
        if steps > 64 {
            break;
        }
        let dotgit = dir.join(".git");
        if dotgit.is_dir() {
            return Some((dir.to_path_buf(), dotgit));
        }
        if dotgit.is_file() {
            if let Ok(text) = std::fs::read_to_string(&dotgit) {
                if let Some(rest) = text.trim().strip_prefix("gitdir:") {
                    let p = PathBuf::from(rest.trim());
                    let p = if p.is_absolute() { p } else { dir.join(p) };
                    return Some((dir.to_path_buf(), p));
                }
            }
        }
        cur = dir.parent();
    }
    None
}

fn common_dir(git_dir: &Path) -> PathBuf {
    if let Ok(text) = std::fs::read_to_string(git_dir.join("commondir")) {
        let p = PathBuf::from(text.trim());
        return if p.is_absolute() { p } else { git_dir.join(p) };
    }
    git_dir.to_path_buf()
}

fn read_default_branch(common: &Path) -> Option<String> {
    let text = std::fs::read_to_string(common.join("refs/remotes/origin/HEAD")).ok()?;
    let r = text.trim().strip_prefix("ref:")?.trim();
    r.strip_prefix("refs/remotes/origin/")
        .map(|s| s.to_string())
}

fn has_stash(common: &Path) -> bool {
    if common.join("refs/stash").is_file() {
        return true;
    }
    std::fs::read_to_string(common.join("packed-refs"))
        .map(|t| t.lines().any(|l| l.ends_with(" refs/stash")))
        .unwrap_or(false)
}

pub(crate) fn parse_porcelain(out: &str) -> RepoState {
    let mut st = RepoState {
        changed: Some(Vec::new()),
        ..Default::default()
    };
    let mut entries = out.split('\0').peekable();
    while let Some(e) = entries.next() {
        if e.is_empty() {
            continue;
        }
        if let Some(head) = e.strip_prefix("## ") {
            // On an unborn branch (`git init`, no commits) there is nothing to push or lose,
            // and the name is only git's init default: leave the branch unknown.
            if head.starts_with("No commits yet on ") || head.starts_with("Initial commit on ") {
                continue;
            }
            let name = head.split("...").next().unwrap_or("");
            let name = name.split(' ').next().unwrap_or("");
            if !name.is_empty() && name != "HEAD" {
                st.branch = Some(name.to_string());
            }
            continue;
        }
        if e.len() < 3 {
            continue;
        }
        let (xy, path) = e.split_at(2);
        let path = path.trim_start_matches(' ');
        match xy {
            "??" => st.untracked = true,
            "!!" => {}
            _ => {
                st.dirty = true;
                if let Some(v) = st.changed.as_mut() {
                    v.push(path.to_string());
                }
                if xy.starts_with('R') || xy.starts_with('C') {
                    // The original path follows as its own entry.
                    if let Some(orig) = entries.next() {
                        if let Some(v) = st.changed.as_mut() {
                            v.push(orig.to_string());
                        }
                    }
                }
            }
        }
    }
    st
}

impl GitProbe for RealGit {
    fn view(&self, dir: &Path) -> GitView {
        let (root, git_dir) = match find_git_dir(dir) {
            Some(x) => x,
            None => return GitView::NotRepo,
        };
        let child = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "status",
                "--porcelain=v1",
                "-b",
                "-z",
                "--untracked-files=normal",
                "--ignore-submodules=dirty",
            ])
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(_) => return GitView::Unknown,
        };
        let mut stdout = match child.stdout.take() {
            Some(s) => s,
            None => return GitView::Unknown,
        };
        let reader = std::thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break None,
            }
        };
        let out = reader.join().unwrap_or_default();
        match status {
            Some(s) if s.success() => {}
            _ => return GitView::Unknown,
        }
        let text = String::from_utf8_lossy(&out);
        let mut st = parse_porcelain(&text);
        let common = common_dir(&git_dir);
        st.default_branch = read_default_branch(&common);
        st.has_stash = has_stash(&common);
        st.root = Some(root);
        GitView::Repo(st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status() {
        let out =
            "## feature/x...origin/feature/x [ahead 1]\0 M src/a.rs\0?? new.txt\0R  b.rs\0a.rs\0";
        let st = parse_porcelain(out);
        assert_eq!(st.branch.as_deref(), Some("feature/x"));
        assert!(st.dirty && st.untracked);
        assert_eq!(st.changed.unwrap(), vec!["src/a.rs", "b.rs", "a.rs"]);
        let st = parse_porcelain("## No commits yet on master\0");
        assert_eq!(st.branch, None);
        assert!(!st.dirty && !st.untracked);
        let st = parse_porcelain("## HEAD (no branch)\0");
        assert_eq!(st.branch, None);
    }
}
