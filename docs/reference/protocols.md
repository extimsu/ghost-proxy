# Protocols

What Ghost-Proxy sends and accepts on the wire, as a listener and as a chain client.

- [HTTP listener](#http-listener)
- [HTTP chain node](#http-chain-node)
- [SOCKS5 listener](#socks5-listener)
- [SOCKS5 chain node](#socks5-chain-node)
- [UDP ASSOCIATE](#udp-associate)
- [UDP tunnel](#udp-tunnel)
- [BIND](#bind)
- [rtcp](#rtcp)
- [WebSocket](#websocket)
- [smux v1](#smux-v1)
- [HTTP/2](#http2)
- [QUIC](#quic)
- [KCP](#kcp)
- [SSH](#ssh)

## HTTP listener

### Request head

| Rule | Behaviour |
|---|---|
| Line ending | `\n`; one `\r` before it is removed |
| Size | The whole head (request line and headers) is at most 16 KiB |
| End | An empty line |
| Head cut off by EOF or by the size limit | Connection closed without a response; logged as `http: truncated or oversized request head` |
| Empty line before the request line | Connection closed without a response (`http: empty request`) |
| A line that starts with a space or tab (obs-fold), or contains a control character other than tab (bare CR, NUL, DEL …) | `400 Bad Request` (`http: malformed request head`). This blocks request smuggling through a parser that reads the head differently. |
| Request line | `METHOD URI [VERSION]`; a missing version is taken as `HTTP/1.1` |
| Header names | Case-insensitive |

### Responses

Checks run in this order: credentials, then the request form, then the destination.

| Request | Response |
|---|---|
| No `Proxy-Authorization` header, or not `Basic` | `407 Proxy Authentication Required` with `Proxy-Authenticate: Basic realm="ghost-proxy"`. Not a failed login. |
| `Proxy-Authorization: Basic …` with wrong credentials | The same `407`. Counts as a failed login toward the [lockout](limits.md). |
| `CONNECT host:port` | `200 Connection established`, then a raw tunnel. Bytes the client sent after the head are forwarded. |
| Any other method with an absolute `http://host[:port]/path` URI | Forwarded to `host:port` (default port 80) as `METHOD /path VERSION`. `Proxy-Authorization`, `Proxy-Connection`, `Connection` and `Keep-Alive` are removed, `Connection: close` is added, every other header (including `Host`) is kept. The request body and the response are relayed as raw bytes. |
| Anything else: an `https://` absolute URI, an origin-form request (`GET /`), … | `400 Bad Request` (`http: unsupported request …`) |
| Destination refused by the [destination policy](rules.md#destination-policy) | `403 Forbidden` |
| Destination or chain unreachable | `502 Bad Gateway` |

Error responses have `Content-Length: 0` and `Connection: close`, and the connection is closed
after them. The `Basic` scheme name is case-insensitive. Credentials are compared in constant time
against every user of the listener.

A plain-HTTP client connection carries one request; the client opens a new connection for the
next. `CONNECT` tunnels are not limited.

## HTTP chain node

```
CONNECT next:port HTTP/1.1
Host: next:port
Proxy-Authorization: Basic base64(user:password)      (only with credentials)

```

The response head is read byte by byte, so no tunnelled byte is consumed, up to 16 KiB
(`http: response head too large`).

| Status | Result |
|---|---|
| `200` | The tunnel is open |
| `403` | The hop refused the destination by policy: passed on to the client as `403` / `0x02`, not retried |
| `407` | This hop rejected the credentials: blamed on this node, retried with another |
| anything else | The hop could not reach `next`: blamed on the next node, or on nobody for the last hop |

## SOCKS5 listener

RFC 1928, with username/password authentication (RFC 1929).

| Step | Client sends | Listener answers |
|---|---|---|
| Greeting | `VER=5 NMETHODS METHODS…` | `5 2` if the methods include `0x02` (username/password). Otherwise `5 0xFF` (no acceptable method) and the connection is closed. A `VER` other than 5 closes the connection without a reply (`socks: unsupported version …`). |
| Authentication | `1 ULEN UNAME PLEN PASSWD` | `1 0` on success. `1 1` on wrong credentials or a sub-negotiation version other than 1, then the connection is closed; counts as a failed login. |
| Request | `VER CMD RSV ATYP DST.ADDR DST.PORT` | See below. `ATYP` 1 (IPv4), 3 (name) and 4 (IPv6) are accepted; another `ATYP` closes the connection without a reply. A name must be UTF-8. |

### Replies

All replies are `VER=5 REP RSV=0 ATYP BND.ADDR BND.PORT`.

| Situation | `REP` | `BND` |
|---|---|---|
| `CONNECT` succeeded | `0x00` | `0.0.0.0:0` |
| `CONNECT` destination refused by the destination policy | `0x02` (not allowed by ruleset) | `0.0.0.0:0` |
| `CONNECT` destination or chain unreachable | `0x05` (connection refused) | `0.0.0.0:0` |
| `UDP ASSOCIATE` with `udp=true` | `0x00` | the relay's address |
| `UDP ASSOCIATE` without `udp=true` | `0x02` | `0.0.0.0:0` |
| `UDP ASSOCIATE`, relay socket cannot be opened | `0x01` (general failure) | `0.0.0.0:0` |
| UDP tunnel (`0xF3`) with `udp=true` | `0x00` | `0.0.0.0:0` |
| UDP tunnel without `udp=true` | `0x02` | `0.0.0.0:0` |
| UDP tunnel with a port other than 0 (gost's bind mode) | `0x07` | `0.0.0.0:0` |
| UDP tunnel, the way out cannot be opened | `0x01` | `0.0.0.0:0` |
| `BIND` with `bind=true`, first reply | `0x00` | the bound address |
| `BIND` with `bind=true`, second reply (a connection arrived) | `0x00` | the connecting peer's address |
| `BIND` without `bind=true` | `0x02` | `0.0.0.0:0` |
| `BIND` with a name instead of an IP address, or a port that cannot be bound | `0x01` | `0.0.0.0:0` |
| Any other command | `0x07` (command not supported) | `0.0.0.0:0` |

The connection is closed after every reply other than `0x00`.

## SOCKS5 chain node

| Step | Sent | Expected |
|---|---|---|
| Greeting | `5 1 2` with credentials, `5 1 0` without | `5 2` or `5 0`; anything else is `auth method rejected` |
| Authentication | `1 ULEN UNAME PLEN PASSWD` | `STATUS=0`; anything else is `authentication failed`, blamed on this node |
| Request | `5 CMD 0 ATYP ADDR PORT` with `CMD` 1 (`CONNECT`), or to the last hop 2 (`BIND`) for `rtcp://` and `0xF3` (UDP tunnel, address `0.0.0.0:0`) for UDP. Names are sent as `ATYP=3`, unresolved. | `REP=0`. `REP=2` is a policy refusal (passed on, not retried); any other `REP` means the hop could not reach `next` (blamed on the next node, or on nobody for the last hop). |

## UDP ASSOCIATE

Enabled with `udp=true` on an `auto` or `socks5` listener.

- The relay socket is bound to the local address of the client's TCP connection (the address the
  client connected to), on a random port. The reply gives that address. Without a chain,
  datagrams to destinations are sent, and their replies received, on a second socket bound to the
  wildcard address of the same family (`0.0.0.0` / `::`), random port. With a chain, they go in
  one [UDP tunnel](#udp-tunnel) per association through the chain to its last hop.
- **Who may send.** Only the client's IP address. If the request's `DST.PORT` is not 0, only from
  that port; otherwise the first datagram from the client's IP fixes the port. `DST.ADDR` of the
  request is not used.
- **Where to.** Each datagram's destination is checked against the listener's
  [destination policy](rules.md#destination-policy), like a `CONNECT`. A refused datagram is
  dropped and counted in `ghost_listener_denied_total`. A name is resolved once per association
  and cached (up to 1024 names); an address of the client's IP family is preferred. Through a
  chain, names are passed on unresolved and checked by name or IP literal; the last hop resolves
  them and applies its own policy.
- **Replies.** Passed back only from addresses the client has sent to (up to 4096 per
  association; the set is cleared when full). Through a chain, the last hop applies this rule.
- The association ends when its TCP connection closes. Bytes received on the TCP connection are
  ignored.
- `limiter.*` does not apply. Bytes are counted in `ghost_listener_received_bytes_total` (payload
  sent to destinations) and `ghost_listener_sent_bytes_total` (payload sent to the client).
- Datagrams of up to 64 KiB are relayed.

Datagram format (RFC 1928 section 7), both directions:

| Field | Bytes | Value |
|---|---|---|
| `RSV` | 2 | `0x0000` |
| `FRAG` | 1 | `0x00`. A datagram with `FRAG` ≠ 0 is dropped: fragmentation is not supported. |
| `ATYP` | 1 | 1 = IPv4, 3 = name, 4 = IPv6 |
| `DST.ADDR` | 4, 1+n or 16 | From the client: the destination. To the client: the source of the reply. |
| `DST.PORT` | 2 | Big-endian |
| `DATA` | rest | The payload |

Datagrams shorter than 4 bytes, or with a bad address, are dropped.

## UDP tunnel

gost's UDP over TCP: datagrams framed on a TCP stream, so they can cross a chain of TCP proxies.
`udp://` listeners and `udp=true` listeners with a `-F` chain open one; a SOCKS5 listener with
`udp=true` accepts one.

1. The client sends a SOCKS5 request with `CMD=0xF3` and the address `0.0.0.0:0` through the whole
   chain (hop `bypass=` does not apply) to the last hop, which must be `socks5`.
2. The server answers `0x00` and from then on relays frames: datagrams from the client go out of a
   UDP socket of its own (or through its own chain), replies come back framed.

Frame, both directions:

| Field | Bytes | Value |
|---|---|---|
| `LEN` | 2 | Length of `DATA`, big-endian |
| `FLAG` | 1 | `0xff` (in the place of `FRAG`) |
| `ATYP` | 1 | 1 = IPv4, 3 = name, 4 = IPv6 |
| `ADDR` | 4, 1+n or 16 | From the client: the destination. To the client: the source of the reply. |
| `PORT` | 2 | Big-endian |
| `DATA` | `LEN` | The payload |

- The server applies its destination policy to every datagram, and passes replies back only from
  addresses the client has sent to, as for UDP ASSOCIATE.
- An empty datagram is not sent: a length of 0 means "unframed" to gost.
- gost's bind mode of the tunnel (a port other than 0) is refused with `0x07`.
- One `udp://` session, or one UDP association, is one tunnel. It ends when its session or
  association ends, or when the tunnel's TCP connection closes.
- `limiter.*` does not apply. The tunnel counts as one connection in the server's metrics.

## BIND

Enabled with `bind=true` on an `auto` or `socks5` listener. `rtcp://` clients use it to open a port
on the server.

1. The client sends `BIND` with `DST.ADDR:DST.PORT` set to the address to listen on. It must be an
   IP address: `0.0.0.0:8022` listens on every IPv4 interface, `127.0.0.1:8022` on loopback only.
2. The server binds the port and sends the first reply with the bound address.
3. When a connection arrives, the server sends the second reply with the peer's address, then
   relays bytes between the two connections.

| Rule | Behaviour |
|---|---|
| Sharing | BIND requests from the same user for the same address share one listening socket, so a client can keep several requests waiting and none misses a connection. Each incoming connection goes to one waiting request. |
| Other users | A port bound by one user cannot be bound by another: the bind fails and the reply is `0x01`. |
| Grace period | The port stays open for 10 s after the last waiting request has gone, so a reconnecting client does not lose connections. |
| Cancel | A waiting request ends when its client closes the connection or sends any byte. |
| Timeouts | The 30 s handshake timeout covers the request up to the first reply, not the wait for a connection. |
| Security | The bound port has no authentication and no destination policy: whoever reaches it reaches the target of the `rtcp://` client. |
| Limits | The relay after the second reply counts in the listener's metrics, and `limiter.*` applies to it. |

## rtcp

`-L rtcp://addr/target -F … -F socks5://…` on the client side:

- Sends `BIND addr` through the whole chain (hop `bypass=` does not apply) to the last hop, which
  must be `socks5` with `bind=true`.
- Keeps 4 BIND requests waiting at once, so a burst of connections is not held up.
- On the first successful first reply, logs `listening rtcp://<bound> (on <last hop>) -> <target>`.
- For each second reply, connects to `target` directly from the client host (10 s connect
  timeout, no destination policy) and relays.
- When a request fails, logs `rtcp <addr>: <error>; retrying in <n>s` and retries after a backoff
  that starts at 1 s, doubles up to 30 s, and resets after a success. After a failure, the next
  success logs `listening rtcp://…` again.

## WebSocket

RFC 6455, compatible with gost's `ws` and `wss`. No extensions (no compression), no subprotocols.

### Handshake

The chain node sends:

```
GET /ws HTTP/1.1
Host: <host= or the node's host:port>
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Key: <16 random bytes, base64>
Sec-WebSocket-Version: 13

```

The listener requires, in this order:

| Check | Failure |
|---|---|
| Head at most 16 KiB, UTF-8 | connection closed (`ws: handshake head too large`, `… not UTF-8`) |
| Method `GET` and path equal to `path=` (query string ignored) | `404 Not Found` (`ws: GET /x: not the WebSocket path /ws`) |
| `Upgrade` contains the token `websocket`, `Connection` contains `upgrade` (case-insensitive, comma-separated), `Sec-WebSocket-Version: 13`, `Sec-WebSocket-Key` present | `400 Bad Request` (`ws: not a WebSocket upgrade`) |

and answers:

```
HTTP/1.1 101 Switching Protocols
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Accept: base64(SHA-1(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))

```

The chain node requires status `101` (`ws <host><path>: server answered 404 instead of 101`) and
the correct `Sec-WebSocket-Accept` (`ws …: wrong Sec-WebSocket-Accept`).

### Frames

| Rule | Sent | Accepted |
|---|---|---|
| Data opcode | binary (`0x2`), `FIN` set | continuation (`0x0`), text (`0x1`) and binary (`0x2`), with or without `FIN`; the payloads are joined into one byte stream |
| Payload per data frame | at most 64 KiB | any length (7-bit, 16-bit or 64-bit length) |
| Masking | the client side masks every frame with a random key; the server side never masks | the server side requires masked frames, the client side requires unmasked ones (`ws: frame masking is wrong for this side`) |
| `RSV1`–`RSV3` | 0 | must be 0 (`ws: reserved bits set (extensions are not supported)`) |
| Ping (`0x9`) | — | answered with a pong carrying the same payload |
| Pong (`0xA`) | — | ignored |
| Close (`0x8`) | on shutdown, with status 1000 | answered with a close frame carrying the received status code, then end of stream |
| Control frames | — | payload at most 125 bytes and `FIN` set; otherwise `ws: bad frame (opcode …)` |
| Other opcodes (`0x3`–`0x7`, `0xB`–`0xF`) | — | `ws: bad frame (opcode …)` |

## smux v1

The multiplexer inside `mws`, `mwss` and `kcp`, compatible with xtaci/smux protocol version 1 as used by
gost. It runs over the WebSocket byte stream (or, for `kcp`, the KCP byte stream).

### Frame

| Field | Bytes | Value |
|---|---|---|
| `VER` | 1 | `1`. Any other version ends the session (`mux: unsupported version …`). |
| `CMD` | 1 | `0` SYN (open a stream), `1` FIN (close it), `2` PSH (data), `3` NOP (keepalive). Any other ends the session (`mux: unknown command …`). |
| `LENGTH` | 2 | Payload length, little-endian |
| `SID` | 4 | Stream id, little-endian |
| `DATA` | `LENGTH` | Payload |

### Behaviour

| Rule | Value |
|---|---|
| Who opens streams | The client (chain) side, with odd ids 1, 3, 5, … The server never opens streams. |
| Streams per session | 1024. A SYN beyond that is answered with FIN; on the client, opening fails with `mux: too many streams`. |
| Payload per PSH frame sent | at most 32768 bytes (smux's default `MaxFrameSize`) |
| PSH frames received | up to 65535 bytes; an empty PSH is ignored |
| Keepalive | a NOP (stream id 0) every 10 s |
| Keepalive timeout | a session that receives no frame for 30 s is closed (`mux: keepalive timeout`) |
| Flow control | none per stream: each stream buffers up to 32 frames, and a full buffer stops the whole session from reading until it drains (as in smux v1) |
| Stream close | FIN when the stream is shut down or dropped; a FIN received ends that stream's input |
| Session end | When the connection fails or nobody uses the session any more, every stream sees end of stream |

## HTTP/2

The `h2` and `h2c` transports, compatible with gost's. `h2` is HTTP/2 over TLS with ALPN `h2`;
`h2c` is HTTP/2 over plain TCP with prior knowledge (no `Upgrade`).

| Rule | Value |
|---|---|
| Connections | One per first-hop chain node, shared by its tunnels; a new one when it fails. A node further down the chain opens one per tunnel. |
| Tunnel | One stream. Without `path=`: `CONNECT` with the authority `host=` or the node's `host:port`. With `path=`: `GET <scheme>://<authority><path>`. |
| Answer | `200` opens the tunnel; anything else is `h2 <node>: tunnel refused: <status>`. No answer within 10 s: `h2 <node>: no answer`. |
| Listener | Without `path=`, accepts `CONNECT` only; with `path=`, any request whose path and query are exactly `path=`. Anything else gets `400`. The data of the stream is then the proxy connection. |
| Streams | At most 1024 open per connection (the listener's `SETTINGS_MAX_CONCURRENT_STREAMS`) |
| Flow control | Windows of 1 MiB per stream and 16 MiB per connection |
| Stream end | `END_STREAM` when the tunnel's side is shut down; a stream reset with `NO_ERROR` is an end of file |

## QUIC

The `quic` transport, compatible with gost's.

| Rule | Value |
|---|---|
| Version | QUIC version 1 (RFC 9000), on UDP |
| TLS | TLS 1.3, ALPN `h3` and `quic/v1`. Listeners need `certFile=` / `keyFile=`; chain nodes verify the certificate as TLS nodes do. |
| Connections | One per chain node, shared by its tunnels; a new one when it closes. First hop only. A chain node uses the first IPv4 address of its host, or the first address if it has no IPv4 one. |
| Tunnel | One bidirectional stream; the listener accepts at most 1024 at once per connection and no unidirectional streams |
| Keepalive | A PING every 10 s |
| Idle timeout | 90 s without a packet ends the connection |
| Timeouts | Handshake 10 s (chain node), 30 s (listener); opening a stream 10 s (`quic <node>: no stream`) |
| Not supported | gost's `cipherKey` (QUIC packet obfuscation) |

## KCP

The `kcp` transport, compatible with gost's (kcp-go with smux and snappy).

| Layer | Format |
|---|---|
| UDP packet | `[nonce 16][CRC-32 4][KCP segments]`, the whole packet encrypted with `kcp.crypt` (AES in CFB mode with kcp-go's fixed IV), or plain with `kcp.crypt=none` |
| Key | PBKDF2-HMAC-SHA1 of `kcp.key`, salt `kcp-go`, 4096 rounds, 32 bytes (the first 24 or 16 for `aes-192`, `aes-128`) |
| FEC | Packets with kcp-go's FEC header (`[seqid 4][0xf1 data or 0xf2 parity 2][size 2]`) are accepted: data shards are read, parity shards ignored. None are sent. |
| KCP | One conversation per session, its id chosen at random by the client; `kcp.mode`, `kcp.mtu`, `kcp.sndwnd`, `kcp.rcvwnd` as in [Parameters](parameters.md#kcp) |
| Stream | The KCP byte stream in snappy's framing format (compressed chunks with CRC-32C), unless `kcp.nocomp=true` |
| Tunnels | smux v1 streams inside it, as in `mws` |

| Rule | Value |
|---|---|
| Sessions | One per first-hop chain node, shared by its tunnels. A listener keeps one per client address. |
| Session end | No packet for 60 s, or the smux session closes (keepalive every 10 s, 30 s timeout) |
| New client | Its first packet must decrypt and carry a conversation id; anything else is ignored silently |
| Chain node | First hop only; reaches its node over IPv4 |

## SSH

`sshd://` listeners and chain nodes use standard SSH port forwarding (RFC 4254 `direct-tcpip`
channels), as OpenSSH and gost's `sshd` do. gost's private `ssh` transport (its own
`gost-tunnel` channel type) is not supported.

### Listener

| Step | Behaviour |
|---|---|
| Host key | `privateKeyFile=` |
| Login | Password (`user:pass@`, `authFile=`, `GHOST_AUTH`), checked like a proxy password; public key, when `authorizedKeys=` is set. Only the configured methods are offered. A rejected login waits 1 s. |
| Lockout | A wrong password counts as a failed login toward the [lockout](limits.md#brute-force-lockout); a banned client cannot log in. |
| Login deadline | The client must log in within the 30 s handshake timeout, or it is disconnected (`sshd: login timed out`) |
| `direct-tcpip` (`ssh -L`, `ssh -W`, `ProxyJump`) | A proxy connection to the requested host and port, through the chain if there is one, under the listener's destination policy. Opened only after the connection succeeded (10 s); otherwise refused with `connect failed`. |
| Session, `exec`, `shell`, subsystems, `tcpip-forward` (`ssh -R`), agent and X11 forwarding | Refused |
| Keepalive | Every 30 s |

### Chain node

| Step | Behaviour |
|---|---|
| Host key | Checked with `hostKey=`, `hostKeyFile=` or `~/.ssh/known_hosts`, or not at all with `insecureSkipHostKeyVerify=true`. A mismatch fails the login and logs `sshd <node>: unknown host key SHA256:…`. |
| Login | The user from the URL; the key in `privateKeyFile=` first (RSA keys with SHA-2 signatures when the server supports them), then the password from the URL. Failure: `sshd <node>: authentication failed`, blamed on the node. |
| Tunnel | A `direct-tcpip` channel to `next` (the next node, or the destination), originator `127.0.0.1:0`. A refused channel (`sshd <node>: <next>: ConnectFailed`, …) means the server could not reach `next`, and is blamed like a refused `CONNECT`. |
| Connections | One per first-hop node, shared by its tunnels; a new login when it closes. A node further down the chain logs in once per tunnel. |
| Timeouts | SSH handshake 10 s; opening a channel 10 s; the whole tunnel within the listener's 30 s handshake timeout |
| Keepalive | Every 30 s |
