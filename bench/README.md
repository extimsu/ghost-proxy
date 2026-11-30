# Load tests

`bench/run.sh` builds ghost-proxy from this tree (static musl, as released) and a small load
generator, copies `gost` out of the `gogost/gost` image, and runs the same tests against both in
one container:

```sh
bench/run.sh                                  # about 10 minutes
SECS=30 bench/run.sh                          # longer runs
EXTRA=/path/to/ghost-proxy bench/run.sh       # also test another static Linux binary
```

Results land in `bench/out/results.jsonl`, are printed as a Markdown table and drawn in
`bench/out/chart.svg`. To publish a run, copy `results.jsonl` into a dated folder under
`results/` and redraw the chart the README shows:
`python3 bench/chart.py bench/results/DATE/results.jsonl bench/chart.svg`.

## What runs

Every process is pinned to its own CPUs, so a number is what that process does with them:

| CPUs  | process |
|-------|---------|
| 0-3   | the proxy under test (the remote end of a chain) |
| 4-7   | the local end of a chain: `http` listener, `-F socks5+TRANSPORT://` |
| 8-11  | `loadgen client` |
| 12-15 | `loadgen server`, the destination |

- **plain**: the client talks to an `http` or `socks5` listener with a password, and the proxy
  dials the destination.
- **tls, wss, mwss**: the client talks to a local proxy, which chains to a `socks5+TRANSPORT`
  listener over TLS (a self-signed P-256 certificate; ghost-proxy pins it with `caFile`).

The tests:

| test | what it measures |
|------|------------------|
| `cps` | 64 workers, each opening a tunnel, echoing 64 bytes and closing it: new tunnels a second |
| `rr` | 1000 tunnels (256 for chains) kept open, each echoing 64 bytes round trips: requests a second |
| `bulk-1`, `bulk-8` | 1 or 8 tunnels downloading 2 GiB / 1 GiB each: throughput |
| `idle-4000` | 4000 open tunnels with no traffic: the proxy's memory |

Both proxies log one line per tunnel to a file, as they would in production.

## Results

From one run on a 16-CPU Linux VM (OrbStack on Apple silicon), 10 seconds a test. The raw
data, and the experiments behind the notes below, are in [results/2026-11-30](results/2026-11-30/). "Cores" is
CPU time over wall time for the proxy on CPUs 0-3; memory is its peak RSS.

| test | ghost-proxy | gost 3 | ghost cores | gost cores | ghost MB | gost MB |
|------|------------:|-------:|------------:|-----------:|---------:|--------:|
| plain cps (http)       | 32,100/s | 28,300/s | 2.3 | 3.3 | 6 | 82 |
| plain cps (socks5)     | 32,000/s | 27,600/s | 2.5 | 3.2 | 6 | 82 |
| plain rr (http)        | 516,000/s | 450,000/s | 3.3 | 3.6 | 52 | 130 |
| plain rr (socks5)      | 519,000/s | 443,000/s | 3.4 | 3.6 | 53 | 138 |
| plain bulk, 1 tunnel   | 7,960 MiB/s | 6,820 MiB/s | 1.0 | 1.0 | 53 | 138 |
| plain bulk, 8 tunnels  | 21,600 MiB/s | 22,700 MiB/s | 2.6 | 3.1 | 53 | 138 |
| plain, 4000 idle tunnels | | | 0.07 | 0.12 | 204 | 320 |
| tls cps                | 13,100/s | 4,500/s | 2.1 | 2.3 | 6 | 77 |
| tls rr                 | 210,000/s | 271,000/s | 1.8 | 2.6 | 17 | 80 |
| tls bulk, 1 tunnel     | 2,370 MiB/s | 1,550 MiB/s | 0.8 | 0.8 | 17 | 80 |
| tls bulk, 8 tunnels    | 5,300 MiB/s | 6,300 MiB/s | 2.0 | 3.4 | 17 | 79 |
| wss cps                | 11,700/s | 4,100/s | 2.1 | 2.3 | 6 | 82 |
| wss rr                 | 234,000/s | 248,000/s | 2.1 | 2.5 | 17 | 92 |
| wss bulk, 8 tunnels    | 4,790 MiB/s | 5,830 MiB/s | 2.2 | 3.4 | 17 | 92 |
| mwss cps               | 26,900/s | 4,600/s | 1.3 | 1.6 | 6 | 69 |
| mwss rr                | 212,000/s | 130,000/s | 1.4 | 1.3 | 16 | 99 |
| mwss bulk, 8 tunnels   | 1,580 MiB/s | 1,370 MiB/s | 1.0 | 1.1 | 16 | 98 |

Reading it:

- ghost-proxy opens tunnels faster everywhere, 3-6x faster over TLS: the handshake is cheaper.
- With many small requests over plain TCP, it is 15% faster on fewer cores.
- Over tls and wss, gost is ahead on `rr` and on 8 parallel bulk tunnels. Look at the cores:
  ghost-proxy has two of its four idle, so the limit is latency between the tasks, not CPU.
- An idle tunnel costs about 50 KB (two 64 KiB copy buffers, mostly untouched).
- mwss puts every tunnel on one TCP connection, so one core and one TCP window do all the work.

In 0.2.0 every log line took several writes under the shared stderr lock. In an earlier setup
(the same VM, host network), plain `cps` was 9,700/s for 0.2.0, 31,000/s after the fix and
17,500/s for gost. `rr`, bulk and idle memory stayed within a few percent.

## Caveats

- One machine, loopback, no packet loss and no latency: these are the proxy's own costs, not what
  a client sees over the internet, where the network is nearly always the limit.
- The numbers above come from a VM (OrbStack on Apple silicon); clock reads and nftables cost
  more there than on bare metal.
- Run-to-run noise is a few percent; p99 latencies vary more than that.
