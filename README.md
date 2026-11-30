# Ghost-Proxy

[![CI](https://github.com/extimsu/ghost-proxy/actions/workflows/ci.yml/badge.svg)](https://github.com/extimsu/ghost-proxy/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/extimsu/ghost-proxy)](https://github.com/extimsu/ghost-proxy/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A small, fast HTTP and SOCKS5 proxy and tunnel written in Rust: TCP and UDP through chains of
proxies over TLS, WebSocket, HTTP/2, QUIC, KCP or SSH, configured with `-L` (listen) and `-F`
(forward through) node URLs or a YAML file.

- **HTTP proxy:** HTTPS tunnels (`CONNECT`) and plain HTTP requests
- **SOCKS5 proxy:** TCP connections, UDP ASSOCIATE and BIND
- **SSH:** `sshd://` is an SSH server for port forwarding (`ssh -L`, `ProxyJump`), and any SSH
  server that allows forwarding (OpenSSH included) can be a hop of a chain
- **Mandatory authentication:** every proxy listener needs a username and a password of 12 or more
  characters, one or many users (`authFile=`). Clients get locked out after repeated wrong guesses
- **Safe by default:** clients cannot reach the proxy host itself or the cloud metadata service;
  `bypass=` and `admission=` rules control destinations and client addresses; mutual TLS
- **TLS 1.3:** `https://` and `socks5+tls://` listeners and chain hops, so credentials and traffic
  are encrypted between proxies
- **Transports:** WebSocket (`ws`, `wss`, multiplexed `mws` / `mwss`) and HTTP/2 (`h2`, `h2c`)
  to pass firewalls and CDNs that allow only web traffic; QUIC (`quic`) and KCP (`kcp`) over UDP,
  for lossy and long-distance links. The multiplexed ones carry every tunnel on one connection
- **Auto mode:** HTTP and SOCKS5 on the same port
- **Port forwarding:** TCP and UDP (`-L tcp://:2222/10.0.0.5:22`, `udp://`), port ranges, and
  remote forwarding (`rtcp://`) to expose a service behind NAT through a server
- **Proxy chains:** send traffic through any number of upstream HTTP, SOCKS5, TLS or SSH proxies,
  with failover and load balancing across servers (`a:1080,b:1080`) and split routing (`bypass=`).
  UDP goes through the chain too, inside the TCP tunnel to a SOCKS5 server
- **Config files:** `-C proxy.yaml` sets up services, chains, users, rules and limits in one file
- **Limits and metrics:** bandwidth and connection limits, Prometheus metrics (`-metrics`) and a
  ready-made Grafana dashboard
- **Robust:** TCP keepalive drops dead peers, connection caps per server and per client IP
- **Container-ready:** a static binary of about 6 MB on an empty `scratch` image, running as non-root
  with a read-only filesystem
- **Kubernetes:** a Helm chart with generated credentials, cert-manager TLS, Prometheus Operator
  monitors and alerts, the Grafana dashboard, network policies and `helm test`

## Use cases

Proxy listeners take their login from `GHOST_AUTH=user:password` (or `authFile=`); `...` below
stands for the password.

**A private proxy on your own server.** Traffic leaves from the server's IP: safe browsing on
public Wi-Fi, a fixed exit IP that a partner can allowlist, reaching region-locked sites. TLS 1.3
encrypts the login and the traffic; apps talk to `127.0.0.1:8080` as an ordinary proxy.

```sh
ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'                            # server
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?caFile=cert.pem'   # laptop
```

**Getting through strict firewalls and CDNs.** Where only web traffic is allowed, `wss` and
`mwss` look like normal HTTPS and can sit behind a CDN that hides the server's IP. `mwss` carries
every tunnel over one connection, so new tunnels open fast.

```sh
ghost-proxy -L 'mwss://:443?certFile=cert.pem&keyFile=key.pem&path=/api/stream'
ghost-proxy -L http://127.0.0.1:8080 -F 'http+mwss://alice:...@proxy.example.com:443?path=/api/stream'
```

**Split routing.** Send everything through the server except local networks and company domains,
or (with `~`) only the listed domains:

```sh
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=private,.corp.example.com'
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=~.netflix.com,.bbc.co.uk'
```

**Exposing a service behind NAT.** No public IP at home or in the office? `rtcp://` opens a port
on the server and sends its connections back to you through an encrypted tunnel, like `ssh -R`:

```sh
ghost-proxy -L 'rtcp://:8022/127.0.0.1:22'   -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
ghost-proxy -L 'rtcp://:8080/127.0.0.1:3000' -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
```

**Port forwarding and jump hosts.** Reach SSH or a database in a private network through a
bastion, or run a small TCP / UDP balancer with failover:

```sh
ghost-proxy -L 'tcp://127.0.0.1:2222/192.168.1.10:22' -F 'socks5+tls://alice:...@jump.example.com:443'
ghost-proxy -L 'tcp://:5432/db1.internal:5432,db2.internal:5432?strategy=fifo'
ghost-proxy -L 'udp://127.0.0.1:5353/1.1.1.1:53,8.8.8.8:53'
```

**Through an SSH bastion.** Use a server you can already `ssh` into as the exit, with no extra
software on it: the chain opens forwarding channels on one SSH connection.

```sh
ghost-proxy -L 127.0.0.1:8080 -F 'sshd://me@bastion.example.com:22?privateKeyFile=~/.ssh/id_ed25519'
```

**Bad or distant networks.** On lossy mobile links and long intercontinental routes, KCP resends
lost packets sooner than TCP and QUIC avoids head-of-line blocking; both keep every tunnel on one
UDP session.

```sh
ghost-proxy -L 'socks5+kcp://:4000?kcp.key=a-long-shared-secret'                              # server
ghost-proxy -L 127.0.0.1:1080 -F 'socks5+kcp://alice:...@vps.example.com:4000?kcp.key=a-long-shared-secret'
```

**UDP through the tunnel.** DNS, games and VoIP go through the same chain as TCP: a `udp://`
forward or a SOCKS5 client's UDP rides the TCP tunnel to a SOCKS5 server with `udp=true`.

```sh
ghost-proxy -L 'socks5+tls://:1080?certFile=cert.pem&keyFile=key.pem&udp=true'                   # server
ghost-proxy -L 'udp://127.0.0.1:5353/1.1.1.1:53' -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
```

**Resilient chains.** Spread traffic over several servers; one that fails rests while the others
carry the load. Hops chain: laptop → A → B → internet, each over its own transport.

```sh
ghost-proxy -L 127.0.0.1:8080 -F 'socks5+tls://alice:...@vps1:443,vps2:443,vps3:443'
```

**A shared proxy for a team or family.** A password per user, a bandwidth and connection cap per
user, no way into your internal network, and optionally only known client addresses
(`admission=`) or client certificates (`caFile=`):

```sh
ghost-proxy -L 'http://:8080?authFile=users.txt&bypass=private&limiter.conn.out=1MB&climiter=3'
```

**A controlled egress point in Kubernetes.** Pods reach the internet only through the proxy:
one exit IP for scrapers and CI runners, metrics and alerts for audited outbound access.

```sh
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.1 -n proxy --create-namespace
```

**Not the right tool** for a whole-machine VPN (each app must be set to use the proxy; use
WireGuard), or for anonymity (the server's provider sees the traffic leave).

## Performance

On 4 CPU cores ghost-proxy opens about 32,000 tunnels a second, relays over 500,000 small requests
a second, and moves 7.8 GiB/s through a single tunnel. An idle tunnel costs about 50 KB.

[![ghost-proxy load test results](bench/chart.svg)](bench/README.md)

Method, all numbers and raw data: [bench/README.md](bench/README.md).

## Install

**Prebuilt binary** (Linux x86_64/aarch64 static musl, macOS x86_64/arm64) from
[Releases](https://github.com/extimsu/ghost-proxy/releases/latest):

```sh
v=v0.2.1 t=x86_64-unknown-linux-musl   # or aarch64-unknown-linux-musl, aarch64-apple-darwin, x86_64-apple-darwin
curl -LO "https://github.com/extimsu/ghost-proxy/releases/download/$v/ghost-proxy-$v-$t.tar.gz"
gh attestation verify "ghost-proxy-$v-$t.tar.gz" -R extimsu/ghost-proxy   # optional: check build provenance
tar xzf "ghost-proxy-$v-$t.tar.gz" && "./ghost-proxy-$v-$t/ghost-proxy" --version
```

Checksums for every archive are in `SHA256SUMS` on the release page.

**Container image** (linux/amd64, linux/arm64):

```sh
docker run --rm -e GHOST_AUTH="me:$(openssl rand -hex 16)" -p 127.0.0.1:8080:8080 ghcr.io/extimsu/ghost-proxy
```

**Kubernetes** (Helm 3.8+):

```sh
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.3.1 -n proxy --create-namespace --wait
```

See [Deploy on Kubernetes with Helm](docs/tutorials/kubernetes.md).

**From source:** `cargo install --locked --git https://github.com/extimsu/ghost-proxy` (Rust 1.89+).

## Quick start (Docker Compose, from a checkout)

```sh
echo "GHOST_AUTH=me:$(openssl rand -hex 16)" > .env   # user:password, read by Compose
docker compose up -d --build
. ./.env
curl -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com        # HTTP proxy
curl -x "socks5h://$GHOST_AUTH@127.0.0.1:1080" https://example.com     # SOCKS5 proxy
```

By default both ports listen on `127.0.0.1` only. Read
[How to secure a proxy](docs/how-to/security.md) before you open them to a network.

## Documentation

The full documentation starts at [docs/README.md](docs/README.md).

| If you want to… | Read |
|---|---|
| Get it running for the first time | [Tutorials](docs/tutorials/README.md): [your first proxy](docs/tutorials/first-proxy.md), [an encrypted chain](docs/tutorials/encrypted-chain.md), [remote forwarding](docs/tutorials/remote-forwarding.md), [sharing a proxy](docs/tutorials/share-a-proxy.md), [Kubernetes](docs/tutorials/kubernetes.md) |
| Solve a specific task (TLS, users, chains, forwarding, WebSocket, Kubernetes…) | [How-to guides](docs/how-to/README.md) |
| Look up a flag, parameter, metric, log line or error | [Reference](docs/reference/README.md) |
| Understand how it works | [Explanation](docs/explanation/README.md) |

## Development

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test                 # add --no-default-features to test the build without TLS and the extra transports
cargo build --release      # binary at target/release/ghost-proxy
cargo build --release --no-default-features   # HTTP/SOCKS5/WebSocket only: ~1.2 MB instead of ~5.8 MB
GHOST_AUTH=me:a-long-password ./target/release/ghost-proxy -L :8080
bench/run.sh               # load tests in Docker; results in bench/README.md
```

## Status

Not implemented: a web API for changing the configuration at runtime, SSH remote forwarding
(`ssh -R`), and KCP's fake-TCP mode and ciphers other than AES. Everything listed above is
covered by tests, and each transport has also been checked against other implementations of its
protocol (OpenSSH among them).

Changes are listed in [CHANGELOG.md](CHANGELOG.md). To report a vulnerability, see
[SECURITY.md](SECURITY.md).

## Releasing

1. Move the `Unreleased` notes in `CHANGELOG.md` under a new `## [x.y.z] - date` heading and set
   `version = "x.y.z"` in `Cargo.toml` (run `cargo check` to update `Cargo.lock`), and
   `version: x.y.z` / `appVersion: "x.y.z"` in `charts/ghost-proxy/Chart.yaml`.
2. Commit, then `git tag -a vx.y.z -m vx.y.z && git push origin main vx.y.z`.
3. The [Release workflow](.github/workflows/release.yml) builds the binaries, publishes the
   GitHub release with notes from the changelog, pushes `ghcr.io/extimsu/ghost-proxy:x.y.z`, and
   pushes the chart to `oci://ghcr.io/extimsu/charts/ghost-proxy` and attaches it to the release.

## License

MIT, see [LICENSE](LICENSE).
