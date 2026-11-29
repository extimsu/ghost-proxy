# Schemes

A scheme is a base protocol, optionally joined with a transport by `+`: `socks5+wss`. Scheme names
are case-insensitive.

## Listener schemes

| Scheme | Aliases | What the listener does |
|---|---|---|
| `auto` | none given | HTTP and SOCKS5 on one port. Reads the first byte: `0x05` is SOCKS5, anything else HTTP. |
| `http` | | HTTP proxy: `CONNECT` and plain requests with an absolute `http://` URI. |
| `socks5` | `socks` | SOCKS5 proxy: `CONNECT`; `UDP ASSOCIATE` with `udp=true`; `BIND` with `bind=true`. |
| `https` | `http+tls` | HTTP proxy over TLS 1.3. |
| `socks5+tls` | `socks+tls` | SOCKS5 over TLS 1.3. |
| `ws`, `wss`, `mws`, `mwss` | `auto+ws` … | `auto` over a WebSocket transport. |
| `http+ws`, `socks5+wss`, … | | That protocol over that WebSocket transport. |
| `tcp` | | TCP port forwarding to the `/target`, through the chain if there is one. No authentication; `user:pass@` is ignored. With several targets, an unreachable one is marked failed and the next is tried. |
| `udp` | | UDP port forwarding to the `/target`. Each client address gets its own socket to the target until `ttl` passes without traffic. Direct only: `-F` is an error. No authentication. |
| `rtcp` | | Remote TCP forwarding. Asks the last `-F` hop, which must be `socks5` with `bind=true`, to listen on `host:port`. Each connection there comes back through the chain and is connected to the `/target` from this host. Requires exactly one target. Keeps 4 BIND requests waiting, and reconnects with a backoff from 1 s doubling to 30 s when the chain fails. |

Not valid as listeners: `auto+tls` (`auto mode cannot use TLS: use https://, socks5+tls:// or wss://`),
`tls` alone, `tcp+tls`, `tcp+ws` and other forward schemes with a transport.

A TLS scheme needs certificates (`certFile=`, `keyFile=`) and a binary built with the `tls` cargo
feature, which is on by default.

### What every proxy listener does

These apply to `auto`, `http` and `socks5` over every transport:

