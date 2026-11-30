# Load tests

`bench/run.sh` builds ghost-proxy from this tree (static musl, as released) and a small load
generator, and runs the tests in one container:

```sh
bench/run.sh                                  # about 4 minutes
SECS=30 bench/run.sh                          # longer runs
TRANSPORTS="tls kcp" bench/run.sh             # only these chains
EXTRA=/path/to/ghost-proxy bench/run.sh       # also test another static Linux binary
BASELINE=gost bench/run.sh                    # also test go-gost, the same way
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
- **chains**: the client talks to a local proxy, which chains to a `socks5+TRANSPORT` listener:
  tls, wss, mwss, h2, h2c, quic, kcp. The TLS ones use a self-signed P-256 certificate, which
  ghost-proxy pins with `caFile`; kcp uses its default key. **sshd** chains to an `sshd://`
  listener instead (password login, a fresh ed25519 host key, `insecureSkipHostKeyVerify=true`).

The tests:

| test | what it measures |
|------|------------------|
| `cps` | 64 workers, each opening a tunnel, echoing 64 bytes and closing it: new tunnels a second |
| `rr` | 1000 tunnels (256 for chains) kept open, each echoing 64 bytes round trips: requests a second |
| `bulk-1`, `bulk-8` | 1 or 8 tunnels downloading 2 GiB / 1 GiB each: throughput |
| `idle-4000` | 4000 open tunnels with no traffic: the proxy's memory |

The proxy logs one line per tunnel to a file, as it would in production.

## Results

From one run of ghost-proxy 0.2.1 on a 16-CPU Linux VM (OrbStack on Apple silicon), 10 seconds
a test. The raw data, and the experiments behind the notes below, are in
[results/2026-11-30](results/2026-11-30/). "Cores" is CPU time over wall time for the proxy on
CPUs 0-3, out of 4; memory is its peak RSS.

![ghost-proxy load test results](chart.svg)

| test | result | p50 | p99 | proxy cores | local proxy cores | peak MB |
|------|-------:|----:|----:|------------:|------------------:|--------:|
| plain cps (http)         | 32,100 tunnels/s | 1.4 ms | 14 ms | 2.3 | | 6 |
| plain cps (socks5)       | 32,000 tunnels/s | 1.4 ms | 11 ms | 2.5 | | 6 |
| plain rr (http)          | 516,000 requests/s | 1.5 ms | 6.3 ms | 3.3 | | 52 |
| plain rr (socks5)        | 519,000 requests/s | 1.5 ms | 6.1 ms | 3.4 | | 53 |
| plain bulk, 1 tunnel     | 7,960 MiB/s | | | 1.0 | | 53 |
| plain bulk, 8 tunnels    | 21,600 MiB/s | | | 2.6 | | 53 |
| plain, 4000 idle tunnels | | | | 0.07 | | 204 |
| tls cps                  | 13,100 tunnels/s | 4.7 ms | 8.6 ms | 2.1 | 2.3 | 6 |
| tls rr                   | 210,000 requests/s | 1.1 ms | 2.4 ms | 1.8 | 1.8 | 17 |
| tls bulk, 1 tunnel       | 2,370 MiB/s | | | 0.8 | 1.0 | 17 |
| tls bulk, 8 tunnels      | 5,300 MiB/s | | | 2.0 | 2.4 | 17 |
| wss cps                  | 11,700 tunnels/s | 5.3 ms | 9.4 ms | 2.1 | 2.2 | 6 |
| wss rr                   | 234,000 requests/s | 0.9 ms | 2.3 ms | 2.1 | 2.0 | 17 |
| wss bulk, 1 tunnel       | 2,290 MiB/s | | | 0.8 | 1.0 | 17 |
| wss bulk, 8 tunnels      | 4,790 MiB/s | | | 2.2 | 2.3 | 17 |
| mwss cps                 | 26,900 tunnels/s | 2.3 ms | 3.7 ms | 1.3 | 1.3 | 6 |
| mwss rr                  | 212,000 requests/s | 1.1 ms | 2.3 ms | 1.4 | 1.2 | 16 |
| mwss bulk, 1 tunnel      | 1,430 MiB/s | | | 1.0 | 1.0 | 16 |
| mwss bulk, 8 tunnels     | 1,580 MiB/s | | | 1.0 | 1.1 | 16 |

Reading it:

- An idle tunnel costs about 50 KB: two 64 KiB copy buffers, mostly untouched.
- Over tls and wss, `rr` and 8 parallel bulk tunnels leave about two of the four cores idle, so
  the limit there is latency between tasks, not CPU.
