# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.3.2] - 2026-11-30

### Added

- Passwords can be stored as argon2id hashes in `authFile=`, `GHOST_AUTH`, `-C` config files and
  the Helm chart's `auth.users`; `ghost-proxy -hash` makes one from a password on stdin. Clients
  still log in with the password. A user's first login runs argon2 (about 15 ms); later logins
  are checked against a cache in memory and cost what a plain password does.

## [0.3.1] - 2026-11-30

### Added

- A Grafana dashboard, `charts/ghost-proxy/dashboards/ghost-proxy.json`: tunnels, throughput,
  failures, chain node state and process resources, filtered by job, instance and listener. The
  Helm chart renders it as a ConfigMap for Grafana's sidecar with
  `metrics.grafanaDashboard.enabled`.
- A startup warning for every listener that takes passwords, and every chain node that sends one,
  in clear text (`http`, `socks5`, `ws`, `mws`, `h2c`, or `kcp` without `kcp.key=`) on an address
  other than loopback. The line says how to encrypt it.
- The standard `process_*` metrics: `process_start_time_seconds` everywhere, and on Linux
  `process_cpu_seconds_total`, `process_resident_memory_bytes`, `process_virtual_memory_bytes`,
  `process_open_fds` and `process_max_fds`.

## [0.3.0] - 2026-11-30

### Added

- HTTP/2 transports `h2` (over TLS) and `h2c` (cleartext): every tunnel is a stream of one HTTP/2
  connection per chain node, a `CONNECT`, or a `GET` of `path=` when it is set.
- QUIC transport `quic`: every tunnel is a stream of one QUIC connection per chain node (TLS 1.3,
  ALPN `h3` / `quic/v1`). A QUIC chain node must be in the first hop.
- KCP transport `kcp`: KCP over UDP as kcp-go frames it (AES packet encryption keyed by `kcp.key`,
  snappy compression unless `kcp.nocomp=true`), with smux streams on one session; `kcp.crypt=`,
  `kcp.mode=`, `kcp.mtu=`, `kcp.sndwnd=`, `kcp.rcvwnd=`. Peers that send FEC are understood.
  A KCP chain node must be in the first hop.
- `sshd://` listeners: an SSH server for port forwarding (`ssh -L`, `ssh -W`, `ProxyJump`), with
  password logins and `authorizedKeys=`; its host key comes from `privateKeyFile=`. Shells and
  remote forwarding are refused.
- `sshd://` chain nodes: any SSH server that allows TCP forwarding, OpenSSH included, with a
  password or `privateKeyFile=`. The server's key is checked against `hostKey=` (a SHA256
  fingerprint or a public key), `hostKeyFile=` (default `~/.ssh/known_hosts`), or not at all with
  `insecureSkipHostKeyVerify=true`. A node's tunnels share one SSH connection.
- UDP through a chain: `udp://` forwards and SOCKS5 UDP ASSOCIATE work with `-F`. Datagrams go in a
  UDP-over-TCP tunnel (SOCKS5 command `0xF3`) to the chain's last hop, which must be `socks5://`
  with `udp=true`; such servers accept the tunnel.
- `-C FILE`: a YAML (or JSON) config file with services, chains, hops, authers, bypasses,
  admissions, limiters, climiters and metrics. Unknown keys are errors that name their place.
  Metrics of a named chain carry a `chain` label.
- Cargo features `yaml`, `h2`, `quic`, `kcp` and `ssh`, all on by default.

### Changed

- The minimum Rust version is 1.89 (was 1.85), for the SSH library.
- The SSH library, russh 0.65.4, is vendored under `vendor/russh` with a two-line fix: it never
  freed a channel that its own side closed first (about 3 KB per tunnel, found by the load test).
  The fix is proposed upstream as russh#838; the vendored copy goes when a release has it.
- The default binary is about 6 MB (was about 2 MB) with the new transports;
  `--no-default-features` still builds the small one.
- `udp://` forwards and `udp=true` listeners can be used with `-F` (they were an error).
- A SOCKS5 UDP request on a listener without `udp=true` is logged as
  `socks5: UDP is not enabled (udp=true)` (was `UDP ASSOCIATE is not enabled`), and a `udp://`
  session's log line shows the target as configured instead of its resolved address.

## [0.2.1] - 2026-11-30

### Changed

- Log lines go to stderr in a single write. `eprintln!` wrote each piece of a line separately
  under the stderr lock that all threads share, and at a few thousand tunnels a second that lock
  was the limit: new tunnels per second on 4 cores went from about 9,700 to 31,000.

### Added

- `bench/`: a reproducible load test (connection rate, request/response, bulk throughput,
  idle memory) for plain HTTP/SOCKS5 and tls/wss/mwss chains, with the results
  of a run and a chart of them in the README.

## [0.2.0] - 2026-11-29

### Fixed

- A request header line ending in a bare CR just before the CRLF (`X: a\r\r\n`) is now
  rejected with 400 like every other bare CR, instead of being silently trimmed.
- An upstream HTTP proxy's CONNECT response head is limited to 16 KiB exactly, matching
  the limit on incoming requests (it allowed one extra byte).

### Security

- **Proxy listeners no longer let clients reach the proxy host itself**: its loopback and
  link-local addresses and the cloud metadata service (`169.254.169.254`, `fd00:ec2::254`,
  `100.100.100.200`). Names are resolved and checked before dialling, so DNS rebinding cannot get
  around it. Add `allowLocal=true` to a listener to restore the old behaviour.
