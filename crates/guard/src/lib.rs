//! Torsyn's destructive-command guard.
//!
//! [`check`] reads one shell command an AI coding agent is about to run and answers
//! [`Verdict::Allow`], [`Verdict::Ask`] (recoverable but costly: confirm first) or
//! [`Verdict::Deny`] (catastrophic). It parses the command (quotes, chains, pipes,
//! substitutions, heredocs, `bash -c` / `pwsh -Command` / `cmd /c` strings), follows `cd`,
//! and judges each simple command by what it would destroy. Text that is only data
//! (commit messages, echo arguments, grep patterns, comments, heredoc bodies) never triggers.
//!
//! It is pure computation except for one optional `git status` call, made only when a git
//! command's safety depends on uncommitted work (`Context::check_git`).
//!
//! See README.md for the rule list and the measured catch and false-alarm rates.

mod analyze;
mod git;
mod lex;
mod paths;
mod targets;

use std::path::{Path, PathBuf};

pub use git::{FixedGit, GitProbe, GitView, NoGit, RealGit, RepoState};

/// The shell a command is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shell {
    Bash,
    PowerShell,
}

/// What the guard thinks of a command.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// Run it.
    Allow,
    /// Recoverable but costly: confirm with the user first.
    Ask { reason: String },
    /// Catastrophic: do not run.
    Deny { reason: String },
}

impl Verdict {
    pub fn is_allow(&self) -> bool {
        matches!(self, Verdict::Allow)
    }

    /// The reason, if not allowed.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Verdict::Allow => None,
            Verdict::Ask { reason } | Verdict::Deny { reason } => Some(reason),
        }
    }
}

/// Where and how the command runs.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    /// The working directory the agent's shell is in (the project).
    pub cwd: &'a Path,
    pub shell: Shell,
    /// The user's home folder, if known.
    pub home: Option<&'a Path>,
    /// Temp folders whose contents are scratch ($TMPDIR, %TEMP%). /tmp and the usual
    /// system temp folders are always included.
    pub temp_dirs: &'a [PathBuf],
    /// Run `git status` when a git command's safety depends on uncommitted work.
    /// With `false` the tree is treated as clean (for tests).
    pub check_git: bool,
}

/// A verdict plus the id of the rule that produced it (`""` when allowed).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub verdict: Verdict,
    pub rule: &'static str,
}

/// Checks one shell command. Never panics; anything it can't read fails toward `Ask`.
pub fn check(command: &str, ctx: &Context) -> Verdict {
    check_detailed(command, ctx).verdict
}

/// Like [`check`], and also names the rule that fired.
pub fn check_detailed(command: &str, ctx: &Context) -> Finding {
    if ctx.check_git {
        check_with_git(command, ctx, &RealGit::default())
    } else {
        check_with_git(command, ctx, &NoGit)
    }
}

/// Like [`check_detailed`], with the repository state supplied by `git`.
pub fn check_with_git(command: &str, ctx: &Context, git: &dyn GitProbe) -> Finding {
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let env = analyze::Env::new(ctx, git);
        env.run(command)
    }));
    match run {
        Ok(acc) => {
            let verdict = match acc.level {
                analyze::Level::Allow => Verdict::Allow,
                analyze::Level::Ask => Verdict::Ask { reason: acc.reason },
                analyze::Level::Deny => Verdict::Deny { reason: acc.reason },
            };
            Finding {
                verdict,
                rule: acc.rule,
            }
        }
        Err(_) => Finding {
            verdict: Verdict::Ask {
                reason:
                    "The guard could not read this command. Check it yourself before running it."
                        .into(),
            },
            rule: "internal-error",
        },
    }
}

/// True if an edit to `path` would land outside `boundary`. Resolves `~`, `..`, relative
/// paths (against `cwd`), symlinks where they exist, Windows drive letters and case, both
/// separators, and compares whole components (so `/src` does not contain `/src-old`).
/// A path that starts with an unresolvable variable counts as outside.
pub fn outside_boundary(path: &str, cwd: &Path, boundary: &Path) -> bool {
    std::panic::catch_unwind(|| paths::outside_boundary_impl(path, cwd, boundary)).unwrap_or(true)
}

/// Best effort: paths a shell command writes or deletes (redirections, `tee`, `rm`, `mv`,
/// `cp` destinations, `sed -i`, `Remove-Item`, `Set-Content`, `Out-File`, ...). Relative paths
/// that follow a `cd` are joined to it. Paths are returned as written (`~`, `$VAR` kept).
pub fn write_targets(command: &str, shell: Shell) -> Vec<String> {
    let lang = match shell {
        Shell::Bash => lex::Lang::Bash,
        Shell::PowerShell => lex::Lang::Pwsh,
    };
    std::panic::catch_unwind(|| targets::write_targets_impl(command, lang)).unwrap_or_default()
}
