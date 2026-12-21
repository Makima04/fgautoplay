#!/usr/bin/env python3
"""Generate clean, readable module dependency SVGs and an interactive offline HTML map
from live `cargo-modules` output.

Why not dump raw `cargo-modules` straight to SVG?
1. `owns` trees and `use super::*;` / `use crate::*;` globs turn ~70 real top-level edges
   into 400+ dashed lines.
2. Ubiquitous foundation hubs (`vision_ocr`, `ocr_utils`, `skill_effects`, `theme`) have
   fan-in from almost every module, causing long crossing curves in static 2D layouts.

Outputs under `docs/design/graphs/`:
- `fgo-gpui-deps.svg`, `fgo-battle-deps.svg`, `fgo-scene-deps.svg`: clean static maps
  (hub fan-in collapsed into a compact node count footnote; cycles preserved in red).
- `architecture.html`: zero-dependency interactive explorer (click any module to isolate
  its exact upstream callers, downstream callees, and cycles; toggle hubs on/off).
"""
from __future__ import annotations

import json
import re
import subprocess
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUST_DIR = ROOT / "rust"
OUT_DIR = ROOT / "docs" / "design" / "graphs"

EDGE_RE = re.compile(r'"([^"]+)"\s*->\s*"([^"]+)"\s*\[([^\]]+)\]')
LABEL_RE = re.compile(r'label="([^"]*)"')

CRATES: list[tuple[str, list[str], list[tuple[str, str, list[str]]], set[str]]] = [
    (
        "fgo-scene",
        ["--lib"],
        [
            ("tools", "独立作业与诊断层", ["pipeline", "auto_raise", "ce_bomb", "roster_scanner", "battle_recorder", "regression_pack"]),
            ("combat", "编排、选队与关卡层", ["loop_runner", "support_ocr", "support", "formation", "mystic_code", "quest_planner", "quest_intel", "run_record"]),
            ("nav", "状态机与导航层", ["operation", "screen_graph", "story_progress", "liveness", "ops", "fsm"]),
            ("ocr", "OCR 与视觉基础层", ["ocr_screen", "card_owner", "field_identity", "ocr_rois", "pixel_digits", "vision_ocr", "ocr_utils"]),
        ],
        {"vision_ocr", "ocr_utils"},
    ),
    (
        "fgo-battle",
        ["--lib"],
        [
            ("sim", "仿真与前瞻搜索", ["lookahead", "sim_env"]),
            ("policy", "策略与外部协议", ["scripted", "external", "turn", "policy"]),
            ("data", "静态数据与校准", ["calibration", "mystic_codes", "servants_data", "ce_data", "skill_effects"]),
        ],
        {"skill_effects"},
    ),
    (
        "fgo-gpui",
        ["--bin", "fgo-gpui"],
        [
            ("ui", "视图层", ["views"]),
            ("core", "核心与传输", ["worker", "viewport", "input", "config", "servants", "theme"]),
        ],
        set(),
    ),
]

CLUSTER_STYLE = {
    "tools": ("#F5F0FA", "#7C3AED"),
    "combat": ("#FFFBEB", "#B45309"),
    "nav": ("#ECFDF5", "#047857"),
    "ocr": ("#EFF6FF", "#1D4ED8"),
    "sim": ("#FFFBEB", "#B45309"),
    "policy": ("#ECFDF5", "#047857"),
    "data": ("#EFF6FF", "#1D4ED8"),
    "ui": ("#FFFBEB", "#B45309"),
    "core": ("#EFF6FF", "#1D4ED8"),
    "other": ("#F4F4F5", "#52525B"),
}


def top_mod(node: str, crate_sym: str) -> str | None:
    parts = node.split("::")
    if len(parts) < 2 or parts[0] != crate_sym:
        return None
    return parts[1]


