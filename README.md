# Ghost-Proxy

[![CI](https://github.com/extimsu/ghost-proxy/actions/workflows/ci.yml/badge.svg)](https://github.com/extimsu/ghost-proxy/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/extimsu/ghost-proxy)](https://github.com/extimsu/ghost-proxy/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A small, fast HTTP and SOCKS5 proxy, TLS proxy and TCP tunnel written in Rust. It reimplements the core of
[go-gost/gost](https://github.com/go-gost/gost) and uses the same `-L` / `-F` command line.

- **HTTP proxy:** HTTPS tunnels (`CONNECT`) and plain HTTP requests
- **SOCKS5 proxy:** TCP connections, UDP ASSOCIATE and BIND
- **Mandatory authentication:** every proxy listener needs a username and a password of 12 or more
  characters, one or many users (`authFile=`). Clients get locked out after repeated wrong guesses
- **Safe by default:** clients cannot reach the proxy host itself or the cloud metadata service;
  `bypass=` and `admission=` rules control destinations and client addresses; mutual TLS
- **TLS 1.3:** `https://` and `socks5+tls://` listeners and chain hops, so credentials and traffic
  are encrypted between proxies
- **WebSocket transports:** `ws`, `wss` and multiplexed `mws` / `mwss`, compatible with gost, to
  pass firewalls and CDNs that allow only web traffic
- **Auto mode:** HTTP and SOCKS5 on the same port
- **Port forwarding:** TCP and UDP (`-L tcp://:2222/10.0.0.5:22`, `udp://`), port ranges, and
  remote forwarding (`rtcp://`) to expose a service behind NAT through a server
- **Proxy chains:** send traffic through any number of upstream HTTP, SOCKS5 or TLS proxies, with
  failover and load balancing across servers (`a:1080,b:1080`) and split routing (`bypass=`)
- **Limits and metrics:** bandwidth and connection limits, Prometheus metrics (`-metrics`)
- **Robust:** TCP keepalive drops dead peers, connection caps per server and per client IP
- **Container-ready:** a static binary of about 2 MB on an empty `scratch` image, running as non-root
  with a read-only filesystem
- **Kubernetes:** a Helm chart with generated credentials, cert-manager TLS, Prometheus Operator
  monitors and alerts, network policies and `helm test`

## Performance

Against gost 3 on the same 4 CPU cores, ghost-proxy opens tunnels faster everywhere: 3-6x faster
over TLS and WebSocket. It moves more data through a single tunnel and uses less memory. Over tls
and wss, gost is still ahead with many parallel requests or downloads.

[![ghost-proxy vs gost 3 load test](bench/chart.svg)](bench/README.md)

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
helm install gp oci://ghcr.io/extimsu/charts/ghost-proxy --version 0.2.1 -n proxy --create-namespace --wait
```

See [Deploy on Kubernetes with Helm](docs/tutorials/kubernetes.md).

**From source:** `cargo install --locked --git https://github.com/extimsu/ghost-proxy` (Rust 1.85+).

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
| Understand how it works and how it differs from gost | [Explanation](docs/explanation/README.md) |

## Development

```sh
cargo fmt --check && cargo clippy --all-targets -- -D warnings
cargo test                 # add --no-default-features to test the build without TLS
cargo build --release      # binary at target/release/ghost-proxy
cargo build --release --no-default-features   # same, without TLS: ~0.6 MB instead of ~1.8 MB
GHOST_AUTH=me:a-long-password ./target/release/ghost-proxy -L :8080
bench/run.sh               # load tests against gost, in Docker; results in bench/README.md
```

## Status

Ghost-Proxy covers the commonly used part of gost. Transports other than TLS and WebSocket
(QUIC, KCP, SSH, HTTP/2), UDP through a chain, YAML config files and the web API are **not** implemented.
See [gost compatibility](docs/reference/gost-compatibility.md).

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
