"""Draw the README art: one old-CRT style (phosphor bloom, fine vertical aperture-grille lines) used the
same way everywhere, on a transparent background, in a dark and a light version.

Style rules
* Wordmark: rounded, extended lowercase letters drawn as strokes; the "o" is the shield (same stroke).
* Diagram labels: bold caps; diagram text: plain sentence case. One sans for both, mono only for paths.
* Colour means something: structure = phosphor; torsyn's actions = accent; you and your agent = cyan;
  a blocked mistake = red. Nothing else gets colour.
* Frames, arrows and the wordmark get the grille; small text only gets a soft glow, so it stays sharp.

Run: python tools/make_art.py   (writes assets/*.svg)
"""

from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "assets"
SANS = "Verdana, 'DejaVu Sans', 'Segoe UI', sans-serif"
MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, 'Liberation Mono', monospace"

THEMES = {
    "dark": {"fg": "#f3e4bb", "dim": "#a99c7c", "accent": "#ffb238", "cyan": "#43eedf", "red": "#ff5040",
             "halo": "#ff9e3d", "blur": 3.2, "halo_op": 0.7, "glow_op": 0.55},
    "light": {"fg": "#2e1d10", "dim": "#7d6a58", "accent": "#e8590c", "cyan": "#00897b", "red": "#d32f2f",
              "halo": "#ff8a50", "blur": 2.2, "halo_op": 0.28, "glow_op": 0.0},
}

# Wordmark letters: x-height 60, stroke centres at y 8 and 52.  (path, advance)
LETTERS = {
    "t": ("M24 -24 V34 Q24 52 42 52 H52 M8 8 H52", 60),
    "o": ("M24 8 H56 Q72 8 72 24 V34 Q72 50 40 62 Q8 50 8 34 V24 Q8 8 24 8 Z", 80),  # the shield
    "r": ("M8 52 V28 Q8 8 28 8 H62", 70),
    "s": ("M70 8 H24 Q8 8 8 19 Q8 30 24 30 H54 Q70 30 70 41 Q70 52 54 52 H8", 78),
    "y": ("M8 8 V32 Q8 52 28 52 H70 M70 8 V70 Q70 90 50 90 H8", 78),
    "n": ("M8 52 V8 H50 Q70 8 70 28 V52", 78),
}


# ---------------------------------------------------------------- primitives

def defs(t: dict, w: int, h: int) -> str:
    return f"""<defs>
    <pattern id="grille" width="3" height="3" patternUnits="userSpaceOnUse">
      <rect width="2.1" height="3" fill="#fff"/>
    </pattern>
    <mask id="crt" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">
      <rect width="{w}" height="{h}" fill="url(#grille)"/>
    </mask>
    <filter id="bloom" x="-10%" y="-30%" width="120%" height="160%">
      <feGaussianBlur in="SourceGraphic" stdDeviation="{t['blur']}" result="b"/>
      <feFlood flood-color="{t['halo']}" result="c"/>
      <feComposite in="c" in2="b" operator="in" result="halo"/>
      <feComponentTransfer in="halo" result="h2"><feFuncA type="linear" slope="{t['halo_op']}"/></feComponentTransfer>
      <feGaussianBlur in="SourceGraphic" stdDeviation="1" result="soft"/>
      <feMerge><feMergeNode in="h2"/><feMergeNode in="soft"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    <filter id="glow" x="-5%" y="-40%" width="110%" height="180%">
      <feGaussianBlur stdDeviation="1.5" result="b"/>
      <feComponentTransfer in="b" result="b2"><feFuncA type="linear" slope="{t['glow_op']}"/></feComponentTransfer>
      <feMerge><feMergeNode in="b2"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
  </defs>"""


def svg(w: int, h: int, label: str, t: dict, lines: list[str], words: list[str]) -> str:
    """lines: frames and arrows (grille + bloom). words: text (glow only)."""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
            f'role="img" aria-label="{label}">\n  {defs(t, w, h)}\n'
            f'  <g filter="url(#bloom)"><g mask="url(#crt)" fill="none" stroke-linecap="round" '
            f'stroke-linejoin="round">\n    ' + "\n    ".join(lines) + '\n  </g></g>\n'
            f'  <g filter="url(#glow)" font-family="{SANS}">\n    ' + "\n    ".join(words) + "\n  </g>\n</svg>\n")


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def text(x: float, y: float, s: str, color: str, size: float = 13, anchor: str = "middle", bold: bool = False,
         mono: bool = False) -> str:
    font = f' font-family="{MONO}" xml:space="preserve"' if mono else ""
    weight = ' font-weight="700"' if bold else ""
    return f'<text x="{x:g}" y="{y:g}" font-size="{size}" text-anchor="{anchor}"{weight}{font} fill="{color}">{esc(s)}</text>'


