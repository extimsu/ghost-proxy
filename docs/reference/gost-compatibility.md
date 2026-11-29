# gost compatibility

Ghost-Proxy keeps go-gost's (v3) command line: the `-L` / `-F` flags, the node URL format,
`auto` as the default listener scheme, and gost's parameter names. Common gost commands that use
only the supported features run unchanged. Its transports interoperate with gost's on the wire;
`ws`, `wss`, `mws` and `mwss` were tested in both directions against the `gogost/gost` image.

Why the scope is smaller: [Ghost-Proxy and gost](../explanation/gost.md).

## Supported, as in gost

| Feature | Syntax |
|---|---|
| Listeners | `auto` (default), `http`, `socks5` / `socks`, `https`, `socks5+tls`, `tcp`, `udp`, `rtcp` |
| Transports | `tls`, `ws`, `wss`, `mws`, `mwss` (smux v1), as `base+transport`; a bare `ws://` … is `auto` on `-L` and `http` on `-F` |
| Chain | `-F` repeated, hops in order; a `-F` node without a scheme is `http` |
| Several nodes per hop | `-F 'socks5://a:1080,b:1080'` |
| Node selection | `strategy=round\|random\|fifo` (and `rr`, `rand`, `ha`), `maxFails=`, `failTimeout=` |
| Split routing | `bypass=` on a chain node, `~` for a whitelist, `*.domain` and `.domain` |
| Destination rules | `bypass=` on a listener |
| Client rules | `admission=` |
| Users | `user:pass@`, `authFile=` in gost's `user password` format |
| Bandwidth and connection limits | `limiter.in`, `limiter.out`, `limiter.conn.in`, `limiter.conn.out`, `climiter` |
| SOCKS5 UDP and BIND | `udp=true`, `bind=true` |
| Port forwarding | `tcp://:port/target`, `udp://:port/target?ttl=`, port ranges, several targets |
| Remote forwarding | `rtcp://:port/target -F socks5://…` |
| TLS files | `certFile`, `keyFile`, `caFile` (and `cert`, `key`, `ca`) |
| WebSocket | `path=` (`ws.path`), `host=` (`ws.host`) |
| Metrics | `-metrics [host]:port` |

## Different from gost

| Behaviour | gost | Ghost-Proxy |
|---|---|---|
| Credentials on proxy listeners | optional | mandatory; passwords at least 12 bytes; `GHOST_AUTH` for listeners without their own |
| Destinations on the proxy host (loopback, link-local, cloud metadata) | allowed | refused unless `allowLocal=true` |
| Unknown or misplaced parameters | ignored | a startup error |
| TLS listener without certificate files | a generated self-signed certificate | a startup error |
| TLS listener versions | 1.2 and 1.3 | 1.3 only |
| TLS chain node certificate | not verified unless `secure=true` | always verified, against `caFile=` or the bundled public roots; no option to skip |
| Rule lists | comma-separated | comma-separated, or a file path starting with `/`, `./` or `../` |
| Name resolution for direct connections | resolve, then dial | resolve, check every address against the policy, dial only allowed ones (DNS-rebinding safe) |
| Brute-force protection | none built in | 5 failures per IP (IPv6 /64) ban it for 60 s |
| BIND (used by `rtcp://`) | standard BIND, and gost's own multiplexed BIND between gost peers | standard RFC 1928 BIND only; the address must be an IP |
| mws sessions per chain node | configurable (`mux.*`) | one session per first-hop node; no `mux.*` parameters |
| Metrics | gost's metric names | Ghost-Proxy's own: see [Metrics](metrics.md) |
| Logs | levels, JSON | one plain line per event on stderr |
| Configuration | command line, YAML / JSON files, web API, hot reload | command line only; restart to change |

## Not supported

Accepted by go-gost but **not** by Ghost-Proxy:

| Area | Missing |
|---|---|
| Transports | HTTP/2, gRPC, QUIC, KCP, SSH, obfs, PHT, ICMP, yamux, smux v2, WebSocket compression, custom `header=` |
| Proxy protocols | relay, Shadowsocks, SNI, SOCKS4 / 4a, HTTP/3, DNS proxy |
| Forwarding | `rudp` (reverse UDP), UDP through a `-F` chain (gost's UDP-over-TCP), gost's multiplexed BIND extension |
| Networking | TUN / TAP, transparent proxy (redirect / tproxy) |
| Operations | YAML / JSON configuration files, web API, hot reload, log levels |
| Routing | `hash` strategy, health probes, chain groups, hosts mapping, custom DNS resolvers, request-rate limits, per-IP limits |
| Auth | plugins, reloading users without a restart |
| Client addresses | the PROXY protocol, `X-Forwarded-For` |

A gost command that uses one of these fails at startup with `unknown parameter`,
`unknown transport` or `unsupported … scheme`, never silently.
