"""Draw the README art: retro CRT neon (stripes, glow, scanlines) on a transparent background.

Each picture comes in a dark and a light version; the README picks one with <picture> so it stays
readable in both GitHub themes. Letters are drawn as strokes, so no font is needed.
Run: python tools/make_art.py  (writes assets/*.svg)
"""

from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "assets"
RAINBOW = ["#3d5afe", "#7c4dff", "#d500f9", "#ff1744", "#ff5722", "#ff9100", "#ffd600"]
MONO = "ui-monospace, SFMono-Regular, Menlo, Consolas, 'Liberation Mono', monospace"

THEMES = {
    "dark": {"word": ("#fff176", "#ffc400"), "text": "#ffe866", "dim": "#b8b8c8", "glow": 3.2, "glow_op": 0.9,
             "outline": None, "red": "#ff5252", "green": "#69f0ae",
             "boxes": ["#536dfe", "#e040fb", "#ffab40"]},
    "light": {"word": ("#ff9100", "#d500f9"), "text": "#2a1458", "dim": "#4a4560", "glow": 2.2, "glow_op": 0.45,
              "outline": "#1a0b33", "red": "#d50000", "green": "#00a152",
              "boxes": ["#304ffe", "#aa00ff", "#ef6c00"]},
}

# Block letters on a 56 x 80 cell, drawn with a thick stroke (centres between 8 and 48 / 8 and 72).
LETTERS = {
    "T": "M8 8 H48 M28 8 V72",
    "O": "M22 8 H34 Q48 8 48 22 V58 Q48 72 34 72 H22 Q8 72 8 58 V22 Q8 8 22 8 Z",
    "R": "M8 72 V8 H34 Q48 8 48 22 V26 Q48 40 34 40 H8 M30 40 L48 72",
    "S": "M48 8 H22 Q8 8 8 22 V26 Q8 40 22 40 H34 Q48 40 48 54 V58 Q48 72 34 72 H8",
    "Y": "M8 8 V26 Q8 40 22 40 H34 Q48 40 48 26 V8 M28 40 V72",
    "N": "M8 72 V8 L48 72 V8",
}


def defs(t: dict, w: int, h: int, extra: str = "") -> str:
    return f"""<defs>
    <pattern id="scan" width="4" height="4" patternUnits="userSpaceOnUse">
      <rect width="4" height="2.7" fill="#fff"/>
    </pattern>
    <mask id="crt" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">
      <rect width="{w}" height="{h}" fill="url(#scan)"/>
    </mask>
    <filter id="glow" x="-20%" y="-40%" width="140%" height="180%">
      <feGaussianBlur stdDeviation="{t['glow']}" result="b"/>
      <feComponentTransfer in="b" result="b2"><feFuncA type="linear" slope="{t['glow_op']}"/></feComponentTransfer>
      <feMerge><feMergeNode in="b2"/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    {extra}
  </defs>"""


def svg(w: int, h: int, label: str, body: str) -> str:
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
            f'role="img" aria-label="{label}">\n  {body}\n</svg>\n')


