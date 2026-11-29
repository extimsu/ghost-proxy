# Ghost-Proxy

A small, fast HTTP and SOCKS5 proxy and TCP tunnel written in Rust. It reimplements the core of
[go-gost/gost](https://github.com/go-gost/gost) and uses the same `-L` / `-F` command line.

- **HTTP proxy:** HTTPS tunnels (`CONNECT`) and plain HTTP requests
- **SOCKS5 proxy:** TCP connections, with optional username and password
- **Auto mode:** HTTP and SOCKS5 on the same port
- **TCP port forwarding:** `-L tcp://:2222/10.0.0.5:22`
- **Proxy chains:** send traffic through any number of upstream HTTP or SOCKS5 proxies
- **Container-ready:** a static binary of under 1 MB on an empty `scratch` image, running as non-root
  with a read-only filesystem

## Quick start

```sh
docker compose up -d --build
curl -x http://127.0.0.1:8080 https://example.com        # HTTP proxy
curl -x socks5h://127.0.0.1:1080 https://example.com     # SOCKS5 proxy
```

By default both ports listen on `127.0.0.1` only. Read
[Expose the proxy safely](docs/how-to.md#expose-the-proxy-safely) before you open them to a
network.

## Documentation

| If you want to… | Read |
|---|---|
| Get it running for the first time | [Tutorial: your first proxy](docs/tutorial.md) |
| Solve a specific task (auth, chaining, port forwarding…) | [How-to guides](docs/how-to.md) |
| Look up a flag, URL format, timeout or error code | [Reference](docs/reference.md) |
| Understand how it works and how it differs from gost | [Explanation](docs/explanation.md) |

## Build and test without Docker

```sh
cargo test
cargo build --release      # binary at target/release/ghost-proxy
./target/release/ghost-proxy --help
```

## Status

Ghost-Proxy covers the commonly used part of gost. Encrypted transports (TLS, WebSocket, QUIC,
KCP, SSH), UDP, reverse forwarding, YAML config files and the web API are **not** implemented.
See [Unsupported gost features](docs/reference.md#unsupported-gost-features).

## License

MIT, see [LICENSE](LICENSE).
