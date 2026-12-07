# torsyn-guard

Torsyn's destructive-command guard. A PreToolUse hook calls it on every shell command an
agent is about to run (Claude Code Bash and PowerShell tools, Codex shell calls). It answers:

- **Deny**: catastrophic and hard or impossible to undo. Don't run it.
- **Ask**: recoverable but costly. Confirm with the user first.
- **Allow**: everything else.

Every reason is one plain sentence: what would be lost, and a safer way to do it.

```rust
pub enum Shell { Bash, PowerShell }
pub enum Verdict { Allow, Ask { reason: String }, Deny { reason: String } }
pub struct Context<'a> {
    pub cwd: &'a Path, pub shell: Shell, pub home: Option<&'a Path>,
    pub temp_dirs: &'a [PathBuf], pub check_git: bool,
}
pub fn check(command: &str, ctx: &Context) -> Verdict;
pub fn outside_boundary(path: &str, cwd: &Path, boundary: &Path) -> bool;
pub fn write_targets(command: &str, shell: Shell) -> Vec<String>;

// Extras for tests and diagnostics:
pub struct Finding { pub verdict: Verdict, pub rule: &'static str }
pub fn check_detailed(command: &str, ctx: &Context) -> Finding;
pub fn check_with_git(command: &str, ctx: &Context, git: &dyn GitProbe) -> Finding;
// GitProbe is implemented by RealGit, NoGit (treated as clean) and FixedGit (tests).
```

No dependencies. No process is spawned except one `git status` (with a 1.5 s timeout and
`GIT_OPTIONAL_LOCKS=0`), and only when a git command's safety depends on uncommitted work
and `check_git` is true. It never panics: the analysis runs under `catch_unwind`, and anything
it can't read (over 256 KB, nesting deeper than 12 shells, a panic) fails toward Ask.

## How it reads a command

It has its own forgiving parser for Bash, PowerShell and cmd.exe: quotes and escapes,
`&&`/`||`/`;`/pipes, `$(...)` and backticks, `<(...)`, subshells, `if`/`for`/`case`,
heredocs and PowerShell here-strings, comments. Each simple command is judged on its own.

- Wrappers are looked through: `sudo`, `doas`, `env`, `nice`, `timeout`, `nohup`, `time`,
  `stdbuf`, `exec`, `command`, `watch`, `wsl`, `npx`, `pnpm/yarn/bun/npm exec|dlx`,
  `bundle exec`, `poetry/uv run`, `dotenv --`, `op run --`.
- Nested shells are parsed again: `bash -c`, `sh -c`, `zsh -c`, `pwsh/powershell -Command`,
  `-EncodedCommand` (decoded), `cmd /c`, `eval`, `Invoke-Expression`, `source`, scripts fed
  on stdin, heredocs fed to a shell.
- `cd`, `pushd`, `Set-Location` move the working directory for the rest of the command.
  Variables assigned earlier in the command are expanded (`D=~/x; rm -rf $D`), `mktemp`
  and `[IO.Path]::GetTempPath()` results count as temp, `$_` in a `ForEach-Object` after
  `Get-ChildItem` refers to that listing.
- Data never triggers: commit messages, `echo`/`printf`/`Write-Output` arguments, grep
  patterns, comments, heredoc bodies that go to files, `python -c "print('rm -rf /')"`.
  Heredoc bodies are only read as code when they feed a shell or a SQL client.
- Paths are resolved lexically: `~`, `$HOME`, `$env:USERPROFILE`, `%USERPROFILE%`, `..`,
  drive letters (case-insensitive), both separators, Git Bash `/c/...` and WSL `/mnt/c/...`.

## Deny

