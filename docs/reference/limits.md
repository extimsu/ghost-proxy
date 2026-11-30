# Limits

Built-in limits protect the process and the host from slow, abusive or broken clients. They are
constants in `src/main.rs` (and `src/mux.rs`, `src/forward.rs`, `src/server.rs`, `src/http2.rs`,
`src/quic.rs`, `src/kcp.rs`, `src/ssh.rs`); change them there
and rebuild. Bandwidth and per-listener connection limits are [parameters](parameters.md):
`limiter.*` and `climiter=`.

## Timeouts

| Setting | Value | Applies to |
|---|---|---|
| Handshake | 30 s | From accepting a connection to a working tunnel: TLS, WebSocket upgrade, reading the request, authentication, and connecting through the chain. Exceeded: `handshake timed out`. For `mws`, `h2`, `quic` and `kcp`, each stream gets 30 s from when it opens. An `sshd://` client must log in within 30 s (`sshd: login timed out`). |
| TCP connect | 10 s | Each TCP connection Ghost-Proxy opens: to a destination, to the first chain hop, to an `rtcp://` target. Exceeded: `dial <addr>: timed out`. |
| Chain transport setup | 10 s each | A QUIC handshake, opening a QUIC stream, an HTTP/2 answer, an SSH handshake, opening an SSH channel. |
| `sshd://` channel | 10 s | Connecting a `direct-tcpip` channel to its destination. Exceeded: `<host:port>: timed out`. |
| DNS resolution | 10 s | Resolving a destination for a direct connection, a UDP datagram or a `udp://` target. Exceeded: `resolve <addr>: timed out`. |
| Idle tunnel | none | An open tunnel is never closed for being idle. |
| TCP keepalive | 60 s idle, then 3 probes 10 s apart | Every accepted and opened TCP connection. Closes connections whose peer has vanished (cable pulled, NAT entry expired) after about 90 s. |
| `TCP_USER_TIMEOUT` (Linux only) | 90 s | Closes connections whose peer stops acknowledging data that was sent. |
| smux keepalive | NOP every 10 s, closed after 30 s of silence | `mws` / `mwss` / `kcp` sessions |
| QUIC keepalive | PING every 10 s, closed after 90 s of silence | `quic` connections |
| KCP session | ends after 60 s without a packet | `kcp` sessions |
| SSH keepalive | every 30 s | `sshd://` connections and `sshd` chain nodes |
| `udp://` session | `ttl=`, default 60 s | Per client of a `udp://` listener |
| BIND grace | 10 s | A port opened by SOCKS5 BIND stays open this long after its last waiting request |
| `rtcp://` retry backoff | 1 s, doubling to 30 s | After a failed BIND request through the chain |
| Metrics request | 5 s | Reading the request on the metrics endpoint |

## Sizes

| Setting | Value |
|---|---|
| HTTP request head (listener) | 16 KiB |
| HTTP `CONNECT` response head (chain node) | 16 KiB |
| WebSocket handshake head | 16 KiB |
| Tunnel copy buffer | 64 KiB per direction per connection |
| WebSocket data frame sent | at most 64 KiB payload |
| smux frame sent | at most 32768 bytes payload |
| smux buffer per stream | 32 frames |
| HTTP/2 flow-control window | 1 MiB per stream, 16 MiB per connection |
| KCP packet | `kcp.mtu`, default 1350 bytes |
| UDP datagram | 64 KiB |
| Username, password | 1–255 bytes, password at least 12 |
| Port range | 1024 ports |

## Connections

| Limit | Value | Counted | When reached |
|---|---|---|---|
| Global connections | 4096 | Every TCP connection accepted by any listener, from accept until it closes, every QUIC connection and KCP session, plus every stream (`mws`, `h2`, `quic`, `kcp`) and `sshd://` channel | Listeners stop accepting, so further clients wait in the kernel's accept queue (and time out there if it stays full). A stream or channel beyond the limit is closed (or refused) and counted as dropped; a QUIC connection or KCP session beyond it is not opened. |
| Handshakes per client | 128 | Connections (and streams of `mws`, `h2`, `quic`, `kcp`) from one IPv4 address or one IPv6 /64 that are still in their handshake. Open tunnels do not count. | Further connections are closed at once, before a byte is read, and counted in `ghost_listener_dropped_total`. |
| Per listener | `climiter=N` | Connections on that listener (all ports of a range together), handshake and tunnel: TCP connections, QUIC connections, KCP sessions; not streams or SSH channels | Closed at once, counted as dropped. |
| Streams per connection | 1024 | Open streams of an `mws` or `kcp` session, an HTTP/2 or a QUIC connection | A further stream is refused. |
| `kcp` sessions | 4096 per listener | Client addresses with a session | Packets from new clients are dropped and counted as dropped. |
| `udp://` clients | 4096 per listener | Client addresses with a session | Datagrams from new clients are dropped and counted as dropped. |
| UDP association destinations | 4096 | Addresses a SOCKS5 UDP client sent to (allowed to reply) | The set is cleared and starts again. |
| UDP association names | 1024 | Resolved destination names, cached per association | The cache is cleared. |
| `rtcp://` waiting requests | 4 per `rtcp://` listener | BIND requests waiting on the last hop | — |

## Brute-force lockout

| Setting | Value |
|---|---|
| Failures before a ban | 5 |
| Ban | Until 60 s after the last failure |
| Client | One IPv4 address, or one IPv6 /64. An IPv4-mapped IPv6 address is the IPv4 address. |
| What is a failure | Wrong credentials: an HTTP `Proxy-Authorization` that matches no user, a failed SOCKS5 username/password, a wrong SSH password. A request without credentials (a browser's first request) is not a failure. |
| Counter reset | A failure more than 60 s after the previous one starts counting from 1 again. A successful login does not reset the counter. |
| Scope | Process-wide: a ban applies to every listener. |
| While banned | Connections are closed at once, without a reply, and counted in `ghost_listener_dropped_total`. On a multiplexed listener (`mws`, `h2`, `quic`, `kcp`) the check also runs for every new stream of an open connection; tunnels already open are not cut. A banned client cannot log in to an `sshd://` listener. |
| Tracked clients | At most 65536. When the table is full, expired entries are removed; if it is still full, new failures are not recorded until entries expire. |

## Client address behind a proxy

Ghost-Proxy keys every per-client limit on the source address of the TCP connection. It does not
read `X-Forwarded-For`, `Forwarded` or the PROXY protocol. Behind a reverse proxy, a CDN, a load
balancer that does not keep the source address, or a Kubernetes ingress controller, every client
appears with the address of the proxy in front, so:

- 5 wrong passwords from **any** client ban **all** clients behind that proxy for 60 s;
- the 128 handshakes per client are shared by all of them;
- `admission=` can only allow or refuse the proxy in front as a whole;
- the log shows the proxy's address.

To keep real client addresses, let clients connect to Ghost-Proxy directly (for example a
Kubernetes `LoadBalancer` Service with `externalTrafficPolicy: Local`, with `wss://` or `https://`
terminated by Ghost-Proxy itself). See [the Kubernetes explanation](../explanation/kubernetes.md).