def fetch_crate_data(pkg: str, target_args: list[str], groups: list[tuple[str, str, list[str]]], hubs: set[str]) -> dict:
    crate_sym = pkg.replace("-", "_")
    raw = subprocess.check_output(
        [
            "cargo", "modules", "dependencies", *target_args, "-p", pkg,
            "--no-externs", "--no-fns", "--no-traits", "--no-types",
        ],
        cwd=RUST_DIR,
        text=True,
    )
    nodes: set[str] = set()
    edges: set[tuple[str, str]] = set()
    for src, dst, attr in EDGE_RE.findall(raw):
        m = LABEL_RE.search(attr)
        if m and m.group(1) == "owns":
            continue
        sm = top_mod(src, crate_sym)
        dm = top_mod(dst, crate_sym)
        if not sm or not dm or sm == dm:
            continue
        nodes.add(sm)
        nodes.add(dm)
        edges.add((sm, dm))

    adj: dict[str, set[str]] = defaultdict(set)
    for s, d in edges:
        adj[s].add(d)
    cycles = sorted({(min(s, d), max(s, d)) for s, d in edges if s in adj.get(d, ())})
    cycle_set = {pair for pair in cycles}
    fan_in = Counter(d for _, d in edges)

    assigned: set[str] = set()
    clusters = []
    for gid, label, members in groups:
        present = [m for m in members if m in nodes]
        if present:
            clusters.append({"id": gid, "label": label, "members": present})
            assigned.update(present)
    leftover = sorted(nodes - assigned)
    if leftover:
        clusters.append({"id": "other", "label": "其他模块", "members": leftover})

    return {
        "pkg": pkg,
        "raw_edges": len(EDGE_RE.findall(raw)),
        "clusters": clusters,
        "nodes": sorted(nodes),
        "edges": sorted(list(e) for e in edges),
        "cycles": [list(c) for c in cycles],
        "cycle_set": cycle_set,
        "hubs": sorted(h for h in hubs if h in nodes),
        "fan_in": dict(fan_in),
    }


def render_svg(data: dict) -> tuple[str, int]:
    pkg = data["pkg"]
    hubs = set(data["hubs"])
    cycle_set = data["cycle_set"]
    fan_in = data["fan_in"]

    visible_edges = []
    hidden_hub_edges = 0
    for s, d in data["edges"]:
        pair = (min(s, d), max(s, d))
        if d in hubs and pair not in cycle_set:
            hidden_hub_edges += 1
            continue
        visible_edges.append((s, d))

    subtitle_parts = [f"{len(data['nodes'])} 个顶层模块", f"{len(visible_edges)} 条业务依赖"]
    if hidden_hub_edges:
        hub_desc = "、".join(f"{h}({fan_in.get(h, 0)})" for h in data["hubs"])
        subtitle_parts.append(f"已折叠 {hidden_hub_edges} 条基础库扇入边：{hub_desc}")
    if data["cycles"]:
        cyc_desc = "、".join(f"{a}↔{b}" for a, b in data["cycles"])
        subtitle_parts.append(f"红线循环依赖：{cyc_desc}")

    lines = [
        f'digraph "{pkg}" {{',
        '  graph [rankdir=TB, splines=spline, overlap=false, nodesep=0.42, ranksep=0.68, '
        'fontname="PingFang SC,Helvetica,sans-serif", bgcolor="#FFFFFF", pad=0.35, '
        f'label=<<B>{pkg}</B>  <FONT POINT-SIZE="10" COLOR="#475569">{"  |  ".join(subtitle_parts)}</FONT>>, '
        'fontsize=15, labelloc=t, labeljust=l];',
        '  node [shape=box, style="rounded,filled", fontname="Menlo,monospace", fontsize=11, '
        'margin="0.16,0.08", penwidth=1.25];',
        '  edge [arrowsize=0.72, penwidth=1.1];',
    ]

    for c in data["clusters"]:
        fill, stroke = CLUSTER_STYLE.get(c["id"], CLUSTER_STYLE["other"])
        lines.append(f'  subgraph "cluster_{c["id"]}" {{')
        lines.append(f'    label="{c["label"]}"; style="rounded,filled"; fillcolor="{fill}"; color="{stroke}"; penwidth=1.15; fontsize=12; fontcolor="#1E293B";')
        # Keep each layer nicely packed on one horizontal rank when feasible.
        for m in c["members"]:
            badge = f" (←{fan_in[m]})" if m in hubs else ""
            style_extra = ", penwidth=2.0" if m in hubs else ""
            lines.append(f'    "{m}" [label="{m}{badge}", fillcolor="#FFFFFF", color="{stroke}", fontcolor="#0F172A"{style_extra}];')
        if len(c["members"]) <= 7:
            quoted = "; ".join(f'"{m}"' for m in c["members"])
            lines.append(f"    {{ rank=same; {quoted}; }}")
        lines.append("  }")

    drawn_cycles: set[tuple[str, str]] = set()
    for s, d in visible_edges:
        pair = (min(s, d), max(s, d))
        if pair in cycle_set:
            if pair in drawn_cycles:
                continue
            drawn_cycles.add(pair)
            lines.append(f'  "{pair[0]}" -> "{pair[1]}" [dir=both, color="#DC2626", penwidth=2.1, constraint=false];')
        else:
            lines.append(f'  "{s}" -> "{d}" [color="#64748B99"];')

    lines.append("}")
    return "\n".join(lines) + "\n", len(visible_edges)


