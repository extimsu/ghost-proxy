# Reference

- [Command line](#command-line)
- [Node URL syntax](#node-url-syntax)
- [Listener schemes](#listener-schemes)
- [Chain schemes](#chain-schemes)
- [Protocol behaviour](#protocol-behaviour)
- [Limits and timeouts](#limits-and-timeouts)
- [Logging](#logging)
- [Exit codes and signals](#exit-codes-and-signals)
- [Docker image](#docker-image)
- [docker-compose.yml](#docker-composeyml)
- [Unsupported gost features](#unsupported-gost-features)

## Command line

```
ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...]
ghost-proxy -h | --help
ghost-proxy -V | --version
```

| Flag | Repeatable | Meaning |
|---|---|---|
| `-L <node>` | yes, at least one required | Add a listener. All listeners run at the same time. |
| `-F <node>` | yes, optional | Add an upstream proxy to the chain. Every listener uses the same chain, hops in the order given. |
| `-h`, `--help` | — | Print usage and exit. |
| `-V`, `--version` | — | Print `ghost-proxy <version>` and exit. |

| Environment variable | Meaning |
|---|---|
| `GHOST_AUTH=user:password` | Credentials for every `auto`, `http` and `socks5` listener that has no `user:pass@` of its own. Split at the first `:`. Preferred over inline credentials because the environment is not visible in `ps`. |

There are no config files.

**Credentials are mandatory** on `auto`, `http` and `socks5` listeners. The process exits with code
`2` if a proxy listener has none, if the username is empty, or if the password is shorter than 12
bytes.

## Node URL syntax

```
[scheme://][user:pass@][host]:port[/target-host:port][?param=value&...]
```

| Part | Rules |
|---|---|
| `scheme` | Case-insensitive. Defaults to `auto` when omitted. |
| `user:pass@` | Required on proxy listeners unless `GHOST_AUTH` is set; optional on `-F` chain nodes. Splits at the **last** `@`, then at the **first** `:`, so `pass` may contain `:` and `@` but `user` may not contain `:`. Each part is at most 255 bytes. Not URL-decoded: `%40` stays `%40`. `user@` with no colon means an empty password, which listeners reject. |
| `host` | Hostname, IPv4 address, or IPv6 address in brackets (`[::1]`). Empty means `0.0.0.0` (all IPv4 interfaces). |
| `port` | Required, 0–65535. |
| `/target-host:port` | Required for `tcp://` listeners, ignored elsewhere. |
| `?param=value` | TLS files, TLS schemes only. Listeners: `certFile` (PEM chain, leaf first) and `keyFile` (PEM private key), both required. Chain nodes: `caFile` (PEM certificates to trust instead of the public CAs). `cert`, `key`, `ca` are accepted as aliases. Unknown parameters are an error. Values are not URL-decoded and cannot contain `&` or `@`. |

Examples:

| Node | Meaning |
|---|---|
| `:8080` | HTTP + SOCKS5 auto-detected on `0.0.0.0:8080`, credentials from `GHOST_AUTH` |
| `http://alice:correct-horse-battery@127.0.0.1:8080` | HTTP proxy on localhost with inline credentials |
| `socks5://[::]:1080` | SOCKS5 on all IPv6 interfaces |
| `tcp://:2222/10.0.0.5:22` | Forward port 2222 to `10.0.0.5:22` |
| `https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem` | HTTP proxy over TLS 1.3 |
| `https://alice:pw@vps.example.com:8443?caFile=/tls/cert.pem` | (`-F`) TLS hop to a server with a self-signed certificate |

## Listener schemes

| Scheme | Behaviour |
|---|---|
| `auto` (default) | Looks at the first byte from the client. `0x05` is handled as SOCKS5, anything else as HTTP. |
| `http` | HTTP proxy. |
| `socks5`, `socks` | SOCKS5 proxy. |
| `https`, `http+tls` | HTTP proxy over TLS 1.3 only, ALPN `http/1.1`. Needs `certFile` and `keyFile`. |
| `socks5+tls`, `socks+tls` | SOCKS5 over TLS 1.3 only. Needs `certFile` and `keyFile`. |
| `tcp` | Connects every incoming connection to the target (through the chain, if any). No authentication; the `user:pass@` part is ignored. |

TLS schemes need the `tls` cargo feature, which is on by default. A binary built with
`--no-default-features` exits with code `2` and `built without TLS support` if a node uses one.

## Chain schemes

| Scheme | How a hop is opened |
|---|---|
| `http` | `CONNECT next-hop HTTP/1.1`, with `Proxy-Authorization: Basic …` when credentials are set. Any status other than `200` fails the connection. |
| `socks5`, `socks` | SOCKS5 CONNECT, with username/password auth (RFC 1929) when credentials are set, otherwise no auth. |
| `https`, `http+tls`, `socks5+tls` | TLS 1.3 or 1.2 handshake with the hop first, then the same as above. The certificate must match the host name in the node and chain to `caFile` or, without it, to the bundled Mozilla root CAs. There is no option to skip verification. |

Hostnames are passed to the hop unresolved, so the last hop does the DNS lookup for the
destination.

## Protocol behaviour

### HTTP listener

| Request | Response |
|---|---|
| Missing or wrong credentials (`Basic` scheme, case-insensitive) | `407 Proxy Authentication Required`, `Proxy-Authenticate: Basic realm="ghost-proxy"` |
| `CONNECT host:port` | `200 Connection established`, then raw tunnel |
| `GET http://host[:port]/path` (any method) | Forwarded to `host:port` (default port 80) as `GET /path`. Removes `Proxy-Authorization`, `Proxy-Connection`, `Connection` and `Keep-Alive`, and adds `Connection: close`. |
| Anything else (e.g. `https://` absolute URI, origin-form request) | `400 Bad Request` |
| A head line containing a control character other than tab (bare CR, NUL…) or starting with whitespace (obs-fold) | `400 Bad Request`. Blocks request smuggling |
| Destination or chain unreachable | `502 Bad Gateway` |

Each plain-HTTP client connection carries one request. `CONNECT` tunnels have no such limit.

### SOCKS5 listener

| Situation | Reply |
|---|---|
| Client does not offer method `0x02` (username/password) | method `0xFF` (no acceptable method), connection closed |
| Wrong username or password | auth status `0x01`, connection closed |
| `CONNECT` succeeds | reply `0x00` |
| Destination or chain unreachable | reply `0x05` (connection refused) |
| `BIND` or `UDP ASSOCIATE` | reply `0x07` (command not supported) |

Address types IPv4, IPv6 and domain name are all accepted. The bound address in replies is always
`0.0.0.0:0`.

## Limits and timeouts

| Setting | Value |
|---|---|
| Handshake timeout (reading the request, auth, connecting through the chain) | 30 s |
| Connect timeout for each TCP connection | 10 s |
| Maximum HTTP request or response head | 16 KiB |
| Idle timeout after the tunnel is established | none; TCP keepalive (60 s idle, then 3 probes 10 s apart) closes connections whose peer has vanished. On Linux, `TCP_USER_TIMEOUT` of 90 s also closes connections whose peer stops acknowledging data |
| Connection limit | 4096 concurrent, shared by all listeners; extra clients wait in the kernel accept queue |
| Handshakes per client | 128 in progress per IP (IPv6: per /64); further connections are closed at once. Finished tunnels do not count |
| Tunnel copy buffer | 64 KiB per direction per connection |
| Brute-force lockout | 5 wrong credential attempts from one IP (IPv6: one /64) bans it for 60 s after the last attempt; banned connections are closed without a reply. A request with no credentials does not count |

These values are constants in `src/main.rs`. Change them there and rebuild.

## Logging

Everything is written to **stderr**. There are no log levels.

| Line | Meaning |
|---|---|
| `listening <scheme>://<addr>` | A listener started. `<addr>` is the bound address, so port `0` shows the port the OS assigned. |
| `<client> -> <scheme>://<listen-addr> -> <target>` | A connection was set up and data is flowing. `auto` listeners log `auto://`. |
| `<client>: <error>` | The handshake failed, e.g. `http: proxy authentication failed`, `dial 10.0.0.9:80: timed out`. |
| `<client>: handshake timed out` | The client or the chain took longer than 30 s. |
| `error: <message>` followed by usage | Invalid command line or bind failure; the process exits. |

## Exit codes and signals

| Code | When |
|---|---|
| `0` | Stopped by `SIGTERM` or `SIGINT` (Ctrl-C), or `--help`. |
| `2` | Invalid arguments, unknown scheme, missing `tcp://` target, or a listener could not bind. |

On `SIGTERM` the process exits immediately and closes open connections. `docker stop` returns
at once instead of waiting 10 s.

## Docker image

Built by the multi-stage `Dockerfile`:

| Property | Value |
|---|---|
| Build stage | `rust:1-alpine`, static musl binary, cargo registry and target cached with BuildKit |
| Runtime base | `scratch` (no shell, no package manager) |
| Size | ~2 MB; ~0.8 MB without TLS |
| Build argument | `CARGO_FLAGS`, passed to `cargo build`. `--no-default-features` leaves out TLS |
| User | `65534:65534` (nobody) |
| Entrypoint | `/ghost-proxy` |
| Default command | `-L :8080` (needs `-e GHOST_AUTH=user:password`) |
| Exposed ports | `8080`, `1080` (documentation only) |
| Health check | none; the image has no tools to run one |

Run without Compose:

```sh
docker build -t ghost-proxy .
docker run --rm -p 127.0.0.1:8080:8080 -e GHOST_AUTH ghost-proxy -L http://:8080
```

Because the container runs as a non-root user, listen on ports above 1024 inside the container
and map them with `-p` / `ports:`.

## docker-compose.yml

| Key | Value | Purpose |
|---|---|---|
| `image` | `ghost-proxy:latest` | Tag for the locally built image |
| `restart` | `unless-stopped` | Restart after crashes and host reboots |
| `environment` | `GHOST_AUTH: ${GHOST_AUTH:?…}` | Credentials from `.env`; Compose refuses to start without them |
| `command` | `-L http://:8080 -L socks5://:1080` | The proxy configuration |
| `ports` | `127.0.0.1:8080`, `127.0.0.1:1080` | Reachable from the host only |
| `read_only` | `true` | Read-only root filesystem |
| `cap_drop` | `ALL` | No Linux capabilities |
| `security_opt` | `no-new-privileges:true` | Blocks privilege escalation |

## Unsupported gost features

Accepted by go-gost but **not** by Ghost-Proxy:

| Area | Missing |
|---|---|
| Transports | mTLS (client certificates), WebSocket (ws/wss/mws), HTTP/2, gRPC, QUIC, KCP, SSH, obfs, PHT, ICMP |
| Proxy protocols | relay, Shadowsocks, SNI, SOCKS4/4a, HTTP/3, DNS proxy |
| Forwarding | UDP forwarding, reverse forwarding (`rtcp`/`rudp`), SOCKS5 UDP ASSOCIATE and BIND |
| Networking | TUN/TAP, transparent proxy (redirect/tproxy), multiplexing |
| Operations | YAML/JSON config files, web API, metrics, hot reload, log levels |
| Routing | Load balancing across nodes, bypass lists, hosts mapping, rate limiting, admission control |
| Auth | Auth files, plugins; only one `user:pass` per listener |
