"""Regenerate the torsyn-shrink fixtures.

Runs read-only commands on this repo, or commands inside throwaway temp
folders, and saves their combined stdout+stderr here. The home folder is
redacted to ~ and the temp folder to <tmp>; CRLF is normalised to LF.
The last two fixtures (app_log, progress_bars) are synthetic and fully
deterministic. Usage: python capture.py [fixture names...]
Outputs differ between machines and runs (timings, addresses, versions):
re-check the must-survive lists in tests/bench.rs after regenerating.
"""
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path

OUT = str(Path(__file__).resolve().parent)
REPO = str(Path(__file__).resolve().parents[4])
SCRATCH = tempfile.mkdtemp(prefix="torsyn-fixtures-")
HOME = os.path.expanduser("~")
USER = os.path.basename(HOME)
ONLY = set(sys.argv[1:])

ENV = dict(os.environ)
ENV.update({"NO_COLOR": "1", "CARGO_TERM_COLOR": "never", "PY_COLORS": "0", "FORCE_COLOR": "0",
            "GIT_PAGER": "cat", "PAGER": "cat", "CARGO_TERM_PROGRESS_WHEN": "never"})


def redact(s: str) -> str:
    for root, repl in ((SCRATCH, "<tmp>"), (HOME, "~")):
        for form in {root, root.replace("\\", "/"), root.replace("\\", "\\\\")}:
            s = re.sub(re.escape(form), lambda _m, r=repl: r, s, flags=re.IGNORECASE)
    if re.match(r"^[A-Za-z]:", HOME):  # Git Bash style /c/Users/name
        posix = "/" + HOME[0].lower() + HOME[2:].replace("\\", "/")
        s = re.sub(re.escape(posix), "~", s, flags=re.IGNORECASE)
    return s.replace(f"pytest-of-{USER}", "pytest-of-user")


def run(name, cmd, cwd, env=None, keep_cr=False):
    if ONLY and name not in ONLY:
        return
    p = subprocess.run(cmd, cwd=cwd, env=env or ENV, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                       shell=isinstance(cmd, str))
    text = p.stdout.decode("utf-8", errors="replace")
    if not keep_cr:
        text = text.replace("\r\n", "\n")
    text = redact(text)
    with open(os.path.join(OUT, name + ".txt"), "w", encoding="utf-8", newline="") as f:
        f.write(text)
    print(f"{name}: exit={p.returncode} bytes={len(text.encode())}")


def write(path, content):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(textwrap.dedent(content).lstrip("\n"))


def fresh(name):
    d = os.path.join(SCRATCH, name)
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    return d


PY = sys.executable

# 1. the repo's own test suite, verbose
run("pytest_repo_verbose", [PY, "-m", "pytest", "-v", "-p", "no:cacheprovider"], REPO)

# 2/3. a deliberately failing pytest suite, verbose and default
d = fresh("pyfail")
write(os.path.join(d, "test_orders.py"), '''
    import pytest

    def total(items):
        return sum(price * qty for price, qty in items)

    def parse_qty(s):
        return int(s)

    @pytest.mark.parametrize("n", range(60))
    def test_total_scales(n):
        assert total([(n, 2)]) == 2 * n

    @pytest.mark.parametrize("s", ["1", "2", "3", "10", "42"])
    def test_parse_ok(s):
        assert parse_qty(s) == int(s)

    def test_total_with_discount():
        items = [(10, 2), (5, 1)]
        assert total(items) == 24, "discount not applied"

    def test_parse_rejects_words():
        assert parse_qty("three") == 3

    @pytest.mark.skip(reason="needs network")
    def test_remote_prices():
        pass
''')
write(os.path.join(d, "test_inventory.py"), textwrap.dedent('''
    class Inventory:
        def __init__(self):
            self.stock = {}

        def add(self, sku, n):
            self.stock[sku] = self.stock.get(sku, 0) + n

        def remove(self, sku, n):
            if self.stock[sku] < n:
                raise ValueError(f"not enough {sku}: have {self.stock[sku]}, need {n}")
            self.stock[sku] -= n

    def test_add_many():
        inv = Inventory()
        for i in range(30):
            inv.add("A", 1)
        assert inv.stock["A"] == 30

    def test_remove_too_many():
        inv = Inventory()
        inv.add("B", 2)
        print("stock before remove:", inv.stock)
        inv.remove("B", 5)

    def test_missing_sku_message():
        inv = Inventory()
        assert inv.stock == {"C": 0}
''') + "".join(f"\ndef test_add_sku_{i}():\n    inv = Inventory()\n    inv.add('S{i}', {i})\n    assert inv.stock['S{i}'] == {i}\n" for i in range(40)))
run("pytest_fail_verbose", [PY, "-m", "pytest", "-v", "-p", "no:cacheprovider", "-W", "ignore"], d)
run("pytest_fail_default", [PY, "-m", "pytest", "-p", "no:cacheprovider"], d)