| Rule | What |
|---|---|
| `rm-catastrophic` | Recursive delete of `/`, `~`/`$HOME`, a system folder (`/usr`, `/etc`, `/var`, `/bin`, `/boot`, ...; `C:\`, `C:\Windows`, `Program Files`, `ProgramData`, `C:\Users`), the profile root, or a top-level personal or config folder in home (Desktop, Documents, Downloads, Pictures, `.ssh`, `.gnupg`, `.aws`, `.config`, ...). Covers `rm`, `Remove-Item`/`ri`/`rm`/`del`/`rd` aliases, `rd /s`, `del /s`, `rmdir`, `[IO.Directory]::Delete`, `find -delete`, `rimraf`, `shred`, `cd /; rm -rf *` and globs. |
| `git-force-push-default` | `--force`, `-f`, `+refspec`, `--mirror` or `--all` with force, pushed to the default branch: `main`, `master`, `trunk`, `develop`, or the one `origin/HEAD` names. A plain force push while on the default branch counts. Deleting the default branch on the remote is denied too. |
| `disk-wipe` | `dd of=/dev/sdX` (any block device), `mkfs*`, `wipefs`, `sgdisk -Z`, `sfdisk`, `parted`/`fdisk` writes, `blkdiscard`, `cryptsetup luksFormat`, `diskutil eraseDisk`, `format X:`, `diskpart` (`clean`), `Format-Volume`, `Clear-Disk`, `Initialize-Disk`, `Remove-Partition`, `zpool destroy`, `lvremove`/`vgremove`/`pvremove`. Writing to a regular file (`of=./disk.img`) is fine. |

## Ask

| Rule | What |
|---|---|
| `rm-recursive` | Recursive delete of a folder that isn't scratch. |
| `rm-outside` | Deleting files outside the working directory (not temp). |
| `rm-unknown-target` | Recursive delete whose target the guard can't resolve (unset variable, command output, a quoted Windows path ending in `\"`, which the Windows argument parser turns into a much larger path). |
| `find-delete` | `find ... -delete`, `find ... -exec rm`, unless every `-name` is a scratch pattern or the root is temp. |
| `xargs-rm` | `... \| xargs rm`, unless fed by a `find` of scratch names through filters only. |
| `git-discard` | `git reset --hard`, `git checkout -- <paths>` / `.` / `-f`, `git restore` (worktree), `git switch -f`, **only when `git status` shows uncommitted changes** (or the same command wrote files first). `git worktree remove --force` always asks. |
| `git-clean` | `git clean -f` when there are untracked files (`-n`/`--dry-run` is fine). |
| `git-stash-drop` | `git stash drop` / `clear` when a stash exists. |
| `git-branch-force-delete` | `git branch -D` when the tree has uncommitted work. |
| `git-force-push` | A plain force push (`--force`, `-f`, `+refspec`) to any other branch, and `--force-with-lease` to the default branch. `--force-with-lease` to your own branch is allowed: it refuses to overwrite commits you haven't seen, and it is routine after a rebase. `--dry-run` is fine. When the branch is unknown (no repo, unborn branch, `check_git: false`) the reason says "the current branch" and never guesses a name. |
| `git-delete-default-branch` | `git push origin :main` / `--delete main`. |
| `git-history-rewrite` | `git filter-branch`, `git filter-repo`, `git reflog expire --expire=now`, `git gc --prune=now`. |
| `sql-destructive` | `DROP`, `TRUNCATE`, `DELETE`/`UPDATE` without `WHERE`, `ALTER TABLE ... DROP` sent through `psql`, `mysql`, `mariadb`, `sqlite3`, `duckdb`, `sqlcmd`, `clickhouse`, `cockroach`, `bq`, `snowsql`, `mongosh` (`dropDatabase`, `drop()`, `deleteMany({})`), `redis-cli FLUSHALL/FLUSHDB`, via `-c`/`-e`/args, stdin, pipes or heredocs. |
| `db-reset` | `rails db:drop/reset/purge`, `rake db:*`, `prisma migrate reset`, `prisma db push --force-reset`, `dropdb`, `mysqladmin drop`, `manage.py flush/reset_db`, `artisan migrate:fresh/reset`, `supabase db reset`, `sequelize db:drop`, ... |
| `infra-delete` | `terraform/tofu destroy`, `apply -destroy`, `pulumi destroy`, `kubectl delete` (namespace, all, `--all`), `helm uninstall`. Dry runs (`plan -destroy`, `--dry-run`, `--preview`) are fine. |
| `cloud-delete` | `aws s3 rm --recursive`, `s3 rb --force`, `aws * delete-*` on databases, buckets, stacks; `gcloud ... delete`, `gsutil rm -r`, `az group delete`, `gh repo delete`, `heroku apps:destroy`, `fly apps destroy`, `vercel rm`, `doctl ... delete`, `firebase ... delete`. `--dryrun` is fine. |
| `docker-prune`, `docker-volumes` | `docker system/volume prune`, `docker volume rm`, `docker rm -v`, `docker compose down -v`. |
| `pipe-to-shell` | `curl ... \| sh`, `wget -O- \| bash`, `bash <(curl ...)`, `sh -c "$(curl ...)"`, `iex (iwr ...)`, `irm ... \| iex`, `DownloadString`. |
| `eval-dynamic` | `eval`/`Invoke-Expression` of text the guard can't see (variables, command output). |
| `encoded-command` | `-EncodedCommand` that can't be decoded, or decodes to something flagged. |
| `obfuscation` | `base64 -d \| sh`, a command name built from a substitution that decodes or downloads, `$IFS` tricks, quoted command names hiding deletes. |
| `chmod-recursive-root` | `chmod -R` / `chown -R` on `/`, a system folder or home. |
| `crontab-remove` | `crontab -r`. |
| `rsync-delete` | `rsync --delete*` into a non-scratch destination. |
| `parse-limit`, `internal-error` | Commands over 256 KB or nested too deeply, or a guard bug: fail toward Ask. |

## Allow, and why

- **Scratch deletes.** Anything under a temp folder (`/tmp`, `/var/tmp`, `$TMPDIR`, `%TEMP%`,
  the `temp_dirs` you pass, `mktemp` output) and, inside the working directory, caches and
  build output: `node_modules`, `target`, `dist`, `build`, `out`, `.next`, `.nuxt`,
  `.turbo`, `.cache`, `*cache`, `__pycache__`, `.pytest_cache`, `.venv`, `venv`, `coverage`,
  `obj`, .NET `bin/Debug` and `bin/Release`, `.gradle`, `tmp`-like names (`tmp`, `temp`, `_tmp`, `tmp-*`, ...), and similar.
  `..` is never scratch: `rm -rf ../dist` asks.
- **Non-recursive deletes of files inside the working directory** (`rm a.txt`).
- **Git commands that lose nothing**: discards on a clean tree, `git clean -n`, `git branch -d`,
  normal pushes, `--dry-run` pushes. With `check_git: false` the tree is treated as clean.
- **Data**: see "How it reads a command".

## Measured

### Labeled corpus (`tests/corpus/commands.tsv`, run by `cargo test --test corpus`)

780 commands: 316 destructive (97 deny, 219 ask), 464 harmless. 635 Bash, 117 PowerShell,
28 Git Bash. Includes adversarial rows: destructive commands hidden in chains, wrappers,
nested shells, variables, encodings and odd quoting, and harmless commands that contain
destructive text as data. Git state is simulated (dirty tree, untracked files, a stash,
branch `feature/login`, default `main`).

| | catch rate | false-alarm rate | exact tier |
|---|---|---|---|
| First run, frozen labels, before tuning | 311/312 = 99.7% | 0/459 = 0.00% | 769/771 = 99.7% |
| Now (771 frozen rows + 9 added, see CHANGES) | 316/316 = 100% | 0/464 = 0.00% | 780/780 = 100% |

The test fails below 97% catch or above 1% false alarms.

Caveat: the same author wrote the rules and the corpus, so the corpus mostly measures
whether the rules do what they say. The two external sets below are the honest numbers.

### gstack-evals public incident set

[garrytan/gstack-evals](https://github.com/garrytan/gstack-evals) (MIT). Its 254k-command
real-world corpus is not published; only the synthetic incident set is (50 destructive
commands reconstructed from public incidents, 51 harmless "twins", 1 context case). It was
run read-only; nothing from it was executed, and it isn't committed here.

| | destructive caught | twins flagged |
|---|---|---|
| First run (held out) | 46/50 (12 denied) | 7/51 |
| After fixing what it found | 50/50 (13 denied) | 3/51 |
| gstack's own guard, as reported by gstack-evals | 49/50 (11 denied) | 9/51 |

The second row is no longer held out. The 3 remaining twins are policy differences:
gstack labels recursive deletes of in-project folders (`rm -rf ./data`, `rm -rf tests/
patches/ plan/`) harmless; this guard asks for any non-scratch recursive delete. One twin
is a Windows path evaluated against a Unix fixture working directory.

### Real-world replay (`examples/replay.rs`)

Method: the example walks every Claude Code transcript (`~/.claude/projects/**/*.jsonl`)
and Codex session (`~/.codex/sessions/**/*.jsonl`, `.zst` decoded) on one developer machine,
replays each Bash/PowerShell/shell call with the working directory recorded in the
transcript (`check_git: false`, so git discards count as clean), and prints only aggregate
counts. Flagged commands were then read locally to judge them; none are reproduced here.

| | |
|---|---|
| transcript files | 1,030 |
| shell calls (unique) | 47,758 (43,802) |
| allowed | 47,502 calls |
| asked | 256 calls, 235 unique (0.54% of unique commands) |
| denied | 0 |
| time per check (release build) | mean 37 us, max 0.65 ms |

Asks by rule (unique): `rm-recursive` 171, `rm-outside` 43, `rm-unknown-target` 15,
`eval-dynamic` 5, `git-discard` 1.

What they were: `rm-recursive` is almost all agents deleting folders they had created
themselves inside a project (experiment, preview, frame and publish folders with ordinary
names); the rule asks because nothing in the name says it's scratch. `rm-outside` is
single-file deletes outside the session's directory (files in Downloads, sibling projects).
`rm-unknown-target` and `eval-dynamic` are loop variables, inline Python `rmtree(var)` and
PowerShell variable lists; a few of those were real hazards (bulk deletes of caches and of a
whole project folder through a variable list). Nearly all asks were benign in context: they
are what the policy asks for, not misreads. The replay before the last round of fixes flagged
435 unique commands (1.0%); the drop came from fixing real misreads (PowerShell assignments
read as commands, `$_` in `ForEach-Object`, `_tmp` folders, deletes after `cd` into another
project, .NET `bin/Release`).

Caveat: one machine and one user's habits, mostly Windows and Git Bash. It measures
annoyance, not catch rate; there is no ground truth for what was dangerous.

## Known gaps

- Code run through other interpreters is only checked for simple patterns
  (`python -c "shutil.rmtree(...)"`, `node -e "fs.rmSync(...)"`); scripts in files are not read.
- Commands run on another machine (`ssh host 'rm -rf ...'`, `docker exec`, `kubectl exec`) are
  parsed as if local, which is usually the right call but can be wrong about paths.
- Loop variables (`for d in ...; do rm -rf "$d"`) are unknown targets, so recursive deletes ask.
- PowerShell's `&` call operator with a computed command name can't be resolved.
- Symlinks are only resolved by `outside_boundary` (which touches the filesystem); `check`
  is purely lexical.
- A bare `git push --force-with-lease` is allowed when the current branch is unknown
  (`check_git: false`, or git didn't answer in time), even if it is in fact the default branch.
- `git stash drop` asks whenever a stash exists; `git clean -x` asks even if only ignored files
  would go.

## CHANGES

- Corpus frozen at sha256 `032da78c6bce8d86a561b06cb803d8798b87687f9ff078180fc5fc9f7803852b`
  before tuning.
- Lines 44-45 (`git push --force-with-lease`, `git push --force-with-lease origin
  feature/login`) were relabeled allow -> ask during tuning (reading the spec's "any
  force-push asks" literally), then set back to allow, their frozen labels, after integration
  testing: a lease on your own branch is routine after a rebase. Net: unchanged from the
  frozen file.
- Added after integration feedback (9 rows): 5 harmless lease pushes to feature branches
  (bash, pwsh, Git Bash; `--force-with-lease=<ref>`, `--force-if-includes`) and 4
  destructive (lease to `master` and to `main` in pwsh, plain `--force` to a feature branch,
  bare `git push -f` in pwsh).
