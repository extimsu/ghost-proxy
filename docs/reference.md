# Reference

- [Command line](#command-line)
- [Node URL syntax](#node-url-syntax)
- [Listener schemes](#listener-schemes)
- [Chain schemes](#chain-schemes)
- [Protocol behaviour](#protocol-behaviour)
- [Limits and timeouts](#limits-and-timeouts)
- [Transports](#transports)
- [Logging](#logging)
- [Exit codes and signals](#exit-codes-and-signals)
- [Docker image](#docker-image)
- [docker-compose.yml](#docker-composeyml)
- [Unsupported gost features](#unsupported-gost-features)

## Command line

```
ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...] [-metrics [host]:port]
ghost-proxy -h | --help
ghost-proxy -V | --version
```

| Flag | Repeatable | Meaning |
|---|---|---|
| `-L <node>` | yes, at least one required | Add a listener. All listeners run at the same time. |
| `-F <node>` | yes, optional | Add a hop to the chain. Every listener uses the same chain, hops in the order given. A hop may list several nodes: `host1:port,host2:port`. |
| `-metrics [host]:port` | no | Serve [Prometheus metrics](#metrics) at `http://host:port/metrics`. Also `--metrics`. |
| `-h`, `--help` | — | Print usage and exit. |
| `-V`, `--version` | — | Print `ghost-proxy <version>` and exit. |

| Environment variable | Meaning |
|---|---|
| `GHOST_AUTH=user:password` | Credentials for every `auto`, `http` and `socks5` listener that has neither `user:pass@` nor `authFile=`. Split at the first `:`. Preferred over inline credentials because the environment is not visible in `ps`. |

There are no config files.

**Credentials are mandatory** on `auto`, `http` and `socks5` listeners. The process exits with code
`2` if a proxy listener has none, if a username is empty or listed twice, or if a password is
shorter than 12 bytes.

## Node URL syntax

```
[scheme://][user:pass@][host]:port[/target-host:port][?param=value&...]
```

| Part | Rules |
|---|---|
| `scheme` | Case-insensitive. Defaults to `auto` on `-L` and `http` on `-F` when omitted. A protocol and a [transport](#transports) joined with `+`, such as `socks5+wss`. |
| `user:pass@` | Required on proxy listeners unless `GHOST_AUTH` is set; optional on `-F` chain nodes. Splits at the **last** `@`, then at the **first** `:`, so `pass` may contain `:` and `@` but `user` may not contain `:`. Each part is at most 255 bytes. Not URL-decoded: `%40` stays `%40`. `user@` with no colon means an empty password, which listeners reject. |
| `host` | Hostname, IPv4 address, or IPv6 address in brackets (`[::1]`). Empty means `0.0.0.0` (all IPv4 interfaces). On `-F`, a comma-separated list `host1:port,host2:port` makes one hop of several interchangeable nodes. They share the scheme, credentials and parameters. |
| `port` | Required, 0–65535. On a listener, a range `lo-hi` (at most 1024 ports) starts one listener per port. They share the parameters and limits, and each has its own metrics. |
| `/target-host:port` | Required for `tcp://`, `udp://` and `rtcp://` listeners, ignored elsewhere. On `tcp://` and `udp://`, a comma-separated list `a:22,b:22` gives several targets, picked by `strategy=`. A port range `host:lo-hi` of the same size as the listen range maps port by port. |
| `?param=value` | See [Parameters](#parameters). Unknown parameters, parameters given twice, and parameters that would have no effect where they are given are an error. Values are not URL-decoded and cannot contain `&` or `@`. |

Examples:

| Node | Meaning |
|---|---|
| `:8080` | HTTP + SOCKS5 auto-detected on `0.0.0.0:8080`, credentials from `GHOST_AUTH` |
| `http://alice:correct-horse-battery@127.0.0.1:8080` | HTTP proxy on localhost with inline credentials |
| `socks5://[::]:1080` | SOCKS5 on all IPv6 interfaces |
| `tcp://:2222/10.0.0.5:22` | Forward port 2222 to `10.0.0.5:22` |
| `tcp://:2222/a:22,b:22?strategy=fifo` | Forward to `a:22`, or to `b:22` while `a` is down |
| `tcp://:8000-8009/10.0.0.5:9000-9009` | Forward ports 8000…8009 to 9000…9009 |
| `udp://:5353/1.1.1.1:53` | Forward UDP port 5353 to `1.1.1.1:53` |
| `rtcp://:8022/127.0.0.1:22` | (with `-F socks5://…`) Port 8022 on the last hop reaches local port 22 |
| `https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem` | HTTP proxy over TLS 1.3 |
| `https://alice:pw@vps.example.com:8443?caFile=/tls/cert.pem` | (`-F`) TLS hop to a server with a self-signed certificate |
| `mwss://:443?certFile=…&keyFile=…&path=/api` | HTTP + SOCKS5 over multiplexed WebSocket over TLS on `/api` |
| `socks5+wss://alice:pw@cdn.example.com:443?path=/api` | (`-F`) SOCKS5 hop over WebSocket over TLS, for example behind a CDN or nginx |
| `http://:8080?authFile=/etc/ghost/users&bypass=private` | HTTP proxy for several users that cannot reach private networks |

## Parameters

| Parameter | Valid on | Meaning |
|---|---|---|
| `certFile=PEM`, `keyFile=PEM` | TLS listeners (required), TLS chain nodes (optional, together) | Listener: its certificate chain (leaf first) and private key. Chain node: a client certificate to present to the hop. |
| `caFile=PEM` | TLS listeners and chain nodes | Listener: require every client to present a certificate signed by one of these CAs (mutual TLS); others fail the handshake. Chain node: trust these CAs for the hop's certificate instead of the bundled public CAs. |
| `authFile=FILE` | proxy listeners | More users, one `user password` pair per line, separated by whitespace (gost's format). Lines starting with `#` are comments. Added to any inline `user:pass@`. The same rules apply as to every password. |
| `bypass=RULES` | proxy listeners | Destinations clients may not reach; with a leading `~`, the only destinations they may reach. See [Rules](#rules) and [Destination policy](#destination-policy). |
| `allowLocal=true` | proxy listeners | Let clients reach the proxy host itself. Off by default: see [Destination policy](#destination-policy). |
| `admission=RULES` | proxy and `tcp` listeners | Client addresses whose connections are closed at once, before any byte is read; with `~`, the only addresses allowed. Only address and network rules can match. |
| `limiter.in=SIZE`, `limiter.out=SIZE` | proxy and `tcp` listeners | Bandwidth of the whole listener, shared by all its connections: `in` is what clients send, `out` what they receive. |
| `limiter.conn.in=SIZE`, `limiter.conn.out=SIZE` | proxy and `tcp` listeners | The same per connection. Combines with the listener limit; the stricter one applies. |
| `climiter=N` | proxy and `tcp` listeners | At most `N` connections at once on this listener. Further clients are closed at once. |
| `udp=true` | `socks5` and `auto` listeners | Allow SOCKS5 UDP ASSOCIATE. Datagrams go directly to their destination, under the same [destination policy](#destination-policy). Cannot be combined with `-F`. |
| `bind=true` | `socks5` and `auto` listeners | Allow SOCKS5 BIND, which `rtcp://` clients use to open a port on this server. See [BIND](#bind-and-rtcp). |
| `path=/PATH` | `ws`, `wss`, `mws`, `mwss` listeners and chain nodes | The HTTP path of the WebSocket endpoint (default `/ws`, as in gost). A listener answers `404` on any other path. Also `ws.path`. |
| `host=NAME` | `ws` and `mws` chain nodes | The `Host` header of the WebSocket request (default: the node's `host:port`). The TLS server name stays the node's host. Also `ws.host`. |
| `ttl=DURATION` | `udp` listeners | A client's session ends after this long without a datagram either way (default `60s`). |
| `strategy=round\|random\|fifo` | chain nodes, `tcp` and `udp` listeners | Which node of the hop a connection uses. `round` (default, also `rr`): each in turn. `random` (`rand`). `fifo` (`ha`): the first available one, so the others are standbys. Unavailable nodes are skipped. If every node is unavailable, all are tried anyway. |
| `maxFails=N` | chain nodes, `tcp` and `udp` listeners | Failures in a row (default `1`) after which a node is unavailable. |
| `failTimeout=DURATION` | chain nodes, `tcp` and `udp` listeners | How long an unavailable node rests after its last failure before it is tried again (default `30s`). |
| `bypass=RULES` | chain nodes | Targets that go around this hop and every later one (gost's split routing): from the previous hop, or directly when it is the first hop. With `~`, only matching targets use the hop. Matched against the requested name or IP literal. |

`cert`, `key`, `ca` are accepted as aliases. `SIZE` is bytes per second: a number with an
optional unit `B`, `KB`, `MB`, `GB` (also `K`, `KiB`…), all powers of 1024. `DURATION` is a
number with `ms`, `s` (default), `m` or `h`. `allowLocal` takes `true`/`false` or `1`/`0`.

## Rules

`bypass=` and `admission=` take a comma-separated list. A leading `~` turns the list into a
whitelist. A value starting with `/`, `./` or `../` is a file with one rule (or comma-separated
rules) per line, and lines starting with `#` are comments.

| Rule | Matches |
|---|---|
| `203.0.113.7`, `2001:db8::1`, `[2001:db8::1]` | That address. IPv4-mapped IPv6 (`::ffff:203.0.113.7`) is the same address. |
| `10.0.0.0/8`, `2001:db8::/32` | That network |
| `private` | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7` |
| `example.com` | Exactly that name (case-insensitive, trailing dot ignored) |
| `*.example.com` | Its subdomains, not the name itself |
| `.example.com` | The name and its subdomains |

## Destination policy

On proxy listeners, every destination is checked before it is dialled:

1. **The proxy host itself is off limits**, unless the listener has `allowLocal=true`:
   loopback (`127.0.0.0/8`, `::1`), "this host" (`0.0.0.0/8`, `::`), link-local
   (`169.254.0.0/16`, `fe80::/10`) and the cloud metadata addresses `169.254.169.254`,
   `fd00:ec2::254` and `100.100.100.200`.
2. **`bypass=` rules** then refuse matching destinations (or, with `~`, everything else).

Without a chain, the name is resolved first and every resolved address is checked. Only allowed
addresses are dialled, so a name that resolves to a denied address (DNS rebinding) is refused too.
Through a chain, the last hop resolves names, so only the name or IP literal the client asked for
is checked. Rule 1 does not apply there: the chain's last hop is the host that would be reached,
and enforces its own policy.

A refused destination gets `403 Forbidden` (HTTP) or reply `0x02` (SOCKS5). It is not counted as a
failed login. `tcp://` listeners have no destination policy: the administrator chose the target.

## Listener schemes

| Scheme | Behaviour |
|---|---|
| `auto` (default) | Looks at the first byte from the client. `0x05` is handled as SOCKS5, anything else as HTTP. |
| `http` | HTTP proxy. |
| `socks5`, `socks` | SOCKS5 proxy. |
| `https`, `http+tls` | HTTP proxy over TLS 1.3 only, ALPN `http/1.1`. Needs `certFile` and `keyFile`. |
| `socks5+tls`, `socks+tls` | SOCKS5 over TLS 1.3 only. Needs `certFile` and `keyFile`. |
| `tcp` | Connects every incoming connection to the target (through the chain, if any). With several targets, a target that cannot be reached is marked failed and the next one is tried. No authentication; the `user:pass@` part is ignored. |
| `udp` | Relays datagrams to the target. Each client address gets its own socket to the target, and its session ends after `ttl` without traffic. Directly only: `-F` is an error. No authentication. |
| `rtcp` | Remote port forwarding. Asks the last `-F` hop, which must be `socks5` with `bind=true`, to listen on `host:port`. Each connection there comes back through the chain and is connected to the target. `host` must be an IP address (`:8022` means `0.0.0.0:8022`). Keeps 4 waiting BIND requests open and reconnects with backoff (1 s to 30 s) when the chain fails. |

Every proxy scheme (`auto`, `http`, `socks5`) also runs over each [transport](#transports):
`socks5+ws://`, `http+mwss://`, and so on. A bare `ws://`, `wss://`, `mws://` or `mwss://`
listener is `auto`.

TLS schemes need the `tls` cargo feature, which is on by default. A binary built with
`--no-default-features` exits with code `2` and `built without TLS support` if a node uses one.

## Chain schemes

| Scheme | How a hop is opened |
|---|---|
| `http` | `CONNECT next-hop HTTP/1.1`, with `Proxy-Authorization: Basic …` when credentials are set. Any status other than `200` fails the connection. |
| `socks5`, `socks` | SOCKS5 CONNECT, with username/password auth (RFC 1929) when credentials are set, otherwise no auth. |
| `https`, `http+tls`, `socks5+tls` | TLS 1.3 or 1.2 handshake with the hop first, then the same as above. The certificate must match the host name in the node and chain to `caFile` or, without it, to the bundled Mozilla root CAs. There is no option to skip verification. |

A bare `ws://`, `wss://`, `mws://` or `mwss://` chain node, and one with no scheme at all, speaks
`http`, as in gost. `socks5+ws://` and the like speak SOCKS5 over that transport.

Hostnames are passed to the hop unresolved, so the last hop does the DNS lookup for the
destination.

## Transports

What carries the proxy protocol between a client and a listener, or between hops. They interoperate
with gost's transports of the same name.

| Transport | On the wire |
|---|---|
| (none) | TCP |
| `tls` | TLS 1.3 (listeners) or 1.3/1.2 (chain nodes) over TCP |
| `ws` | An HTTP/1.1 `Upgrade: websocket` request on `path=` (default `/ws`), then the byte stream in binary WebSocket messages (RFC 6455). The client masks its frames, as the RFC requires. No extensions (compression) |
| `wss` | `ws` over TLS. Listeners offer ALPN `http/1.1` |
| `mws`, `mwss` | `ws` / `wss` carrying smux protocol version 1, gost's default multiplexer. Each proxy connection is a stream, so many tunnels share one TCP connection and one TLS handshake |

WebSocket makes the proxy look like an ordinary web application, so it passes through HTTP reverse
proxies, CDNs and firewalls that allow only web traffic. Put nginx or a CDN in front of a `ws://`
listener and terminate TLS there, or use `wss://` end to end.

Multiplexing details:

- A chain node keeps one session for all connections through it. A new session is opened when
  the old one fails, so failover still works.
- Each stream on a listener is a separate client for authentication, the handshake timeout,
  per-IP handshake limits and metrics. A session holds at most 1024 streams. Every stream also
  counts toward the global 4096-connection limit. `climiter=` counts TCP connections, not streams.
- A NOP frame is sent every 10 s. A session that hears nothing for 30 s is closed.
- smux v1 has no per-stream flow control. If one stream's receiver stops reading, the whole
  session waits for it, as with gost.

### Failover

When a connection through the chain fails, the node to blame is marked failed and the connection
is retried, up to 3 attempts while some hop has another node to offer:

| What failed | Blamed on |
|---|---|
| TCP connect or TLS handshake to a node | that node |
| A node rejected the credentials (`407`, SOCKS5 auth failure) or broke the protocol | that node |
| A node could not reach the next hop's node | the next node |
| The last node could not reach the target, or refused it by policy (`403`, SOCKS5 `0x02`) | nobody: not retried, and a refusal is passed on to the client as `403` / `0x02` |

A success resets a node's failure count.

## Protocol behaviour

### HTTP listener

| Request | Response |
|---|---|
| Missing or wrong credentials (`Basic` scheme, case-insensitive) | `407 Proxy Authentication Required`, `Proxy-Authenticate: Basic realm="ghost-proxy"` |
| `CONNECT host:port` | `200 Connection established`, then raw tunnel |
| `GET http://host[:port]/path` (any method) | Forwarded to `host:port` (default port 80) as `GET /path`. Removes `Proxy-Authorization`, `Proxy-Connection`, `Connection` and `Keep-Alive`, and adds `Connection: close`. |
| Anything else (e.g. `https://` absolute URI, origin-form request) | `400 Bad Request` |
| A head line containing a control character other than tab (bare CR, NUL…) or starting with whitespace (obs-fold) | `400 Bad Request`. Blocks request smuggling |
| Destination refused by the [destination policy](#destination-policy) | `403 Forbidden` |
| Destination or chain unreachable | `502 Bad Gateway` |

Each plain-HTTP client connection carries one request. `CONNECT` tunnels have no such limit.

### SOCKS5 listener

| Situation | Reply |
|---|---|
| Client does not offer method `0x02` (username/password) | method `0xFF` (no acceptable method), connection closed |
| Wrong username or password | auth status `0x01`, connection closed |
| `CONNECT` succeeds | reply `0x00` |
| Destination refused by the [destination policy](#destination-policy) | reply `0x02` (not allowed by ruleset) |
| Destination or chain unreachable | reply `0x05` (connection refused) |
| `BIND` or `UDP ASSOCIATE` without `bind=true` / `udp=true` | reply `0x02` |
| `UDP ASSOCIATE` | reply `0x00` with the relay's address (the IP the client connected to, a random port) |
| `BIND` with a name instead of an IP, or a port that cannot be bound | reply `0x01` (general failure) |
| Any other command | reply `0x07` (command not supported) |

Address types IPv4, IPv6 and domain name are all accepted. The bound address in `CONNECT` replies
is always `0.0.0.0:0`.

**UDP ASSOCIATE** (RFC 1928). The association lasts as long as the TCP connection. The relay
takes datagrams only from the client's IP, and only from the port given in the request if it is
not `0`. Replies are passed back only from addresses the client sent to. Fragmented datagrams
(`FRAG` ≠ 0) are dropped. `limiter.*` does not apply to UDP.

### BIND and rtcp

`BIND` follows RFC 1928: the first reply gives the bound address, and the second reply comes when a
connection arrives and gives the peer's address. Then the connection is relayed. Several BIND
requests from the same user for the same address share one listening port, so an `rtcp://`
client can keep several waiting. The port stays open for 10 s after the last waiter leaves, so a
reconnecting client does not lose connections. Another user cannot bind a port that is in use.
The bound port has no authentication: anyone who reaches it reaches the `rtcp://` client's target.

## Limits and timeouts

| Setting | Value |
|---|---|
| Handshake timeout (reading the request, auth, connecting through the chain) | 30 s |
| Connect timeout for each TCP connection | 10 s |
| Maximum HTTP request or response head | 16 KiB |
| Idle timeout after the tunnel is established | none; TCP keepalive (60 s idle, then 3 probes 10 s apart) closes connections whose peer has vanished. On Linux, `TCP_USER_TIMEOUT` of 90 s also closes connections whose peer stops acknowledging data |
| Connection limit | 4096 concurrent, shared by all listeners; extra clients wait in the kernel accept queue. `climiter=` adds a limit per listener |
| Handshakes per client | 128 in progress per IP (IPv6: per /64); further connections are closed at once. Finished tunnels do not count |
| Tunnel copy buffer | 64 KiB per direction per connection |
| Brute-force lockout | 5 wrong credential attempts from one IP (IPv6: one /64) bans it for 60 s after the last attempt; banned connections are closed without a reply. A request with no credentials does not count |

These values are constants in `src/main.rs`. Change them there and rebuild. Bandwidth and
per-listener connection limits are [parameters](#parameters).

## Metrics

`-metrics [host]:port` serves Prometheus text format at `/metrics` (any other path: `404`). It has
no authentication: bind it to `127.0.0.1` or a private network.

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `ghost_build_info` | gauge | `version` | Always 1 |
| `ghost_listener_connections_total` | counter | `listener` | Tunnels set up |
| `ghost_listener_connections_active` | gauge | `listener` | Tunnels open now |
| `ghost_listener_handshake_errors_total` | counter | `listener` | Handshakes that failed, including the two below and timeouts |
| `ghost_listener_auth_failures_total` | counter | `listener` | Wrong credentials |
| `ghost_listener_denied_total` | counter | `listener` | Destinations refused by policy |
| `ghost_listener_dropped_total` | counter | `listener` | Connections closed before the handshake: `admission=`, lockout, `climiter=` or the per-client handshake limit |
| `ghost_listener_received_bytes_total` | counter | `listener` | Bytes from clients through tunnels, counted as they flow |
| `ghost_listener_sent_bytes_total` | counter | `listener` | Bytes to clients through tunnels |
| `ghost_chain_node_up` | gauge | `hop`, `node` | 1 if the node is available, 0 while it rests after failures |
| `ghost_chain_node_connections_total` | counter | `hop`, `node` | Connections set up through the node |
| `ghost_chain_node_failures_total` | counter | `hop`, `node` | Failures blamed on the node |

`listener` and `node` look like `http://0.0.0.0:8080`; `hop` counts from 1.

## Logging

Everything is written to **stderr**. There are no log levels.

| Line | Meaning |
|---|---|
| `listening <scheme>://<addr>` | A listener started. `<addr>` is the bound address, so port `0` shows the port the OS assigned. |
| `metrics http://<addr>/metrics` | The metrics endpoint started. |
| `<client> [<user>] -> <scheme>://<listen-addr> -> <target>` | A connection was set up and data is flowing. `<user>` is the user who logged in (absent on `tcp://`). `auto` listeners log `auto://`. |
| `<client>: <error>` | The handshake failed, e.g. `http: proxy authentication failed`, `dial 10.0.0.9:80: timed out`, `127.0.0.1:22: destination not allowed`. |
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
| Transports | HTTP/2, gRPC, QUIC, KCP, SSH, obfs, PHT, ICMP, yamux and smux v2, WebSocket compression and custom `header=` |
| Proxy protocols | relay, Shadowsocks, SNI, SOCKS4/4a, HTTP/3, DNS proxy |
| Forwarding | `rudp` (reverse UDP), UDP through a `-F` chain (gost's UDP-over-TCP), gost's multiplexed BIND extension |
| Networking | TUN/TAP, transparent proxy (redirect/tproxy), multiplexing |
| Operations | YAML/JSON config files, web API, hot reload, log levels |
| Routing | `hash` strategy, health probes, chain groups, hosts mapping, custom DNS resolvers, request-rate limits, per-IP limits |
| Auth | Plugins, reloading users without a restart |
