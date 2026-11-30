# WebSocket and multiplexing

The `ws`, `wss`, `mws` and `mwss` transports carry a proxy protocol inside a WebSocket
connection, optionally with many tunnels sharing one connection. This page explains what they are
for, how they work, and what they cost. For setup see the
[transports how-to](../how-to/transports.md); for the frame formats see the
[protocols reference](../reference/protocols.md).

## Why put a proxy inside WebSocket

A plain SOCKS5 or HTTP proxy connection is easy to recognise and easy to block: it goes to an
unusual port, and its first bytes say what it is. Even TLS on its own (`socks5+tls`) is a TLS
connection to a port that serves no web site.

A WebSocket connection, on the other hand, starts as an ordinary HTTPS request to an ordinary web
server, and then carries opaque binary data in both directions. Web chat, live dashboards and
games do exactly that all day. That buys three things:

- **It passes where web traffic passes.** Corporate firewalls and hotel networks that allow only
  ports 80 and 443 let it through.
- **It can sit behind ordinary web infrastructure.** nginx, Caddy, a Kubernetes ingress
  controller or a CDN can terminate TLS and forward the WebSocket to Ghost-Proxy, on a path of
  your choosing, next to a real web site on the same domain.
- **It looks like a web site to a passive observer.** Someone watching the network sees TLS to a
  web server. (Someone who probes the server actively can still tell it apart from a real site;
  see the [security model](security-model.md#being-recognised-as-a-proxy).)

The cost is a little overhead per frame and one extra round trip to set up each connection.

## How ws and wss work

`socks5+wss://` stacks three layers: TCP, then TLS, then WebSocket, and inside that the SOCKS5
conversation exactly as it would be on a bare TCP connection. `ws` is the same without TLS.

The handshake is a normal HTTP/1.1 upgrade:

```
client                                          server
GET /ws HTTP/1.1                         ──▶
Host: proxy.example.com
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Key: <16 random bytes, Base64>
Sec-WebSocket-Version: 13
                                         ◀──    HTTP/1.1 101 Switching Protocols
                                                Upgrade: websocket
                                                Connection: Upgrade
                                                Sec-WebSocket-Accept: <SHA-1 of key + GUID, Base64>
```

After that, both sides send *binary frames*. Each `write` of the stream becomes one frame of up to
64 KiB; the reader joins frames back into a byte stream, so frame boundaries mean nothing to the
protocol inside.

A Ghost-Proxy listener checks the request strictly: the method must be `GET` and the path must be
exactly the listener's `path=` (by default `/ws`; a query string is ignored), or the answer is
`404 Not Found`. The `Upgrade`, `Connection` and `Sec-WebSocket-Version: 13` headers must be
there, or the answer is `400 Bad Request`. Either way the connection is closed and the attempt
logged.

The rest follows RFC 6455, with a deliberately small feature set:

- **Masking.** The client masks every frame it sends and the server never does, as the RFC
  requires. Each side checks that the other one follows the rule, and drops the connection if not.
- **Control frames.** A ping is answered with a pong, and a close with a close, after which the
  stream ends. Control frames must be complete (not fragmented) and at most 125 bytes, as the RFC
  says. Ghost-Proxy does not send pings of its own; TCP keepalive notices dead peers.
- **No extensions.** Compression (`permessage-deflate`) and other extensions are never offered,
  and a frame that uses them is an error. Compressing encrypted data gains nothing, and
  compression in a protocol that carries secrets has a history of attacks.

On a TLS transport that carries HTTP or WebSocket, both sides offer `http/1.1` in the TLS
handshake (ALPN), as a browser would. Some CDNs and load balancers need it to route the
connection.

The `host=` parameter of a chain node sets the `Host` header, for servers and CDNs that route by
it. It does not change the name used for TLS (SNI and certificate check), which comes from the
address in the URL.

## Why the WebSocket code is written by hand

WebSocket libraries handle the whole protocol: text messages, fragmentation, extensions,
compression, browser quirks. A proxy transport needs a small part of it: binary frames in both
directions, ping, pong and close. That part is a few hundred lines, and the only cryptography in
it is the SHA-1 hash in the handshake, which proves nothing about security (it only shows that
the server understood the request), so a short, tested implementation is enough. Writing it
kept the core of Ghost-Proxy at four dependencies. See
[why so few dependencies](architecture.md#why-so-few-dependencies).

It is tested against go-gost in both directions, for every WebSocket transport, including large
transfers.

## Multiplexing: mws and mwss

With `ws`, every tunnel is its own TCP connection, with its own TLS and WebSocket handshakes.
For a browser that opens dozens of connections to load one page, those handshakes add up, and so
does the number of connections a network observer sees.

`mws` and `mwss` put **smux** on top of the WebSocket: a small multiplexing protocol that carries
many independent *streams* over one connection. Each tunnel is a stream. Opening one costs a single
frame, with no round trip, so a new tunnel through an established session starts immediately.

### The protocol

smux (from `xtaci/smux`, which go-gost uses) sends frames with an 8-byte header:

```
version (1) | command (1) | length (2, little-endian) | stream id (4, little-endian) | payload
```

There are four commands: `SYN` opens a stream, `PSH` carries data, `FIN` closes a stream, and
`NOP` does nothing (it is the keepalive). The client numbers its streams with odd ids, starting at
1. A frame carries at most 32 KiB of payload.

Ghost-Proxy speaks version 1 of the protocol, which is what gost's `mws` uses by default.

### Keepalive

Both sides send a `NOP` every 10 seconds. A session that receives nothing for 30 seconds is
closed, with all its streams. This matters more than for a plain connection: a reverse proxy or
CDN in the middle can keep its two TCP connections alive while the far end has long gone, and
TCP keepalive would never notice.

### Head-of-line blocking

smux version 1 has no flow control per stream. Each stream has a queue of 32 frames on the
receiving side. When a stream's queue is full (its reader is slower than its sender), the session
stops reading until there is room again, and **every other stream in the session waits too**.

So one slow consumer, such as a download to a client on a bad connection, can hold up every other
tunnel in the same session. Version 2 of smux adds per-stream windows to avoid this; Ghost-Proxy
does not implement it, because version 1 is what interoperates with gost's default. If your
traffic mixes big downloads with interactive use, prefer `ws`/`wss`, where each tunnel has its
own TCP connection and its own flow control.

### Sessions on the client side

A chain node with an `mws` transport keeps **one session per node** and opens a stream on it for
every tunnel. When the session dies (the server restarted, the keepalive timed out), the next
tunnel opens a new one. This applies to the first hop of the chain. An `mws` hop further down the
chain is reached *through* the earlier hops' tunnel, which belongs to one connection, so it gets
a session of its own per tunnel and gains nothing from multiplexing.

Sharing one session has a cost besides head-of-line blocking: all tunnels share one TCP
connection's throughput, and when that connection breaks, every tunnel in it breaks at once.

### Sessions on the server side

On an `mws`/`mwss` listener, each stream is handled as a separate client, as if it had arrived
on a TCP connection of its own:

- it logs in on its own, with its own password check,
- it has its own 30-second handshake deadline, handshake slot and connection permit,
- it is logged, counted in the metrics and limited by `limiter.conn.*` on its own.
- the brute-force lockout is checked again for every new stream, so a client that is locked out
  cannot keep guessing over a session it opened earlier: its new streams are closed at once and
  counted as dropped, while tunnels that are already open carry on.

`climiter=` and `admission=` act on TCP connections, before the session starts: `climiter=10`
allows ten sessions, each with up to 1024 streams. A session can carry at most 1024 open streams;
a `SYN` beyond that is answered with `FIN`.

## The other multiplexed transports: h2, quic, kcp

smux was gost's first way to share one connection among many tunnels. gost also has three others,
and Ghost-Proxy speaks them on the same terms: one connection per first-hop chain node, shared by
its tunnels, and on the listener each stream is a client of its own, exactly as described above.

- **`h2` and `h2c`** carry each tunnel in an HTTP/2 stream, over TLS or in cleartext. HTTP/2 has
  flow control per stream, so a slow tunnel only slows itself: no head-of-line blocking between
  streams at this layer. A lost TCP packet still holds up every stream, since they share one TCP
  connection. Reverse proxies and CDNs that speak HTTP/2 to their backends can carry it, if they
  pass `CONNECT` or a `GET` that never ends.
- **`quic`** carries each tunnel in a QUIC stream over UDP. Streams have their own flow control
  and their own loss recovery, so a lost packet holds up only the stream it belonged to. QUIC
  brings its own TLS 1.3 and keepalive. It needs UDP to get through, and since UDP cannot pass
  through the TCP tunnel of earlier hops, a `quic` node must be the first hop.
- **`kcp`** is a reliable protocol over UDP that resends lost packets sooner than TCP and does
  not back off as much when it sees loss, trading bandwidth for latency on bad links. kcp-go,
  which gost uses, adds encryption with a shared key and a compressed byte stream; the tunnels are
  smux streams on top, so the head-of-line blocking of smux applies. First hop only, like `quic`.

## What each transport costs

Throughput of one tunnel over loopback, transferring 500 MB (higher is better; real networks are
much slower than any of these, so the difference rarely matters):

| Transport | MiB/s |
|---|---|
| `socks5` (plain TCP) | 2022 |
| `ws` | 1959 |
| `tls` | 1351 |
| `mws` | 1270 |
| `wss` | 1040 |
| `mwss` | 1026 |

TLS is the main cost; WebSocket framing adds little; multiplexing adds the copy through the
session's queues.

## Which one to use

| You want | Use |
|---|---|
| encryption, nothing else in the way | `socks5+tls` or `https` |
| to pass a firewall that only allows web traffic, or to sit behind nginx/a CDN | `socks5+wss` (TLS in Ghost-Proxy) or `socks5+ws` (TLS in the reverse proxy) |
| many short connections (browsing) set up quickly over a long-distance link | `socks5+mwss` |
| big transfers alongside interactive traffic | `ws`/`wss`, `h2` or `quic`, not the smux forms |
| a lossy or long-distance link where UDP gets through | `quic`, or `kcp` |
| to talk to existing gost servers or clients | any of them: they interoperate |

## Further reading

- [Transports how-to](../how-to/transports.md): nginx, Caddy, CDN and ingress setups.
- [Protocols reference](../reference/protocols.md): exact frame layouts.
