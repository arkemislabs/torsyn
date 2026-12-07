# torsyn-shrink

Tool-output shrinking for Torsyn. When a coding agent runs a command, the whole
output enters its context and is paid for again on every later turn. This crate
cuts long, low-value output the moment it is produced (from a hook),
deterministically and without a model, and keeps the original on disk so the
agent can fetch it back with one MCP call (`torsyn_output`).

```rust
let hint = Hint { tool: "Bash", command: Some("cargo test"), exhaustive: false };
if let Some(s) = shrink(&output, &hint) {
    let store = Store::open(dir)?;
    if !looks_secret(&output) {
        let id = store.put(&output)?;                  // "out_" + 16 hex of sha256
        show(format!("{}\n{}", s.text, marker(&id, &s)));
    } // else: shrink ran, but do not offer retrieval (the store refuses secrets)
}
```

The marker is one line, e.g.
`[torsyn: kept 3.3 KB of 12 KB (pytest summary + failures). Full output: torsyn_output id=out_ab12cd34ef56ab78]`.

`Store::get(id, Some("assert timeout"))` returns only the lines that contain any
query word (case-insensitive), as `12: text`; an empty string means no line
matched. `Store::prune(max_age_days, max_total_bytes)` deletes old files, then the
oldest until the total fits.

## Fail-closed rules

`shrink` returns `None` (leave the output untouched) when:

- the input is under 512 bytes;
- `hint.exhaustive` is set (the user asked for the full output);
- it is a file read: a tool whose name contains `read`, `view`, `edit`, `write`,
  `notebook`, `fetch`, `web`, `open` or `cat`, or a shell command with `cat`,
  `type`, `Get-Content`/`gc`, `less`, `more`, `bat`, `nl`, `xxd`, `od`, `tac`,
  `head`/`tail` with a file operand, `sed`/`awk`/`jq`/`cut`/`perl` with a file
  operand, `git show REV:path`, `git blame` or `git cat-file` anywhere in the
  pipeline (the agent may edit from exact text);
- the input already contains a `[folded ...]` or `[torsyn: kept ...]` line
  (never shrink twice);
- the shrunk text plus a 120-byte allowance for the marker is more than 75% of
  the original, i.e. the saving is under 25%;
- anything inside panics (caught with `catch_unwind`; needs `panic = "unwind"`,
  which is the default).

Why 25% and not 5%: every shrink costs a marker line and, when the agent does need
the dropped part, a tool call that brings the whole original back on top of what
was already shown. If the agent fetches the original with probability p, the
shrink only pays when the saving exceeds roughly p. A small saving is not worth the
risk that the agent misses a detail or spends a turn on retrieval, so the bar is
set where a shrink is clearly worth it. On the fixtures below the outputs that are
shrunk save 39-98%; the two that save little (default `git diff`, a short failing
pytest run) are left alone.

Same input and hint always give byte-identical output: no clocks, no randomness,
no hash-map iteration order reaches the text.

## Compressors

Every compressor first strips ANSI escapes, collapses `\r` redraws to the final
visible state of the line, and normalises CRLF to LF. Afterwards, 3+ identical
adjacent lines become one line plus `[folded N repeats of the line above]` and
runs of blank lines become one. Folded runs are replaced by one marker line that
says what was dropped, e.g. `[folded 105 lines: 105 passed]`. Runs too short to
pay for their marker are kept verbatim.

The compressor is picked from the command first (`pytest`, `cargo test`,
`git diff`, `rg`, `npm install`, ...), then the tool name (`Grep`), then the
content.

