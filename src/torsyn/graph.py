"""`torsyn graph`: a visual map of every lesson, as one self-contained HTML page (no network, no deps).

Columns: about the user (personal), the project's rules, its facts and decisions, and history (older
versions, retired and ended lessons). Lines join an older version to the lesson that replaced it, and
lessons that watch the same file or command. Click a card for everything Torsyn knows about it.
"""

from __future__ import annotations

import html
import json
from pathlib import Path
from typing import Any

from torsyn.checks import CheckSpecError
from torsyn.library import PERSONAL, TORSYN_DIR, Library, home_dir
from torsyn.memory import Memory


def _check_text(rule) -> str:  # noqa: ANN001
    if not rule.check:
        return ""
    try:
        from torsyn.compiler import describe_check

        return describe_check(rule.check)
    except (CheckSpecError, Exception):  # noqa: BLE001 - a map must never fail on one odd rule
        return json.dumps(rule.check)


def lessons_data(project: Path | None) -> dict[str, Any]:
    view = Library.view(project)
    mem = Memory(project)
    try:
        usage = mem._usage()
        stale = {r.id: age for r, age in mem.stale(view)}
        blocks = {rid: n for rid, n in mem.db.execute(
            "SELECT rule_id, COUNT(*) FROM events WHERE decision='deny' GROUP BY rule_id")}
    finally:
        mem.close()
    rows = []
    for r in view.rules:
        if r.live:
            column = "you" if r.scope == PERSONAL else ("rules" if r.kind == "rule" else "knowledge")
        else:
            column = "history"
        state = ("enforced" if r.enforced else r.kind if r.kind in ("fact", "decision") else "lesson") if r.live else \
            ("ended" if r.expired else "replaced" if r.superseded_by else "retired")
        rows.append({
            "id": r.id, "text": r.requirement, "column": column, "state": state, "kind": r.kind,
            "personal": r.scope == PERSONAL, "importance": r.importance, "until": (r.expires_at or "")[:10],
            "stale_days": stale.get(r.id), "rationale": r.rationale, "quote": (r.source or {}).get("quote", ""),
            "saved": (r.created_at or "")[:10], "ended": (r.invalid_at or r.expires_at or "")[:10] if not r.live else "",
            "replaced_by": r.superseded_by, "check": _check_text(r), "mode": r.mode,
            "cases": [{"input": c.get("input"), "expect": c.get("expect")} for c in (r.cases or [])][:12],
            "triggers": r.triggers or {}, "shown": usage.get(r.id, (None, 0))[1], "blocked": blocks.get(r.id, 0),
        })
    where = str(project) if project else "no project (personal lessons only)"
    return {"project": where, "lessons": rows}


def write_graph(project: Path | None, out: Path | None = None) -> Path:
    if out is None:
        base = project / TORSYN_DIR if project is not None and (project / TORSYN_DIR).is_dir() else home_dir()
        out = base / "graph.html"
    out.parent.mkdir(parents=True, exist_ok=True)
    data = json.dumps(lessons_data(project), ensure_ascii=False).replace("</", "<\\/")
    out.write_text(PAGE.replace("__DATA__", data).replace("__TITLE__", html.escape("torsyn: lesson map")),
                   encoding="utf-8")
    return out