- mwss puts every tunnel on one TCP connection, so one core and one TCP window do all the work.
  New tunnels need no TCP or TLS handshake, which is why mwss opens them twice as fast as tls.

In 0.2.0 every log line took several writes under the shared stderr lock. In an earlier setup
(the same VM, host network), plain `cps` was 9,700/s for 0.2.0 and 31,000/s after the fix.
`rr`, bulk and idle memory stayed within a few percent.

## The new transports

From one run on the same VM, 10 seconds a test, of the unreleased tree after 0.2.1 (h2, h2c, quic,
kcp and sshd added). The plain, tls, wss and mwss rows of that run are within a few percent of the
table above. Raw data: [results/2026-11-30-transports](results/2026-11-30-transports/).

| test | result | p50 | p99 | proxy cores | local proxy cores | peak MB |
|------|-------:|----:|----:|------------:|------------------:|--------:|
| h2 cps                   | 28,300 tunnels/s | 2.2 ms | 3.6 ms | 1.4 | 1.4 | 7 |
| h2 rr                    | 253,000 requests/s | 1.0 ms | 1.9 ms | 1.4 | 1.3 | 17 |
| h2 bulk, 1 tunnel        | 1,390 MiB/s | | | 0.7 | 0.9 | 17 |
| h2 bulk, 8 tunnels       | 1,540 MiB/s | | | 1.1 | 1.2 | 17 |
| h2c cps                  | 27,200 tunnels/s | 2.3 ms | 3.9 ms | 1.4 | 1.5 | 7 |
| h2c rr                   | 266,000 requests/s | 0.9 ms | 1.9 ms | 1.4 | 1.4 | 17 |
| h2c bulk, 1 tunnel       | 2,480 MiB/s | | | 0.8 | 1.0 | 17 |
| h2c bulk, 8 tunnels      | 2,610 MiB/s | | | 1.2 | 1.1 | 17 |
| quic cps                 | 24,300 tunnels/s | 2.5 ms | 5.4 ms | 1.3 | 1.3 | 9 |
| quic rr                  | 190,000 requests/s | 1.2 ms | 4.8 ms | 1.2 | 1.2 | 19 |
| quic bulk, 1 tunnel      | 1,070 MiB/s | | | 1.0 | 0.9 | 19 |
| quic bulk, 8 tunnels     | 1,020 MiB/s | | | 1.0 | 1.1 | 19 |
| kcp cps                  | 17,600 tunnels/s | 3.5 ms | 6.2 ms | 1.2 | 1.2 | 7 |
| kcp rr                   | 132,000 requests/s | 1.9 ms | 3.7 ms | 1.3 | 1.2 | 17 |
| kcp bulk, 1 tunnel       | 259 MiB/s | | | 1.3 | 1.3 | 17 |
| kcp bulk, 8 tunnels      | 220 MiB/s | | | 1.3 | 1.4 | 17 |
| sshd cps                 | 25,900 tunnels/s | 2.4 ms | 4.1 ms | 1.3 | 1.5 | 10 |
| sshd rr                  | 155,000 requests/s | 1.5 ms | 3.2 ms | 1.3 | 1.3 | 19 |
| sshd bulk, 1 tunnel      | 705 MiB/s | | | 0.9 | 1.0 | 19 |
| sshd bulk, 8 tunnels     | 671 MiB/s | | | 1.0 | 1.2 | 19 |

Reading it:

- All five put every tunnel on one connection (one SSH connection for sshd), so like mwss they
  use about one core each way and 8 tunnels go no faster than 1.
- h2c is h2 without TLS: the same rate of new tunnels, nearly twice the bulk throughput.
- kcp is the slowest in bulk: every packet is checksummed, encrypted and compressed in user space,
  and KCP has no help from the kernel. It is for lossy links, where TCP stalls.
- The first run of this test found a memory leak in russh 0.65.4: the sshd server grew by about
  3 KB per tunnel (835 MB after 10 s of `cps`) and never gave it back. The vendored, patched copy
  (see the CHANGELOG) stays at 4 MB after 540,000 tunnels.

## Caveats

- One machine, loopback, no packet loss and no latency: these are the proxy's own costs, not what
  a client sees over the internet, where the network is nearly always the limit.
- The numbers above come from a VM (OrbStack on Apple silicon); clock reads and nftables cost
  more there than on bare metal.
- Run-to-run noise is a few percent; p99 latencies vary more than that.