- **Credentials are required.** See [Command line](cli.md#environment).
- **Destination policy.** Local addresses are refused unless `allowLocal=true`, and `bypass=`
  applies. See [Rules](rules.md#destination-policy).
- **Health checks are ignored.** A TCP connection that is closed before it sends a single byte
  (kubelet `tcpSocket` probes, load balancer health checks, port scanners that only connect) is
  closed without a log line and is not counted in any metric. Every proxy protocol has the client
  speak first, so nothing is lost. This is checked before TLS and WebSocket. `tcp://` listeners do
  not do this: a protocol forwarded with `tcp://` may have the server speak first, so every
  connection is forwarded, logged and counted.

### Display names

Log lines and metric labels show a listener as `<name>://<address>`, where the name is normalised:

| Given | Shown |
|---|---|
| none, `auto` | `auto` |
| `socks`, `socks5` | `socks5` |
| `https`, `http+tls` | `https` |
| `socks+tls` | `socks5+tls` |
| `ws`, `auto+ws` (and `wss`, `mws`, `mwss`) | `ws` (and `wss`, `mws`, `mwss`) |
| `http+wss` | `http+wss` |

The address is the bound address: `:8080` is shown as `0.0.0.0:8080`, and port `0` as the port the
OS assigned.

## Chain schemes

| Scheme | How a hop is opened |
|---|---|
| `http` (and no scheme) | `CONNECT next HTTP/1.1` with a `Host` header, and `Proxy-Authorization: Basic …` when the node has credentials. Only `200` opens the tunnel. |
| `socks5`, `socks` | SOCKS5 `CONNECT`, with username/password (RFC 1929) when the node has credentials, otherwise "no authentication". |
| `https`, `http+tls`, `socks5+tls` | A TLS handshake first (TLS 1.3 or 1.2), then the same as above. |
| `ws`, `wss`, `mws`, `mwss` | `http` over that transport, as in gost. |
| `socks5+ws`, `http+mwss`, … | That protocol over that transport. |

`next` is the next hop's node address, or the destination for the last hop. Host names are passed
on unresolved, so the last hop does the DNS lookup for the destination.

A TLS chain node verifies the hop's certificate against `caFile=` or, without it, the bundled
Mozilla root CAs, and checks that it matches the node's host (a name, or an IP address in the
certificate's subject alternative names). There is no option to skip verification.

Not valid as chain nodes: `tcp`, `udp`, `rtcp`, `tls` alone (`unsupported chain scheme …`).
`auto` on a chain node, with or without a transport, means `http`. A chain node takes no port
range and no `/target`.

## Transports

What carries the proxy protocol between a client and a listener, or between hops. They
interoperate with gost's transports of the same name.

| Transport | On the wire |
|---|---|
| (none) | TCP |
| `tls` | TLS over TCP. Listeners: TLS 1.3 only. Chain nodes: TLS 1.3 or 1.2. |
| `ws` | An HTTP/1.1 `GET` with `Upgrade: websocket` on `path=` (default `/ws`), then the byte stream in binary WebSocket messages (RFC 6455). No extensions. |
| `wss` | `ws` over TLS. |
| `mws` | `ws` carrying smux protocol version 1, gost's default multiplexer: each proxy connection is one stream, so many tunnels share one TCP connection. |
| `mwss` | `mws` over TLS: many tunnels share one TCP connection and one TLS handshake. |

TLS ALPN: listeners and chain nodes offer `http/1.1` when the base is `http` or the transport is a
WebSocket one, so that HTTP-aware front ends (CDNs, reverse proxies) accept the connection.
`socks5+tls` offers no ALPN.

Wire details are in [Protocols](protocols.md#websocket).

### Multiplexing (mws, mwss)

- **Chain side.** The first hop keeps one session per node, shared by every connection through
  it. When the session fails, the next connection opens a new one, so failover still works. An
  `mws` node that is not the first hop gets a new session per connection (it runs inside a tunnel
  through the earlier hops).
- **Listener side.** Each stream is a separate client: it gets its own credential check, handshake
  timeout and destination policy, takes one of the 128 per-IP handshake slots while it shakes
  hands, counts toward the global 4096-connection limit, and appears in the log and in the metrics
  like a TCP connection. A stream that would exceed a limit is closed and counted in
  `ghost_listener_dropped_total`. `climiter=` counts TCP connections, not streams.
- A session holds at most 1024 streams.
- A `NOP` frame is sent every 10 s; a session that receives nothing for 30 s is closed.
- smux v1 has no per-stream flow control. If the receiver of one stream stops reading, every
  stream of that session waits, as in gost.

## Failover

When a connection through the chain fails, the node to blame is marked failed (see
[`maxFails`](parameters.md#maxfails)) and the connection is tried again with a new pick, up to
`min(3, nodes in the largest hop)` attempts in total.

| What failed | Blamed on | Retried |
|---|---|---|
| TCP connect, TLS handshake or WebSocket upgrade to a node | that node | yes |
| The node rejected the credentials (`407`, SOCKS5 auth failure) or broke the protocol | that node | yes |
| A node answered but could not reach the next hop's node (any HTTP status other than `200`, `403`, `407`; SOCKS5 reply other than `0x00`, `0x02`) | the next node | yes |
| The last node could not reach the destination | nobody | no; the client gets `502` / `0x05` |
| A node refused the destination by policy (`403`, SOCKS5 `0x02`) | nobody | no; the refusal is passed on as `403` / `0x02` |

A success resets the failure count of every node it used. `tcp://` forwards with several targets
work the same way for the targets: an unreachable target is marked failed and the next is tried,
up to `min(3, targets)` attempts; a refusal by the chain's policy is not retried.

## Parameters by scheme

| Scheme | Parameters |
|---|---|
| `auto`, `socks5` (any transport) | `authFile`, `bypass`, `allowLocal`, `admission`, `limiter.*`, `climiter`, `udp`, `bind`; `path` with a WebSocket transport; `certFile`, `keyFile`, `caFile` with TLS |
| `http` (any transport) | the same without `udp` and `bind` |
| `tcp` | `admission`, `limiter.*`, `climiter`, `strategy`, `maxFails`, `failTimeout` |
| `udp` | `admission`, `ttl`, `strategy`, `maxFails`, `failTimeout` |
| `rtcp` | none |
| chain nodes | `bypass`, `strategy`, `maxFails`, `failTimeout`; `path`, `host` with a WebSocket transport; `certFile`, `keyFile`, `caFile` with TLS |

Details of each: [Parameters](parameters.md).
