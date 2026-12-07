"""Local memory: search, event log and session state in `.torsyn/state.sqlite`.

Torsyn is agent-native: the chat agent decides what is a lesson, records it, and judges which lessons
apply (it sees an index of all of them at session start). This module only does what the agent cannot:

* `search`: BM25F over the library for the torsyn_search tool, when the library is larger than the
  index the agent is shown. The agent writes the query (synonyms included) and judges the results.
  Fields: requirement (1.0), keywords (0.7), rationale and tags (0.4); code-aware tokens, light stemmer,
  and a background prior from general prose so common words weigh less.
* `recall_for_tool`: right before a tool call, the lessons whose triggers (files / commands the agent
  named when it recorded them) match, once per session. Claude Code's path-scoped rules use the same idea.
* `recall`: the gated lexical recall kept for the benchmarks and `torsyn recall`.
* Ranking = relevance + importance + usage (Generative Agents, Park et al. 2023); facts use recency.
"""

from __future__ import annotations

import math
import re
import sqlite3
from collections import Counter
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from torsyn.checks import _path_matches
from torsyn.library import PERSONAL, TORSYN_DIR, Library, Rule, home_dir, now_iso

try:
    from torsyn.background import DF as _BG_DF, N_DOCS as _BG_N
except ImportError:  # pragma: no cover - only while tools/build_background.py regenerates it
    _BG_DF, _BG_N = {}, 1

STATE_FILE = "state.sqlite"

W_RELEVANCE = 0.6
W_IMPORTANCE = 0.25
W_USAGE = 0.15
RECENCY_HALF_LIFE_DAYS = 30.0
STALE_DAYS = 180          # a fact or decision nobody touched for this long may be out of date
RECENT_DAYS = 14          # "recently" in the profile; also how soon "ending soon" is

FIELD_WEIGHTS = {"requirement": 1.0, "keywords": 0.7, "rationale": 0.4, "tags": 0.4}
BM25_K1 = 1.2
BM25_B = 0.75

# Precision gate, in units of "one rare term" (the IDF of a word only one memory uses), so it behaves
# the same for a 3-rule library and a 3,000-rule one. Chosen a priori and with one fixed objective;
# see bench/results.txt.
MIN_MATCH = 0.5           # specific mass a candidate needs
SINGLE_TERM_MIN = 0.82    # a one-word match must be this distinctive...
MIN_COVERAGE = 0.25       # ...or explain this share of the query's specificity
RELATIVE_CUT = 0.45       # second and third hits must have this share of the best hit's relevance
MIN_CORPUS = 30           # IDF prior: treat small libraries as if they had this many memories
OVERLAP_MIN_MATCH = 1.2   # the "supersede this?" hint needs more than a couple of shared common words
PARTIAL_PHRASE = 0.9      # a word from a keyword phrase the query only partly contains counts this much
BG_WEIGHT = 0.85          # how much general-prose commonness discounts a word (0 = library IDF only)

_STOP = set(
    "a an and are as at be but by can do does for from has have how i if in into is it its me my no not of on or "
    "our please so that the their then there these this to us was we what when where which who why will with "
    "you your just make sure let lets now also should would could get got go use using used want need some any "
    "all new add up out one two it's i'm can't don't dont thing things way like look see etc via per vs "
    # polarity words say how a rule is phrased, not what it is about ("never edit migrations" vs
    # "never commit .env"); as evidence they pull unrelated rules together
    "never always must mustn't avoid instead ever only".split()
)
_WORD = re.compile(r"[A-Za-z]+\d+[A-Za-z][A-Za-z0-9]*|[A-Za-z]+|\d+")  # keeps i18n, k8s, a11y whole
_CAMEL = re.compile(r"(?<=[a-z0-9])(?=[A-Z])")
_SUFFIXES = (("ational", "ate"), ("ation", "ate"), ("ings", ""), ("ing", ""), ("ies", "y"), ("ied", "y"),
             ("es", ""), ("ed", ""), ("ly", ""), ("s", ""))