PAGE = r"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>__TITLE__</title>
<style>
  :root { --bg:#0b0f16; --panel:#121823; --fg:#f3e4bb; --dim:#a99c7c; --accent:#ffb238; --cyan:#43eedf;
          --red:#ff5040; --line:#2a3242; --sans:Verdana,"DejaVu Sans","Segoe UI",sans-serif;
          --mono:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; }
  * { box-sizing:border-box; }
  body { margin:0; background:var(--bg); color:var(--fg); font:13px/1.5 var(--sans); }
  body::after { content:""; position:fixed; inset:0; pointer-events:none;
                background:repeating-linear-gradient(90deg, rgba(0,0,0,.18) 0 1px, transparent 1px 3px); }
  header { display:flex; align-items:baseline; gap:18px; padding:20px 28px 8px; flex-wrap:wrap; }
  h1 { margin:0; font-size:22px; letter-spacing:2px; color:var(--accent); text-shadow:0 0 10px rgba(255,160,60,.45); }
  .where { color:var(--dim); font-family:var(--mono); font-size:12px; }
  .bar { display:flex; gap:10px; padding:0 28px 14px; flex-wrap:wrap; align-items:center; }
  input { background:var(--panel); color:var(--fg); border:1.5px solid var(--line); border-radius:999px;
          padding:7px 14px; width:280px; font:13px var(--sans); outline:none; }
  input:focus { border-color:var(--accent); }
  .legend { display:flex; gap:16px; color:var(--dim); font-size:12px; flex-wrap:wrap; }
  .legend i { display:inline-block; width:22px; height:0; border-top:2px solid; vertical-align:middle; margin-right:6px; }
  .stage { position:relative; padding:0 28px 40px; }
  svg.links { position:absolute; inset:0; pointer-events:none; overflow:visible; }
  .cols { display:grid; grid-template-columns:repeat(4, minmax(220px, 1fr)); gap:44px; position:relative; }
  .col h2 { font-size:12px; letter-spacing:2px; margin:6px 0 12px; color:var(--dim); }
  .col h2 b { color:var(--fg); }
  .card { position:relative; background:var(--panel); border:1.5px solid var(--line); border-radius:12px;
          padding:10px 12px; margin-bottom:12px; cursor:pointer; transition:border-color .15s, box-shadow .15s; }
  .card:hover, .card.sel { border-color:var(--accent); box-shadow:0 0 14px rgba(255,170,60,.25); }
  .card.dim { opacity:.18; }
  .card .t { font-size:13px; }
  .chips { display:flex; gap:6px; flex-wrap:wrap; margin-bottom:6px; }
  .chip { font-size:10px; letter-spacing:1px; font-weight:700; padding:1px 8px; border-radius:999px; border:1.5px solid; }
  .enforced { color:var(--accent); } .lesson { color:var(--fg); } .fact, .decision { color:var(--cyan); }
  .replaced, .retired, .ended { color:var(--dim); } .stale { color:var(--red); } .until { color:var(--dim); }
  .meta { color:var(--dim); font-size:11px; margin-top:6px; font-family:var(--mono); }
  .empty { color:var(--dim); font-size:12px; border:1.5px dashed var(--line); border-radius:12px; padding:14px; }
  aside { position:fixed; top:0; right:0; width:min(440px, 100vw); height:100vh; background:#0e131c;
          border-left:1.5px solid var(--line); padding:22px 24px; overflow:auto; transform:translateX(100%);
          transition:transform .2s; z-index:5; }
  aside.open { transform:none; }
  aside h3 { margin:0 0 4px; font-size:15px; } aside .id { font-family:var(--mono); color:var(--dim); font-size:12px; }
  aside dt { margin-top:14px; font-size:11px; letter-spacing:1.5px; color:var(--dim); font-weight:700; }
  aside dd { margin:4px 0 0; } aside code { font-family:var(--mono); font-size:12px; color:var(--fg); }
  aside .x { position:absolute; top:14px; right:16px; background:none; border:0; color:var(--dim); font-size:20px; cursor:pointer; }
  table { border-collapse:collapse; width:100%; } td { padding:3px 0; vertical-align:top; font-family:var(--mono); font-size:12px; }
  td.v { text-align:right; font-weight:700; } td.v.violate { color:var(--red); }
</style>
</head>
<body>
<header><h1>TORSYN</h1><span class="where" id="where"></span></header>
<div class="bar">
  <input id="q" placeholder="filter lessons..." autocomplete="off">
  <div class="legend"><span><i style="border-color:var(--accent);border-top-style:dashed"></i>older version, then the one that replaced it</span>
  <span><i style="border-color:var(--cyan)"></i>watch the same file or command</span></div>