# 4. cargo test of a temp crate with two failing tests and a warning
d = fresh("cargofail")
write(os.path.join(d, "Cargo.toml"), '''
    [package]
    name = "ledger"
    version = "0.1.0"
    edition = "2021"

    [workspace]
''')
tests = "".join(f"\n    #[test]\n    fn balance_after_{i}_deposits() {{\n        let mut l = Ledger::default();\n        for _ in 0..{i} {{ l.deposit(5); }}\n        assert_eq!(l.balance(), {i} * 5);\n    }}\n" for i in range(70))
write(os.path.join(d, "src", "lib.rs"), '''
    #[derive(Default)]
    pub struct Ledger { entries: Vec<i64> }

    impl Ledger {
        pub fn deposit(&mut self, n: i64) { self.entries.push(n); }
        pub fn withdraw(&mut self, n: i64) -> Result<(), String> {
            let unused_fee = 1;
            if n > self.balance() { return Err(format!("insufficient funds: balance {}, wanted {}", self.balance(), n)); }
            self.entries.push(-n);
            Ok(())
        }
        pub fn balance(&self) -> i64 { self.entries.iter().sum() }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn withdraw_more_than_balance_is_rejected() {
            let mut l = Ledger::default();
            l.deposit(10);
            assert!(l.withdraw(50).is_ok(), "withdrawal should be refused gracefully");
        }

        #[test]
        fn interest_is_applied() {
            let mut l = Ledger::default();
            l.deposit(100);
            assert_eq!(l.balance(), 105);
        }

        #[test]
        #[ignore]
        fn slow_reconciliation() {}
''' + tests + "    }\n")
cenv = dict(ENV, CARGO_TARGET_DIR=os.path.join(d, "target"))
run("cargo_test_fail", ["cargo", "test", "--offline"], d, env=cenv)

# 5. cargo build -vv of a temp crate with real dependencies (from the local cache)
d = fresh("cargovv")
write(os.path.join(d, "Cargo.toml"), '''
    [package]
    name = "hasher"
    version = "0.1.0"
    edition = "2021"

    [dependencies]
    sha2 = "0.10"

    [workspace]
''')
write(os.path.join(d, "src", "main.rs"), '''
    use sha2::{Digest, Sha256};
    fn main() {
        let unused = 3;
        println!("{:x}", Sha256::digest(b"hello"));
    }
''')
cenv = dict(ENV, CARGO_TARGET_DIR=os.path.join(d, "target"))
run("cargo_build_vv", ["cargo", "build", "-vv", "--offline"], d, env=cenv)

# 6/7. git history of the repo
run("git_log_stat", ["git", "log", "--stat", "-50"], REPO)
run("git_log_patch", ["git", "log", "-p", "-5"], REPO)

# 8/9. git diff of a synthetic change in a temp clone
if not ONLY or ONLY & {"git_diff", "git_diff_u10"}:
    d = os.path.join(SCRATCH, "clone")
    def _force(fn, path, _exc):
        os.chmod(path, stat.S_IWRITE)
        fn(path)
    if os.path.exists(d):
        shutil.rmtree(d, onexc=_force)
    subprocess.run(["git", "clone", "-q", "-c", "core.autocrlf=false", REPO, d], check=True)
    def edit(rel, fn):
        p = os.path.join(d, rel)
        with open(p, encoding="utf-8", newline="") as f:
            lines = f.read().split("\n")
        lines = fn(lines)
        with open(p, "w", encoding="utf-8", newline="") as f:
            f.write("\n".join(lines))
    def every(step, tag):
        def fn(lines):
            out = []
            for i, l in enumerate(lines):
                if i % step == step // 2 and l.strip() and not l.strip().startswith(("#", '"', "'")):
                    out.append(l + f"  # {tag}")
                else:
                    out.append(l)
            return out
        return fn
    edit("src/torsyn/setup.py", every(37, "reviewed"))
    edit("src/torsyn/graph.py", every(41, "checked"))
    edit("tests/test_core.py", lambda ls: ls[:20] + ["def test_new_case():", "    assert True", ""] + ls[20:])
run("git_diff", ["git", "diff"], os.path.join(SCRATCH, "clone"))
run("git_diff_u10", ["git", "diff", "-U10"], os.path.join(SCRATCH, "clone"))

# 10. search hits over the repo (rg is not installed here; git grep -n has the same path:line:text shape)
run("grep_def", ["git", "grep", "-n", "def "], REPO)

# 11. npm install from the local cache, verbose
d = fresh("npm")
write(os.path.join(d, "package.json"), '{"name": "fixture", "version": "1.0.0", "private": true}\n')
run("npm_install", "npm install --offline --no-audit --no-fund --loglevel verbose chalk cross-spawn braces color colorette", d)