def stem(word: str) -> str:
    """Tiny suffix-stripper: consistent on both sides is all BM25 needs."""
    w = word
    if w.endswith("s") and not w.endswith("ss") and w[:-1].endswith(("ation", "ing")):
        w = w[:-1]  # migrations -> migration, so it stems like the singular
    for suf, rep in _SUFFIXES:
        if w.endswith(suf) and not (suf == "s" and w.endswith("ss")):
            cand = w[: -len(suf)] + rep
            if len(cand) >= 3:
                w = cand
                if suf in ("ing", "ed") and len(w) > 3 and w[-1] == w[-2] and w[-1] not in "lsz":
                    w = w[:-1]  # running -> run, committed -> commit
                break
    if w.endswith("e") and len(w) > 3:
        w = w[:-1]
    return w


def tokenize(text: str) -> list[str]:
    out = []
    for raw in _WORD.findall(_CAMEL.sub(" ", text or "")):
        t = raw.lower()
        if len(t) < 2 or t in _STOP:
            continue
        out.append(stem(t))
    return out


def background_factor(term: str) -> float:
    """1.0 for a word general developer prose never uses ('pnpm'), down to 1 - BG_WEIGHT for the most
    common ones ('file', 'call'). Library IDF alone cannot see this: in a team's 40 rules, 'log' or
    'server' may appear once and look as specific as 'alembic'. Corpus: the Python standard library's
    docstrings and comments (see tools/build_background.py)."""
    d = _BG_DF.get(term, 0)
    spec = math.log((_BG_N + 1) / (d + 1)) / math.log(_BG_N + 1)
    return (1 - BG_WEIGHT) + BG_WEIGHT * spec


def _parse_ts(ts: str | None) -> datetime | None:
    if not ts:
        return None
    try:
        dt = datetime.fromisoformat(ts)
    except ValueError:
        return None
    return dt if dt.tzinfo else dt.replace(tzinfo=timezone.utc)


@dataclass
class Hit:
    rule: Rule
    score: float
    relevance: float
    why: str = ""


# ---------------------------------------------------------------- index

class Index:
    """In-memory BM25F index over live memories. Rebuilt per process (fast for team-sized libraries)."""

    def __init__(self, rules: list[Rule]):
        self.rules = rules
        self.docs: list[Counter[str]] = []      # every term of the memory (length, IDF)
        self.base: list[Counter[str]] = []      # terms that count on their own
        self.phrases: list[list[tuple[frozenset[str], Counter[str]]]] = []  # count only as a whole
        self.lengths: list[float] = []
        df: Counter[str] = Counter()
        for r in rules:
            base: Counter[str] = Counter()
            phrases: list[tuple[frozenset[str], Counter[str]]] = []
            for name, text in (("requirement", r.requirement), ("rationale", r.rationale), ("tags", " ".join(r.tags))):
                for tok in tokenize(text):
                    base[tok] += FIELD_WEIGHTS[name]
            for kw in r.keywords:
                toks = tokenize(kw)
                if len(set(toks)) == 1:
                    base[toks[0]] += FIELD_WEIGHTS["keywords"]
                elif toks:
                    phrases.append((frozenset(toks), Counter({t: FIELD_WEIGHTS["keywords"] for t in toks})))
            tf = Counter(base)
            for _, c in phrases:
                tf.update(c)
            self.docs.append(tf)
            self.base.append(base)
            self.phrases.append(phrases)
            self.lengths.append(sum(tf.values()))
            df.update(tf.keys())
        n = max(len(rules), 1)
        self.avg_len = (sum(self.lengths) / n) or 1.0
        # Prior: a word is presumed rare until the library shows it is common, i.e. IDF is computed as
        # if there were at least MIN_CORPUS memories. Without it, a 3-rule library can never recall.
        self.n_eff = max(n, MIN_CORPUS)
        self.idf = {t: math.log(1 + (self.n_eff - d + 0.5) / (d + 0.5)) * background_factor(t) for t, d in df.items()}
        self.rare = math.log(1 + (self.n_eff - 1 + 0.5) / 1.5)  # IDF of a word only one memory uses

    def matched(self, i: int, q: set[str]) -> dict[str, tuple[float, float]]:
        """term -> (weight, evidence factor) for the terms of memory i this query evidences. Terms of the
        memory text and of whole keyword phrases count fully; a lone word of a phrase, at a discount."""
        out: dict[str, tuple[float, float]] = {t: (w, 1.0) for t, w in self.base[i].items() if t in q}
        for toks, c in self.phrases[i]:
            whole = toks <= q
            for t, w in c.items():
                if t not in q:
                    continue
                f = 1.0 if whole else PARTIAL_PHRASE
                w0, f0 = out.get(t, (0.0, 0.0))
                out[t] = (w0 + w * f, max(f0, f))
        return {t: v for t, v in out.items() if v[1] > 0}

    def search(self, query_tokens: list[str]) -> list[tuple[int, float, float, int]]:
        """(doc index, bm25 score, matched IDF mass, matched term count) for every doc the query evidences."""
        q = set(query_tokens)
        results = []
        for i in range(len(self.docs)):
            if not q.intersection(self.docs[i]):
                continue
            ev = self.matched(i, q)
            if not ev:
                continue
            score = 0.0
            norm = BM25_K1 * (1 - BM25_B + BM25_B * self.lengths[i] / self.avg_len)
            for t, (f, _) in ev.items():
                score += self.idf[t] * f * (BM25_K1 + 1) / (f + norm)
            mass = sum(self.idf[t] * factor for t, (_, factor) in ev.items())
            results.append((i, score, mass, len(ev)))
        return results