| kind | keeps | drops / folds |
|---|---|---|
| `pytest`, `cargo-test`, `jest`, `vitest`, `go-test`, `junit`, `test` (node --test, unittest, mocha, dotnet, nextest) | headers, every failing/erroring test line, failure and error sections with full tracebacks, captured output, warnings, short summary, final counts | passing and skipped test lines (`PASSED`, `... ok`, `✓`, `--- PASS`, `ok pkg`), go `=== RUN`, surefire `Running` lines, build noise; folded to counts by label |
| `build` (cargo, npm/pnpm/yarn, pip/setuptools, maven/gradle) | every warning and error with its rustc/npm stack context, `Finished`, `Successfully installed`, `npm verbose stack`/`exit` | `Compiling`/`Downloaded`/`Fresh`... lines, multi-line ``Running `rustc ...` `` invocations, build-script output, pip/setuptools steps, npm http/timing/verbose lines, download lines, progress bars |
| `diff` (git diff/show/log -p, diff -u) | commit headers and messages, file headers, hunk headers, every `+`/`-` line, 2 context lines each side of a change | longer runs of unchanged context (`[folded 8 unchanged lines]`); all hunks of lockfiles, `.min.js/.css`, source maps and `.svg` (`[folded lockfile/generated-file diff: 1 hunk, +58 -0 lines]`) |
| `git-log` (no patches) | every commit, author, date, subject, up to 6 body lines, the first 3 files per commit, `N files changed` summaries | longer bodies, longer per-commit file lists (`[folded 18 more files]`); query the store by file name to find them |
| `search` (grep -n, rg -n, git grep, findstr) | every file with at least one hit; hits grouped under the path once; first 8 and last 2 hits per file; first 40 and last 10 files | repeated path prefixes, middle hits of very busy files, middle files of huge hit lists (with counts); matched lines over 300 bytes are clipped with `...[+N chars]` |
| `log` (anything else) | first 10 and last 10 lines, every line with error/warn/fail/panic/exception/traceback/fatal/timeout/denied/deprecat... and its indented continuation (stack frames), the first example of every line template | later repeats of a template (numbers, ids, `key=value` values masked), folded into `[folded 427 lines: 174x "<*> INFO http: GET <*> status=<*> ..." , ...]`. Templates with fewer than two literal words (number tables, CSV) are never folded |
| `clean` / `repeats` | everything | only ANSI codes, `\r` redraws, identical adjacent lines |

## Secrets

`looks_secret(text)` is true for private-key blocks, AWS key ids (`AKIA...`),
GitHub (`ghp_`, `github_pat_`), GitLab, OpenAI/Anthropic (`sk-...` with a digit),
Stripe, Slack (`xox?-`, `xapp-`, webhook URLs), Google API keys, `Authorization:
Bearer` tokens, `scheme://user:pass@host`, and assignments such as
`password=...`, `api_key = "..."`, `"secret_key": "..."` (values starting with
`$`, `{`, `<`, `%` are treated as references). `Store::put` refuses such text with
`ErrorKind::InvalidInput`; the caller must not offer retrieval for it. It errs
toward "secret": a false positive only costs retrieval. Example: `grep_def` below
matches a fake `API_KEY = "7f3c..."` in the repo's benchmark data.

## Benchmark

`cargo test -p torsyn-shrink --test bench -- --nocapture` prints the table and
asserts, per fixture: every must-survive string (failure names, error messages,
file:line, summary counts) is present in what the agent sees; two runs are
byte-identical; shrinking the shrunk text again (with or without the marker)
passes through or changes nothing; a 400-byte prefix, a `Read` hint and an
`exhaustive` hint all pass through.

Fixtures (`tests/fixtures/`, regenerate with `capture.py`) are real output captured
on Windows 11 on 2026-12-07, except the last two, which are synthetic:

- `pytest_repo_verbose`: `python -m pytest -v` on this repo (3 tests failed at the time)
- `pytest_fail_verbose` / `pytest_fail_default`: a deliberately failing suite in a temp folder, `-v` and default
- `cargo_test_fail`: `cargo test` of a temp crate, 70 passing, 2 failing, 1 ignored, 1 warning
- `cargo_build_vv`: `cargo build -vv --offline` of a temp crate depending on `sha2`
- `node_test_fail`: `node --test` of a temp suite, 45 passing, 2 failing
- `git_log_stat`, `git_log_patch`: `git log --stat -50` and `git log -p -5` of this repo (6 commits)
- `git_diff`, `git_diff_u10`: `git diff` and `git diff -U10` of a synthetic edit in a temp clone
- `grep_def`: `git grep -n "def "` on this repo (`rg` is not installed on the capture machine; same `path:line:text` shape)
- `npm_install`: `npm install --offline --loglevel verbose ...` (failed: a dependency was not in the local cache)
- `pip_install`: `pip install -v --no-index` of a local package
- `app_log` (synthetic): 1,718 lines of a web service log with repeated INFO/DEBUG templates, one warning, two errors, one traceback
- `progress_bars` (synthetic): download bars and a training spinner redrawn with `\r`, with ANSI colours

Home folder redacted to `~`, temp folder to `<tmp>`.

| fixture | bytes before | bytes after | ~tokens before | ~tokens after | saved | kind |
|---|---:|---:|---:|---:|---:|---|
| pytest_repo_verbose | 11,660 | 3,771 | 2,915 | 943 | 68% | pytest |
| pytest_fail_verbose | 11,784 | 3,526 | 2,946 | 882 | 71% | pytest |
| pytest_fail_default | 3,008 | 3,008 | 752 | 752 | 0% | passed through |
| cargo_test_fail | 4,650 | 1,621 | 1,163 | 406 | 66% | cargo-test |
| cargo_build_vv | 47,622 | 8,443 | 11,906 | 2,111 | 83% | build |
| node_test_fail | 3,030 | 1,747 | 758 | 437 | 43% | test |
| git_log_stat | 9,849 | 4,478 | 2,463 | 1,120 | 55% | git-log |
| git_log_patch | 435,627 | 265,975 | 108,907 | 66,494 | 39% | diff |
| git_diff | 8,558 | 8,558 | 2,140 | 2,140 | 0% | passed through |
| git_diff_u10 | 22,110 | 7,748 | 5,528 | 1,937 | 65% | diff |
| grep_def | 32,526 | 17,160 | 8,132 | 4,290 | 48% | search (not stored: looks secret) |
| npm_install | 4,092 | 944 | 1,023 | 236 | 77% | build |
| pip_install | 5,462 | 615 | 1,366 | 154 | 89% | build |
| app_log | 137,370 | 3,053 | 34,343 | 764 | 98% | log |
| progress_bars | 26,130 | 674 | 6,533 | 169 | 98% | clean |
| **total** | **763,478** | **331,321** | **190,870** | **82,831** | **57%** | |

"After" is what the agent sees, marker line included. Without `git_log_patch`
(57% of all input bytes) the total saving is 80%; the median per fixture is 66%.
Shrinking all 15 fixtures (746 KB) takes 10-30 ms in a release build on the capture machine.

Caveats:

- Tokens are approximate: bytes / 4, no tokenizer. Code, paths and non-ASCII text
  tokenize differently.
- Offline fixtures from one machine and one repo, chosen to exercise each
  compressor; they are not a sample of real agent sessions, so the totals say
  nothing about the saving in a typical session.
- The checks prove that named strings survive, not that the agent works as well:
  there is no claim here about agent quality, task success or cost. The original
  stays retrievable, but whether an agent asks for it when it should is untested.
- The 25% bar and the fold limits are judgment calls, not tuned on outcomes.

## Known gaps

- Plain file listings (`find`, `ls -R`, Glob output) and JSON are not compressed.
- `rg` heading mode (path on its own line) and context lines (`path-12-text`) are
  kept verbatim, not grouped.
- Test frameworks without a pattern here only get build-noise and repeat folding.
- Long added files in diffs are kept whole (only lockfiles, minified files, maps
  and SVGs are folded), so big `git log -p` output stays big.
- Repeated error lines with different timestamps are all kept (every error is kept
  by rule).
- Secret detection is pattern-based; unknown token shapes are not caught.
