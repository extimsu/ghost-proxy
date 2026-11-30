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
| `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp` | `auto+ws` … | `auto` over that transport. |
| `http+ws`, `socks5+wss`, `socks5+h2`, `http+quic`, … | | That protocol over that transport. |
| `tcp` | | TCP port forwarding to the `/target`, through the chain if there is one. No authentication; `user:pass@` is ignored. With several targets, an unreachable one is marked failed and the next is tried. |
| `udp` | | UDP port forwarding to the `/target`. Each client address gets its own session until `ttl` passes without traffic: a socket of its own to the target, or, with `-F`, a UDP tunnel through the chain, whose last hop must be `socks5` with `udp=true` (see [Protocols](protocols.md#udp-tunnel)). No authentication. |
| `rtcp` | | Remote TCP forwarding. Asks the last `-F` hop, which must be `socks5` with `bind=true`, to listen on `host:port`. Each connection there comes back through the chain and is connected to the `/target` from this host. Requires exactly one target. Keeps 4 BIND requests waiting, and reconnects with a backoff from 1 s doubling to 30 s when the chain fails. |
| `sshd` | | An SSH server for port forwarding, as gost's `sshd` and OpenSSH's `ssh -L` / `ssh -W`. Each `direct-tcpip` channel is a proxy connection to the host and port the client names, through the chain if there is one. Needs `privateKeyFile=` (its host key). Logins: `user:pass@`, `authFile=`, `GHOST_AUTH`, or public keys in `authorizedKeys=` (then a password is optional). Shells, commands, subsystems and remote forwarding (`ssh -R`) are refused. TCP only: no TLS or other transport. Needs the `ssh` cargo feature. |

Not valid as listeners: `auto+tls` (`auto mode cannot use TLS: use https://, socks5+tls:// or wss://`),
`tls` alone, `tcp+tls`, `tcp+ws` and other forward schemes with a transport, and `sshd` with a
transport (`sshd:// runs on TCP: no TLS or other transport`).

A TLS scheme (including `h2` and `quic`) needs certificates (`certFile=`, `keyFile=`) and a binary
built with the `tls` cargo feature. Each transport and scheme beyond TCP, TLS and WebSocket has a
cargo feature of its own; see [Cargo features](#cargo-features).

### What every proxy listener does

These apply to `auto`, `http` and `socks5` over every transport, and to `sshd` (each of its
channels is a proxy connection):

- **Credentials are required.** See [Command line](cli.md#environment).
- **Destination policy.** Local addresses are refused unless `allowLocal=true`, and `bypass=`
  applies. See [Rules](rules.md#destination-policy).
- **Health checks are ignored.** A TCP connection that is closed before it sends a single byte
  (kubelet `tcpSocket` probes, load balancer health checks, port scanners that only connect) is
  closed without a log line and is not counted in any metric. Every proxy protocol has the client
  speak first, so nothing is lost. This is checked before TLS and WebSocket. `quic` and `kcp`
  listeners run on UDP and have no such connections. `sshd://` and `tcp://` listeners do not do this: in SSH, and in a protocol forwarded with `tcp://`, the server may speak first, so every
  connection is forwarded, logged and counted.

### Display names

Log lines and metric labels show a listener as `<name>://<address>`, where the name is normalised:

| Given | Shown |
|---|---|
| none, `auto` | `auto` |
| `socks`, `socks5` | `socks5` |
| `https`, `http+tls` | `https` |
| `socks+tls` | `socks5+tls` |
| `ws`, `auto+ws` (and `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp`) | `ws` (and `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp`) |
| `http+wss`, `socks5+quic` | `http+wss`, `socks5+quic` |
| `sshd` | `sshd` |

The address is the bound address: `:8080` is shown as `0.0.0.0:8080`, and port `0` as the port the
OS assigned.

## Chain schemes

| Scheme | How a hop is opened |
|---|---|
| `http` (and no scheme) | `CONNECT next HTTP/1.1` with a `Host` header, and `Proxy-Authorization: Basic …` when the node has credentials. Only `200` opens the tunnel. |
| `socks5`, `socks` | SOCKS5 `CONNECT`, with username/password (RFC 1929) when the node has credentials, otherwise "no authentication". |
| `https`, `http+tls`, `socks5+tls` | A TLS handshake first (TLS 1.3 or 1.2), then the same as above. |
| `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp` | `http` over that transport, as in gost. |
| `socks5+ws`, `http+mwss`, `socks5+h2`, … | That protocol over that transport. |
| `sshd` | An SSH login (`user@`, with a password from the URL or a key from `privateKeyFile=`), then a `direct-tcpip` channel to `next`. Any SSH server that allows TCP forwarding works: OpenSSH, gost's `sshd`, a Ghost-Proxy `sshd://` listener. The server's host key is checked (see [`hostKey`](parameters.md#hostkey-hostkeyfile-insecureskiphostkeyverify)). TCP only: no TLS or other transport. |

`next` is the next hop's node address, or the destination for the last hop. Host names are passed
on unresolved, so the last hop does the DNS lookup for the destination.

A TLS chain node verifies the hop's certificate against `caFile=` or, without it, the bundled
Mozilla root CAs, and checks that it matches the node's host (a name, or an IP address in the
certificate's subject alternative names). There is no option to skip verification. This applies to
`h2` and `quic` nodes too.

Not valid as chain nodes: `tcp`, `udp`, `rtcp`, `tls` alone (`unsupported chain scheme …`).
`auto` on a chain node, with or without a transport, means `http`. A chain node takes no port
range and no `/target`. A `quic` or `kcp` node must be in the first hop: it needs UDP to its
node, which the TCP tunnel through earlier hops cannot carry
(`a quic or kcp chain node must be in the first hop`).

An `sshd` node in the first hop keeps one SSH connection per node, shared by every tunnel through
it, and logs in again when it breaks. An `sshd` node further down the chain logs in once per
tunnel, through the earlier hops.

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
| `h2` | HTTP/2 over TLS (ALPN `h2`), as gost's `h2`. One HTTP/2 connection per chain node; each tunnel is one stream: a `CONNECT` request, or a `GET` of `path=` when `path=` is set. A `200` answer opens it. |
| `h2c` | `h2` without TLS: HTTP/2 with prior knowledge on plain TCP, as gost's `h2c`. |
| `quic` | QUIC version 1 over UDP, as gost's `quic`: TLS 1.3 inside, ALPN `h3` and `quic/v1`. One QUIC connection per chain node; each tunnel is one bidirectional stream. Keepalive every 10 s; a connection silent for 90 s ends. First hop only. |
| `kcp` | KCP over UDP, framed as kcp-go frames it (gost's `kcp`): packets encrypted with AES-CFB under a key derived from `kcp.key=` (PBKDF2-SHA1, salt `kcp-go`, 4096 rounds), a snappy-compressed byte stream on top, and smux v1 inside it. One KCP session per chain node; each tunnel is one smux stream. First hop only. See [`kcp.*`](parameters.md#kcp). |

TLS ALPN: listeners and chain nodes offer `http/1.1` when the base is `http` or the transport is a
WebSocket one, so that HTTP-aware front ends (CDNs, reverse proxies) accept the connection.
`h2` offers `h2`, `quic` offers `h3` and `quic/v1`. `socks5+tls` offers no ALPN.

`h2`, `h2c` and `quic` hops work like `mws` on both sides (see below): one connection per
first-hop node, shared by its tunnels, and each stream a client of its own on the listener. An
`h2` or `h2c` node further down the chain gets a new connection per tunnel. `kcp` works the same
way, with a KCP session in place of the connection.

Wire details are in [Protocols](protocols.md#websocket).

### Multiplexing (mws, mwss, h2, h2c, quic, kcp)

- **Chain side.** The first hop keeps one session per node, shared by every connection through
  it. When the session fails, the next connection opens a new one, so failover still works. An
  `mws` node that is not the first hop gets a new session per connection (it runs inside a tunnel
  through the earlier hops).
- **Listener side.** Each stream is a separate client: it gets its own credential check, handshake
  timeout and destination policy, takes one of the 128 per-IP handshake slots while it shakes
  hands, counts toward the global 4096-connection limit, and appears in the log and in the metrics
  like a TCP connection. A stream that would exceed a limit is closed and counted in
  `ghost_listener_dropped_total`. `climiter=` counts connections (TCP, QUIC, or KCP sessions),
  not streams.
- A session, HTTP/2 connection or QUIC connection holds at most 1024 streams.
- smux (`mws`, `mwss`, `kcp`): a `NOP` frame is sent every 10 s; a session that receives nothing
  for 30 s is closed. A KCP session that receives no packet for 60 s ends.
- smux v1 has no per-stream flow control. If the receiver of one stream stops reading, every
  stream of that session waits, as in gost. HTTP/2 and QUIC have flow control per stream, so one
  slow stream does not hold up the others.

## Failover

When a connection through the chain fails, the node to blame is marked failed (see
[`maxFails`](parameters.md#maxfails)) and the connection is tried again with a new pick, up to
`min(3, nodes in the largest hop)` attempts in total.

| What failed | Blamed on | Retried |
|---|---|---|
| TCP connect, TLS handshake, WebSocket upgrade, HTTP/2, QUIC, KCP or SSH setup to a node | that node | yes |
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
| `auto`, `socks5` (any transport) | `authFile`, `bypass`, `allowLocal`, `admission`, `limiter.*`, `climiter`, `udp`, `bind`; `path` with a WebSocket or HTTP/2 transport; `kcp.*` with `kcp`; `certFile`, `keyFile`, `caFile` with TLS (including `h2`, `quic`) |
| `http` (any transport) | the same without `udp` and `bind` |
| `tcp` | `admission`, `limiter.*`, `climiter`, `strategy`, `maxFails`, `failTimeout` |
| `udp` | `admission`, `ttl`, `strategy`, `maxFails`, `failTimeout` |
| `rtcp` | none |
| `sshd` | `privateKeyFile` (required), `passphrase`, `authorizedKeys`, `authFile`, `bypass`, `allowLocal`, `admission`, `limiter.*`, `climiter` |
| chain nodes | `bypass`, `strategy`, `maxFails`, `failTimeout`; `path`, `host` with a WebSocket or HTTP/2 transport; `kcp.*` with `kcp`; `certFile`, `keyFile`, `caFile` with TLS |
| `sshd` chain nodes | `bypass`, `strategy`, `maxFails`, `failTimeout`, `privateKeyFile`, `passphrase`, `hostKey`, `hostKeyFile`, `insecureSkipHostKeyVerify` |

Details of each: [Parameters](parameters.md).

## Cargo features

Every feature is on by default. `cargo build --no-default-features` builds a much smaller binary
(about 1.2 MB as a static Linux binary, against about 6 MB with every feature) with HTTP, SOCKS5,
the forwards and the plain WebSocket transports (`ws`, `mws`) only; add back what you need with
`--features tls,h2`, for example.

| Feature | Adds | Without it |
|---|---|---|
| `tls` | `https`, `+tls`, `wss`, `mwss`, TLS chain nodes | `this binary was built without TLS support (cargo feature "tls")` |
| `h2` | `h2`, `h2c` | `unknown transport "h2" in "…"` |
| `quic` | `quic` (needs `tls`) | `unknown transport "quic" in "…"` |
| `kcp` | `kcp` | `unknown transport "kcp" in "…"` |
| `ssh` | `sshd` listeners and chain nodes | `built without SSH (cargo feature "ssh")` |
| `yaml` | `-C` config files | `this build has no config file support (built without the yaml feature)` |