TRIGGER_BASE = 3.0
TOOL_RECALL_TOOLS = {"Bash", "Write", "Edit", "MultiEdit"}  # the PreToolUse matcher Torsyn installs


def _specificity(glob: str) -> float:
    """'migrations/**' or 'Dockerfile' says more than '**/*.tsx': count literal characters (0..2)."""
    literal = re.sub(r"[*?\[\]{}]", "", glob.replace("**/", "").replace("/**", ""))
    return min(len(literal.strip("/.")), 12) / 6


def _command_triggered(command: str, trigger: str) -> bool:
    trig = trigger.strip()
    if not trig:
        return False
    return re.search(r"(^|[\s;&|(`'\"/])" + re.escape(trig) + r"(?=$|[\s;&|)`'\"])", command) is not None


# ---------------------------------------------------------------- store

SCHEMA = """
CREATE TABLE IF NOT EXISTS meta (k TEXT PRIMARY KEY, v TEXT);
CREATE TABLE IF NOT EXISTS events (
  id INTEGER PRIMARY KEY, ts TEXT, rule_id TEXT, tool TEXT, decision TEXT, detail TEXT
);
CREATE TABLE IF NOT EXISTS usage (rule_id TEXT PRIMARY KEY, last_used TEXT, hits INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS seen (session_id TEXT, rule_id TEXT, ts TEXT, PRIMARY KEY (session_id, rule_id));
"""


