# gost compatibility

Ghost-Proxy keeps go-gost's (v3) command line: the `-L` / `-F` flags, the node URL format,
`auto` as the default listener scheme, and gost's parameter names. It also reads gost v3 YAML and
JSON config files with `-C`. Common gost commands and files that use only the supported features
run unchanged. Its transports interoperate with gost's on the wire; `ws`, `wss`, `mws` and `mwss`
were tested in both directions against the `gogost/gost` image.

Why the scope is smaller: [Ghost-Proxy and gost](../explanation/gost.md).

## Supported, as in gost

| Feature | Syntax |
|---|---|
| Listeners | `auto` (default), `http`, `socks5` / `socks`, `https`, `socks5+tls`, `tcp`, `udp`, `rtcp`, `sshd` |
| Transports | `tls`, `ws`, `wss`, `mws`, `mwss` (smux v1), `h2`, `h2c`, `quic`, `kcp`, as `base+transport`; a bare `ws://` … is `auto` on `-L` and `http` on `-F` |
| SSH | `sshd://` listeners (port forwarding with `direct-tcpip`, as `ssh -L` / `ssh -W`) and `sshd://` chain nodes; `privateKeyFile`, `passphrase`, `authorizedKeys`; on chain nodes `hostKey` (gost's `%2B`-escaped form too), plus `hostKeyFile` / `knownHostsFile` and `insecureSkipHostKeyVerify` |
| Chain | `-F` repeated, hops in order; a `-F` node without a scheme is `http` |
| Several nodes per hop | `-F 'socks5://a:1080,b:1080'` |
| Node selection | `strategy=round\|random\|fifo` (and `rr`, `rand`, `ha`), `maxFails=`, `failTimeout=` |
| Split routing | `bypass=` on a chain node, `~` for a whitelist, `*.domain` and `.domain` |
| Destination rules | `bypass=` on a listener |
| Client rules | `admission=` |
| Users | `user:pass@`, `authFile=` in gost's `user password` format |
| Bandwidth and connection limits | `limiter.in`, `limiter.out`, `limiter.conn.in`, `limiter.conn.out`, `climiter` |
| SOCKS5 UDP and BIND | `udp=true`, `bind=true` |
| UDP through a chain | `udp://` and `udp=true` with `-F`, in gost's UDP-over-TCP tunnel (SOCKS5 command `0xF3`) to a `socks5` last hop |
| Port forwarding | `tcp://:port/target`, `udp://:port/target?ttl=`, port ranges, several targets |
| Remote forwarding | `rtcp://:port/target -F socks5://…` |
| TLS files | `certFile`, `keyFile`, `caFile` (and `cert`, `key`, `ca`) |
| WebSocket, HTTP/2 | `path=` (`ws.path`), `host=` (`ws.host`) |
| KCP | `kcp.key`, `kcp.crypt` (`aes`, `aes-192`, `aes-128`, `none`), `kcp.mode`, `kcp.mtu`, `kcp.sndwnd`, `kcp.rcvwnd`, `kcp.nocomp`; FEC packets from gost are read |
| Config files | `-C file.yaml`: `services`, `chains`, `hops`, `authers`, `bypasses`, `admissions`, `limiters` (`$`, `$$`), `climiters` (`$`), `metrics`; see [Command line](cli.md#config-file) |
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
| `quic`, `kcp` chain nodes | any hop | first hop only |
| KCP packets sent | with FEC by default | without FEC (KCP resends lost packets); gost reads them either way |
| Config files | strict about types; unknown keys ignored | unknown keys are errors; `tls.secure` is ignored (always verified) |
| Metrics | gost's metric names | Ghost-Proxy's own: see [Metrics](metrics.md) |
| Logs | levels, JSON | one plain line per event on stderr |
| Configuration | command line, YAML / JSON files, web API, hot reload | command line or one YAML / JSON file; restart to change |

An `sshd` chain node always checks the server's host key, against `hostKey=`, `hostKeyFile=` or
`~/.ssh/known_hosts`. A gost URL without `hostKey=` therefore needs the server in
`~/.ssh/known_hosts`, or one of those parameters (`insecureSkipHostKeyVerify=true` only for tests).

## Not supported

Accepted by go-gost but **not** by Ghost-Proxy:

| Area | Missing |
|---|---|
| Transports | gost's `ssh` transport (its private `gost-tunnel` channel; use `sshd`), gRPC, HTTP/3, obfs, PHT, ICMP, DTLS, yamux, smux v2, WebSocket compression, custom `header=`, QUIC `cipherKey`, KCP's `tcp` (fake TCP) mode, the other KCP ciphers (`sm4`, `tea`, `xor`, `blowfish`, `twofish`, `cast5`, `3des`, `xtea`, `salsa20`), `kcp.configFile` and the other `kcp.*` settings |
| Proxy protocols | relay, Shadowsocks, SNI, SOCKS4 / 4a, the `http2` proxy (the `h2` transport is supported), HTTP/3, DNS proxy |
| Forwarding | `rudp` (reverse UDP), the bind mode of gost's UDP tunnel, gost's multiplexed BIND extension, remote forwarding over SSH (`ssh -R`, gost's `rtcp` over `sshd`) |
| Networking | TUN / TAP, transparent proxy (redirect / tproxy) |
| Operations | web API, hot reload, log levels; in config files: `recorders`, `resolvers`, `hosts`, `ingresses`, `routers`, `sds`, `observers`, `api`, `profiling`, `sockopts`, `interface`, plugins |
| Routing | `hash` strategy, health probes, chain groups, hosts mapping, custom DNS resolvers, request-rate limits, per-IP limits |
| Auth | plugins, reloading users without a restart |
| Client addresses | the PROXY protocol, `X-Forwarded-For` |

A gost command that uses one of these fails at startup with `unknown parameter`,
`unknown transport` or `unsupported … scheme`, and a config file with `… is not supported here`,
never silently.
