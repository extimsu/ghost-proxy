# Ghost-Proxy and go-gost

Ghost-Proxy is a Rust re-implementation of the core of [go-gost](https://github.com/go-gost/gost),
the Go proxy and tunnel toolkit. This page explains what was kept, what was left out on purpose,
and where the two behave differently by design. The exact list of options gost has and
Ghost-Proxy does not is in the [gost compatibility reference](../reference/gost-compatibility.md).

## What was kept: the command line and the wire

gost's command line is its best idea: one flag per listener (`-L`) and per chain hop (`-F`), and
everything about a node in one URL:

```
scheme+transport://user:pass@host:port/target?key=value&key=value
```

Ghost-Proxy keeps that language, so common gost commands work unchanged:

- `-L`, `-F` and `-metrics`, the node URL format, `auto` as the default scheme, and a `-F` node
  without a scheme speaking HTTP.
- The schemes `http`, `https`, `socks5` (and `socks`), `tcp`, `udp` and `rtcp`, and the
  transports `tls`, `ws`, `wss`, `mws` and `mwss`. A bare `ws://` (or `wss`, `mws`, `mwss`) is
  `auto` on `-L` and `http` on `-F`, as in gost.
- Parameter names: `bypass`, `admission`, `authFile` (with gost's `user password` file format),
  `limiter.in`/`out`/`conn.in`/`conn.out`, `climiter`, `strategy`, `maxFails`, `failTimeout`,
  `path`, `host`, `ttl`, `udp`, `bind`, `certFile`, `keyFile`, `caFile`.
- Several nodes in one hop (`a:1,b:2`), several targets for a forward, and port ranges.

The protocols on the wire are the same too, and the two interoperate in both directions: a
Ghost-Proxy client through a gost server, and a gost client through a Ghost-Proxy server, over
every shared transport, including the smux multiplexing of `mws`/`mwss`. The interoperability
tests run against the `gogost/gost` Docker image.

So you can replace one end of an existing gost setup with Ghost-Proxy, or mix them in a chain.

## What was left out, and why

gost is a toolkit with dozens of protocols and transports, configuration files, a web API, and
plugins. Ghost-Proxy implements the part most deployments use, and stops there:

| Left out | Why |
|---|---|
| UDP through a TCP chain (UDP over TCP) | it makes UDP reliable and ordered, so one lost packet stalls everything behind it, which is worse than no proxy for what people send over UDP. See [UDP, BIND and remote forwarding](udp-and-bind.md#why-not-through-a-chain). |
| `rudp` (reverse UDP forwarding) | rarely used, and needs UDP over a chain |
| yamux, smux version 2 | gost's `mws` uses smux version 1 by default; one multiplexer is enough |
| QUIC, KCP, HTTP/2, gRPC, SSH, obfs and other transports | each is a large protocol, or a large dependency; TLS and WebSocket cover getting through firewalls |
| Shadowsocks, SOCKS4, relay, SNI and other proxy protocols | HTTP and SOCKS5 are what applications speak |
| YAML/JSON configuration, web API, hot reload | the command line is the configuration; a restart is the reload. Nothing to secure, nothing to parse. |
| TUN/TAP, transparent proxying | system-level networking with its own privileges and failure modes |

Each item was weighed against the same question: does it pay for the code, the attack surface
and the dependencies it brings? A proxy sits on the edge of a network, handles passwords, and is
attacked constantly. Every line in it is a line someone has to trust. Ghost-Proxy is about 3,400
lines of Rust with four dependencies, small enough for one person to read in full. That is the
feature it was built for.

If you need something from the list, use gost for that part. The two can be chained.

## Where it behaves differently on purpose

Some defaults are stricter than gost's, because a proxy that is safe only when configured
carefully will sooner or later be configured carelessly:

- **No proxy without a password.** gost happily runs an open proxy; Ghost-Proxy refuses to start
  a proxy listener without credentials, and requires passwords of at least 12 characters.
- **The proxy host is off limits.** Proxy listeners refuse destinations on the host itself
  (loopback, link-local, cloud metadata), unless you add `allowLocal=true`. See the
  [security model](security-model.md#reaching-the-proxy-host-through-the-proxy).
- **Chain hops always verify certificates.** A TLS hop checks the server's certificate against
  `caFile=` or the public CAs, and there is no option to skip that. In gost, verification of
  chain nodes is something you ask for with `secure=true`.
- **TLS 1.3 only** on listeners.
- **Mistakes stop the program.** An unknown parameter, a parameter that does nothing where it
  was given (for example `udp=true` on an HTTP listener), or a malformed rule file is an error at
  startup, not a warning or a silently ignored option.
- **Brute-force lockout** of a client after 5 wrong passwords, built in.
- **The `private` keyword** in rule lists names the private networks
  (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7) in one word.

And some things are simpler:

- One chain per process, given by the `-F` flags in order, instead of gost's named chains,
  chain groups and hop selectors.
- Failover and load balancing are per hop: `strategy=round|random|fifo` (and gost's aliases),
  `maxFails`, `failTimeout`. There is no `hash` strategy and no active health check; see
  [failover](failover.md#why-there-is-no-active-health-check).
- Metrics have names of their own (`ghost_listener_*`, `ghost_chain_node_*`), listed in the
  [metrics reference](../reference/metrics.md).
- Logs are one line per tunnel or error on standard error, with no levels.

## Side by side

| | go-gost | Ghost-Proxy |
|---|---|---|
| Language, runtime | Go | Rust, Tokio |
| Dependencies | many | four (`tokio`, `socket2`, and `tokio-rustls` + `webpki-roots` for the optional `tls` feature) |
| Binary, image | tens of MB | about 2 MB, `scratch` image |
| Proxy protocols | dozens | HTTP, SOCKS5 (with UDP ASSOCIATE and BIND) |
| Forwarding | TCP, UDP, remote TCP and UDP, … | TCP, UDP, remote TCP, port ranges |
| Transports | TLS, WebSocket, HTTP/2, gRPC, QUIC, KCP, SSH, … | TLS, WebSocket (`ws`, `wss`), multiplexed WebSocket (`mws`, `mwss`, smux v1) |
| Configuration | command line, YAML/JSON, web API | command line |
| Chains | named chains, groups, selectors, bypass | one chain; several nodes per hop with failover and balancing; bypass per hop |
| UDP over a chain | yes (UDP over TCP) | no: UDP is relayed directly |
| Defaults | permissive | strict (see above) |

## Further reading

- [gost compatibility reference](../reference/gost-compatibility.md): every gost option and
  whether Ghost-Proxy supports it.
- [How Ghost-Proxy is built](architecture.md)