</div>
<div class="stage" id="stage"><svg class="links" id="links"></svg><div class="cols" id="cols"></div></div>
<aside id="side"><button class="x" id="close" aria-label="close">&times;</button><div id="detail"></div></aside>
<script type="application/json" id="data">__DATA__</script>
<script>
const D = JSON.parse(document.getElementById('data').textContent);
const COLS = [["you","ABOUT YOU","your own preferences, in every project"],["rules","PROJECT RULES","how to act here"],
              ["knowledge","FACTS AND DECISIONS","what is true, what was chosen"],["history","HISTORY","older, retired, ended"]];
document.getElementById('where').textContent = D.project;
const esc = s => String(s ?? '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const byId = Object.fromEntries(D.lessons.map(l => [l.id, l]));
const colsEl = document.getElementById('cols');
for (const [key, title, sub] of COLS) {
  const items = D.lessons.filter(l => l.column === key).sort((a, b) => b.importance - a.importance);
  const col = document.createElement('div'); col.className = 'col';
  col.innerHTML = `<h2><b>${title}</b> &middot; ${items.length}<br><span style="letter-spacing:0;font-weight:400">${sub}</span></h2>`;
  if (!items.length) col.innerHTML += '<div class="empty">none yet</div>';
  for (const l of items) {
    const chips = [`<span class="chip ${l.state}">${l.state.toUpperCase()}</span>`];
    if (l.personal && key !== 'you') chips.push('<span class="chip until">PERSONAL</span>');
    if (l.until && l.state !== 'ended') chips.push(`<span class="chip until">UNTIL ${esc(l.until)}</span>`);
    if (l.stale_days) chips.push(`<span class="chip stale">${l.stale_days} DAYS OLD</span>`);
    const meta = [l.blocked ? `blocked ${l.blocked}x` : '', l.shown ? `shown ${l.shown}x` : '', l.saved ? `saved ${l.saved}` : '']
      .filter(Boolean).join(' · ');
    const c = document.createElement('div'); c.className = 'card'; c.dataset.id = l.id;
    c.innerHTML = `<div class="chips">${chips.join('')}</div><div class="t">${esc(l.text)}</div><div class="meta">${esc(l.id)}${meta ? ' · ' + meta : ''}</div>`;
    c.onclick = () => open(l.id);
    col.appendChild(c);
  }
  colsEl.appendChild(col);
}
// links: replacement chains, and lessons that watch the same file or command
const links = [];
for (const l of D.lessons) if (l.replaced_by && byId[l.replaced_by]) links.push([l.id, l.replaced_by, 'old']);
const watch = {};
for (const l of D.lessons) if (l.column !== 'history')
  for (const t of [...(l.triggers.paths || []), ...(l.triggers.commands || [])]) (watch[t] = watch[t] || []).push(l.id);
const seen = new Set();
for (const ids of Object.values(watch)) for (let i = 0; i < ids.length; i++) for (let j = i + 1; j < ids.length; j++) {
  const k = [ids[i], ids[j]].sort().join('|'); if (!seen.has(k)) { seen.add(k); links.push([ids[i], ids[j], 'same']); }
}
const svg = document.getElementById('links'), stage = document.getElementById('stage');
function draw() {
  const s = stage.getBoundingClientRect(); let out = '';
  for (const [a, b, kind] of links) {
    const A = document.querySelector(`.card[data-id="${a}"]`), B = document.querySelector(`.card[data-id="${b}"]`);
    if (!A || !B || A.classList.contains('dim') || B.classList.contains('dim')) continue;
    const ra = A.getBoundingClientRect(), rb = B.getBoundingClientRect();
    const left = ra.left < rb.left ? [ra, rb] : [rb, ra]; const [p, q] = left;
    let x1, y1, x2, y2, d;
    if (Math.abs(p.left - q.left) < 5) { // same column: loop out to the right
      x1 = p.right - s.left; y1 = p.top + p.height / 2 - s.top; x2 = q.right - s.left; y2 = q.top + q.height / 2 - s.top;
      d = `M${x1} ${y1} C${x1 + 30} ${y1} ${x2 + 30} ${y2} ${x2} ${y2}`;
    } else {
      x1 = p.right - s.left; y1 = p.top + p.height / 2 - s.top; x2 = q.left - s.left; y2 = q.top + q.height / 2 - s.top;
      const m = (x1 + x2) / 2; d = `M${x1} ${y1} C${m} ${y1} ${m} ${y2} ${x2} ${y2}`;
    }
    const col = kind === 'old' ? 'var(--accent)' : 'var(--cyan)';
    out += `<path d="${d}" fill="none" stroke="${col}" stroke-width="1.6" ${kind === 'old' ? 'stroke-dasharray="5 5"' : ''} opacity=".7"/>`;
  }
  svg.setAttribute('width', s.width); svg.setAttribute('height', s.height); svg.innerHTML = out;
}
function open(id) {
  const l = byId[id]; if (!l) return;
  document.querySelectorAll('.card').forEach(c => c.classList.toggle('sel', c.dataset.id === id));
  const older = D.lessons.filter(o => o.replaced_by === id);
  const rows = [];
  rows.push(['WHAT IT SAYS', esc(l.text)]);
  if (l.quote && l.quote !== l.text) rows.push(['IN YOUR WORDS', `&ldquo;${esc(l.quote)}&rdquo;`]);
  if (l.rationale) rows.push(['WHY', esc(l.rationale)]);
  rows.push(['STATE', `${esc(l.state)}${l.personal ? ', personal (every project)' : ', this project'}${l.until ? ', until ' + esc(l.until) : ''}${l.ended ? ', ended ' + esc(l.ended) : ''}`]);
  if (l.check) rows.push([l.mode === 'warn' ? 'CHECK (WARNS)' : 'CHECK (BLOCKS)', `<code>${esc(l.check)}</code>`]);
  if (l.cases.length) rows.push(['TESTED ON', '<table>' + l.cases.map(c => `<tr><td>${esc(c.input && (c.input.command || c.input.file_path || JSON.stringify(c.input)))}</td><td class="v ${esc(c.expect)}">${esc(c.expect === 'violate' ? 'block' : c.expect === 'comply' ? 'allow' : 'n/a')}</td></tr>`).join('') + '</table>']);
  const t = [...(l.triggers.paths || []), ...(l.triggers.commands || [])];
  if (t.length) rows.push(['SHOWN BEFORE', t.map(x => `<code>${esc(x)}</code>`).join(', ')]);
  rows.push(['USE', `blocked ${l.blocked}x, shown ${l.shown}x, saved ${esc(l.saved)}`]);
  if (l.replaced_by) rows.push(['REPLACED BY', `<a href="#" onclick="open('${esc(l.replaced_by)}');return false" style="color:var(--accent)">${esc(l.replaced_by)}</a>`]);
  if (older.length) rows.push(['OLDER VERSIONS', older.map(o => `<a href="#" onclick="open('${esc(o.id)}');return false" style="color:var(--accent)">${esc(o.id)}</a> ${esc(o.text)}`).join('<br>')]);
  document.getElementById('detail').innerHTML = `<h3>${esc(l.text)}</h3><div class="id">${esc(l.id)}</div><dl>` +
    rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('') + '</dl>';
  document.getElementById('side').classList.add('open');
}
document.getElementById('close').onclick = () => { document.getElementById('side').classList.remove('open');
  document.querySelectorAll('.card.sel').forEach(c => c.classList.remove('sel')); };
document.getElementById('q').oninput = e => { const q = e.target.value.toLowerCase();
  document.querySelectorAll('.card').forEach(c => { const l = byId[c.dataset.id];
    c.classList.toggle('dim', !!q && !(l.text + ' ' + l.id + ' ' + l.quote).toLowerCase().includes(q)); }); draw(); };
window.addEventListener('resize', draw); window.addEventListener('load', draw); draw();
</script>
</body>
</html>
"""
