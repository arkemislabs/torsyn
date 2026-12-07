"""The rule library: canonical, versioned state in a `library.json`.

Two libraries make up what an agent sees:
* the project library, `<repo>/.torsyn/library.json`: the team's lessons, committed with the code;
* the personal library, `~/.torsyn/library.json` (or $TORSYN_HOME): your own lessons, in every project.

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
HOME_ENV = "TORSYN_HOME"
PERSONAL = "personal"   # Rule.scope of lessons in the personal library
GITIGNORE = "state.sqlite*\nerrors.log\nconfig.json\nproposal*.json\ngraph.html\n"

# Rule statuses
ACTIVE = "active"        # enforced check (and retrievable memory)
GUIDANCE = "guidance"    # memory only: retrieved when relevant, never blocks
INACTIVE = "inactive"    # kept for audit, ignored at runtime
SUPERSEDED = "superseded"

LIVE_STATUSES = (ACTIVE, GUIDANCE)
KINDS = ("rule", "fact", "decision")  # how to act / what is true / what was chosen and why


def now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


def parse_time(ts: str | None) -> datetime | None:
    """ISO date or datetime -> aware datetime (a bare date means the start of that day, UTC)."""
    if not ts:
        return None
    try:
        dt = datetime.fromisoformat(str(ts).strip().replace("Z", "+00:00"))
    except ValueError:
        return None
    return dt if dt.tzinfo else dt.replace(tzinfo=timezone.utc)


def new_id(prefix: str = "r") -> str:
    return f"{prefix}_{secrets.token_hex(4)}"


def home_dir() -> Path:
    """Where personal lessons and shared local state live: $TORSYN_HOME or ~/.torsyn."""
    env = os.environ.get(HOME_ENV)
    return Path(env) if env else Path.home() / TORSYN_DIR


def _same(a: Path, b: Path) -> bool:
    try:
        return a.resolve() == b.resolve()
    except OSError:
        return False


def _not_a_project(folder: Path) -> bool:
    """The user's home folder (and the filesystem root) are never a project, even with a .git (dotfiles),
    and ~/.torsyn is the personal library, not a project's."""
    try:
        user_home = Path.home()
    except RuntimeError:
        user_home = None
    return (folder.parent == folder or (user_home is not None and _same(folder, user_home))
            or _same(folder / TORSYN_DIR, home_dir()))


def _ancestors(start: Path | str | None) -> list[Path]:
    if not start:
        return []
    try:
        p = Path(start).resolve()
    except OSError:
        return []
    return [c for c in (p, *p.parents) if not _not_a_project(c)]


def find_project(start: Path | str | None) -> Path | None:
    """Nearest folder at or above `start` holding a project `.torsyn/` (never the personal home)."""
    for cand in _ancestors(start):
        if (cand / TORSYN_DIR).is_dir():
            return cand
    return None


def git_root(start: Path | str | None) -> Path | None:
    for cand in _ancestors(start):
        if (cand / ".git").exists():
            return cand
    return None


def project_for_writing(start: Path | str | None) -> Path | None:
    """Where a project lesson goes: the existing project library, else the git repo's root."""
    return find_project(start) or git_root(start)


def ensure_project_dir(root: Path) -> Path:
    d = root / TORSYN_DIR
    d.mkdir(parents=True, exist_ok=True)
    gi = d / ".gitignore"
    have = gi.read_text(encoding="utf-8").splitlines() if gi.exists() else []
    missing = [line for line in GITIGNORE.splitlines() if line not in have]
    if missing:
        gi.write_text("\n".join([*have, *missing]) + "\n", encoding="utf-8")
    return d


@dataclass
class Rule:
    id: str
    requirement: str
    kind: str = "rule"                 # "rule" (behavior), "fact" (knowledge), "decision" (a choice + why)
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
    expires_at: str | None = None      # the lesson stops applying at this time ("until the migration ships")
    tags: list[str] = field(default_factory=list)
    # Write-time retrieval hints (LongMemEval-style key expansion): words a teammate would use when
    # this matters, which the requirement itself doesn't say.
    keywords: list[str] = field(default_factory=list)
    # Just-in-time recall at tool-call time: {"paths": [globs], "commands": [command words/prefixes]}
    triggers: dict[str, list[str]] = field(default_factory=dict)

    @property
    def expired(self) -> bool:
        end = parse_time(self.expires_at)
        return end is not None and datetime.now(timezone.utc) >= end

    @property
    def live(self) -> bool:
        return self.status in LIVE_STATUSES and self.invalid_at is None and not self.expired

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

    readonly: bool = False

    # ---------- persistence ----------
    @classmethod
    def load(cls, root: Path | str) -> "Library":
        """The project library of `root`."""
        return cls.from_file(Path(root) / TORSYN_DIR / LIBRARY_FILE)

    @classmethod
    def from_file(cls, path: Path) -> "Library":
        if not path.exists():
            return cls(path=path)
        data = json.loads(path.read_text(encoding="utf-8"))
        return cls(
            path=path,
            version=int(data.get("version", 0)),
            rules=[Rule.from_dict(r) for r in data.get("rules", [])],
        )

    @classmethod
    def personal(cls) -> "Library":
        lib = cls.from_file(home_dir() / LIBRARY_FILE)
        for r in lib.rules:
            r.scope = PERSONAL
        return lib

    @classmethod
    def view(cls, project: Path | None) -> "Library":
        """Everything an agent in `project` sees: the project's lessons, then your personal ones.
        Read-only: changes go to the library a rule lives in (`owner`)."""
        own = cls.load(project) if project else cls(path=home_dir() / LIBRARY_FILE)
        mine = cls.personal()
        seen = {r.id for r in own.rules}
        return cls(path=own.path, version=own.version + mine.version,
                   rules=own.rules + [r for r in mine.rules if r.id not in seen], readonly=True)

    @classmethod
    def owner(cls, project: Path | None, rule_id: str) -> "Library | None":
        """The library (project first, then personal) that holds `rule_id`."""
        for lib in ([cls.load(project)] if project else []) + [cls.personal()]:
            if lib.get(rule_id) is not None:
                return lib
        return None

    def save(self) -> None:
        if self.readonly:
            raise RuntimeError("a combined view cannot be saved; save the library the rule lives in")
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

    def history(self, rule_id: str) -> list[Rule]:
        """The versions this rule replaced, oldest first (each one's superseded_by points to the next)."""
        chain: list[Rule] = []
        cur = rule_id
        seen = {rule_id}
        while True:
            prev = next((r for r in self.rules if r.superseded_by == cur and r.id not in seen), None)
            if prev is None:
                return list(reversed(chain))
            chain.append(prev)
            seen.add(prev.id)
            cur = prev.id

    def retire(self, rule_id: str, reason: str = "", replaced_by: str | None = None) -> Rule:
        rule = self.get(rule_id)
        if rule is None:
            raise KeyError(rule_id)
        ts = now_iso()
        rule.status = SUPERSEDED if replaced_by else INACTIVE
        rule.invalid_at = ts
        rule.superseded_by = replaced_by
        if reason:
            rule.tags = [*rule.tags, f"retired: {reason}"[:200]]
        rule.updated_at = ts
        return rule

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
