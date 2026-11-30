#!/usr/bin/env python3
"""chart.py RESULTS.jsonl OUT.svg: ghost-proxy against gost, one pair of bars per test.

Each pair is scaled to its larger value, so rows with different units sit in one chart.
"""
import json
import sys
from html import escape

ROWS = [  # section, (label, results-file label suffix, test name, unit)
    ("Plain HTTP / SOCKS5 proxy", [
        ("new tunnels", "plain", "cps-http", "rate"),
        ("small requests", "plain", "rr-http", "rate"),
        ("download, 1 tunnel", "plain", "bulk-http-1", "mib"),
        ("download, 8 tunnels", "plain", "bulk-http-8", "mib"),
        ("memory, 4000 idle tunnels", "plain", "idle-4000", "mem"),
    ]),
]
for tr, title in (("tls", "TLS chain"), ("wss", "WebSocket over TLS chain (wss)"),
                  ("mwss", "Multiplexed WebSocket chain (mwss)")):
    ROWS.append((title, [
        ("new tunnels", tr, "cps", "rate"),
        ("small requests", tr, "rr", "rate"),
        ("download, 1 tunnel", tr, "bulk-1", "mib"),
        ("download, 8 tunnels", tr, "bulk-8", "mib"),
    ]))

W, LABEL_W, BAR_H, GAP, ROW_GAP, HEAD, PAD = 860, 200, 13, 3, 14, 34, 24
BAR_W = W - LABEL_W - 110


def value(r, unit):
    return {"rate": r["r"]["rate"], "mib": r["r"]["mib_s"], "mem": r["hwm_kb"] / 1024}[unit]


def fmt(v, unit):
    if unit == "mem":
        return f"{v:.0f} MB"
    if unit == "mib":
        return f"{v / 1024:.1f} GiB/s"
    return f"{v / 1000:.0f}k/s" if v >= 10000 else f"{v / 1000:.1f}k/s"


def main(src, out):
    res = {}
    for line in open(src):
        r = json.loads(line)
        impl, suffix = r["label"].split("-", 1)
        res[(impl, suffix, r["name"])] = r
    y = 76
    body = []
    for section, rows in ROWS:
        body.append(f'<text class="h" x="0" y="{y + 16}">{escape(section)}</text>')
        y += HEAD
        for label, suffix, name, unit in rows:
            g, o = (value(res[(i, suffix, name)], unit) for i in ("ghost", "gost"))
            top = max(g, o) or 1
            ly = y + BAR_H + 4 - (7 if unit == "mem" else 0)
            body.append(f'<text x="{LABEL_W - 12}" y="{ly}" text-anchor="end">{escape(label)}</text>')
            if unit == "mem":
                body.append(f'<text class="n" x="{LABEL_W - 12}" y="{ly + 15}" text-anchor="end">'
                            'lower is better</text>')
            for k, (cls, v) in enumerate((("g", g), ("o", o))):
                by = y + k * (BAR_H + GAP)
                bw = max(2, BAR_W * v / top)
                body.append(f'<rect class="{cls}" x="{LABEL_W}" y="{by}" width="{bw:.1f}" '
                            f'height="{BAR_H}" rx="3"/>')
                body.append(f'<text class="v" x="{LABEL_W + bw + 6:.1f}" y="{by + BAR_H - 2}">'
                            f'{fmt(v, unit)}</text>')
            y += 2 * BAR_H + GAP + ROW_GAP
        y += 6
    h = y + 26
    fw, fh = W + 2 * PAD, h + 2 * PAD
    svg = f'''<svg xmlns="http://www.w3.org/2000/svg" width="{fw}" height="{fh}" viewBox="0 0 {fw} {fh}" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif">
<style>
  text {{ fill: #1f2328; font-size: 13px; }}
  .t {{ font-size: 20px; font-weight: 600; }}
  .h {{ font-size: 15px; font-weight: 600; }}
  .v, .n, .f {{ fill: #59636e; font-size: 12px; }}
  .g {{ fill: #0e8a7a; }}
  .o {{ fill: #b4bcc6; }}
  .bg {{ fill: #ffffff; stroke: #d1d9e0; }}
  @media (prefers-color-scheme: dark) {{
    text {{ fill: #e6edf3; }}
    .v, .n, .f {{ fill: #9198a1; }}
    .g {{ fill: #2fbfa8; }}
    .o {{ fill: #4a525c; }}
    .bg {{ fill: #0d1117; stroke: #3d444d; }}
  }}
</style>
<rect class="bg" x="0.5" y="0.5" width="{fw - 1}" height="{fh - 1}" rx="10"/>
<g transform="translate({PAD} {PAD})">
<text class="t" x="0" y="24">ghost-proxy vs gost 3: same load, same 4 CPU cores</text>
<rect class="g" x="0" y="44" width="14" height="14" rx="3"/><text x="20" y="56">ghost-proxy</text>
<rect class="o" x="112" y="44" width="14" height="14" rx="3"/><text x="132" y="56">gost 3</text>
<text class="f" x="210" y="56">Bars in a pair are scaled to the larger one. Higher is better unless noted.</text>
{chr(10).join(body)}
<text class="f" x="0" y="{h - 8}">16-CPU Linux VM, loopback, 10 s per test. Method and raw data: bench/README.md</text>
</g>
</svg>
'''
    open(out, "w").write(svg)


if __name__ == "__main__":
    main(*sys.argv[1:3])