class Memory:
    def __init__(self, root: Path | str | None):
        """Local state lives in the project's .torsyn/ when it has one, else in the personal home."""
        self.root = Path(root) if root else None
        proj = self.root / TORSYN_DIR if self.root else None
        self.dir = proj if proj is not None and proj.is_dir() else home_dir()
        self.dir.mkdir(parents=True, exist_ok=True)
        self.db = sqlite3.connect(self.dir / STATE_FILE, timeout=5)
        self.db.executescript(SCHEMA)
        self._index: Index | None = None
        self._index_key: int | None = None

    def close(self) -> None:
        self.db.close()

    # ---------- index ----------
    def _get_index(self, lib: Library) -> Index:
        live = lib.live()
        key = hash(tuple((r.id, r.updated_at, r.status) for r in live))
        if self._index is None or self._index_key != key:
            self._index = Index(live)
            self._index_key = key
        return self._index

    def sync(self, lib: Library) -> None:  # kept for API compatibility; the index is built on demand
        self._get_index(lib)

    # ---------- ranking ----------
    def _usage(self) -> dict[str, tuple[str, int]]:
        return {r: (ts, h) for r, ts, h in self.db.execute("SELECT rule_id, last_used, hits FROM usage")}

    def _rank(self, idx: Index, cands: list[tuple[int, float, float, str]], k: int) -> list[Hit]:
        if not cands:
            return []
        best = max(c[1] for c in cands) or 1.0
        usage = self._usage()
        now = datetime.now(timezone.utc)
        hits = []
        for i, score, _mass, why in cands:
            rule = idx.rules[i]
            rel = score / best
            if rule.kind == "fact":  # facts can go stale: recency matters
                ts = _parse_ts(usage.get(rule.id, (None, 0))[0]) or _parse_ts(rule.updated_at) or now
                age = max((now - ts).total_seconds() / 86400.0, 0.0)
                signal = math.pow(0.5, age / RECENCY_HALF_LIFE_DAYS)
            else:  # rules don't fade with time; use how often they mattered
                signal = min(1.0, math.log1p(usage.get(rule.id, (None, 0))[1]) / math.log1p(20))
            total = W_RELEVANCE * rel + W_IMPORTANCE * float(rule.importance) + W_USAGE * signal
            hits.append(Hit(rule, total, rel, why))
        hits.sort(key=lambda h: h.score, reverse=True)
        # relative cut on RELEVANCE, so importance can reorder relevant memories but never drag in weak ones
        return [h for h in hits if h.relevance >= RELATIVE_CUT][:k]

    def _lexical(self, idx: Index, tokens: list[str], min_mass: float) -> list[tuple[int, float, float, str]]:
        """Every candidate must clear the gate on its own: enough specific (high-IDF) mass, and evidence
        from at least two distinct query terms unless the query itself is short. One incidental shared
        word in a long request ("the build is slow") is not evidence the memory applies."""
        q = set(tokens)
        if not q:
            return []
        unknown_idf = math.log(1 + (idx.n_eff + 0.5) / 0.5)  # a word no memory uses is maximally specific
        query_mass = sum(idx.idf.get(t, unknown_idf * background_factor(t)) for t in q)
        out = []
        for i, s, m, matched_terms in idx.search(tokens):
            units = m / idx.rare
            if units < min_mass:
                continue
            # one shared word is enough only if it is distinctive (few memories use it) or explains a
            # real share of the request; otherwise it is an incidental overlap
            if matched_terms < 2 and units < SINGLE_TERM_MIN and m / query_mass < MIN_COVERAGE:
                continue
            out.append((i, s, m, "lexical"))
        return out

    # ---------- retrieval ----------
    def recall(
        self, lib: Library, query: str, k: int = 5, min_relevance: float = 0.0,
        session_id: str | None = None, exclude: set[str] | None = None, min_match: float = MIN_MATCH,
    ) -> list[Hit]:
        """Prompt-time recall. `min_relevance` is kept for API compatibility (the absolute gate replaces it).
        `min_match` raises the gate for high-stakes uses (the supersede hint)."""
        idx = self._get_index(lib)
        cands = self._lexical(idx, tokenize(query), min_match)
        cands = self._filter(idx, cands, session_id, exclude)
        hits = self._rank(idx, cands, k)
        return [h for h in hits if h.relevance >= min_relevance]

    def search(self, lib: Library, query: str, k: int = 8) -> list[Hit]:
        """Agent-initiated search (the torsyn_search tool). The agent writes the query, synonyms included,
        and judges the results itself, so there is no precision gate: a miss costs more than a weak hit."""
        idx = self._get_index(lib)
        cands = [(i, s, m, "lexical") for i, s, m, _ in idx.search(tokenize(query))]
        if not cands:
            return []
        best = max(c[1] for c in cands) or 1.0
        cands.sort(key=lambda c: c[1], reverse=True)
        return [Hit(idx.rules[i], s, s / best, why) for i, s, _m, why in cands[:k]]

    def recall_for_tool(
        self, lib: Library, tool: str, tool_input: dict[str, Any], k: int = 3,
        session_id: str | None = None, exclude: set[str] | None = None,
    ) -> list[Hit]:
        """Just-in-time recall for a tool call. Only the triggers the agent wrote when it recorded the
        lesson count (files and commands where it matters); no guessing from word overlap."""
        if tool not in TOOL_RECALL_TOOLS:
            return []
        idx = self._get_index(lib)
        path = str(tool_input.get("file_path") or tool_input.get("path") or tool_input.get("notebook_path") or "")
        command = str(tool_input.get("command") or "")
        cands: list[tuple[int, float, float, str]] = []
        for i, r in enumerate(idx.rules):
            globs = [g for g in (r.triggers or {}).get("paths") or [] if str(g).strip()]
            cmds = [c.strip() for c in (r.triggers or {}).get("commands") or [] if str(c).strip()]
            g_hit = [g for g in globs if path and _path_matches(path, [g])]
            c_hit = [c for c in cmds if command and _command_triggered(command, c)]
            if not g_hit and not c_hit:
                continue
            # the most specific trigger wins: "migrations/**" outranks "**/*.py", "git push" outranks "git"
            spec = max([_specificity(g) for g in g_hit] + [min(len(c), 12) / 6 for c in c_hit])
            why = f"path matches {g_hit[0]}" if g_hit else f"command uses {c_hit[0]}"
            cands.append((i, TRIGGER_BASE + spec, 99.0, why))
        cands = self._filter(idx, cands, session_id, exclude)
        return self._rank(idx, cands, k)

    def _filter(self, idx: Index, cands: list, session_id: str | None, exclude: set[str] | None) -> list:
        skip = set(exclude or ())
        if session_id:
            skip |= {r for (r,) in self.db.execute("SELECT rule_id FROM seen WHERE session_id=?", (session_id,))}
        return [c for c in cands if idx.rules[c[0]].id not in skip]

    # ---------- session state ----------
    def mark_seen(self, session_id: str | None, rule_ids: list[str]) -> None:
        if not session_id or not rule_ids:
            return
        ts = now_iso()
        with self.db:
            self.db.executemany(
                "INSERT OR REPLACE INTO seen(session_id, rule_id, ts) VALUES (?, ?, ?)",
                [(session_id, r, ts) for r in rule_ids],
            )

    def reset_session(self, session_id: str | None) -> None:
        """Context was (re)built: everything may be shown again."""
        if not session_id:
            return
        with self.db:
            self.db.execute("DELETE FROM seen WHERE session_id=?", (session_id,))
            self.db.execute("DELETE FROM seen WHERE ts < datetime('now', '-14 days')")

    def mark_used(self, rule_ids: list[str]) -> None:
        ts = now_iso()
        with self.db:
            for rid in rule_ids:
                self.db.execute(
                    "INSERT INTO usage(rule_id, last_used, hits) VALUES (?, ?, 1) "
                    "ON CONFLICT(rule_id) DO UPDATE SET last_used=excluded.last_used, hits=hits+1",
                    (rid, ts),
                )

    # ---------- events ----------
    def log(self, rule_id: str, tool: str, decision: str, detail: str = "") -> None:
        with self.db:
            self.db.execute(
                "INSERT INTO events(ts, rule_id, tool, decision, detail) VALUES (?, ?, ?, ?, ?)",
                (now_iso(), rule_id, tool, decision, detail[:500]),
            )

    def events(self, limit: int = 20) -> list[tuple]:
        return self.db.execute(
            "SELECT ts, rule_id, tool, decision, detail FROM events ORDER BY id DESC LIMIT ?", (limit,)
        ).fetchall()

    # ---------- forgetting ----------
    def last_touched(self, rule: Rule, usage: dict[str, tuple[str, int]] | None = None) -> datetime:
        usage = self._usage() if usage is None else usage
        times = [t for t in (_parse_ts(rule.updated_at), _parse_ts(usage.get(rule.id, (None, 0))[0])) if t]
        return max(times) if times else datetime.now(timezone.utc)

    def stale(self, lib: Library, stale_days: float = STALE_DAYS) -> list[tuple[Rule, int]]:
        """Facts and decisions nobody has touched for `stale_days`: (rule, age in days). Rules don't go stale
        (a convention stays true until someone changes it); knowledge about the code does."""
        usage = self._usage()
        now = datetime.now(timezone.utc)
        out = []
        for r in lib.live():
            if r.kind not in ("fact", "decision"):
                continue
            age = int((now - self.last_touched(r, usage)).total_seconds() // 86400)
            if age >= stale_days:
                out.append((r, age))
        return sorted(out, key=lambda x: -x[1])

    def recent_blocks(self, days: int = RECENT_DAYS) -> dict[str, int]:
        rows = self.db.execute(
            "SELECT rule_id, COUNT(*) FROM events WHERE decision='deny' AND ts >= ? GROUP BY rule_id",
            ((datetime.now(timezone.utc) - timedelta(days=days)).replace(microsecond=0).isoformat(),))
        return {rid: n for rid, n in rows}

    # ---------- the profile the agent sees at the start of a chat ----------
    def profile(self, lib: Library, max_chars: int = 4000, stale_days: float = STALE_DAYS) -> tuple[list[str], int]:
        """What the agent should know before it starts: lessons about the user, the project's rules, its facts
        and decisions, then what changed recently, what ends soon and what may be out of date.
        The most important lessons fill the budget first. Returns (lines, how many lessons did not fit)."""
        usage = self._usage()
        old = {r.id: age for r, age in self.stale(lib, stale_days)}
        live = sorted(lib.live(), key=lambda r: (r.id in old, -float(r.importance), -usage.get(r.id, (None, 0))[1],
                                                 r.created_at))
        chosen: list[Rule] = []
        used = 0
        for r in live:
            cost = len(rule_line(r)) + 1
            if used + cost > max_chars:
                break
            chosen.append(r)
            used += cost
        omitted = len(live) - len(chosen)
        groups = [
            ("About the user (personal, every project):", [r for r in chosen if r.scope == PERSONAL and r.id not in old]),
            ("This project's rules:", [r for r in chosen if r.scope != PERSONAL and r.kind == "rule"]),
            ("This project's facts and decisions:",
             [r for r in chosen if r.scope != PERSONAL and r.kind != "rule" and r.id not in old]),
        ]
        lines: list[str] = []
        for title, rules in groups:
            if rules:
                lines.append(title)
                lines.extend(rule_line(r) for r in rules)
        now = datetime.now(timezone.utc)
        soon = now + timedelta(days=RECENT_DAYS)
        recent = [r for r in chosen if (_parse_ts(r.created_at) or now) >= now - timedelta(days=RECENT_DAYS)]
        blocks = {rid: n for rid, n in self.recent_blocks().items() if lib.get(rid) is not None}
        ending = [r for r in chosen if r.expires_at and (_parse_ts(r.expires_at) or soon) < soon]
        notes = []
        if recent:
            notes.append("saved in the last two weeks: " + ", ".join(r.id for r in recent[:8]))
        if blocks:
            notes.append("blocked in the last two weeks: " + ", ".join(
                f"{rid} ({n}x)" for rid, n in sorted(blocks.items(), key=lambda x: -x[1])[:6]))
        if ending:
            notes.append("ending soon: " + ", ".join(f"{r.id} (until {r.expires_at[:10]})" for r in ending))
        if notes:
            lines.append("Recently:")
            lines.extend(f"- {n}" for n in notes)
        stale_rules = [r for r in chosen if r.id in old]
        if stale_rules:
            lines.append("May be out of date (untouched for months; check the code before relying on them, and "
                         "update or retire them if they are wrong):")
            lines.extend(rule_line(r) + f" [{old[r.id]} days]" for r in stale_rules)
        return lines, omitted

    # ---------- the index the agent sees ----------
    def index_lines(self, lib: Library, max_chars: int = 4000) -> tuple[list[str], int]:
        """One line per live rule, most important and most used first, within a character budget.
        Returns (lines, how many rules did not fit)."""
        usage = self._usage()
        live = sorted(lib.live(), key=lambda r: (-float(r.importance), -usage.get(r.id, (None, 0))[1], r.created_at))
        lines: list[str] = []
        used = 0
        for n, r in enumerate(live):
            line = rule_line(r)
            if used + len(line) + 1 > max_chars:
                return lines, len(live) - n
            lines.append(line)
            used += len(line) + 1
        return lines, 0


def rule_tag(rule: Rule) -> str:
    if rule.enforced:
        tag = "enforced" if rule.mode == "block" else "warns"
    else:
        tag = rule.kind if rule.kind in ("fact", "decision") else "lesson"
    if rule.scope == PERSONAL:
        tag += ", personal"
    if rule.expires_at:
        tag += f", until {rule.expires_at[:10]}"
    return tag


def rule_line(rule: Rule, width: int = 240) -> str:
    text = rule.requirement if len(rule.requirement) <= width else rule.requirement[: width - 1] + "…"
    return f"- {rule.id} ({rule_tag(rule)}) {text}"
