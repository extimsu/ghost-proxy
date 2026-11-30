# How Ghost-Proxy is built

This page follows a connection through the program, from the `accept()` that receives it to the
last byte copied. It explains the limits you meet in the [reference](../reference/limits.md):
what each one protects, and why it sits where it does. The source is small enough to read in an
afternoon (about 5,800 lines without tests), and this page names the files as it goes.

## The shape of the program

Ghost-Proxy is one process with one Tokio runtime: a thread pool, by default one thread per CPU
core, that runs thousands of small tasks. Each listener, each connection and each background job
(a UDP session, a smux session's reader and writer, an HTTP/2 or SSH connection, a KCP session,
an `rtcp://` waiter) is its own task. An idle
connection is a few kilobytes of task state plus its buffers, not a thread.

`main.rs` does everything that can fail before any traffic flows:

1. Parse every `-L` and `-F` URL (`node.rs`), or turn every service and chain node of a `-C`
   config file into the URL it stands for (`config.rs`). Typos, unknown parameters and keys, and
   parameters that would be silently ignored where you put them are errors.
2. Expand port ranges into one listener per port.
3. Check the combinations: every proxy listener has credentials, passwords are long enough, UDP
   and `rtcp://` have a SOCKS5 last hop, `quic` and `kcp` nodes are in the first hop, and so on.
4. Load certificates, SSH keys, users files and rule files.
5. Bind every socket. A port that is already in use stops the program here.

Only then are the listener tasks started. A configuration mistake therefore never shows up as a
half-working proxy: either everything starts, or the program prints one line saying what is wrong
and exits with status 2. The [errors reference](../reference/errors.md) lists every message.

After startup, `main` waits for Ctrl-C or SIGTERM and returns, which ends every task. There is
no draining: open tunnels are cut. Clients that reconnect (browsers, `rtcp://` waiters, smux
pools) do so on their own. Ghost-Proxy handles SIGTERM itself because, as PID 1 in a container,
it would otherwise ignore it and wait for SIGKILL.

## Global state

Almost everything a connection needs comes from its listener's configuration, which never
changes after startup. The shared, mutable state is short and all in memory:

| State | File | What it holds |
|---|---|---|
| `CONNS` | `limits.rs` | a semaphore with 4096 permits, one per open connection, all listeners together |
| `HANDSHAKES` | `limits.rs` | unfinished handshakes per client (an IPv4 address or an IPv6 /64) |
| `FAILS` | `limits.rs` | wrong-password counts per client, for the lockout |
| `BINDS` | `server.rs` | ports opened by SOCKS5 BIND, shared by the requests for the same port |
| per listener | `metrics.rs` | counters for the metrics; a semaphore for `climiter=`; token buckets for `limiter.*` |
| per chain node | `client.rs`, `mux.rs`, `http2.rs`, `quic.rs`, `ssh.rs` | recent failures (for failover); the shared connection of an `mws`, `kcp`, `h2`, `quic` or `sshd` node |

Nothing is written to disk. A restart forgets lockouts, failover state and counters. Two replicas
behind a load balancer share none of it, so each has its own lockout table and its own idea of
which upstream is down.

## A connection, step by step

```
accept loop (serve)                      connection task
─────────────────────                    ───────────────────────────────────────────────
wait for a CONNS permit
accept()
admission / lockout check ──drop──▶ ✗
climiter permit ──────────drop──▶ ✗
handshake slot (128/client) ─drop─▶ ✗
spawn ─────────────────────────────────▶ tune the socket (no delay, keepalive)
                                         peek: closed without a byte? ──▶ ✗ (silent)
                                         ┌ 30 s deadline ───────────────────────────┐
                                         │ TLS handshake            (tls.rs)        │
                                         │ WebSocket upgrade        (ws.rs)         │
                                         │ [mws: one task per smux stream]          │
                                         │ HTTP / SOCKS5 request, password (server.rs)
                                         │ dial: chain or direct    (client.rs)     │
                                         └──────────────────────────────────────────┘
                                         release the handshake slot, log the tunnel
                                         relay until both sides are done (limits.rs)
                                         release the permits
```

### Before accept: the connection cap

The accept loop (`serve` in `server.rs`) takes a `CONNS` permit *before* it calls `accept()`.
When 4096 connections are open, the loop stops accepting, and new clients wait in the kernel's
listen backlog instead of being accepted and closed. They get in as soon as a slot frees up, or
time out on their own side. Ghost-Proxy does no work for them in the meantime.

The permit lives as long as the connection, so 4096 is a cap on concurrent connections of every
kind, through every listener together. At 128 KiB of copy buffers per tunnel (see below), the cap
also bounds the memory the buffers can take: about 512 MiB at the worst.

### Right after accept: drop or keep

Three cheap checks run in the accept loop itself, in this order, and a connection that fails any
of them is closed without a byte being read or written:

1. **Admission and lockout.** `admission=` rules on the client's address, and the brute-force
   lockout (five wrong passwords from the same client within a minute).
