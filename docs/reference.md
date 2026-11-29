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
```

| Flag | Repeatable | Meaning |
|---|---|---|
| `-L <node>` | yes, at least one required | Add a listener. All listeners run at the same time. |
| `-F <node>` | yes, optional | Add an upstream proxy to the chain. Every listener uses the same chain, hops in the order given. |
| `-h`, `--help` | — | Print usage and exit. |

There are no environment variables or config files. All configuration is on the command line.

## Node URL syntax

```
[scheme://][user:pass@][host]:port[/target-host:port]
```

| Part | Rules |
|---|---|
| `scheme` | Case-insensitive. Defaults to `auto` when omitted. |
| `user:pass@` | Optional. Splits at the **last** `@`, then at the **first** `:`, so `pass` may contain `:` and `@` but `user` may not contain `:`. Each part is at most 255 bytes. Not URL-decoded: `%40` stays `%40`. `user@` with no colon means an empty password. |
| `host` | Hostname, IPv4 address, or IPv6 address in brackets (`[::1]`). Empty means `0.0.0.0` (all IPv4 interfaces). |
| `port` | Required, 0–65535. |
| `/target-host:port` | Required for `tcp://` listeners, ignored elsewhere. |

Examples:

| Node | Meaning |
|---|---|
| `:8080` | HTTP + SOCKS5 auto-detected on `0.0.0.0:8080` |
| `http://alice:s3cret@127.0.0.1:8080` | HTTP proxy on localhost with a password |
| `socks5://[::]:1080` | SOCKS5 on all IPv6 interfaces |
| `tcp://:2222/10.0.0.5:22` | Forward port 2222 to `10.0.0.5:22` |

## Listener schemes

| Scheme | Behaviour |
|---|---|
| `auto` (default) | Looks at the first byte from the client. `0x05` is handled as SOCKS5, anything else as HTTP. |
| `http` | HTTP proxy. |
| `socks5`, `socks` | SOCKS5 proxy. |
| `tcp` | Connects every incoming connection to the target (through the chain, if any). No authentication; the `user:pass@` part is ignored. |

## Chain schemes

| Scheme | How a hop is opened |
|---|---|
| `http` | `CONNECT next-hop HTTP/1.1`, with `Proxy-Authorization: Basic …` when credentials are set. Any status other than `200` fails the connection. |
| `socks5`, `socks` | SOCKS5 CONNECT, with username/password auth (RFC 1929) when credentials are set, otherwise no auth. |

Hostnames are passed to the hop unresolved, so the last hop does the DNS lookup for the
destination.

## Protocol behaviour

### HTTP listener

| Request | Response |
|---|---|
| Missing or wrong credentials (when auth is on) | `407 Proxy Authentication Required`, `Proxy-Authenticate: Basic realm="ghost-proxy"` |
| `CONNECT host:port` | `200 Connection established`, then raw tunnel |
| `GET http://host[:port]/path` (any method) | Forwarded to `host:port` (default port 80) as `GET /path`. Removes `Proxy-Authorization`, `Proxy-Connection`, `Connection` and `Keep-Alive`, and adds `Connection: close`. |
| Anything else (e.g. `https://` absolute URI, origin-form request) | `400 Bad Request` |
| Destination or chain unreachable | `502 Bad Gateway` |

Each plain-HTTP client connection carries one request. `CONNECT` tunnels have no such limit.

### SOCKS5 listener

| Situation | Reply |
|---|---|
| Auth on and client does not offer method `0x02`, or auth off and client does not offer `0x00` | method `0xFF` (no acceptable method), connection closed |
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
| Idle timeout after the tunnel is established | none |
| Connection limit | none |

These values are constants in `src/main.rs`. Change them there and rebuild.

## Logging

Everything is written to **stderr**. There are no log levels.

| Line | Meaning |
|---|---|
| `listening <scheme>://<addr>` | A listener started. |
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
| Size | ~0.8 MB |
| User | `65534:65534` (nobody) |
| Entrypoint | `/ghost-proxy` |
| Default command | `-L :8080` |
| Exposed ports | `8080`, `1080` (documentation only) |
| Health check | none; the image has no tools to run one |

Run without Compose:

```sh
docker build -t ghost-proxy .
docker run --rm -p 127.0.0.1:8080:8080 ghost-proxy -L http://alice:s3cret@:8080
```

Because the container runs as a non-root user, listen on ports above 1024 inside the container
and map them with `-p` / `ports:`.

## docker-compose.yml

| Key | Value | Purpose |
|---|---|---|
| `image` | `ghost-proxy:latest` | Tag for the locally built image |
| `restart` | `unless-stopped` | Restart after crashes and host reboots |
| `command` | `-L http://:8080 -L socks5://:1080` | The proxy configuration |
| `ports` | `127.0.0.1:8080`, `127.0.0.1:1080` | Reachable from the host only |
| `read_only` | `true` | Read-only root filesystem |
| `cap_drop` | `ALL` | No Linux capabilities |
| `security_opt` | `no-new-privileges:true` | Blocks privilege escalation |

## Unsupported gost features

Accepted by go-gost but **not** by Ghost-Proxy:

| Area | Missing |
|---|---|
| Transports | TLS, mTLS, WebSocket (ws/wss/mws), HTTP/2, gRPC, QUIC, KCP, SSH, obfs, PHT, ICMP |
| Proxy protocols | relay, Shadowsocks, SNI, SOCKS4/4a, HTTP/3, DNS proxy |
| Forwarding | UDP forwarding, reverse forwarding (`rtcp`/`rudp`), SOCKS5 UDP ASSOCIATE and BIND |
| Networking | TUN/TAP, transparent proxy (redirect/tproxy), multiplexing |
| Operations | YAML/JSON config files, web API, metrics, hot reload, log levels |
| Routing | Load balancing across nodes, bypass lists, hosts mapping, rate limiting, admission control |
| Auth | Auth files, plugins; only one `user:pass` per listener |
