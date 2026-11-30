#!/usr/bin/env python3
"""chart.py RESULTS.jsonl OUT.svg: ghost-proxy's results, one panel per metric, one bar per transport."""
import json
import sys

TRANSPORTS = [("plain", "plain HTTP"), ("tls", "TLS"), ("wss", "WebSocket (wss)"), ("mwss", "multiplexed (mwss)")]
PANELS = [  # title, test name in the plain run, in the chain runs, unit
    ("New tunnels per second", "cps-http", "cps", "rate"),
    ("Small requests per second", "rr-http", "rr", "rate"),
    ("Download, 1 tunnel", "bulk-http-1", "bulk-1", "mib"),
    ("Download, 8 tunnels", "bulk-http-8", "bulk-8", "mib"),
]
PAD, COL_W, GUTTER, LABEL_W, BAR_H, BAR_GAP = 24, 418, 24, 128, 18, 10
BAR_W = COL_W - LABEL_W - 78
PANEL_H = 34 + len(TRANSPORTS) * (BAR_H + BAR_GAP) + 10


def fmt(v, unit):
    if unit == "mib":
        return f"{v / 1024:.1f} GiB/s"
    return f"{v / 1000:,.0f}k" if v >= 10000 else f"{v / 1000:.1f}k"


def main(src, out):
    res = {}
    for line in open(src):
        r = json.loads(line)
        if r["label"].startswith("ghost-"):
            res[(r["label"][6:], r["name"])] = r
    body, top = [], 74
    for i, (title, plain, chain, unit) in enumerate(PANELS):
        x, y = (i % 2) * (COL_W + GUTTER), top + (i // 2) * (PANEL_H + 16)
        key = "rate" if unit == "rate" else "mib_s"
        vals = [res[(t, plain if t == "plain" else chain)]["r"][key] for t, _ in TRANSPORTS]
        peak = max(vals) or 1
        body.append(f'<rect class="p" x="{x}" y="{y}" width="{COL_W}" height="{PANEL_H}" rx="8"/>')
        body.append(f'<text class="h" x="{x + 16}" y="{y + 24}">{title}</text>')
        for k, ((_, name), v) in enumerate(zip(TRANSPORTS, vals)):
            by = y + 38 + k * (BAR_H + BAR_GAP)
            bw = max(2, BAR_W * v / peak)
            body.append(f'<text x="{x + LABEL_W}" y="{by + BAR_H - 5}" text-anchor="end">{name}</text>')
            body.append(f'<rect class="b{k}" x="{x + LABEL_W + 10}" y="{by}" width="{bw:.1f}" '
                        f'height="{BAR_H}" rx="4"/>')
            body.append(f'<text class="v" x="{x + LABEL_W + 16 + bw:.1f}" y="{by + BAR_H - 5}">'
                        f'{fmt(v, unit)}</text>')
    y = top + 2 * (PANEL_H + 16)
    idle = res[("plain", "idle-4000")]["hwm_kb"]
    body.append(f'<text x="0" y="{y + 14}"><tspan class="h">Memory:</tspan> 4,000 idle tunnels in '
                f'{idle / 1024:.0f} MB, about {idle / 4000:.0f} KB each. '
                'TLS and WebSocket proxies peak under 20 MB.</text>')
    w, h = 2 * COL_W + GUTTER, y + 44
    fw, fh = w + 2 * PAD, h + 2 * PAD
    svg = f'''<svg xmlns="http://www.w3.org/2000/svg" width="{fw}" height="{fh}" viewBox="0 0 {fw} {fh}" font-family="-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif">
<style>
  text {{ fill: #1f2328; font-size: 13px; }}
  .t {{ font-size: 20px; font-weight: 600; }}
  .h {{ font-size: 14px; font-weight: 600; }}
  .v, .f {{ fill: #59636e; font-size: 12px; }}
  .v {{ font-weight: 600; fill: #1f2328; }}
  .bg {{ fill: #ffffff; stroke: #d1d9e0; }}
  .p {{ fill: #f6f8fa; }}
  .b0 {{ fill: #0e8a7a; }} .b1 {{ fill: #2f6fd6; }} .b2 {{ fill: #8250df; }} .b3 {{ fill: #bf5a1d; }}
  @media (prefers-color-scheme: dark) {{
    text, .v {{ fill: #e6edf3; }}
    .f {{ fill: #9198a1; }}
    .bg {{ fill: #0d1117; stroke: #3d444d; }}
    .p {{ fill: #151b23; }}
    .b0 {{ fill: #2fbfa8; }} .b1 {{ fill: #4f8ff7; }} .b2 {{ fill: #a371f7; }} .b3 {{ fill: #f0883e; }}
  }}
</style>
<rect class="bg" x="0.5" y="0.5" width="{fw - 1}" height="{fh - 1}" rx="10"/>
<g transform="translate({PAD} {PAD})">
<text class="t" x="0" y="24">ghost-proxy on 4 CPU cores</text>
<text class="f" x="0" y="50">The client talks HTTP to a local ghost-proxy, which chains to a remote one over each transport. Plain: one proxy.</text>
{chr(10).join(body)}
<text class="f" x="0" y="{h - 8}">16-CPU Linux VM, loopback, 10 s per test, ghost-proxy 0.2.1. Method and raw data: bench/README.md</text>
</g>
</svg>
'''
    open(out, "w").write(svg)


if __name__ == "__main__":
    main(*sys.argv[1:3])