2. **`climiter=`**, the listener's own connection cap.
3. **The handshake slot.** A client may have at most 128 handshakes in progress at once. This is
   what stops one slow or malicious client from filling all 4096 global slots by opening
   connections and never finishing them.

Each drop adds one to `ghost_listener_dropped_total`. Closing silently is deliberate: a refused
client learns nothing about why, and a flood costs Ghost-Proxy almost nothing.

### The handshake: 30 seconds for everything

The connection task starts by tuning the socket: `TCP_NODELAY` (small writes go out at once, which
matters for interactive traffic like SSH) and TCP keepalive (see *Keepalive* below).

It then *peeks* at the socket. If the client closed the connection without sending anything, the
task ends without a log line or a counter. Load balancers and the Kubernetes kubelet check a port
exactly like that, every few seconds; without this check, they would fill the log with errors.
Every proxy protocol Ghost-Proxy speaks has the client talk first, so a connection with nothing to
say is never a real client. `tcp://` forwards skip the peek, because the protocol they carry may
be one where the server talks first (SSH, SMTP, MySQL), and the client may be waiting.

Then, all under one 30-second deadline:

- **TLS** (`tls.rs`), for `https://`, `socks5+tls://`, `wss://` and `mwss://` listeners.
- **WebSocket** (`ws.rs`), for the `ws` family: read the HTTP upgrade request, check the path,
  answer `101 Switching Protocols`. From then on, the stream is unwrapped from WebSocket frames.