def label_width(s: str, size: float = 13) -> float:
    return len(s) * size * 0.8  # bold caps, spaced; the text is drawn at exactly this width


def label(x: float, y: float, s: str, color: str, size: float = 13, anchor: str = "start") -> str:
    w = label_width(s, size)
    if anchor == "middle":
        x -= w / 2
    elif anchor == "end":
        x -= w
    return (f'<text x="{x:g}" y="{y:g}" font-size="{size}" font-weight="700" textLength="{w:.0f}" '
            f'lengthAdjust="spacing" fill="{color}">{esc(s)}</text>')


def frame(x: float, y: float, w: float, h: float, color: str, title: str = "", r: float = 14,
          width: float = 2.5) -> tuple[str, str | None]:
    """A rounded frame; a title sits in a gap in its top edge. Returns (line, title text)."""
    if not title:
        return (f'<rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" rx="{r:g}" stroke="{color}" '
                f'stroke-width="{width}"/>', None)
    tw = label_width(title)
    a, b = x + 22, x + 22 + tw + 20
    d = (f"M{b:g} {y:g} H{x + w - r:g} Q{x + w:g} {y:g} {x + w:g} {y + r:g} V{y + h - r:g} "
         f"Q{x + w:g} {y + h:g} {x + w - r:g} {y + h:g} H{x + r:g} Q{x:g} {y + h:g} {x:g} {y + h - r:g} "
         f"V{y + r:g} Q{x:g} {y:g} {x + r:g} {y:g} H{a:g}")
    return (f'<path d="{d}" stroke="{color}" stroke-width="{width}"/>', label(a + 10, y + 4.5, title, color))


def arrow(x1: float, y1: float, x2: float, y2: float, color: str, width: float = 2.5) -> str:
    """Straight horizontal or vertical arrow with an open head at (x2, y2)."""
    s = 7
    if y1 == y2:
        d = -1 if x2 > x1 else 1
        head = f"M{x2 + d * s:g} {y2 - s:g} L{x2:g} {y2:g} L{x2 + d * s:g} {y2 + s:g}"
    else:
        d = -1 if y2 > y1 else 1
        head = f"M{x2 - s:g} {y2 + d * s:g} L{x2:g} {y2:g} L{x2 + s:g} {y2 + d * s:g}"
    return f'<path d="M{x1:g} {y1:g} L{x2:g} {y2:g} {head}" stroke="{color}" stroke-width="{width}"/>'


# ---------------------------------------------------------------- hero

def hero(theme: str) -> str:
    t = THEMES[theme]
    w, h, k, gap = 960, 230, 1.3, 16
    total = sum(adv for _, adv in LETTERS.values()) + gap * (len(LETTERS) - 1)
    x0 = (w - total * k) / 2
    parts, x = [], 0
    for ch in "torsyn":
        d, adv = LETTERS[ch]
        color = t["accent"] if ch == "o" else t["fg"]
        parts.append(f'<path transform="translate({x} 0)" d="{d}" stroke="{color}"/>')
        x += adv + gap
    word = (f'<g transform="translate({x0:.1f} 44) scale({k})" stroke-width="15">' + "".join(parts) + "</g>")
    sub = "IMMUNE SYSTEM, MEMORY + CREW FOR AI CODING AGENTS"
    return svg(w, h, "torsyn: immune system, memory and an engineering crew for AI coding agents", t, [word],
               [f'<text x="{x0 + 4:.1f}" y="214" font-size="17" font-weight="700" textLength="{total * k - 8:.0f}" '
                f'lengthAdjust="spacing" fill="{t["fg"]}">{sub}</text>'])


# ---------------------------------------------------------------- 1. what changes for you

