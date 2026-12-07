"""How well the "already saved and about the same thing" note works (bench/related_eval.json).

For each new lesson: does the note list the saved lesson it updates (hit), and how often does it list
something for a lesson about a new topic (false note)? Deterministic, local, no model.
Run: python bench/run_related.py
"""

import json
import os
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "src"))

from torsyn.library import Library, Rule  # noqa: E402
from torsyn.record import related_note  # noqa: E402


def main() -> None:
    mems = json.loads((HERE / "memory_eval.json").read_text(encoding="utf-8"))["memories"]
    cases = json.loads((HERE / "related_eval.json").read_text(encoding="utf-8"))["cases"]
    with tempfile.TemporaryDirectory() as tmp:
        os.environ["TORSYN_HOME"] = str(Path(tmp) / "home")
        proj = Path(tmp) / "proj"
        (proj / ".torsyn").mkdir(parents=True)
        lib = Library.load(proj)
        for m in mems:
            lib.add(Rule(id=m["id"], requirement=m["requirement"], kind=m["kind"], importance=m["importance"]))
        lib.save()
        view = Library.view(proj)
        hits = updates = false_notes = new_topics = 0
        listed_total = 0
        misses, noisy = [], []
        for c in cases:
            new = Rule(id="r_new", requirement=c["new"])
            note = related_note(proj, view, [new])
            listed = [line.split()[1] for line in note if line.startswith("- ")]
            listed_total += len(listed)
            if c["updates"]:
                updates += 1
                if c["updates"] in listed:
                    hits += 1
                else:
                    misses.append((c["new"], c["updates"], listed))
            else:
                new_topics += 1
                if listed:
                    false_notes += 1
                    noisy.append((c["new"], listed))
    print(f"updates found: {hits}/{updates} ({hits / updates:.0%})")
    print(f"false notes on new topics: {false_notes}/{new_topics} ({false_notes / new_topics:.0%})")
    print(f"lessons listed per note, on average: {listed_total / len(cases):.2f}")
    for new, want, got in misses:
        print(f"  missed {want}: {new!r} -> {got}")
    for new, got in noisy:
        print(f"  noisy: {new!r} -> {got}")


if __name__ == "__main__":
    main()