- **The proxy protocol** (`server.rs`): HTTP or SOCKS5, or for `auto` the first byte decides (see
  [auto-detection](#how-auto-detection-works) below). This reads the request, checks the
  password, and applies the destination rules.
- **The dial** (`client.rs`): a connection to the destination, directly or through the chain,
  with failover between a hop's nodes. Each TCP connect has its own 10-second limit.

A single deadline for the whole phase means a client cannot stretch it by being slow at each
step. When it passes, the connection is closed and logged as `handshake timed out`.

An `mws`/`mwss` listener is different after the WebSocket step: the connection becomes an smux
session, and every stream inside it goes through the rest of the steps as a client of its own,
with its own `CONNS` permit, handshake slot and 30-second deadline. See
[WebSocket and multiplexing](websocket-and-mux.md). `h2` and `h2c` listeners do the same with
HTTP/2 streams (`http2.rs`).

Three listeners have accept loops of their own. `quic` (`quic.rs`) and `kcp` (`kcp.rs`) run on UDP:
the admission, lockout and `climiter=` checks apply to each new QUIC connection or KCP session,
and every stream inside goes through the steps above. An `sshd://` listener (`ssh.rs`) runs an
SSH server on the accepted connection; the login replaces the proxy handshake, and each
`direct-tcpip` channel is dialled and relayed like a proxy tunnel.

### The relay

When the handshake succeeds, the task gives back its handshake slot, logs one line
(`client user -> listener -> destination`), and copies bytes both ways until both sides have
closed. It does not look at the data.

Without limits, the copy is Tokio's `copy_bidirectional_with_sizes` with a 64 KiB buffer in each
direction. On loopback, that is about five times faster than the 8 KiB default, at a fixed cost
per tunnel. When one direction finishes (the client stops sending, say), its end of the other
connection is shut down for writing, and the other direction keeps going. This is what HTTP
clients that half-close a connection expect.

With `limiter.*`, each direction is a separate loop that reads a chunk, asks the token buckets how
long to wait so the average stays under the rate, waits, and writes. Chunks are about a tenth of a
second's worth of data at the slowest rate (between 1 KiB and 64 KiB), so the flow is smooth
instead of a burst per second. The buckets allow a burst of one second's worth, and the listener
buckets are shared by every connection on the listener.

Bytes are counted by a wrapper around the client side of the stream, so `received_bytes_total`
and `sent_bytes_total` are what the client sent and received, as it happened, not when the tunnel
closed.

## Keepalive

A tunnel whose client vanished without closing (a laptop that went to sleep, a NAT entry that
expired, a cable pulled) would otherwise hold its slot for ever: neither side sends anything, so
neither side learns the other is gone.

Every connection Ghost-Proxy accepts or makes gets TCP keepalive: after 60 seconds of silence,
the kernel sends a probe every 10 seconds, and after 3 unanswered probes it closes the connection.
On Linux, `TCP_USER_TIMEOUT` is set to 90 seconds too, which catches the other case: a peer that
stops acknowledging data that *was* sent. Either way, a dead tunnel is freed within about one and
a half minutes, and its permits go back to the pool.

`mws` sessions have their own keepalive on top (a smux NOP frame every 10 seconds, and a session
with nothing received for 30 seconds is closed), because a proxy or CDN in the middle may keep the
TCP connection alive while the other end is long gone.

## How auto-detection works

A SOCKS5 client always sends the byte `0x05` first: the protocol version. An HTTP request starts
with a method name such as `CONNECT` or `GET`, which is ASCII text and never `0x05`. An `auto`
listener reads the first byte (after TLS and WebSocket, if any), puts it back in front of the
stream, and hands the connection to the SOCKS5 or HTTP handler. The handler then reads the stream
from the start, as if it had a port of its own.

This costs nothing measurable, and it means one port serves every client. It is the default
because it is what most people want, and it is gost's default too.

## How chaining works

With `-F A -F B`, a request for `example.com:443` is handled like this:

```
Ghost-Proxy ──TCP──▶ A                                     (1) a connection to the first hop
            ──"connect me to B"──▶ A ──TCP──▶ B            (2) through it, a request for B
            ──"connect me to example.com:443"──▶ B ──TCP──▶ example.com   (3)
```

1. Ghost-Proxy opens one TCP connection to **A**, and adds A's transport: TLS, WebSocket, smux,
   HTTP/2. (For a `quic` or `kcp` first hop, it opens a stream on the node's UDP connection
   instead; for an `sshd` hop, a `direct-tcpip` channel on its SSH connection takes the place of
   the request in step 2.)
2. Over that connection it asks A, in A's protocol (HTTP `CONNECT` or SOCKS5), to connect to
   **B**. From then on, bytes written to the socket arrive at B.
3. Over the same socket it adds B's transport, and asks B to connect to the destination.

The result is one socket that ends at the destination, nested through every hop. This has a few
consequences:

- Only A must be reachable from Ghost-Proxy. B only has to be reachable from A.
- The destination sees the connection coming from the last hop.
- Each hop's TLS is inside the previous hop's tunnel, so A cannot read what you send to B.
- Names are not resolved locally. They are sent along, and the last hop looks them up, so DNS
  lookups do not leak from the machine Ghost-Proxy runs on.
- Every hop adds round trips to connection setup, but nothing to the data transfer afterwards.

When a hop has several nodes, or a node fails, the rules in [failover](failover.md) decide which
node is used and which one is blamed.

## Plain HTTP versus CONNECT

For `https://` URLs, clients send `CONNECT host:443` and then speak TLS through the tunnel. The
proxy never sees the content.

For `http://` URLs, the client sends the whole request to the proxy with the full URL
(`GET http://host/path`). Ghost-Proxy rewrites it to the form a web server expects (`GET /path`),
removes the headers meant only for the proxy (`Proxy-Authorization`, `Proxy-Connection`,
`Connection`, `Keep-Alive`), adds `Connection: close`, and forwards it.

`Connection: close` keeps the code simple and safe: one client connection carries one request to
one server. Proxies that reuse connections must handle a second request on the same connection
going to a different host, which is where request-smuggling bugs live. The cost is a new TCP
connection per plain-HTTP request, which matters little now that almost all traffic is HTTPS.

Before anything is forwarded, the request head must be clean: no bare CR, no NUL or other control
characters, no folded header lines, and no more than 16 KiB in total. A malformed head is
answered `400`, an oversized or truncated one is closed, and neither reaches the server.

## Why so few dependencies

The core of Ghost-Proxy depends on `tokio` (the async runtime), `socket2` (socket options such as
keepalive and `TCP_USER_TIMEOUT`), and, for the `tls` feature, `tokio-rustls` with the `ring`
crypto backend and `webpki-roots` (the public certificate authorities). Everything else in the
core is written in the project: HTTP and SOCKS5, the WebSocket protocol including its SHA-1
handshake hash and Base64, the smux multiplexer, the rule matcher, the metrics endpoint.

The newer transports are protocols too large to write by hand safely, so each is a cargo feature
with well-known libraries behind it: `h2` (the `h2` crate), `quic` (`quinn`), `kcp` (`kcp`, `aes`,
`ring` and `snap`; the kcp-go packet format and snappy framing are written here), `ssh` (`russh`)
and `yaml` (`yaml-rust2`). All are on by default; a build with `--no-default-features` has none
of them.

That was a choice, not an accident:

- **Less to trust.** A proxy sits on the network edge and handles passwords. Every dependency is
  code that runs there, and an update to any of them can change it. The core's four are few
  enough to review, and the features can be left out where they are not needed.
- **Small and static.** The binary is about 6 MB with every feature and about 1.2 MB without,
  built against musl with no dynamic libraries, and the release image is that binary on an empty
  (`scratch`) base, with no shell to break into.
- **Fast to build and audit.** `cargo audit` has little to check, and builds take seconds.

The parts written by hand are the parts that are easy to get exactly right in a few hundred
lines, and they are covered by unit tests, end-to-end tests of the binary, mutation testing, and
interoperability tests against go-gost. The parts that are not, such as TLS and its cryptography,
are left to well-reviewed libraries. Build with `--no-default-features` to drop TLS and every other
feature and keep only `tokio` and `socket2`.

## Further reading

- [Security model](security-model.md): what these mechanisms protect against, and what they do
  not.
- [Failover](failover.md): node selection and blame in a chain.
- [Limits reference](../reference/limits.md): every limit with its value.