def compare(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 290
    lines, words = [], []
    cols = [220, 470, 720]
    cw, ch = 220, 78
    for cx, head in zip(cols, ["CHAT 1", "NEXT DAY", "NEXT WEEK"]):
        words.append(label(cx + cw / 2, 30, head, t["dim"], anchor="middle"))
    lanes = [
        (56, ["WITHOUT", "TORSYN"], t["dim"], [
            (["you correct it:", "“use pnpm, not npm”"], t["fg"]),
            (["it forgot, and runs", "npm install again"], t["red"]),
            (["you correct it again.", "and again."], t["fg"]),
        ]),
        (180, ["WITH", "TORSYN"], t["accent"], [
            (["you correct it once;", "the lesson is saved"], t["fg"]),
            (["the chat opens", "knowing the lesson"], t["fg"]),
            (["npm install is blocked", "before it runs"], t["accent"]),
        ]),
    ]
    for y, name, col, cards in lanes:
        words.append(label(20, y + 34, name[0], col, size=14))
        words.append(label(20, y + 54, name[1], col, size=14))
        for i, (cx, (txt, tcol)) in enumerate(zip(cols, cards)):
            lines.append(frame(cx, y, cw, ch, col)[0])
            words.append(text(cx + cw / 2, y + 34, txt[0], tcol))
            words.append(text(cx + cw / 2, y + 55, txt[1], tcol))
            if i < 2:
                lines.append(arrow(cx + cw + 4, y + ch / 2, cx + cw + 26, y + ch / 2, col))
    lines.append(f'<path d="M20 158 H940" stroke="{t["dim"]}" stroke-width="1.5" stroke-dasharray="2 7"/>')
    return svg(w, h, "Without Torsyn you correct the agent again every few days. With Torsyn you correct it once: "
                     "the lesson is saved, every chat opens knowing it, and the old mistake is blocked before it runs.",
               t, lines, words)


# ---------------------------------------------------------------- 2. how it works

def architecture(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 420
    lines, words = [], []

    def add(f: tuple[str, str | None]) -> None:
        lines.append(f[0])
        if f[1]:
            words.append(f[1])

    # you
    add(frame(20, 165, 130, 96, t["cyan"]))
    words += [label(85, 200, "YOU", t["cyan"], size=15, anchor="middle"),
              text(85, 224, "correct it", t["fg"]), text(85, 242, "as usual", t["fg"])]
    lines.append(arrow(150, 213, 226, 213, t["cyan"]))
    words.append(text(188, 204, "teach", t["cyan"], size=12))

    # your agent
    add(frame(230, 30, 210, 360, t["cyan"], "YOUR AGENT"))
    words += [text(335, 74, "the AI you already", t["dim"], size=12), text(335, 92, "chat with does the", t["dim"], size=12),
              text(335, 110, "thinking: no extra model", t["dim"], size=12)]
    for i, name in enumerate(["Claude Code", "Codex", "OpenCode", "Cursor", "Gemini CLI", "any MCP tool"]):
        words.append(text(335, 168 + i * 30, name, t["fg"]))

    # torsyn
    add(frame(574, 16, 370, 390, t["accent"], "TORSYN"))
    boxes = [
        (48, 104, "LESSONS", ["project: .torsyn/library.json", "personal: ~/.torsyn", "checks tested before saving"]),
        (174, 96, "MEMORY", ["the lesson list opens every chat;", "the right lesson shows up right", "before the file it is about"]),
        (292, 98, "GUARD", ["blocks a repeat of a corrected", "mistake, and commands that", "would destroy work"]),
    ]
    for y, bh, name, body in boxes:
        add(frame(594, y, 300, bh, t["fg"], name))
        for j, s in enumerate(body):
            words.append(text(744, y + 36 + j * 21, s, t["fg"], size=12.5))
    # lessons feed memory and guard
    lines.append(f'<path d="M894 98 H918 V340" stroke="{t["accent"]}" stroke-width="2.5"/>')
    lines.append(arrow(918, 222, 898, 222, t["accent"]))
    lines.append(arrow(918, 340, 898, 340, t["accent"]))

    # flows between agent and torsyn
    flows = [
        (100, "saves the lesson", t["cyan"], True),
        (222, "lessons in context", t["accent"], False),
        (318, "every command", t["cyan"], True),
        (360, "blocked + why", t["red"], False),
    ]
    for y, s, col, out in flows:
        lines.append(arrow(444, y, 590, y, col) if out else arrow(590, y, 444, y, col))
        words.append(text(509, y - 8, s, col, size=11.5))
    return svg(w, h, "How it works: you teach your agent; the agent saves the lesson in Torsyn. Torsyn keeps project "
                     "and personal lessons, puts them in front of the agent in every chat, and checks each command and "
                     "edit, blocking one that repeats a corrected mistake.", t, lines, words)


# ---------------------------------------------------------------- 3. what installing does

def install(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 286
    lines, words = [], []
    steps = [
        ("1 PASTE", ["the prompt below into", "your coding agent"]),
        ("2 INSTALL", ["the agent installs", "the torsyn command"]),
        ("3 SET UP", ["torsyn setup switches it", "on in every tool it finds"]),
        ("4 RESTART", ["from then on, every chat", "uses it. nothing to type"]),
    ]
    for i, (name, body) in enumerate(steps):
        x = 20 + i * 236
        f = frame(x, 24, 212, 104, t["accent"] if i == 2 else t["fg"], name)
        lines.append(f[0])
        words.append(f[1])
        words += [text(x + 106, 68, body[0], t["fg"]), text(x + 106, 89, body[1], t["fg"])]
        if i < 3:
            lines.append(arrow(x + 216, 76, x + 232, 76, t["fg"]))
    # step 3 fans out to the tools
    tools = [("Claude Code", True), ("Codex", True), ("OpenCode", False), ("Cursor", False), ("Gemini CLI", False)]
    cw, step = 160, 190
    centres = [20 + cw / 2 + i * step for i in range(5)]
    lines.append(f'<path d="M{20 + 2 * 236 + 106} 128 V158" stroke="{t["accent"]}" stroke-width="2.5"/>')
    lines.append(f'<path d="M{centres[0]} 158 H{centres[-1]}" stroke="{t["accent"]}" stroke-width="2.5"/>')
    for c, (name, guard) in zip(centres, tools):
        lines.append(arrow(c, 158, c, 180, t["accent"]))
        col = t["accent"] if guard else t["fg"]
        lines.append(frame(c - cw / 2, 184, cw, 44, col, r=22)[0])
        words.append(text(c, 211, name, col))
    words.append(text(480, 262, "all five get memory, lesson saving and the crew; Claude Code and Codex also get "
                                "the guard", t["dim"], size=12.5))
    return svg(w, h, "Install: paste the prompt into your coding agent, it installs the torsyn command, torsyn setup "
                     "switches it on in every coding tool it finds, and after a restart every chat uses it.",
               t, lines, words)


# ---------------------------------------------------------------- tags

TAGS = ["MIT LICENSE", "ONE RUST BINARY", "RUNS LOCALLY", "NO API KEY", "NO EXTRA MODEL"]


def tags(theme: str) -> str:
    t = THEMES[theme]
    w, h, size, gap = 960, 44, 10.5, 10
    widths = [label_width(s, size) + 28 for s in TAGS]
    x = (w - sum(widths) - gap * (len(TAGS) - 1)) / 2
    lines, words = [], []
    for s, tw in zip(TAGS, widths):
        lines.append(frame(x, 6, tw, 32, t["accent"], r=16, width=2)[0])
        words.append(label(x + tw / 2, 26, s, t["fg"], size=size, anchor="middle"))
        x += tw + gap
    return svg(w, h, "MIT license. One Rust binary. Runs locally. No API key. No extra model.",
               t, lines, words)


# ---------------------------------------------------------------- a worked example

def example(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 318
    lines, words = [], []

    def add(f: tuple[str, str | None]) -> None:
        lines.append(f[0])
        if f[1]:
            words.append(f[1])

    # 1: you correct it
    add(frame(20, 20, 290, 278, t["cyan"], "1 TODAY"))
    add(frame(40, 52, 250, 84, t["cyan"], r=12))
    words += [label(56, 76, "YOU", t["cyan"], size=11, anchor="start"),
              text(56, 100, "no, never force-push.", t["fg"], anchor="start"),
              text(56, 120, "use --force-with-lease.", t["fg"], anchor="start")]
    add(frame(40, 150, 250, 126, t["fg"], r=12))
    words += [label(56, 174, "AGENT", t["dim"], size=11, anchor="start"),
              text(56, 198, "fixed. saved a lesson:", t["fg"], anchor="start"),
              text(56, 218, "never force-push. it blocks", t["fg"], anchor="start"),
              text(56, 238, "git push --force and -f", t["fg"], anchor="start", mono=True),
              text(56, 258, "from now on", t["fg"], anchor="start")]
    lines.append(arrow(314, 159, 331, 159, t["fg"]))

    # 2: weeks later, the agent slips
    add(frame(335, 20, 290, 278, t["fg"], "2 THREE WEEKS LATER"))
    words += [label(480, 70, "A NEW CHAT. THE AGENT TRIES", t["dim"], size=11, anchor="middle"),
              text(480, 98, "git push --force origin main", t["fg"], size=12.5, mono=True)]
    lines.append(arrow(480, 112, 480, 146, t["red"]))
    add(frame(355, 152, 250, 124, t["red"], r=12))
    words += [label(480, 180, "BLOCKED BEFORE IT RUNS", t["red"], size=11.5, anchor="middle"),
              text(480, 208, "never force-push;", t["fg"]),
              text(480, 228, "use --force-with-lease.", t["fg"]),
              text(480, 256, "the agent is told why", t["dim"], size=12)]
    lines.append(arrow(629, 159, 646, 159, t["fg"]))

    # 3: it does it right
    add(frame(650, 20, 290, 278, t["accent"], "3 IT CORRECTS ITSELF"))
    words += [label(795, 70, "THE AGENT RUNS INSTEAD", t["dim"], size=11, anchor="middle"),
              text(795, 98, "git push --force-with-lease", t["fg"], size=12.5, mono=True),
              text(795, 118, "origin main", t["fg"], size=12.5, mono=True)]
    add(frame(670, 152, 250, 124, t["accent"], r=12))
    words += [text(795, 194, "you said nothing.", t["fg"]),
              text(795, 214, "the lesson you gave once", t["fg"]),
              text(795, 234, "did the work.", t["fg"])]
    return svg(w, h, "Example. Today you say: no, never force-push, use --force-with-lease, and the agent saves the "
                     "lesson. Three weeks later a new chat tries git push --force; it is blocked before it runs and the "
                     "agent is told why. It runs git push --force-with-lease instead, without you saying anything.",
               t, lines, words)


# ---------------------------------------------------------------- how a correction becomes a check

def lesson(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 312
    lines, words = [], []

    def add(f: tuple[str, str | None]) -> None:
        lines.append(f[0])
        if f[1]:
            words.append(f[1])

    cols = [(20, 176, "YOUR WORDS", t["cyan"]), (216, 196, "THE LESSON", t["fg"]),
            (432, 218, "THE CHECK", t["fg"]), (670, 270, "TESTED FIRST", t["accent"])]
    for i, (x, cw, name, col) in enumerate(cols):
        add(frame(x, 22, cw, 230, col, name))
        if i < 3:
            nx = cols[i + 1][0]
            lines.append(arrow(x + cw + 3, 137, nx - 4, 137, t["fg"]))
    words += [text(108, 110, "“no, never", t["fg"]), text(108, 132, "force-push. use", t["fg"]),
              text(108, 154, "--force-with-lease.”", t["fg"]), text(108, 196, "said once, in chat", t["dim"], size=12)]
    words += [text(314, 92, "never force-push;", t["fg"]), text(314, 114, "use --force-with-lease", t["fg"]),
              text(314, 160, "written by your agent,", t["dim"], size=12), text(314, 180, "in your words, with", t["dim"], size=12),
              text(314, 200, "the files and commands", t["dim"], size=12), text(314, 220, "it is about", t["dim"], size=12)]
    for j, (k, v) in enumerate([("on", "a shell command"), ("blocks", "git push … --force"), ("", "git push … -f"),
                                ("unless", "--force-with-lease")]):
        y = 82 + j * 30 + (12 if j == 3 else 0)
        if k:
            words.append(label(452, y, k.upper(), t["dim"], size=10.5, anchor="start"))
        words.append(text(518, y, v, t["fg"], size=12, anchor="start", mono=True))
    words += [text(541, 208, "a plain pattern: no AI", t["dim"], size=12), text(541, 228, "runs when it is checked", t["dim"], size=12)]
    cases = [("git push --force", "block"), ("git push -f", "block"),
             ("git push --force-with-lease", "allow"), ("git push origin main", "allow")]
    for j, (cmd, verdict) in enumerate(cases):
        y = 84 + j * 30
        words.append(text(690, y, cmd, t["fg"], size=11.5, anchor="start", mono=True))
        words.append(label(920, y, verdict.upper(), t["red"] if verdict == "block" else t["dim"], size=10.5, anchor="end"))
    lines.append(f'<path d="M690 206 H920" stroke="{t["dim"]}" stroke-width="1.5" stroke-dasharray="2 6"/>')
    words += [text(805, 230, "every example must come out right", t["fg"], size=12)]
    words.append(text(480, 290, "if any example comes out wrong, nothing is saved and the agent is told exactly what to fix",
                      t["dim"], size=12.5))
    return svg(w, h, "How a correction becomes a check: your words become a lesson written by your agent, the lesson "
                     "becomes a plain pattern check, and it is tested on examples (git push --force: block, git push -f: "
                     "block, git push --force-with-lease: allow, git push origin main: allow) before it is saved.",
               t, lines, words)


# ---------------------------------------------------------------- where lessons live

def person(cx: float, cy: float, color: str) -> str:
    return (f'<circle cx="{cx:g}" cy="{cy - 8:g}" r="7" stroke="{color}" stroke-width="2.5"/>'
            f'<path d="M{cx - 13:g} {cy + 16:g} Q{cx - 13:g} {cy + 3:g} {cx:g} {cy + 3:g} Q{cx + 13:g} {cy + 3:g} '
            f'{cx + 13:g} {cy + 16:g}" stroke="{color}" stroke-width="2.5"/>')


def where(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 300
    lines, words = [], []

    def add(f: tuple[str, str | None]) -> None:
        lines.append(f[0])
        if f[1]:
            words.append(f[1])

    # project lessons
    add(frame(20, 20, 450, 240, t["accent"], "PROJECT LESSONS"))
    add(frame(42, 56, 210, 92, t["fg"], r=12))
    words += [label(58, 80, "YOUR REPO", t["dim"], size=11, anchor="start"),
              text(58, 104, "my-app/", t["fg"], size=12, anchor="start", mono=True),
              text(58, 124, "  .torsyn/library.json", t["accent"], size=12, anchor="start", mono=True)]
    lines.append(arrow(258, 102, 300, 102, t["accent"]))
    words.append(text(279, 92, "commit", t["accent"], size=11.5))
    for cx in (330, 380, 430):
        lines.append(person(cx, 98, t["fg"]))
    words += [text(380, 140, "every teammate's agent", t["fg"], size=12), text(380, 158, "learns it too", t["fg"], size=12)]
    words += [label(42, 196, "FOR EXAMPLE", t["dim"], size=10.5, anchor="start"),
              text(42, 220, "“use pnpm here, not npm”", t["fg"], size=12.5, anchor="start"),
              text(42, 242, "“migrations go in db/migrations”", t["fg"], size=12.5, anchor="start")]

    # personal lessons
    add(frame(490, 20, 450, 240, t["cyan"], "PERSONAL LESSONS"))
    add(frame(512, 56, 210, 92, t["fg"], r=12))
    words += [label(528, 80, "YOUR COMPUTER", t["dim"], size=11, anchor="start"),
              text(528, 104, "~/.torsyn/", t["fg"], size=12, anchor="start", mono=True),
              text(528, 124, "  library.json", t["cyan"], size=12, anchor="start", mono=True)]
    lines.append(f'<path d="M722 102 H750 M750 70 V134" stroke="{t["cyan"]}" stroke-width="2.5"/>')
    for j, name in enumerate(["project a", "project b", "any project"]):
        y = 70 + j * 32
        lines.append(arrow(750, y, 790, y, t["cyan"]))
        lines.append(frame(794, y - 13, 124, 26, t["fg"], r=13, width=2)[0])
        words.append(text(856, y + 4.5, name, t["fg"], size=11.5))
    words += [text(856, 178, "follows you everywhere", t["fg"], size=12)]
    words += [label(512, 196, "FOR EXAMPLE", t["dim"], size=10.5, anchor="start"),
              text(512, 220, "“explain changes in plain words”", t["fg"], size=12.5, anchor="start"),
              text(512, 242, "“ask before deleting files”", t["fg"], size=12.5, anchor="start")]
    words.append(text(480, 288, "your agent decides: a lesson about this code goes in the project; a lesson about you "
                                "goes in your personal library", t["dim"], size=12.5))
    return svg(w, h, "Where lessons live: project lessons are saved in the repo in .torsyn/library.json, so committing it "
                     "teaches every teammate's agent. Personal lessons are saved in ~/.torsyn on your computer and follow "
                     "you into every project.", t, lines, words)


# ---------------------------------------------------------------- results

def results(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 200
    lines, words = [], []
    tiles = [("17 / 17", 17 / 17, ["real lessons the agent", "saved from chat"]),
             ("0 / 14", 0.0, ["remarks that only sounded", "like rules, saved by mistake"]),
             ("32 / 35", 32 / 35, ["test actions the agent's", "rules judged right"]),
             ("100%", 1.0, ["times it picked the right", "lessons for a new request"])]
    tw, gap = 215, 20
    for i, (big, frac, sub) in enumerate(tiles):
        x = 20 + i * (tw + gap)
        lines.append(frame(x, 14, tw, 172, t["fg"])[0])
        words.append(f'<text x="{x + 20}" y="72" font-size="38" font-weight="700" fill="{t["fg"]}">{big}</text>')
        words += [text(x + 20, 104, sub[0], t["dim"], size=12.5, anchor="start"),
                  text(x + 20, 124, sub[1], t["dim"], size=12.5, anchor="start")]
        track = tw - 40
        lines.append(f'<path d="M{x + 20} 156 H{x + 20 + track}" stroke="{t["dim"]}" stroke-width="6" opacity="0.35"/>')
        if frac > 0:
            lines.append(f'<path d="M{x + 20} 156 H{x + 20 + track * frac:.1f}" stroke="{t["accent"]}" stroke-width="6"/>')
    return svg(w, h, "Results with real Claude agents: 17 of 17 real lessons saved; 0 of 14 rule-sounding remarks saved "
                     "by mistake; 32 of 35 test actions judged right by the agent's rules; the right lessons picked for a "
                     "new request every time.", t, lines, words)


# ---------------------------------------------------------------- memory that keeps up

def keeps_up(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 380
    lines, words = [], []

    def add(f: tuple[str, str | None]) -> None:
        lines.append(f[0])
        if f[1]:
            words.append(f[1])

    # left: what the agent reads at the start of every chat (the real format, abridged)
    add(frame(20, 20, 440, 340, t["accent"], "AT THE START OF EVERY CHAT"))
    rows = [
        ("ABOUT YOU", t["cyan"], ["explain changes in plain words"]),
        ("THIS PROJECT'S RULES", t["fg"], ["never force-push (enforced)", "don't touch billing (until dec 21)"]),
        ("FACTS AND DECISIONS", t["fg"], ["staging runs postgres 16", "chose postgres for jsonb (decision)"]),
        ("RECENTLY", t["fg"], ["force-push blocked 3x this week"]),
        ("MAY BE OUT OF DATE", t["red"], ["ci runs ubuntu 20.04 (300 days old)"]),
    ]
    y = 64
    for name, col, items in rows:
        words.append(label(44, y, name, col, size=11, anchor="start"))
        for item in items:
            y += 20
            words.append(text(58, y, item, t["fg"], size=12.5, anchor="start"))
        y += 30
    words.append(text(240, 348, "one short read; the most important lessons first", t["dim"], size=11.5))

    # right: over time
    add(frame(490, 20, 450, 340, t["fg"], "OVER TIME"))
    events = [
        ("ENDS BY ITSELF", t["accent"], "“don't touch billing during the freeze”",
         "saved with an end date; after it, it stops applying"),
        ("A NEWER VERSION", t["cyan"], "postgres 14  →  postgres 16",
         "the agent is shown the old lesson; the old one is kept as history"),
        ("MAY BE OUT OF DATE", t["red"], "a fact nobody touched for 6 months",
         "flagged so the agent checks the code before trusting it"),
    ]
    for i, (name, col, line1, line2) in enumerate(events):
        y0 = 62 + i * 96
        lines.append(f'<circle cx="520" cy="{y0 - 4}" r="6" stroke="{col}" stroke-width="2.5"/>')
        if i < 2:
            lines.append(f'<path d="M520 {y0 + 6} V{y0 + 82}" stroke="{t["dim"]}" stroke-width="2" stroke-dasharray="2 6"/>')
        words += [label(540, y0, name, col, size=11, anchor="start"),
                  text(540, y0 + 24, line1, t["fg"], size=12.5, anchor="start"),
                  text(540, y0 + 44, line2, t["dim"], size=11.5, anchor="start")]
    return svg(w, h, "Memory that keeps up. At the start of every chat the agent reads a short profile: lessons about you, "
                     "the project's rules, its facts and decisions, what happened recently, and what may be out of date. "
                     "Over time, lessons with an end date stop by themselves, a newer version replaces an older one and "
                     "keeps it as history, and facts nobody touched for months are flagged.", t, lines, words)


# ---------------------------------------------------------------- the crew: work sized to the request

def crew(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 370
    lines, words = [], []
    rows = [
        ("0 ANSWER", "questions, tiny edits", [("just answer", 130)]),
        ("1 CHANGE", "one area", [("the matching playbook", 200)]),
        ("2 FEATURE", "new behaviour that ships", [("plan", 72), ("build", 78), ("review", 86), ("qa", 60)]),
        ("3 HIGH STAKES", "auth, money, data, deploys", [("think", 78), ("plan", 72), ("build", 78),
                                                           ("review panel", 132), ("qa", 60), ("ship", 70)]),
    ]
    words.append(label(20, 30, "YOUR AGENT SIZES EACH REQUEST", t["cyan"], size=11.5))
    words.append(label(300, 30, "AND WORKS AT THAT SIZE", t["accent"], size=11.5))
    for i, (name, sub, steps) in enumerate(rows):
        y = 52 + i * 62
        col = t["accent"] if i == 3 else t["fg"]
        words.append(label(20, y + 15, name, col, size=12.5))
        words.append(text(20, y + 34, sub, t["dim"], size=12, anchor="start"))
        x = 300
        for j, (step, sw) in enumerate(steps):
            c = t["accent"] if step == "review panel" else t["fg"]
            lines.append(frame(x, y, sw, 34, c, r=17, width=2)[0])
            words.append(text(x + sw / 2, y + 22, step, c, size=12.5))
            if j < len(steps) - 1:
                lines.append(arrow(x + sw + 3, y + 17, x + sw + 19, y + 17, t["dim"], width=2))
            x += sw + 22
    # the panel fans out to the personas
    px = 300 + 78 + 22 + 72 + 22 + 78 + 22 + 132 / 2
    lines.append(f'<path d="M{px:g} 272 V292" stroke="{t["accent"]}" stroke-width="2"/>')
    personas = ["skeptic", "architect", "correctness", "security", "performance", "maintainer", "design", "qa"]
    pw, gap = 100, 10
    x0 = (w - (len(personas) * pw + (len(personas) - 1) * gap)) / 2
    lines.append(f'<path d="M{x0 + pw / 2:g} 292 H{x0 + (len(personas) - 1) * (pw + gap) + pw / 2:g}" '
                 f'stroke="{t["accent"]}" stroke-width="2"/>')
    for k, name in enumerate(personas):
        cx = x0 + k * (pw + gap)
        lines.append(arrow(cx + pw / 2, 292, cx + pw / 2, 306, t["accent"], width=2))
        lines.append(frame(cx, 310, pw, 30, t["cyan"], r=15, width=2)[0])
        words.append(text(cx + pw / 2, 330, name, t["cyan"], size=11.5))
    words.append(text(480, 362, "personas run as their own subagents, in parallel, where the tool has them; "
                                "otherwise one pass per role", t["dim"], size=12))
    return svg(w, h, "The crew. Your agent sizes each request from 0 to 3 and works at that size: 0, just answer; 1, the "
                     "matching playbook; 2, plan, build, review and qa; 3, think, plan, build, a review panel, qa and "
                     "ship. The panel is eight personas: skeptic, architect, correctness, security, performance, "
                     "maintainer, design and qa.", t, lines, words)


# ---------------------------------------------------------------- the guard: three answers

def guard(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 262
    lines, words = [], []
    cols = [
        ("BLOCKED", t["red"], "would destroy work", ["rm -rf ~", "git push --force origin main", "dd if=/dev/zero of=/dev/sda",
                                                    "Remove-Item -Recurse C:\\"]),
        ("ASKS YOU FIRST", t["accent"], "costly, but recoverable", ["git reset --hard (unsaved work)",
                                                                   "psql -c \"DROP TABLE users\"", "rm -rf ../data",
                                                                   "curl … | sh"]),
        ("RUNS", t["fg"], "everything else", ["rm -rf node_modules target", "npm install && npm test",
                                              "cargo test", "git commit -m \"rm -rf ~\""]),
    ]
    cw = 296
    for i, (name, col, sub, cmds) in enumerate(cols):
        x = 20 + i * (cw + 16)
        f = frame(x, 20, cw, 196, col, name)
        lines.append(f[0])
        words.append(f[1])
        words.append(text(x + 22, 52, sub, t["dim"], size=12, anchor="start"))
        for j, c in enumerate(cmds):
            words.append(text(x + 22, 86 + j * 32, c, t["fg"], size=12, anchor="start", mono=True))
    words.append(text(480, 246, "it reads the command like a shell does: quotes, chains, cd, bash -c, PowerShell; "
                                "text that is only data never trips it", t["dim"], size=12))
    return svg(w, h, "The guard. Blocked, because it would destroy work: rm -rf ~, a force push to main, wiping a disk. "
                     "Asks you first, because it is costly but recoverable: git reset --hard over unsaved work, DROP "
                     "TABLE, deleting a folder outside the project, piping a download to a shell. Runs: everything "
                     "else, including deleting build output.", t, lines, words)


# ---------------------------------------------------------------- the mark on its own (avatar, favicon)

def mark() -> str:
    d, _ = LETTERS["o"]
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120" width="120" height="120" role="img" '
            'aria-label="torsyn">\n  <path transform="translate(20 23)" d="' + d + '" fill="none" stroke="#e8590c" '
            'stroke-width="15" stroke-linejoin="round"/>\n</svg>\n')


def social() -> str:
    """1280 x 640 card for the repository's social preview (has a background: it is shown as a photo)."""
    t = THEMES["dark"]
    inner = hero("dark").split("\n", 1)[1].rsplit("</svg>", 1)[0]
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 640" width="1280" height="640">\n'
            f'  <rect width="1280" height="640" fill="#0b0f16"/>\n'
            f'  <svg x="80" y="150" width="1120" height="268" viewBox="0 0 960 230">{inner}</svg>\n'
            f'  <text x="640" y="500" text-anchor="middle" font-family="{SANS}" font-size="30" fill="{t["dim"]}">'
            f'Teach your AI coding agent once.</text>\n</svg>\n')


PICTURES = (("hero", hero), ("tags", tags), ("compare", compare), ("install", install), ("how-it-works", architecture),
            ("lesson", lesson), ("where", where), ("example", example), ("results", results), ("keeps-up", keeps_up),
            ("crew", crew), ("guard", guard))

if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.svg"):
        old.unlink()
    for theme in THEMES:
        for name, make in PICTURES:
            (OUT / f"{name}-{theme}.svg").write_text(make(theme), encoding="utf-8")
    (OUT / "mark.svg").write_text(mark(), encoding="utf-8")
    (OUT / "social.svg").write_text(social(), encoding="utf-8")
    print("wrote", sorted(p.name for p in OUT.glob("*.svg")))
