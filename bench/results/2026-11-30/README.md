# Load test results, 2026-11-30

Machine: a 16-CPU Linux 7.2 VM (OrbStack on Apple silicon), CPU pinning as in
[bench/README.md](../../README.md). Baseline: gost 3 from the `gogost/gost` image.

## The run behind bench/README.md

`bench/run.sh` at commit 4f00bfa (ghost-proxy 0.2.0 plus the one-write logging fix), 10 s a test.

- [results.jsonl](results.jsonl): one line per test, as `bench/run.sh` writes it.
- [results.md](results.md): the same data through `bench/table.sh`.

## Experiments

These came before `bench/run.sh` existed, from scratch versions of its scripts, and the file
layout differs a little. For example, `client_cores` is called `local_cores` in the run above.
For `bulk` the load generator then counted whole downloads only, so `mib_s` is rounded to
steps of about 400 MiB/s and comes out a little high. Compare bulk numbers only within this
folder.

Host network, same CPU pinning, the client on CPUs 4-11:

| file | binary |
|------|--------|
| `ghost-0.2.0.jsonl` | the 0.2.0 release |
| `gost-v3.jsonl` | gost 3 |
| `ghost-log1.jsonl` | 0.2.0 with the logging fix |

Own network namespace, ephemeral ports kept off the listener ports:

| file | binary |
|------|--------|
| `r-log1.jsonl`, `r-log2.jsonl` | the logging fix; `log2` is the committed version, with `stderr().lock()` |
| `r-buf32.jsonl`, `r-buf16.jsonl` | the logging fix with 32 KiB / 16 KiB copy buffers instead of 64 KiB. Not adopted: single-tunnel bulk was 15-35% slower, idle memory only about 20% lower |
| `mi-plain.jsonl` | the logging fix with mimalloc as the global allocator. Not adopted: 4000 idle tunnels took 525 MB instead of 202 MB |

tls, wss and mwss chains:

| files | binary |
|-------|--------|
| `g-{tls,wss,mwss}.jsonl` | the logging fix |
| `mi-{tls,wss,mwss}.jsonl` | the logging fix with mimalloc: TLS cps 12,600 → 19,400/s, 8-tunnel bulk 5.7 → 9.2 GiB/s |
| `gost-{tls,wss,mwss}.jsonl` | gost 3 |