- The brute-force lockout also applies to new streams inside an open `mws` / `mwss` session, so a
  locked-out client cannot keep guessing over a session it opened earlier.

### Changed

- The `listening` log line shows the bound address, so `-L :0` reports the port the OS
  picked.
- The connection log line names the user who logged in.
- Parameters that would have no effect where they are given, or that are given twice, are an
  error instead of being ignored.
- SOCKS5 BIND and UDP ASSOCIATE without `bind=true` / `udp=true` are answered `0x02` (not
  allowed) instead of `0x07`.
- A `-F` node without a scheme speaks HTTP, as in gost, instead of being an error.
- A proxy listener closes a connection that ends before sending a byte (a TCP health check from
  a kubelet or a load balancer) silently: no log line, not counted as a handshake error.

### Added

- `bypass=` destination rules on proxy listeners: addresses, networks, `private`, names,
  `*.sub` and `.domain` wildcards, rule files; `~` for a whitelist. Refused destinations get
  `403` / SOCKS5 reply `0x02`.
- `admission=` client address rules on every listener.
- `authFile=`: several users per listener, in gost's `user password` file format.
- Bandwidth limits `limiter.in`, `limiter.out` (whole listener) and `limiter.conn.in`,
  `limiter.conn.out` (per connection); `climiter=` caps connections per listener.
- Mutual TLS: `caFile=` on a TLS listener requires client certificates; `certFile=` and
  `keyFile=` on a TLS chain node present one.
- Chain hops with several nodes (`-F 'socks5://a:1080,b:1080'`): `strategy=round|random|fifo`,
  `maxFails=`, `failTimeout=`. A failed connection is retried through another node, and the
  node to blame rests until `failTimeout` has passed.
- `bypass=` on chain hops: matching targets go around that hop and the ones after it.
- `-metrics [host]:port`: Prometheus metrics per listener (tunnels, live byte counts, handshake
  errors, auth failures, refusals, drops) and per chain node (up, connections, failures).
- A refusal by an upstream hop's policy (`403`, SOCKS5 `0x02`) is passed on to the client as
  `403` / `0x02` instead of `502` / `0x05`.
- SOCKS5 UDP ASSOCIATE (`udp=true`) and BIND (`bind=true`) on SOCKS5 listeners.
- `udp://` port forwarding with per-client sessions (`ttl=`).
- `rtcp://` remote port forwarding through a chain ending in a SOCKS5 server with `bind=true`.
- Port ranges on listeners (`tcp://:8000-8009/host:9000-9009`), up to 1024 ports.
- Several `tcp://` and `udp://` targets (`/a:22,b:22`) with `strategy=`, `maxFails=` and
  `failTimeout=`.
- WebSocket transports `ws`, `wss`, and `mws` / `mwss` (smux v1 multiplexing) for listeners and
  chain nodes, with `path=` and `host=`. Any proxy protocol runs over them (`socks5+wss://`), and
  they interoperate with gost.
- A Helm chart (`oci://ghcr.io/extimsu/charts/ghost-proxy`, also attached to each release):
  generated or existing credentials, user files, rule files, TLS from a Secret or cert-manager,
  chain hops from Secrets, Service / LoadBalancer / Ingress, ServiceMonitor and alert rules,
  NetworkPolicy, PodDisruptionBudget and `helm test`. CI installs it on kind.
- Documentation split into tutorials, how-to guides, reference and explanation under `docs/`,
  including Kubernetes deployment.
- Unit tests for parsing, auth, lockout, both protocols in each direction and TLS, plus
  tests that run the compiled binary.

## [0.1.0] - 2026-11-29

First release.

### Added

- HTTP proxy (`CONNECT` and plain HTTP), SOCKS5 proxy (`CONNECT`), and `auto` mode, which serves
  both on one port.
- TCP port forwarding: `-L tcp://:2222/10.0.0.5:22`.
- Proxy chains through any number of HTTP, SOCKS5 or TLS hops (`-F`).
- TLS 1.3 listeners `https://` and `socks5+tls://` (`?certFile=…&keyFile=…`), and TLS chain hops
  with certificate verification against `caFile=` or the bundled Mozilla roots.
- `tls` cargo feature, on by default. `--no-default-features` builds a ~0.6 MB binary without TLS.
- `GHOST_AUTH=user:password` environment variable, so credentials stay out of `ps`.
- Multi-arch release binaries (Linux musl x86_64/aarch64, macOS x86_64/arm64) with SHA-256 sums
  and signed build provenance. Container image `ghcr.io/extimsu/ghost-proxy` on a `scratch` base.

### Security

- Authentication is mandatory on every proxy listener. The password must be at least 12 bytes,
  and credentials are compared in constant time.
- Brute-force lockout: 5 wrong attempts from one IP (IPv6 /64) block it for 60 s.
- Plain-HTTP request heads with bare CR, NUL, other control characters or obs-fold lines are
  rejected (request smuggling).
- Resource limits: 4096 concurrent connections, 128 unfinished handshakes per client IP,
  30 s handshake timeout, 16 KiB request head.
- TCP keepalive (plus `TCP_USER_TIMEOUT` on Linux) closes connections to vanished peers.
- The container runs as `nobody` on a read-only root filesystem with all capabilities dropped.

[Unreleased]: https://github.com/extimsu/ghost-proxy/compare/v0.3.2...HEAD
[0.3.2]: https://github.com/extimsu/ghost-proxy/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/extimsu/ghost-proxy/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/extimsu/ghost-proxy/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/extimsu/ghost-proxy/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/extimsu/ghost-proxy/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/extimsu/ghost-proxy/releases/tag/v0.1.0