def render_html(crates_data: list[dict]) -> str:
    payload = [
        {k: v for k, v in d.items() if k != "cycle_set"}
        for d in crates_data
    ]
    json_blob = json.dumps(payload, ensure_ascii=False)
    return f"""<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width,initial-scale=1" />
<title>FGO Autoplay 模块依赖浏览器</title>
<style>
  :root {{
    --bg: #f8fafc; --panel: #ffffff; --border: #cbd5e1; --text: #0f172a; --muted: #64748b;
    --out: #059669; --in: #2563eb; --cycle: #dc2626;
  }}
  * {{ box-sizing: border-box; }}
  body {{ margin: 0; font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif; background: var(--bg); color: var(--text); }}
  header {{ display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 14px 20px; background: var(--panel); border-bottom: 1px solid var(--border); }}
  header h1 {{ font-size: 16px; margin: 0; }}
  .tabs {{ display: flex; gap: 6px; }}
  .tab {{ border: 1px solid var(--border); background: #fff; padding: 5px 12px; border-radius: 6px; cursor: pointer; font-family: Menlo, monospace; font-size: 12px; }}
  .tab.active {{ background: #0f172a; color: #fff; border-color: #0f172a; }}
  .controls {{ margin-left: auto; display: flex; align-items: center; gap: 14px; font-size: 12px; color: var(--muted); }}
  .legend {{ display: flex; gap: 12px; font-size: 12px; align-items: center; }}
  .dot {{ display: inline-block; width: 10px; height: 10px; border-radius: 2px; margin-right: 4px; vertical-align: middle; }}
  main {{ display: grid; grid-template-columns: 1fr 290px; gap: 16px; padding: 16px 20px; min-height: calc(100vh - 58px); }}
  .canvas-wrap {{ position: relative; background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px; overflow: auto; }}
  #layers {{ position: relative; display: flex; flex-direction: column; gap: 28px; z-index: 2; }}
  .layer {{ border: 1px solid #e2e8f0; border-radius: 10px; padding: 12px 14px 16px; background: #f8fafc; }}
  .layer-title {{ font-size: 12px; font-weight: 600; color: #334155; margin-bottom: 10px; }}
  .nodes {{ display: flex; flex-wrap: wrap; gap: 12px; }}
  .node {{ font-family: Menlo, monospace; font-size: 12px; padding: 7px 12px; border-radius: 7px; border: 1.5px solid #94a3b8; background: #fff; cursor: pointer; user-select: none; transition: opacity .12s, transform .12s, border-color .12s, box-shadow .12s; }}
  .node:hover {{ transform: translateY(-1px); border-color: #0f172a; }}
  .node.hub {{ border-style: dashed; }}
  .node.selected {{ background: #0f172a; color: #fff; border-color: #0f172a; box-shadow: 0 0 0 3px rgba(15,23,42,.15); }}
  .node.in {{ background: #eff6ff; border-color: var(--in); color: #1e40af; }}
  .node.out {{ background: #ecfdf5; border-color: var(--out); color: #065f46; }}
  .node.cycle {{ background: #fef2f2; border-color: var(--cycle); color: #991b1b; }}
  .node.dim {{ opacity: .22; }}
  svg.edges {{ position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; z-index: 1; }}
  aside {{ background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; font-size: 13px; align-self: start; }}
  aside h2 {{ font-size: 14px; font-family: Menlo, monospace; margin: 0 0 8px; }}
  .sec {{ margin-top: 14px; }}
  .sec h3 {{ font-size: 12px; color: var(--muted); margin: 0 0 6px; font-weight: 600; }}
  .chips {{ display: flex; flex-wrap: wrap; gap: 5px; }}
  .chip {{ font-family: Menlo, monospace; font-size: 11px; padding: 2px 7px; border-radius: 4px; border: 1px solid var(--border); background: #f8fafc; cursor: pointer; }}
  .chip.in {{ border-color: #93c5fd; background: #eff6ff; color: #1e40af; }}
  .chip.out {{ border-color: #6ee7b7; background: #ecfdf5; color: #065f46; }}
  .chip.cycle {{ border-color: #fca5a5; background: #fef2f2; color: #991b1b; }}
  .hint {{ color: var(--muted); font-size: 12px; line-height: 1.5; }}
</style>
</head>
<body>
<header>
  <h1>FGO Autoplay 模块依赖浏览器</h1>
  <div class="tabs" id="tabs"></div>
  <div class="controls">
    <div class="legend">
      <span><i class="dot" style="background:var(--in)"></i>调用方（改我会波及）</span>
      <span><i class="dot" style="background:var(--out)"></i>被依赖（我调用）</span>
      <span><i class="dot" style="background:var(--cycle)"></i>双向循环</span>
    </div>
    <label><input type="checkbox" id="showHubs" /> 显示基础库扇入边</label>
  </div>
</header>
<main>
  <div class="canvas-wrap" id="wrap">
    <svg class="edges" id="edges"></svg>
    <div id="layers"></div>
  </div>
  <aside id="info"></aside>
</main>
<script>
const DATA = {json_blob};
let curCrate = DATA[0].pkg;
let selected = null;
let showHubs = false;

const tabsEl = document.getElementById('tabs');
const layersEl = document.getElementById('layers');
const edgesEl = document.getElementById('edges');
const wrapEl = document.getElementById('wrap');
const infoEl = document.getElementById('info');
const hubsEl = document.getElementById('showHubs');

hubsEl.addEventListener('change', () => {{ showHubs = hubsEl.checked; render(); }});

function getCrate() {{ return DATA.find(d => d.pkg === curCrate); }}

function renderTabs() {{
  tabsEl.innerHTML = '';
  for (const c of DATA) {{
    const b = document.createElement('button');
    b.className = 'tab' + (c.pkg === curCrate ? ' active' : '');
    b.textContent = `${{c.pkg}} (${{c.nodes.length}})`;
    b.onclick = () => {{ curCrate = c.pkg; selected = null; render(); }};
    tabsEl.appendChild(b);
  }}
}}

function isCyclePair(d, a, b) {{
  return d.cycles.some(([x, y]) => (x === a && y === b) || (x === b && y === a));
}}

function render() {{
  renderTabs();
  const d = getCrate();
  const hubSet = new Set(d.hubs);
  const incoming = {{}}, outgoing = {{}};
  for (const n of d.nodes) {{ incoming[n] = []; outgoing[n] = []; }}
  for (const [s, t] of d.edges) {{ outgoing[s].push(t); incoming[t].push(s); }}

  layersEl.innerHTML = '';
  const elMap = {{}};
  for (const cl of d.clusters) {{
    const sec = document.createElement('div');
    sec.className = 'layer';
    const title = document.createElement('div');
    title.className = 'layer-title';
    title.textContent = cl.label;
    sec.appendChild(title);
    const box = document.createElement('div');
    box.className = 'nodes';
    for (const m of cl.members) {{
      const el = document.createElement('div');
      el.className = 'node' + (hubSet.has(m) ? ' hub' : '');
      el.textContent = hubSet.has(m) ? `${{m}} (←${{d.fan_in[m] || 0}})` : m;
      if (selected) {{
        if (m === selected) el.classList.add('selected');
        else if (isCyclePair(d, selected, m)) el.classList.add('cycle');
        else if (incoming[selected].includes(m)) el.classList.add('in');
        else if (outgoing[selected].includes(m)) el.classList.add('out');
        else el.classList.add('dim');
      }} else if (d.cycles.some(([x, y]) => x === m || y === m)) {{
        el.classList.add('cycle');
      }}
      el.onclick = (e) => {{ e.stopPropagation(); selected = (selected === m) ? null : m; render(); }};
      box.appendChild(el);
      elMap[m] = el;
    }}
    sec.appendChild(box);
    layersEl.appendChild(sec);
  }}
  wrapEl.onclick = () => {{ if (selected) {{ selected = null; render(); }} }};
  renderInfo(d, incoming, outgoing);
  requestAnimationFrame(() => drawEdges(d, elMap, hubSet));
}}

function drawEdges(d, elMap, hubSet) {{
  const wr = wrapEl.getBoundingClientRect();
  const w = Math.max(wrapEl.scrollWidth, wr.width);
  const h = Math.max(wrapEl.scrollHeight, wr.height);
  edgesEl.setAttribute('width', w);
  edgesEl.setAttribute('height', h);
  edgesEl.innerHTML = `<defs>
    <marker id="m-in" markerWidth="7" markerHeight="7" refX="6" refY="3.5" orient="auto"><path d="M0,0 L7,3.5 L0,7 z" fill="#2563eb"/></marker>
    <marker id="m-out" markerWidth="7" markerHeight="7" refX="6" refY="3.5" orient="auto"><path d="M0,0 L7,3.5 L0,7 z" fill="#059669"/></marker>
    <marker id="m-cyc" markerWidth="7" markerHeight="7" refX="6" refY="3.5" orient="auto"><path d="M0,0 L7,3.5 L0,7 z" fill="#dc2626"/></marker>
  </defs>`;

  const pos = (el) => {{
    const r = el.getBoundingClientRect();
    return {{ x: r.left - wr.left + wrapEl.scrollLeft + r.width / 2, y: r.top - wr.top + wrapEl.scrollTop + r.height / 2 }};
  }};

  const edgesToDraw = d.edges.filter(([s, t]) => {{
    if (selected) return s === selected || t === selected;
    if (isCyclePair(d, s, t)) return true;
    return showHubs || !hubSet.has(t);
  }});

  for (const [s, t] of edgesToDraw) {{
    const a = elMap[s], b = elMap[t];
    if (!a || !b) continue;
    const p1 = pos(a), p2 = pos(b);
    const cyc = isCyclePair(d, s, t);
    let color = '#cbd5e1', width = 1.1, opacity = selected ? 0.95 : 0.45, marker = '';
    if (cyc) {{ color = '#dc2626'; width = 2.1; opacity = 0.9; marker = 'url(#m-cyc)'; }}
    else if (selected && t === selected) {{ color = '#2563eb'; width = 2.0; marker = 'url(#m-in)'; }}
    else if (selected && s === selected) {{ color = '#059669'; width = 2.0; marker = 'url(#m-out)'; }}
    const dx = p2.x - p1.x, dy = p2.y - p1.y;
    const cx = (p1.x + p2.x) / 2 + dy * 0.08;
    const cy = (p1.y + p2.y) / 2 - dx * 0.04;
    const path = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    path.setAttribute('d', `M${{p1.x}},${{p1.y}} Q${{cx}},${{cy}} ${{p2.x}},${{p2.y}}`);
    path.setAttribute('fill', 'none');
    path.setAttribute('stroke', color);
    path.setAttribute('stroke-width', width);
    path.setAttribute('stroke-opacity', opacity);
    if (marker) path.setAttribute('marker-end', marker);
    edgesEl.appendChild(path);
  }}
}}

function chipList(items, cls) {{
  if (!items.length) return '<span class="hint">无</span>';
  return `<div class="chips">${{items.map(n => `<span class="chip ${{cls}}" onclick="event.stopPropagation();selected='${{n}}';render();">${{n}}</span>`).join('')}}</div>`;
}}

function renderInfo(d, incoming, outgoing) {{
  if (!selected) {{
    const cycHtml = d.cycles.length
      ? d.cycles.map(([a, b]) => `<span class="chip cycle" onclick="event.stopPropagation();selected='${{a}}';render();">${{a}} ↔ ${{b}}</span>`).join(' ')
      : '<span class="hint">无循环依赖</span>';
    infoEl.innerHTML = `
      <h2>${{d.pkg}}</h2>
      <p class="hint">点击任意模块查看它的<strong>调用方（改它会波及谁）</strong>与<strong>被依赖项</strong>。<br/>默认仅高亮循环依赖；勾选右上角可叠加基础库扇入边。</p>
      <div class="sec"><h3>统计</h3><div class="hint">原始边 ${{d.raw_edges}} → 聚合后 ${{d.edges.length}} 条（${{d.nodes.length}} 个模块）</div></div>
      <div class="sec"><h3>双向循环依赖</h3><div class="chips">${{cycHtml}}</div></div>
      <div class="sec"><h3>基础设施 Hub（虚线框）</h3>${{chipList(d.hubs, '')}}</div>`;
    return;
  }}
  const ins = incoming[selected] || [];
  const outs = outgoing[selected] || [];
  const cycs = d.cycles.filter(([a, b]) => a === selected || b === selected).map(([a, b]) => a === selected ? b : a);
  infoEl.innerHTML = `
    <h2>${{selected}}</h2>
    <div class="sec"><h3>被谁依赖（${{ins.length}}）— 改动波及范围</h3>${{chipList(ins.sort(), 'in')}}</div>
    <div class="sec"><h3>它依赖谁（${{outs.length}}）</h3>${{chipList(outs.sort(), 'out')}}</div>
    <div class="sec"><h3>双向循环（${{cycs.length}}）</h3>${{chipList(cycs.sort(), 'cycle')}}</div>`;
}}

window.addEventListener('resize', () => render());
render();
</script>
</body>
</html>
"""


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    all_data = []
    for pkg, args, groups, hubs in CRATES:
        data = fetch_crate_data(pkg, args, groups, hubs)
        dot_src, visible_count = render_svg(data)
        svg_path = OUT_DIR / f"{pkg}-deps.svg"
        subprocess.run(["dot", "-Tsvg", "-o", str(svg_path)], input=dot_src, text=True, check=True)
        print(
            f"{svg_path.relative_to(ROOT)}: "
            f"raw={data['raw_edges']} -> unique={len(data['edges'])} -> static_svg={visible_count}, "
            f"cycles={data['cycles']}"
        )
        all_data.append(data)

    html_path = OUT_DIR / "architecture.html"
    html_path.write_text(render_html(all_data), encoding="utf-8")
    print(f"{html_path.relative_to(ROOT)}: {html_path.stat().st_size} bytes")


if __name__ == "__main__":
    main()
