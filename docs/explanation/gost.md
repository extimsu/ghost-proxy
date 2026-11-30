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
- The schemes `http`, `https`, `socks5` (and `socks`), `tcp`, `udp`, `rtcp` and `sshd`, and the
  transports `tls`, `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic` and `kcp`. A bare `ws://` (or
  any other transport alone) is `auto` on `-L` and `http` on `-F`, as in gost.
- Parameter names: `bypass`, `admission`, `authFile` (with gost's `user password` file format),
  `limiter.in`/`out`/`conn.in`/`conn.out`, `climiter`, `strategy`, `maxFails`, `failTimeout`,
  `path`, `host`, `ttl`, `udp`, `bind`, `certFile`, `keyFile`, `caFile`, the `kcp.*` settings and
  the SSH key parameters.
- Several nodes in one hop (`a:1,b:2`), several targets for a forward, and port ranges.
- gost v3's YAML / JSON config files (`-C`), for the services, chains, users, rules and limits
  this list covers. A config file is turned into the same node URLs, so it is checked as strictly
  as the command line.

The protocols on the wire are the same too, and the two interoperate in both directions: a
Ghost-Proxy client through a gost server, and a gost client through a Ghost-Proxy server, over
every shared transport, including the smux multiplexing of `mws`/`mwss`, gost's UDP-over-TCP
tunnel, and KCP as kcp-go frames it. The WebSocket transports are tested against the
`gogost/gost` Docker image.

So you can replace one end of an existing gost setup with Ghost-Proxy, or mix them in a chain.

## What was left out, and why

gost is a toolkit with dozens of protocols and transports, a web API, and plugins. Ghost-Proxy
implements the part most deployments use, and stops there:

| Left out | Why |
|---|---|
| `rudp` (reverse UDP forwarding) | rarely used |
| yamux, smux version 2 | gost's `mws` uses smux version 1 by default; one multiplexer is enough |
| gost's `ssh` transport | it uses a private SSH channel type (`gost-tunnel`) that the Rust SSH library cannot open; `sshd`, which uses standard port forwarding, works with gost and with OpenSSH |
| gRPC, obfs, PHT, ICMP and other transports | each is a large protocol, or a large dependency, for few users; TLS, WebSocket, HTTP/2, QUIC and KCP cover getting through firewalls and lossy links |
| KCP's other ciphers, fake TCP mode and FEC sending | AES (or nothing) is the one worth having; FEC is optional in kcp-go, and KCP resends what is lost |
| Shadowsocks, SOCKS4, relay, SNI and other proxy protocols | HTTP and SOCKS5 are what applications speak |
| web API, hot reload, most of gost's config sections | the command line or one file is the configuration; a restart is the reload. Nothing to secure. |
| TUN/TAP, transparent proxying | system-level networking with its own privileges and failure modes |

Each item was weighed against the same question: does it pay for the code, the attack surface
and the dependencies it brings? A proxy sits on the edge of a network, handles passwords, and is
attacked constantly. Every line in it is a line someone has to trust. Ghost-Proxy is about 5,800
lines of Rust. Its core (HTTP, SOCKS5, TLS, WebSocket) needs four dependencies; HTTP/2, QUIC, KCP,
SSH and config files each bring their own, as cargo features you can leave out of a build. That
is the feature it was built for.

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
  chain nodes is something you ask for with `secure=true`. An `sshd` hop checks the server's
  host key against `known_hosts` or `hostKey=` the same way.
- **TLS 1.3 only** on listeners.
- **Mistakes stop the program.** An unknown parameter, a parameter that does nothing where it
  was given (for example `udp=true` on an HTTP listener), an unknown key in a config file, or a
  malformed rule file is an error at startup, not a warning or a silently ignored option.
- **Brute-force lockout** of a client after 5 wrong passwords, built in.
- **The `private` keyword** in rule lists names the private networks
  (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7) in one word.

And some things are simpler:

- One chain per process on the command line, given by the `-F` flags in order. A config file can
  name several chains, one per service, but there are no chain groups or hop selectors.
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
| Dependencies | many | four for the core (`tokio`, `socket2`, `tokio-rustls`, `webpki-roots`), more for each optional feature |
| Binary, image | tens of MB | about 6 MB (about 1.2 MB with `--no-default-features`), `scratch` image |
| Proxy protocols | dozens | HTTP, SOCKS5 (with UDP ASSOCIATE and BIND) |
| Forwarding | TCP, UDP, remote TCP and UDP, SSH, … | TCP, UDP, remote TCP, port ranges, SSH port forwarding (`sshd`) |
| Transports | TLS, WebSocket, HTTP/2, gRPC, QUIC, KCP, SSH, … | TLS, WebSocket (`ws`, `wss`), multiplexed WebSocket (`mws`, `mwss`, smux v1), HTTP/2 (`h2`, `h2c`), QUIC, KCP |
| Configuration | command line, YAML/JSON, web API | command line, or a YAML/JSON file |
| Chains | named chains, groups, selectors, bypass | one chain on the command line, named chains in a file; several nodes per hop with failover and balancing; bypass per hop |
| UDP over a chain | yes (UDP over TCP) | yes (the same UDP over TCP), to a SOCKS5 last hop |
| Defaults | permissive | strict (see above) |

## Further reading

- [gost compatibility reference](../reference/gost-compatibility.md): every gost option and
  whether Ghost-Proxy supports it.
- [How Ghost-Proxy is built](architecture.md)
