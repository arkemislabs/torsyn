"""The rule library: canonical, versioned, team-shared state in `.torsyn/library.json`.

Every rule is both a memory (retrievable text) and, when enforceable, an antibody (a check).
Superseding never deletes: the old rule gets `invalid_at` and `superseded_by` (bi-temporal,
as in Zep/Graphiti), so the history stays auditable in git.
"""

from __future__ import annotations

import json
import os
import secrets
import tempfile
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterable

TORSYN_DIR = ".torsyn"
LIBRARY_FILE = "library.json"

# Rule statuses
ACTIVE = "active"        # enforced check (and retrievable memory)
GUIDANCE = "guidance"    # memory only: retrieved when relevant, never blocks
INACTIVE = "inactive"    # kept for audit, ignored at runtime
SUPERSEDED = "superseded"

LIVE_STATUSES = (ACTIVE, GUIDANCE)


def now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def new_id(prefix: str = "r") -> str:
    return f"{prefix}_{secrets.token_hex(4)}"


@dataclass
class Rule:
    id: str
    requirement: str
    kind: str = "rule"                 # "rule" (behavior) or "fact" (knowledge)
    status: str = GUIDANCE
    scope: str = "repo"
    rationale: str = ""
    importance: float = 0.5            # 0..1
    mode: str = "block"                # "block" | "warn" (only for ACTIVE)
    check: dict[str, Any] | None = None
    cases: list[dict[str, Any]] = field(default_factory=list)
    source: dict[str, Any] = field(default_factory=dict)  # {"quote", "at", "by"}
    created_at: str = field(default_factory=now_iso)
    updated_at: str = field(default_factory=now_iso)
    valid_from: str = field(default_factory=now_iso)
    invalid_at: str | None = None
    superseded_by: str | None = None
    tags: list[str] = field(default_factory=list)
    # Write-time retrieval hints (LongMemEval-style key expansion): words a teammate would use when
    # this matters, which the requirement itself doesn't say.
    keywords: list[str] = field(default_factory=list)
    # Just-in-time recall at tool-call time: {"paths": [globs], "commands": [command words/prefixes]}
    triggers: dict[str, list[str]] = field(default_factory=dict)

    @property
    def live(self) -> bool:
        return self.status in LIVE_STATUSES and self.invalid_at is None

    @property
    def enforced(self) -> bool:
        return self.live and self.status == ACTIVE and self.check is not None

    def to_dict(self) -> dict[str, Any]:
        return {k: getattr(self, k) for k in self.__dataclass_fields__}

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Rule":
        known = {k: v for k, v in d.items() if k in cls.__dataclass_fields__}
        return cls(**known)


@dataclass
class Library:
    path: Path
    version: int = 0
    rules: list[Rule] = field(default_factory=list)

    # ---------- persistence ----------
    @classmethod
    def load(cls, root: Path | str) -> "Library":
        path = Path(root) / TORSYN_DIR / LIBRARY_FILE
        if not path.exists():
            return cls(path=path)
        data = json.loads(path.read_text(encoding="utf-8"))
        return cls(
            path=path,
            version=int(data.get("version", 0)),
            rules=[Rule.from_dict(r) for r in data.get("rules", [])],
        )

    def save(self) -> None:
        self.version += 1
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "torsyn": 1,
            "version": self.version,
            "rules": [r.to_dict() for r in self.rules],
        }
        text = json.dumps(payload, indent=2, ensure_ascii=False) + "\n"
        # atomic write so a hook never reads a half-written file
        fd, tmp = tempfile.mkstemp(dir=self.path.parent, prefix=".library.", suffix=".tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as f:
                f.write(text)
            os.replace(tmp, self.path)
        except BaseException:
            Path(tmp).unlink(missing_ok=True)
            raise

    # ---------- queries ----------
    def get(self, rule_id: str) -> Rule | None:
        return next((r for r in self.rules if r.id == rule_id), None)

    def live(self) -> list[Rule]:
        return [r for r in self.rules if r.live]

    def enforced(self) -> list[Rule]:
        return [r for r in self.rules if r.enforced]

    # ---------- mutations (TellOnce-style resolution ops) ----------
    def add(self, rule: Rule) -> Rule:
        self.rules.append(rule)
        return rule

    def supersede(self, old_id: str, new_rule: Rule) -> Rule:
        old = self.get(old_id)
        if old is None:
            raise KeyError(old_id)
        ts = now_iso()
        old.status = SUPERSEDED
        old.invalid_at = ts
        old.superseded_by = new_rule.id
        old.updated_at = ts
        self.rules.append(new_rule)
        return new_rule

    def revise(self, rule_id: str, **changes: Any) -> Rule:
        rule = self.get(rule_id)
        if rule is None:
            raise KeyError(rule_id)
        for k, v in changes.items():
            if k in Rule.__dataclass_fields__ and k != "id":
                setattr(rule, k, v)
        rule.updated_at = now_iso()
        return rule

    def set_status(self, rule_id: str, status: str) -> Rule:
        return self.revise(rule_id, status=status)

    def extend(self, rules: Iterable[Rule]) -> None:
        for r in rules:
            self.add(r)