def hero(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 300
    # the mark: seven slanted neon stripes with a shield cut out of the middle
    cx, cy = 168, 148
    shield = f"M{cx} {cy-44} L{cx+34} {cy-31} V{cy+2} C{cx+34} {cy+26} {cx+17} {cy+39} {cx} {cy+46} " \
             f"C{cx-17} {cy+39} {cx-34} {cy+26} {cx-34} {cy+2} V{cy-31} Z"
    check = f"M{cx-15} {cy+1} L{cx-4} {cy+12} L{cx+16} {cy-12}"
    stripes = []
    for i, col in enumerate(RAINBOW):
        x = 40 + i * 25
        top, bottom = (58, 238) if i % 2 == 0 else (72, 224)
        stripes.append(f'<line x1="{x}" y1="{bottom}" x2="{x + 52}" y2="{top}" stroke="{col}" stroke-width="14" '
                       'stroke-linecap="round"/>')
    knock = f"""<mask id="knock" maskUnits="userSpaceOnUse" x="0" y="0" width="{w}" height="{h}">
      <rect width="{w}" height="{h}" fill="url(#scan)"/>
      <path d="{shield}" fill="#000" stroke="#000" stroke-width="26" stroke-linejoin="round"/>
    </mask>
    <linearGradient id="word" x1="0" y1="70" x2="0" y2="170" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="{t['word'][0]}"/><stop offset="1" stop-color="{t['word'][1]}"/>
    </linearGradient>"""
    word_color = t["word"][1]
    letters = []
    for i, ch in enumerate("TORSYN"):
        letters.append(f'<path transform="translate({i * 74} 0)" d="{LETTERS[ch]}"/>')
    word = "\n        ".join(letters)
    outline = ""
    if t["outline"]:
        outline = (f'<g transform="translate(330 66) scale(1.25) skewX(-14)" fill="none" stroke="{t["outline"]}" '
                   f'stroke-width="21" stroke-linecap="square" stroke-linejoin="miter" stroke-miterlimit="2" opacity="0.9">\n        {word}\n      </g>')
    body = f"""{defs(t, w, h, knock)}
  <g filter="url(#glow)">
    <g mask="url(#knock)">
      {"".join(stripes)}
    </g>
    <g mask="url(#crt)" fill="none" stroke="{word_color}" stroke-linejoin="round" stroke-linecap="round">
      <path d="{shield}" stroke-width="9"/>
      <path d="{check}" stroke-width="9"/>
    </g>
  </g>
  {outline}
  <g filter="url(#glow)">
    <g mask="url(#crt)">
      <g transform="translate(330 66) scale(1.25) skewX(-14)" fill="none" stroke="url(#word)" stroke-width="15"
         stroke-linecap="square" stroke-linejoin="miter" stroke-miterlimit="2">
        {word}
      </g>
    </g>
  </g>
  <g filter="url(#glow)" font-family="{MONO}">
    <text x="322" y="228" font-size="21" font-weight="700" letter-spacing="1.5" fill="{t['text']}">TEACH YOUR AI CODING AGENT ONCE.</text>
    <text x="322" y="258" font-size="14.5" fill="{t['dim']}">it remembers, and it gets stopped before it repeats the mistake.</text>
  </g>"""
    return svg(w, h, "Torsyn: teach your AI coding agent once. It remembers, and it gets stopped before it "
                     "repeats the mistake.", body)


def flow(theme: str) -> str:
    t = THEMES[theme]
    w, h = 960, 230
    boxes = [
        ("01 / YOU CORRECT IT", [("> no, we use pnpm here,", t["text"], None), ("  not npm.", t["text"], None)]),
        ("02 / IT SAVES THE LESSON", [("saved: use pnpm, not npm", t["text"], None),
                                      ("tested on 4 examples  ok", t["dim"], None)]),
        ("03 / EVERY NEXT CHAT", [("$ npm install", t["red"], ("BLOCKED", t["red"])),
                                  ("$ pnpm install", t["green"], ("OK", t["green"]))]),
    ]
    parts, text = [], []
    for i, (title, lines) in enumerate(boxes):
        x = 30 + i * 310
        col = t["boxes"][i]
        parts.append(f'<rect x="{x}" y="30" width="280" height="160" rx="12" fill="none" stroke="{col}" stroke-width="3"/>')
        parts.append(f'<text x="{x + 20}" y="68" font-size="15" font-weight="700" letter-spacing="1" fill="{col}">{title}</text>')
        parts.append(f'<line x1="{x + 20}" y1="84" x2="{x + 260}" y2="84" stroke="{col}" stroke-width="1.5" opacity="0.6"/>')
        for j, (txt, c, tag) in enumerate(lines):
            y = 122 + j * 34
            text.append(f'<text x="{x + 20}" y="{y}" font-size="15" fill="{c}" xml:space="preserve">{txt}</text>')
            if tag:
                text.append(f'<text x="{x + 260}" y="{y}" text-anchor="end" font-size="13" font-weight="700" '
                             f'fill="{tag[1]}">{tag[0]}</text>')
        if i < 2:
            ax = x + 286
            parts.append(f'<path d="M{ax} 104 L{ax + 12} 110 L{ax} 116" fill="none" stroke="{t["dim"]}" '
                         'stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>')
    body = f"""{defs(t, w, h)}
  <g filter="url(#glow)">
    <g mask="url(#crt)" font-family="{MONO}">
      {"".join(parts)}
    </g>
    <g font-family="{MONO}">
      {"".join(text)}
    </g>
  </g>"""
    return svg(w, h, "How it works: you correct the agent once; it saves the lesson, tested on examples; in every "
                     "next chat npm install is blocked and pnpm install runs.", body)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    for theme in THEMES:
        (OUT / f"hero-{theme}.svg").write_text(hero(theme), encoding="utf-8")
        (OUT / f"flow-{theme}.svg").write_text(flow(theme), encoding="utf-8")
    old = OUT / "hero.svg"
    if old.exists():
        old.unlink()
    print("wrote", sorted(p.name for p in OUT.glob("*.svg")))