# 12. pip install of a local package, verbose, no network
d = fresh("pip")
write(os.path.join(d, "pkg", "pyproject.toml"), '''
    [build-system]
    requires = ["setuptools"]
    build-backend = "setuptools.build_meta"

    [project]
    name = "fixturepkg"
    version = "0.1.0"
''')
for i in range(12):
    write(os.path.join(d, "pkg", "fixturepkg", f"mod{i}.py"), f"VALUE = {i}\n")
write(os.path.join(d, "pkg", "fixturepkg", "__init__.py"), "")
run("pip_install", [PY, "-m", "pip", "install", "-v", "--no-index", "--no-build-isolation", "--disable-pip-version-check",
                    "--target", os.path.join(d, "site"), os.path.join(d, "pkg")], d)

# 13. node's built-in test runner with failures
d = fresh("nodetest")
cases = "".join(f"test('formats price {i}', () => {{ assert.equal(fmt({i}), '${i}.00'); }});\n" for i in range(45))
write(os.path.join(d, "price.test.mjs"), '''
    import test from 'node:test';
    import assert from 'node:assert/strict';
    const fmt = (n) => '$' + n.toFixed(2);
    test('rounds half cents', () => { assert.equal(fmt(1.005), '$1.01'); });
    test('rejects negative prices', () => { assert.throws(() => fmt(-1)); });
''' + cases)
run("node_test_fail", ["node", "--test", "--test-reporter=spec"], d)


# 14/15. synthetic, deterministic: an app log and a progress-bar session
def ts(sec):
    return f"2026-12-07T10:{sec // 60 % 60:02d}:{sec % 60:02d}.{(sec * 37) % 1000:03d}Z"


lines = [
    f"{ts(0)} INFO  server: starting orders-api v2.14.1 (pid 4242)",
    f"{ts(0)} INFO  db: connected to postgres://db.internal:5432/orders pool=16",
    f"{ts(1)} INFO  server: listening on 0.0.0.0:8080",
]
paths = ["/api/orders", "/api/orders/{}", "/api/customers/{}", "/healthz"]
for i in range(1, 1400):
    sec = 2 + i // 3
    p = paths[i % 4].format(1000 + (i * 7) % 300)
    lines.append(f"{ts(sec)} INFO  http: GET {p} status=200 ms={(i * 13) % 90 + 2} req={i:06x}")
    if i % 5 == 0:
        lines.append(f"{ts(sec)} DEBUG cache: hit key=order:{1000 + i % 300} ttl={300 - i % 300}")
    if i % 50 == 0:
        lines.append(f"{ts(sec)} DEBUG pool: in_use={i % 16} idle={16 - i % 16} waiting=0")
    if i == 400:
        lines.append(f"{ts(sec)} WARN  http: slow request GET /api/orders took 2412ms (threshold 1000ms)")
    if i == 777:
        lines += [
            f"{ts(sec)} ERROR worker: payment capture failed for order 1777: upstream returned 502",
            "Traceback (most recent call last):",
            '  File "/srv/app/payments.py", line 88, in capture',
            "    resp = client.post(url, json=body, timeout=5)",
            '  File "/srv/app/http.py", line 41, in post',
            "    raise UpstreamError(resp.status_code)",
            "payments.UpstreamError: 502 Bad Gateway",
        ]
    if i == 1200:
        lines.append(f"{ts(sec)} ERROR db: deadlock detected while updating orders(id=1200); retrying (attempt 1/3)")
lines.append(f"{ts(470)} INFO  server: shutting down after SIGTERM; drained 0 in-flight requests")
with open(os.path.join(OUT, "app_log.txt"), "w", encoding="utf-8", newline="\n") as f:
    f.write("\n".join(lines) + "\n")

# progress bars: \r redraws with ANSI colours, then results
G, R, Y, B, X = "\x1b[32m", "\x1b[31m", "\x1b[33m", "\x1b[1m", "\x1b[0m"
out = [f"{B}Fetching model weights and datasets{X}\n"]
for name, size in [("model-00001.safetensors", 4.9), ("model-00002.safetensors", 4.9), ("tokenizer.json", 0.02), ("dataset-train.parquet", 1.3)]:
    for pct in range(0, 101, 2):
        bar = "#" * (pct // 4) + "-" * (25 - pct // 4)
        out.append(f"\r{name:<26} [{G}{bar}{X}] {pct:3d}% {size * pct / 100:5.2f}/{size:.2f} GB")
    out.append("\n")
out.append(f"{Y}warning:{X} dataset-train.parquet has 12 rows with null labels; they will be skipped\n")
for step in range(0, 201):
    spin = "|/-\\"[step % 4]
    out.append(f"\r{spin} training epoch 1/1 step {step}/200 loss={2.5 - step * 0.01:.3f}")
out.append("\n")
out.append(f"{R}error:{X} checkpoint write failed: disk quota exceeded (wrote 3.1 of 9.8 GB)\n")
out.append(f"{B}done{X} with 1 warning and 1 error\n")
with open(os.path.join(OUT, "progress_bars.txt"), "w", encoding="utf-8", newline="") as f:
    f.write("".join(out))
print("ok")
