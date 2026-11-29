# Explanation

Background on how Ghost-Proxy works and why it is built this way. For exact values see the
[reference](reference.md).

## What happens to a connection

Every connection goes through two phases.

1. **Handshake.** Ghost-Proxy reads what the client wants (an HTTP request, a SOCKS5 request, or
   nothing for a `tcp://` forward), checks credentials, and opens a connection to the destination,
   through the chain if there is one. The whole phase must finish within 30 seconds, so a client
   that connects and sends nothing cannot hold resources for ever.
2. **Relay.** Once both sides are connected, Ghost-Proxy copies bytes in both directions until
   either side closes. It does not inspect or change the data, so TLS, SSH or any other protocol
   inside the tunnel passes through untouched.

Each connection runs as a lightweight async task (Tokio), so thousands of idle tunnels cost little
memory and no extra threads.

## How auto-detection works

A SOCKS5 client always sends the byte `0x05` first, the protocol version. An HTTP request
starts with a method name such as `CONNECT` or `GET`, which is ASCII text and never `0x05`. An
`auto` listener reads the first byte (after TLS and WebSocket, if any), puts it back in front of
the stream, and hands the connection to the SOCKS5 or HTTP handler. The handler then reads the
stream from the start, as if it had a dedicated port.

## How chaining works

With `-F A -F B`, a request for `example.com:443` is handled like this:

```
Ghost-Proxy ──TCP──▶ A          (1) plain TCP connection to the first hop
            ──"connect me to B"──▶ A ──TCP──▶ B
            ──"connect me to example.com:443"──▶ B ──TCP──▶ example.com
```

1. Ghost-Proxy opens one TCP connection to **A**.
2. Over that connection it asks A, in A's protocol (HTTP `CONNECT` or SOCKS5), to connect to
   **B**. From then on, bytes written to the socket arrive at B.
3. Over the same socket it asks B to connect to the destination.

The result is a single socket that ends at the destination, nested through every hop. This has a
few consequences:

- Only A must be reachable from Ghost-Proxy. B only has to be reachable from A.
- The destination sees the connection coming from the last hop.
- Hostnames are not resolved locally. They are sent along, and the last hop looks them up, which
  stops DNS lookups from leaking from the Ghost-Proxy host.
- Every hop adds a round trip to connection setup, but not to data transfer afterwards.

## Plain HTTP versus CONNECT

For `https://` URLs, clients send `CONNECT host:443` and then speak TLS through the tunnel. The
proxy never sees the content.

For `http://` URLs, the client sends the whole request to the proxy with the full URL
(`GET http://host/path`). Ghost-Proxy rewrites it to the form a web server expects (`GET /path`),
removes headers meant only for the proxy, and forwards it. It also adds `Connection: close`,
which keeps the code simple: one connection carries one request to one server. Real proxies that
reuse connections must handle a second request on the same connection going to a different host.
The cost is a new TCP connection per plain-HTTP request, which matters little now that most
traffic is HTTPS.

## Security model

**What it protects against:**

- **Unauthorised use:** every proxy listener requires a username and a password of at least 12
  characters. The proxy does not start without them. `admission=` and client certificates
  (`caFile=` on a TLS listener) can add a second requirement. Credentials are compared in constant time,
  so response timing reveals neither how much of a guess was correct nor the password length.
- **Online password guessing:** 5 wrong attempts from one IP (or IPv6 /64) lock it out for 60
  seconds after its last attempt.
- **Reaching the proxy host through the proxy:** clients cannot connect to its loopback or
  link-local addresses or the cloud metadata service, so a stolen password does not expose
  services bound to `127.0.0.1` or the instance's cloud credentials. Names are resolved and checked
  before dialling, which also defeats DNS rebinding. `bypass=` extends this to any network or name.
- **Request smuggling:** plain-HTTP request heads with bare CR, NUL or folded lines are rejected
  before anything is forwarded.
- **Eavesdropping and man-in-the-middle:** TLS 1.3 listeners and TLS chain hops. Chain hops always
  verify the certificate against `caFile` or the public CAs and never send the password to an
  unverified server.
- **Resource exhaustion:** at most 4096 concurrent connections, at most 128 unfinished handshakes
  per client IP, a 30-second handshake timeout and a 16 KiB request-head limit. TCP keepalive
  frees the slots of clients that disappeared without closing their connection.
- **Container breakout impact:** the container runs as `nobody`, with a read-only filesystem, no
  Linux capabilities and `no-new-privileges`, on an image with no shell or tools. A bug in the
  proxy gives an attacker very little to work with.
- **Accidental exposure:** the default Compose file publishes ports on `127.0.0.1` only.

**What it does not protect against:**

- **Eavesdropping on non-TLS listeners and hops.** On `http://` and `socks5://`, credentials
  travel essentially in clear text. Use `https://` / `socks5+tls://` (TLS 1.3, certificate always
  verified on chain hops) for anything that crosses an untrusted network.
- **Credential visibility on the host.** With `GHOST_AUTH` the password stays out of `ps`, but root
  and anyone who can run `docker inspect` can still read it. Inline `user:pass@` credentials are
  visible to every local user.
- **Distributed guessing.** The lockout is per IP. An attacker with many addresses gets 5 guesses
  per minute from each one. A random password (`openssl rand -hex 16`) makes this pointless.
- **Slow clients filling the connection cap from many addresses.** One IP can hold at most 128
  unfinished handshakes, but 32 or more attacking addresses together can still fill the 4096
  slots for up to 30 seconds at a time.
- **`tcp://` and `udp://` forwards, and ports opened by BIND.** These have no authentication at
  all. With `bind=true`, any user of a SOCKS5 listener can open a port on the server (any port not in
  use that the OS lets the proxy bind) that anyone can connect to. Enable it
  only for users you would trust with that.
- **Abuse by authorised users, unless you limit it.** By default an authorised client can reach
  everything except the proxy host itself, including the host's private network, and use all the
  bandwidth. Use `bypass=private` (or a whitelist) and `limiter.*` / `climiter=` to narrow that down.

## Differences from go-gost

Ghost-Proxy keeps gost's command line (`-L`, `-F`, the node URL format, `auto` as the default
scheme) so common gost commands work unchanged. It deliberately implements only the core:

| | go-gost | Ghost-Proxy |
|---|---|---|
| Language / runtime | Go | Rust, Tokio |
| Dependencies | many | four (`tokio`, `socket2`, and `tokio-rustls` + `webpki-roots` for the optional `tls` feature) |
| Binary / image | tens of MB | about 2 MB, `scratch` image |
| Protocols | dozens of proxies and transports | HTTP, SOCKS5 (with UDP and BIND), TCP/UDP and remote forwarding |
| Transports | TLS, WebSocket, HTTP/2, gRPC, QUIC, KCP, … | TLS, WebSocket (`ws`, `wss`) and multiplexed WebSocket (`mws`, `mwss`, smux v1) |
| Configuration | CLI, YAML/JSON, web API | CLI only |
| Chaining | yes, chain groups, load balancing, bypass rules | one chain; failover, load balancing and bypass rules per hop |
| UDP over a chain | yes (UDP-over-TCP) | no: UDP is relayed directly |

Being smaller makes Ghost-Proxy easier to audit and gives it a smaller attack surface. If you need
transports beyond TLS and WebSocket, or UDP through a chain, use go-gost for now, or request
those features. The
[reference](reference.md#unsupported-gost-features) lists exactly what is missing.
