"""Draw the README art in an old-CRT style: phosphor glow, fine vertical aperture-grille lines, a
hand-drawn rounded wordmark. No background, so it sits cleanly on GitHub; each picture comes in a dark
and a light version and the README picks one with <picture>. Letters are drawn as strokes, so the art
looks the same everywhere and needs no font.

Run: python tools/make_art.py   (writes assets/*.svg)
"""

from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "assets"
MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, 'Liberation Mono', monospace"
WIDE = "Verdana, 'DejaVu Sans', 'Segoe UI', sans-serif"

THEMES = {
    # phosphor: the main glow colour; ink: body text; dim: secondary text
    "dark": {"phosphor": "#fff1c4", "halo": "#ff9e3d", "ink": "#ffe9b0", "dim": "#c9b98f",
             "cyan": "#2ff5e4", "pink": "#ff5ad6", "red": "#ff3d2e", "green": "#5dff9c", "blur": 3.4, "halo_op": 0.75},
    "light": {"phosphor": "#ff4a17", "halo": "#ff7a3d", "ink": "#2a1708", "dim": "#6b5440",
              "cyan": "#00b8ad", "pink": "#e0249f", "red": "#e0200f", "green": "#0a9a4a", "blur": 2.4, "halo_op": 0.35},
}

# Rounded, extended lowercase letters (x-height 60; stroke centres at y 8 and 52). (path, advance)
LETTERS = {
    "t": ("M24 -24 V34 Q24 52 42 52 H52 M8 8 H52", 60),
    "o": ("M28 8 H52 Q72 8 72 28 V32 Q72 52 52 52 H28 Q8 52 8 32 V28 Q8 8 28 8 Z", 80),
    "r": ("M8 52 V28 Q8 8 28 8 H62", 70),
    "s": ("M70 8 H24 Q8 8 8 19 Q8 30 24 30 H54 Q70 30 70 41 Q70 52 54 52 H8", 78),
    "y": ("M8 8 V32 Q8 52 28 52 H70 M70 8 V70 Q70 90 50 90 H8", 78),
    "n": ("M8 52 V8 H50 Q70 8 70 28 V52", 78),
}


def word_path(text: str, gap: int = 16) -> tuple[str, int]:
    parts, x = [], 0
    for ch in text:
        d, adv = LETTERS[ch]
        parts.append(f'<path transform="translate({x} 0)" d="{d}"/>')
        x += adv + gap
    return "".join(parts), x - gap


def defs(t: dict, w: int, h: int, extra: str = "") -> str:
    return f"""<defs>
    <pattern id="grille" width="3" height="3" patternUnits="userSpaceOnUse">
      <rect width="2.1" height="3" fill="#fff"/>
    </pattern>
    <mask id="crt" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">
      <rect width="{w}" height="{h}" fill="url(#grille)"/>
    </mask>
    <filter id="bloom" x="-15%" y="-30%" width="130%" height="160%">
      <feGaussianBlur in="SourceGraphic" stdDeviation="{t['blur']}" result="b"/>
      <feFlood flood-color="{t['halo']}" result="c"/>
      <feComposite in="c" in2="b" operator="in" result="halo"/>
      <feComponentTransfer in="halo" result="halo2"><feFuncA type="linear" slope="{t['halo_op']}"/></feComponentTransfer>
      <feGaussianBlur in="SourceGraphic" stdDeviation="1.1" result="soft"/>
      <feMerge><feMergeNode in="halo2"/><feMergeNode in="soft"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    <filter id="glow" x="-5%" y="-30%" width="110%" height="160%">
      <feGaussianBlur stdDeviation="1.6" result="b"/>
      <feComponentTransfer in="b" result="b2"><feFuncA type="linear" slope="{t['halo_op']}"/></feComponentTransfer>
      <feMerge><feMergeNode in="b2"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    {extra}
  </defs>"""


def svg(w: int, h: int, label: str, body: str) -> str:
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
            f'role="img" aria-label="{label}">\n  {body}\n</svg>\n')


def crt(body: str) -> str:
    """Phosphor: bloom around the whole group, aperture-grille lines through it."""
    return f'<g filter="url(#bloom)"><g mask="url(#crt)">{body}</g></g>'


# ---------------------------------------------------------------- hero: mark + wordmark

