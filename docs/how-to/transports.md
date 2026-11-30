# How to tunnel over TLS, WebSocket, HTTP/2, QUIC and KCP

Recipes for the transports: `tls`, `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp`. A transport is written after the
protocol with a `+`: `socks5+wss://`, `http+mws://`. How framing and multiplexing work is
explained in [WebSocket and multiplexing](../explanation/websocket-and-mux.md). The details are
in [Schemes](../reference/schemes.md) and [Protocols](../reference/protocols.md).

- [Pick a transport](#pick-a-transport)
- [Disguise the proxy as a website](#disguise-the-proxy-as-a-website)
- [Run it behind nginx](#run-it-behind-nginx)
- [Run it behind Caddy](#run-it-behind-caddy)
- [Run it behind a CDN](#run-it-behind-a-cdn)
- [Set the WebSocket path and Host header](#set-the-websocket-path-and-host-header)
- [Tunnel over HTTP/2](#tunnel-over-http2)
- [Tunnel over QUIC](#tunnel-over-quic)
- [Tunnel over KCP on a lossy link](#tunnel-over-kcp-on-a-lossy-link)
- [Connect to gost, or let gost connect](#connect-to-gost-or-let-gost-connect)

---

## Pick a transport

| You need | Use |
|---|---|
| Encryption between two machines you control | `socks5+tls://` or `https://` |
| To look like HTTPS to a firewall, or to pass a CDN | `socks5+wss://` |
| The same, and many short connections (web browsing) | `socks5+mwss://` |
| WebSocket behind a reverse proxy that terminates TLS | `ws://` / `mws://` on the listener |
| Many tunnels over one TLS connection, without smux's head-of-line blocking | `socks5+h2://` |
| HTTP/2 behind a reverse proxy that speaks cleartext HTTP/2 to its backends | `h2c://` on the listener |
| A link with packet loss or a long round trip (mobile, satellite, across continents), where UDP gets through | `socks5+quic://` or `socks5+kcp://` |

`mws`/`mwss` carry all tunnels to one node over one TCP connection: new tunnels open without a
TCP or TLS handshake, and the session's keepalive (every 10 s) keeps idle links from being cut by
middleboxes. The cost: tunnels share one TCP connection, so one slow tunnel or a lost packet holds
up the others. For a few long, heavy transfers, `wss` is faster. Loopback throughput for 500 MB
on one connection: socks5 2022, tls 1351, ws 1959, wss 1040, mws 1270, mwss 1026 MiB/s.

`h2` and `quic` also carry all tunnels to one node over one connection, but each tunnel has its
own flow control, so a slow tunnel does not hold up the others. `quic` and `kcp` run on UDP: they
recover from lost packets faster than TCP, but some networks block or throttle UDP, and they can
only be the first hop of a chain.

Every proxy protocol works over every transport. A bare `ws://` (or `wss`, `mws`, `mwss`, `h2`,
`h2c`, `quic`, `kcp`) is `auto` (HTTP and SOCKS5) on `-L` and `http` on `-F`, as in gost.

## Disguise the proxy as a website

Run the server on 443 with `mwss`, TLS and an unremarkable path:

1. On the server:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'mwss://:443?certFile=cert.pem&keyFile=key.pem&path=/api/stream'
   ```

2. On your machine, a local HTTP + SOCKS5 proxy that sends everything through it:

   ```sh
   GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
     -F 'socks5+mwss://alice:...@proxy.example.com:443?path=/api/stream'
   ```

3. Check what a visitor sees:

   ```sh
   curl -s -o /dev/null -w '%{http_code}\n' https://proxy.example.com/            # 404
   curl -s -o /dev/null -w '%{http_code}\n' https://proxy.example.com/api/stream  # 400
   ```

Any other path or method gets `404 Not Found`, and a plain request to the right path gets `400`.
The TLS handshake offers ALPN `http/1.1`, like a browser opening a WebSocket. Use a real
certificate for the name (Let's Encrypt). A self-signed one is the most visible sign of a proxy.

Here ghost-proxy terminates TLS itself, so it sees each client's real address, and the
brute-force lockout and `admission=` work per client. That is the setup to prefer for a listener
anyone on the internet can reach.

## Run it behind nginx

When nginx already serves a website on 443, give the tunnel a path there. nginx terminates TLS,
and ghost-proxy listens on localhost with plain `ws://` or `mws://`:

1. Add a location to the site's `server` block:

   ```nginx
   location = /api/stream {
       proxy_pass http://127.0.0.1:8081;
       proxy_http_version 1.1;
       proxy_set_header Upgrade $http_upgrade;
       proxy_set_header Connection "upgrade";
       proxy_set_header Host $host;
       proxy_read_timeout 1h;
       proxy_send_timeout 1h;
       proxy_buffering off;
   }
   ```

2. Run the listener on localhost, with the same path:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'mws://127.0.0.1:8081?path=/api/stream'
   ```

3. Clients use TLS to nginx: `-F 'socks5+mwss://alice:...@proxy.example.com:443?path=/api/stream'`.
   Match the transport to the listener: an `mws` client needs an `mws` listener, and a `ws`
   client a `ws` listener.

`proxy_read_timeout` matters for `ws`: nginx closes a WebSocket that is silent that long. `mws`
sends a keepalive every 10 seconds.

## Run it behind Caddy

Caddy passes WebSocket upgrades without extra settings:

```caddyfile
proxy.example.com {
	handle /api/stream {
		reverse_proxy 127.0.0.1:8081
	}
	# the rest of the site
	file_server
}
```

```sh
GHOST_AUTH=alice:... ghost-proxy -L 'mws://127.0.0.1:8081?path=/api/stream'
```

Caddy gets the certificate. Clients use `socks5+mwss://…@proxy.example.com:443?path=/api/stream`.

> **Behind nginx, Caddy or any reverse proxy**, ghost-proxy sees the reverse proxy's address for
> every client. Five wrong passwords from anyone then lock **everyone** out for 60 seconds, the
> limit of 128 unfinished handshakes is shared, and `admission=` cannot tell clients apart.
> ghost-proxy does not read `X-Forwarded-For`. Use this setup when you need to share port 443
> with a website, and prefer ghost-proxy terminating TLS itself otherwise.
> See [Security](security.md#keep-password-guessing-in-check-behind-a-reverse-proxy).

## Run it behind a CDN

A CDN that passes WebSocket (most do; on Cloudflare it is on by default) hides the server's
address and lets clients connect to the CDN's addresses.

1. Point the name at the CDN (on Cloudflare, a proxied DNS record).
2. On the server, run `mwss` with a certificate the CDN accepts for the origin. A public one, or
   the CDN's origin certificate.

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'mwss://:443?certFile=origin.pem&keyFile=origin.key&path=/api/stream'
   ```

3. Clients connect to the name, as in [the first recipe](#disguise-the-proxy-as-a-website):
   `-F 'socks5+mwss://alice:...@proxy.example.com:443?path=/api/stream'`.

Use `mwss` rather than `wss`: CDNs close idle WebSockets, and `mws` keeps its session alive. The
CDN is a reverse proxy, so the warning above applies: every client has a CDN address. Allow only
the CDN's address ranges with `admission=~…` (the CDN publishes them), so nobody bypasses the CDN.

## Set the WebSocket path and Host header

- `path=` (default `/ws`) must be the same on both sides and must start with `/`.
- `host=` (chain nodes only) sets the `Host` header of the upgrade request, for when you connect
  to an address that is not the site's name:

  ```sh
  ghost-proxy -L 127.0.0.1:8080 -F 'socks5+ws://alice:...@203.0.113.7:80?path=/api/stream&host=proxy.example.com'
  ```

  The TLS server name always comes from the address, so with `wss` connect to the name, not the IP.

gost's names `ws.path` and `ws.host` work as well.

When the path is wrong, the client logs `ws proxy.example.com:443/x: server answered 404 instead
of 101`, and the server logs `ws: GET /x: not the WebSocket path /api/stream`.

## Tunnel over HTTP/2

1. On the server, a SOCKS5 listener in HTTP/2 streams over TLS:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'socks5+h2://:443?certFile=cert.pem&keyFile=key.pem'
   ```

2. On your machine:

   ```sh
   GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
     -F 'socks5+h2://alice:...@proxy.example.com:443'
   ```

All tunnels share one HTTP/2 connection; each is a `CONNECT` stream. To make each tunnel a `GET`
of a path instead, which some front ends pass more readily than `CONNECT`, set the same `path=` on
both sides: `?path=/api/stream`. A client whose path differs gets
`h2 proxy.example.com:443: tunnel refused: 400 Bad Request`.

`h2c` is the same without TLS. Use it on the listener when a reverse proxy in front terminates TLS
and talks cleartext HTTP/2 to it, or between machines on a network you trust. `host=` sets the
authority of the requests, as for WebSocket.

## Tunnel over QUIC

QUIC runs on UDP, with TLS 1.3 built in. It needs a certificate, like `tls`:

```sh
# server: UDP port 443
GHOST_AUTH=alice:... ghost-proxy -L 'socks5+quic://:443?certFile=cert.pem&keyFile=key.pem'
# your machine
GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+quic://alice:...@proxy.example.com:443?caFile=cert.pem'
```

The server logs `listening socks5+quic://0.0.0.0:443 (udp)`. Open UDP, not TCP, in the firewall;
in Docker, publish `443:443/udp`. The certificate is checked as for `tls` (`caFile=` for a
self-signed one). All tunnels share one QUIC connection, kept alive every 10 s.

A `quic` node must be the first hop: `-F 'socks5+quic://…' -F 'socks5+tls://…'` works, the other
order is refused at startup.

## Tunnel over KCP on a lossy link

KCP resends lost packets sooner and more aggressively than TCP, at the cost of more bandwidth. It
runs on UDP, encrypted with a shared key, and needs no certificate:

```sh
# server: UDP port 8388
GHOST_AUTH=alice:... ghost-proxy -L 'socks5+kcp://:8388?kcp.key=a-long-random-secret'
# your machine
GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+kcp://alice:...@proxy.example.com:8388?kcp.key=a-long-random-secret'
```

- `kcp.key` must be the same on both sides, and so must `kcp.crypt` and `kcp.nocomp`. Without
  `kcp.key`, the key is empty, as in gost: anyone can read the packets. Generate one with
  `openssl rand -hex 16`. The proxy password still protects the proxy, but use a key.
- `kcp.mode=fast2` or `fast3` resends sooner still; `normal` is gentler. Mode, `kcp.mtu` and the
  windows (`kcp.sndwnd`, `kcp.rcvwnd`) are local settings and may differ between the sides.
- Compression (snappy) is on, as in gost. Turn it off on both sides with `kcp.nocomp=true` when the
  traffic is already compressed or encrypted, which most of it is.
- Open UDP in the firewall. A `kcp` node must be the first hop, and reaches its server over IPv4.

When `kcp.key` or `kcp.crypt` differs, nothing gets through: the server silently drops packets it
cannot decrypt, and the client's connections time out. When only `kcp.nocomp` differs, sessions
break at once with errors such as `snappy: …` or `mux: unsupported version …`.

## Connect to gost, or let gost connect

ghost-proxy speaks the same WebSocket and smux v1 framing as gost, so either side can be gost.
This works for `ws`, `wss`, `mws`, `mwss` and the bare forms, and the `h2`, `h2c`, `quic` and
`kcp` transports follow gost's wire formats too:

```sh
# gost server, ghost-proxy client
gost -L 'socks5+mws://alice:...@:8443?path=/api/stream'
ghost-proxy -L 127.0.0.1:8080 -F 'socks5+mws://alice:...@gost.example.com:8443?path=/api/stream'

# ghost-proxy server, gost client
GHOST_AUTH=alice:... ghost-proxy -L 'socks5+mws://:8443?path=/api/stream'
gost -L :8080 -F 'socks5+mws://alice:...@ghost.example.com:8443?path=/api/stream'
```

ghost-proxy requires passwords of at least 12 bytes and verifies TLS certificates, including on
`wss`/`mwss` to a gost server. Give gost a real certificate (`certFile=`, `keyFile=`), or pass its
certificate to ghost-proxy with `caFile=`.

With gost's `kcp`, ghost-proxy reads gost's FEC packets and sends plain ones, which kcp-go reads
too. Only
AES (`aes`, `aes-192`, `aes-128`) and `none` work as `kcp.crypt`, not gost's other ciphers, and
not `kcp.tcp`. gost's `quic` `cipherKey` is not supported. What else differs is in
[gost compatibility](../reference/gost-compatibility.md).
