"""The v0.1 retrieval engine (SQLite FTS5 BM25 + Generative-Agents scoring), kept verbatim in spirit
for benchmark comparison only. Not used by Torsyn."""

from __future__ import annotations

import hashlib
import math
import re
import sqlite3
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

from torsyn.library import Library, Rule

W_RELEVANCE, W_IMPORTANCE, W_RECENCY, HALF_LIFE = 0.6, 0.25, 0.15, 30.0
_STOP = set(
    "a an and are as at be but by can do for from has have how i if in into is it its me my no not of on or "
    "our please so that the their then there these this to us was we what when where which who why will with "
    "you your just make sure let lets now also should would could".split()
)
_TOKEN = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.\-/]*")


def fts_query(text: str, max_terms: int = 24) -> str:
    terms: list[str] = []
    for tok in _TOKEN.findall(text.lower()):
        tok = tok.strip(".-/")
        if len(tok) < 2 or tok in _STOP or tok in terms:
            continue
        terms.append(tok)
        if len(terms) >= max_terms:
            break
    return " OR ".join('"' + t.replace('"', "") + '"' for t in terms)


@dataclass
class Hit:
    rule: Rule
    score: float
    relevance: float


class LegacyMemory:
    def __init__(self, root: Path):
        self.db = sqlite3.connect(":memory:")
        self.db.executescript(
            "CREATE TABLE meta (k TEXT PRIMARY KEY, v TEXT);"
            "CREATE VIRTUAL TABLE mem USING fts5(rule_id UNINDEXED, text, tokenize='porter unicode61');"
        )

    def close(self) -> None:
        self.db.close()

    def sync(self, lib: Library) -> None:
        digest = hashlib.sha256(lib.path.read_bytes()).hexdigest()
        row = self.db.execute("SELECT v FROM meta WHERE k='h'").fetchone()
        if row and row[0] == digest:
            return
        self.db.execute("DELETE FROM mem")
        for r in lib.live():
            self.db.execute("INSERT INTO mem VALUES (?, ?)", (r.id, " ".join([r.requirement, r.rationale, r.scope, " ".join(r.tags)])))
        self.db.execute("INSERT OR REPLACE INTO meta VALUES ('h', ?)", (digest,))

    def recall(self, lib: Library, query: str, k: int = 5, min_relevance: float = 0.05) -> list[Hit]:
        self.sync(lib)
        q = fts_query(query)
        if not q:
            return []
        rows = self.db.execute("SELECT rule_id, bm25(mem) FROM mem WHERE mem MATCH ? ORDER BY bm25(mem) LIMIT 50", (q,)).fetchall()
        if not rows:
            return []
        raw = [-s for _, s in rows]
        top = max(raw) or 1.0
        now = datetime.now(timezone.utc)
        hits = []
        for (rid, _), rv in zip(rows, raw):
            rule = lib.get(rid)
            rel = max(rv, 0.0) / top
            if rule is None or rel < min_relevance:
                continue
            ts = datetime.fromisoformat(rule.updated_at)
            recency = math.pow(0.5, max((now - ts).total_seconds() / 86400, 0) / HALF_LIFE)
            hits.append(Hit(rule, W_RELEVANCE * rel + W_IMPORTANCE * rule.importance + W_RECENCY * recency, rel))
        hits.sort(key=lambda h: h.score, reverse=True)
        return hits[:k]