def hero(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 270
    # the mark: a shield cut from slanted blades, cyan to pink to red
    cx, cy = 128, 122
    shield = (f"M{cx} {cy-78} L{cx+64} {cy-54} V{cy+4} C{cx+64} {cy+46} {cx+33} {cy+68} {cx} {cy+82} "
              f"C{cx-33} {cy+68} {cx-64} {cy+46} {cx-64} {cy+4} V{cy-54} Z")
    blades = "".join(
        f'<line x1="{cx - 140 + i * 30}" y1="{cy + 110}" x2="{cx - 40 + i * 30}" y2="{cy - 110}" '
        f'stroke="url(#mark)" stroke-width="17" stroke-linecap="round"/>' for i in range(10))
    extra = f"""<clipPath id="shield"><path d="{shield}"/></clipPath>
    <linearGradient id="mark" x1="{cx-64}" y1="0" x2="{cx+64}" y2="0" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="{t['cyan']}"/><stop offset="0.55" stop-color="{t['pink']}"/>
      <stop offset="1" stop-color="{t['red']}"/>
    </linearGradient>"""
    letters, width = word_path("torsyn")
    x0, y0, k = 252, 66, 1.28
    word = (f'<g transform="translate({x0} {y0}) scale({k})" fill="none" stroke="{t["phosphor"]}" '
            f'stroke-width="15" stroke-linecap="round" stroke-linejoin="round">{letters}</g>')
    right = x0 + width * k
    sub = (f'<text x="{x0 + 2}" y="236" textLength="{right - x0 - 4:.0f}" lengthAdjust="spacing" '
           f'font-family="{WIDE}" font-size="17" font-weight="700" fill="{t["phosphor"]}">'
           f'IMMUNE SYSTEM + MEMORY FOR AI CODING AGENTS</text>')
    body = f"""{defs(t, w, h, extra)}
  {crt(f'<g clip-path="url(#shield)">{blades}</g>')}
  {crt(word)}
  {crt(sub)}"""
    return svg(w, h, "torsyn: immune system and memory for AI coding agents", body)


# ---------------------------------------------------------------- CRT screens

def screen(x: float, y: float, w: float, h: float, color: str, title: str) -> str:
    """A rounded CRT screen outline with its title cut into the top edge."""
    tl = len(title) * 13.2  # title drawn at exactly this width, so the gap always fits
    tw = tl + 26
    return (f'<path d="M{x + 28 + tw} {y} H{x + w - 22} Q{x + w} {y} {x + w} {y + 22} V{y + h - 22} '
            f'Q{x + w} {y + h} {x + w - 22} {y + h} H{x + 22} Q{x} {y + h} {x} {y + h - 22} V{y + 22} '
            f'Q{x} {y} {x + 22} {y} H{x + 28}" fill="none" stroke="{color}" stroke-width="3.5"/>'
            f'<text x="{x + 41}" y="{y + 6}" textLength="{tl:.0f}" lengthAdjust="spacing" font-family="{WIDE}" '
            f'font-size="15" font-weight="700" fill="{color}">{title}</text>')


def install(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 250
    frame = screen(14, 22, 932, 210, t["phosphor"], "INSTALL")
    rows = [
        ("&gt;", "paste the prompt below into your coding agent", None),
        ("1", "it installs torsyn", "OK"),
        ("2", "switches it on for every project, in every tool it finds", "OK"),
        ("3", "checks itself with torsyn doctor", "OK"),
        ("&gt;", "restart the app. from now on every chat starts with your lessons.", None),
    ]
    lines = []
    for i, (n, text, ok) in enumerate(rows):
        y = 70 + i * 33
        col = t["phosphor"] if n == "&gt;" else t["ink"]
        lines.append(f'<text x="52" y="{y}" fill="{t["phosphor"]}" font-weight="700">{n}</text>')
        lines.append(f'<text x="84" y="{y}" fill="{col}">{text}</text>')
        if ok:
            lines.append(f'<text x="904" y="{y}" text-anchor="end" fill="{t["green"]}" font-weight="700">{ok}</text>')
    text = f'<g filter="url(#glow)" font-family="{MONO}" font-size="17">{"".join(lines)}</g>'
    body = f"""{defs(t, w, h)}
  {crt(frame)}
  {text}"""
    return svg(w, h, "Install: paste the prompt into your coding agent. It installs torsyn, switches it on for "
                     "every project, checks itself, and from then on every chat starts with your lessons.", body)


def flow(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 236
    panels = [
        ("YOU CORRECT IT", t["cyan"], [("&gt; no, we use pnpm here,", t["ink"], None), ("  not npm.", t["ink"], None)]),
        ("IT LEARNS", t["pink"], [("saved: use pnpm, not npm", t["ink"], None),
                                  ("tested on 4 examples", t["dim"], ("OK", t["green"]))]),
        ("EVERY NEXT CHAT", t["red"], [("$ npm install", t["ink"], ("BLOCKED", t["red"])),
                                        ("$ pnpm install", t["ink"], ("OK", t["green"]))]),
    ]
    frames, lines = [], []
    for i, (title, col, rows) in enumerate(panels):
        x = 14 + i * 316
        frames.append(screen(x, 22, 300, 196, col, title))
        if i < 2:
            ax = x + 304
            frames.append(f'<path d="M{ax} 112 L{ax + 8} 120 L{ax} 128" fill="none" stroke="{t["phosphor"]}" '
                          'stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"/>')
        for j, (txt, c, tag) in enumerate(rows):
            y = 108 + j * 38
            lines.append(f'<text x="{x + 26}" y="{y}" fill="{c}" xml:space="preserve">{txt}</text>')
            if tag:
                lines.append(f'<text x="{x + 276}" y="{y}" text-anchor="end" font-weight="700" fill="{tag[1]}">'
                             f'{tag[0]}</text>')
    body = f"""{defs(t, w, h)}
  {crt("".join(frames))}
  <g filter="url(#glow)" font-family="{MONO}" font-size="15.5">{"".join(lines)}</g>"""
    return svg(w, h, "How it works: you correct the agent once; it saves the lesson, tested on examples; in every "
                     "next chat npm install is blocked and pnpm install runs.", body)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.svg"):
        old.unlink()
    for theme in THEMES:
        for name, make in (("hero", hero), ("install", install), ("flow", flow)):
            (OUT / f"{name}-{theme}.svg").write_text(make(theme), encoding="utf-8")
    print("wrote", sorted(p.name for p in OUT.glob("*.svg")))
