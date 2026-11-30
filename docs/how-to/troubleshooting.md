# How to troubleshoot

Find the symptom, then the message ghost-proxy logged, in the tables below. All messages are
exact, with `…` for the parts that vary. ghost-proxy logs to stderr: `journalctl -u ghost-proxy -o
cat`, `docker logs <container>` or `docker compose logs`. Every startup error is listed in
[Errors](../reference/errors.md), and every log line in [Logging](../reference/logging.md).

- [It does not start](#it-does-not-start)
- [Clients are refused](#clients-are-refused)
- [Connections fail beyond the proxy](#connections-fail-beyond-the-proxy)
- [TLS problems](#tls-problems)
- [WebSocket problems](#websocket-problems)
- [Forwarding, UDP and BIND problems](#forwarding-udp-and-bind-problems)
- [Nothing in the log](#nothing-in-the-log)
- [Collect information for a bug report](#collect-information-for-a-bug-report)

---

## It does not start

The process prints `error: <message>` followed by the usage text and exits with status 2.

| Message | Cause | Fix |
|---|---|---|
| `auto://0.0.0.0:8080 has no credentials: add user:pass@, authFile= or set GHOST_AUTH` | A proxy listener without credentials | Set `GHOST_AUTH=user:password`, or add `authFile=` |
| `password must be 12-255 bytes (user "a")` | A password shorter than 12 bytes, in `GHOST_AUTH`, a URL or an auth file | Use `openssl rand -hex 16` |
| `GHOST_AUTH must be user:pass` | `GHOST_AUTH` has no `:` | `GHOST_AUTH=alice:password…` |
| `user "alice" is listed twice` | The same user twice in an auth file (or in the file and the URL) | Remove one |
| `unknown parameter "bypas" in "…"` | A typo, or a parameter ghost-proxy does not have | See [Parameters](../reference/parameters.md) |
| `udp= is not valid on http:// listeners` | A parameter in a place where it would do nothing | Move it to the right node, or remove it |
| `parameter "bypass" given twice in "…"` | Repeated parameter | Combine the values: `bypass=a,b` |
| `certFile/keyFile/caFile need a TLS scheme (https:// or socks5+tls://), not http://` | TLS files on a non-TLS scheme | Use `https://`, `socks5+tls://`, `wss://` or `mwss://` |
| `https://0.0.0.0:8443 needs certFile= and keyFile=` | A TLS listener without a certificate | Add both |
| `key.pem: no certificates found` | `certFile=` points at the key, or at a file without `BEGIN CERTIFICATE` | Swap the files / fix the path |
| `chain node h:1: certFile= and keyFile= go together` | A client certificate without its key, or the other way round | Give both |
| `auto mode cannot use TLS: use https://, socks5+tls:// or wss://` | `auto+tls://` | Pick one protocol for TLS, or use `wss://` (auto inside WebSocket) |
| `tcp+ws://: transports carry http, socks5 or auto only` | A transport on a forward listener | Forwards take no transport. Run the transport on the proxy side |
| `UDP goes through a -F chain only if its last hop is socks5:// (with udp=true on that server)` | UDP with a chain that does not end in SOCKS5 | End the chain with a `socks5…://` hop whose server has `udp=true` |
| `a quic or kcp chain node must be in the first hop` | `quic` or `kcp` after another `-F` | Make it the first `-F` |
| `sshd://0.0.0.0:2222 needs privateKeyFile= (its SSH host key)` | An `sshd://` listener without a host key | `ssh-keygen -t ed25519 -N '' -f host_key`, then `privateKeyFile=host_key` |
| `sshd://bastion:22 needs user@ (with :password or privateKeyFile=)` | An `sshd` chain node without a user | `sshd://me@bastion:22?privateKeyFile=…` |
| `-C cannot be combined with -L or -F` | A config file and flags together | Put the listeners and chains in the file |
| `<file>: services[0]: "…" is not supported here` | A key in the config file that ghost-proxy does not know | See [Config file](../reference/cli.md#config-file) |
| `rtcp:// needs a -F chain whose last hop is socks5:// (with bind=true on that server)` | `rtcp://` without a SOCKS5 last hop | Add `-F socks5…://` |
| `tcp:// listener needs a /host:port target` | A forward without a target | `tcp://:2222/host:22` |
| `unsupported chain scheme tcp` | A forward scheme in `-F` | Chain nodes are `http` or `socks5`, with any transport |
| `unknown transport "ssh" in "…" (use tls, ws, wss, mws, mwss, h2, h2c, quic or kcp)` | A transport ghost-proxy does not have (gost's `ssh` transport: use `sshd://` instead), or one left out of this build | See [gost compatibility](../reference/gost-compatibility.md) |
| `invalid host:port in "…"` | Missing `:` before the port, or a trailing comma | `host:port`, `:port`, `[::1]:port` |
| `port range 41140-43000 is larger than 1024 ports` | A range over 1024 ports | Split it into several `-L` |
| `bypass: bad rule "bad_rule!"` | A rule that is not an address, network, name or file | See [Rules](../reference/rules.md) |
| `authFile: missing.txt: No such file or directory (os error 2)` | Wrong path, or the file is not mounted into the container | Check the path and the volume |
| `path: must start with /` | `path=ws` | `path=/ws` |
| `strategy: "best" is not round, random or fifo` / `failTimeout: bad duration "5x" (use e.g. 30s, 500ms)` / `limiter.in: bad size "fast" (use e.g. 512KB, 10MB)` / `udp: "yes" is not true or false` | A bad value | Use the format in the message |
| `bind 0.0.0.0:80: Permission denied (os error 13)` | A port below 1024 without the capability (Linux) | Use a port ≥ 1024, `AmbientCapabilities=CAP_NET_BIND_SERVICE` ([systemd](operations.md#run-it-as-a-systemd-service)), or Docker |
| `bind 0.0.0.0:8080: Address in use (os error 98)` | Another process, or a second `-L`, has the port | `ss -ltnp \| grep :8080` |
| `this binary was built without TLS support (cargo feature "tls")` | A `--no-default-features` build with a TLS node | Use the release binary or image |

## Clients are refused

| Client sees | Log (`<client>: …`) | Cause | Fix |
|---|---|---|---|
| `407` | `http: proxy authentication required` | No credentials sent. Normal on a browser's first request | Configure the credentials in the client |
| `407` | `http: proxy authentication failed` | Wrong user or password | Check them. On an `authFile=` listener, `GHOST_AUTH` does not apply |
| SOCKS5 auth error | `socks5: authentication failed` | Wrong user or password | As above |
| SOCKS5 "no acceptable methods" | `socks5: no acceptable auth method` | The client offers no username/password auth (Firefox, Chrome) | Use the HTTP proxy, or a client that sends SOCKS5 passwords |
| Connection closed at once, no answer | — (nothing) | Locked out after 5 failures (60 s), refused by `admission=`, or over `climiter` / 128 handshakes / 4096 connections | Wait a minute; check `ghost_listener_dropped_total`; check `admission=` |
| Everyone locked out at once | — | Behind a reverse proxy or CDN, all clients share its address, and one client's wrong passwords lock out all ([details](security.md#keep-password-guessing-in-check-behind-a-reverse-proxy)) | Terminate TLS in ghost-proxy, or keep the client address at the load balancer |
| `403` / SOCKS5 reply `0x02` | `192.168.1.1:80: destination not allowed` | The listener's `bypass=`, or the built-in protection of the proxy host (loopback, link-local, metadata) | Change `bypass=`, or add `allowLocal=true` for the proxy host's own services |
| Connection closed | `invalid utf-8 sequence of 1 bytes from index 4` | A TLS client (an `https://` proxy URL, a `+tls` hop) on a plain `http://` listener | Use the TLS listener, or `http://` in the client |
| `400 Bad Request` | `http: malformed request head` | Not an HTTP proxy request: the wrong protocol on an `http://` listener | Match the scheme to the client |
| Connection reset | `socks: unsupported version 67` | An HTTP client on a `socks5://` listener | Use `auto` (no scheme) to serve both, or fix the client |
| — | `tls: received corrupt message of type InvalidContentType` | A plain client on a TLS listener | Use `https://` / TLS in the client |
| Hangs, then fails after 30 s | `handshake timed out` | The client or the chain took longer than 30 s, or the client speaks a protocol the listener waits on (a SOCKS5 client on an `http://` listener, TLS to a plain `ws://` one) | Match the schemes; check the chain |

## Connections fail beyond the proxy

The client gets `502 Bad Gateway`, SOCKS5 reply `0x05` / `0x04`, or the connection closes.

| Log (`<client>: …`) | Cause | Fix |
|---|---|---|
| `dial example.com:443: timed out` / `dial 10.0.0.2:1080: timed out` | The destination or the first hop did not answer in 10 s | Firewall, routing, the host is down |
| `Connection refused (os error 61)` (111 on Linux) | Nothing listens on the destination or hop port | Check the port |
| `failed to lookup address information: …` / `resolve host:443: no addresses` | The name does not resolve where the proxy runs | Check DNS on the proxy host (or the container) |
| `socks5 10.0.0.2:1080: connect 10.0.0.3:8080 failed (code 5)` | That hop could not connect onwards (`5` refused, `4` host unreachable, `3` network unreachable) | Look at the next hop |
| `socks5 10.0.0.2:1080: connect …:… failed (code 2)` | That hop's policy refused the destination. Also when the next hop is on that hop's own loopback | `bypass=` on that hop, or `allowLocal=true` there |
| `http 10.0.0.3:8080: CONNECT example.com:443 refused: HTTP/1.1 407 Proxy Authentication Required` | Wrong credentials for that hop | Fix the `user:pass@` in `-F` |
| `socks5 10.0.0.2:1080: authentication failed` / `socks5 …: auth method rejected` | Wrong or missing credentials for a SOCKS5 hop | Fix or add `user:pass@` in `-F` |
| `Broken pipe (os error 32)`, `unexpected end of file`, `Connection reset by peer` | The hop closed the connection during the handshake: wrong protocol or transport for that hop, or it refused you silently (lockout, `admission=`) | Check the hop's log. Match `http`/`socks5` and the transport |

Through a chain with several nodes per hop, failed attempts are retried and not logged. Only the
last error is logged. `ghost_chain_node_failures_total` shows which node failed.

## TLS problems

| Log | Cause | Fix |
|---|---|---|
| `tls vps:8443: invalid peer certificate: UnknownIssuer` | The server's certificate is not signed by a public CA, and the hop has no `caFile=` | Add `caFile=` with the server's certificate or CA |
| `tls vps:8443: invalid peer certificate: BadSignature` | `caFile=` is a different certificate or CA than the server's | Use the right file |
| `tls 127.0.0.1:8443: invalid peer certificate: certificate not valid for name "127.0.0.1"; certificate is only valid for DnsName("proxy.example.com")` | The address in `-F` is not in the certificate's `subjectAltName` | Connect by the certificate's name, or reissue it with that IP or name |
| `tls …: invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))` | A self-signed certificate marked as a CA (the `openssl` default) | Reissue with `basicConstraints=critical,CA:FALSE` ([how](security.md#encrypt-the-proxy-with-tls)) |
| `tls …: tls handshake eof` | A TLS hop pointed at a plain listener | Use the right port or scheme |
| Server: `tls: peer sent no certificates`; client: `received fatal alert: CertificateRequired` | The listener has `caFile=` (mutual TLS) and the client sent no certificate | Add `certFile=` and `keyFile=` to the client |
| Server: `tls: received fatal alert: UnknownCA` / `CertificateUnknown` | The client does not trust the server's certificate | Give the client the CA (`--proxy-cacert`, `caFile=`) |
| Clients fail after the certificate was renewed | The proxy still serves the old certificate: certificates are read at startup | Restart the proxy after renewal |

## WebSocket problems

| Log | Cause | Fix |
|---|---|---|
| Client: `ws host:443/x: server answered 404 instead of 101`; server: `ws: GET /x: not the WebSocket path /api/stream` | `path=` differs between the two sides, or the reverse proxy does not forward that path | Same `path=` on both, and in the reverse proxy |
| Client: `ws …: server answered 400 instead of 101`; server: `ws: not a WebSocket upgrade` | A reverse proxy dropped the `Upgrade` / `Connection` headers | Add them ([nginx](transports.md#run-it-behind-nginx)) |
| Client: `ws …: server answered 407 instead of 101` | A WebSocket client pointed at a plain `http://` listener | Point it at the `ws`/`mws` listener |
| Client: `ws …: server answered 502 instead of 101` | The reverse proxy cannot reach ghost-proxy | Check the reverse proxy's upstream address |
| `Broken pipe` / `unexpected end of file` right after connecting; server: `http: malformed request head` | `ws` on one side, `mws` on the other | Use the same transport on both sides |
| `mux: keepalive timeout` | No data or keepalive for 30 s on an `mws` session: the network or a middlebox dropped it | It reconnects by itself. Check the reverse proxy's timeouts |
| `mux: too many streams` | 1024 streams on one session | Spread over several nodes |
| Tunnels through `ws` die after a minute or so of silence | A reverse proxy or CDN closes idle WebSockets | Raise its timeout (`proxy_read_timeout`), or use `mws`, which sends a keepalive every 10 s |

## Forwarding, UDP and BIND problems

| Symptom / log | Cause | Fix |
|---|---|---|
| `rtcp 0.0.0.0:8022: socks5 vps:1080: bind 0.0.0.0:8022 failed (code 2); retrying in 2s`; server: `socks5: BIND is not enabled (bind=true)` | The server's SOCKS5 listener lacks `bind=true` | Add it |
| `rtcp …: …: bind … failed (code 1)` | The server cannot open the port: in use, below 1024, or the `rtcp://` host is a name | Pick a free port, use an IP address in the `rtcp://` address |
| `rtcp …: Connection refused (os error 61); retrying in …` | The server is down or restarting | Nothing: it reconnects, with waits up to 30 s |
| The `rtcp://` port is open on the server but connections close at once; `rtcp://` side logs `<from>: rtcp -> 127.0.0.1:22: Connection refused …` | The target on the `rtcp://` side refuses | Check the target address on the `rtcp://` side |
| SOCKS5 UDP ASSOCIATE refused with `0x02`; log: `socks5: UDP is not enabled (udp=true)` | The listener lacks `udp=true` | Add it |
| `udp://` through a chain: `<client>: udp <target>: socks5 …: udp tunnel 0.0.0.0:0 failed (code 2)` | The chain's last hop lacks `udp=true` | Add it on that server |
| `sshd …: unknown host key SHA256:…` | The SSH server's key is not in `known_hosts` and not in `hostKey=`, or it changed | Check the fingerprint on the server (`ssh-keygen -lf`), then add `hostKey=SHA256:…` |
| `sshd …: authentication failed` | The SSH server refused the key and password | Check the user, `privateKeyFile=` and the server's `authorized_keys` |
| `sshd …: <target>: AdministrativelyProhibited` | The SSH server does not allow TCP forwarding | `AllowTcpForwarding yes` in `sshd_config` |
| `quic …: handshake timed out`, or `kcp` tunnels that time out | UDP to the server is blocked, or (KCP) `kcp.key` / `kcp.crypt` differ | Open the UDP port; use the same key and cipher on both sides |
| `h2 …: tunnel refused: 400 Bad Request` | `path=` differs between the `h2` client and server | Use the same `path=`, or none, on both |
| UDP ASSOCIATE succeeds but no datagrams come back | The relay port (random) is blocked by a firewall, or the container's port is not reachable | Allow inbound UDP on the ephemeral ports, `network_mode: host` |
| A `tcp://` port accepts and closes at once | Every target refused (the log shows the last error, e.g. `Connection refused`), or `admission=` / `climiter` dropped it (no log line) | Check the targets and `ghost_listener_dropped_total` |

## Nothing in the log

Some things are deliberately not logged:

- Connections that close without sending a byte, such as TCP health checks and port scans.
- Clients dropped before the handshake: lockout, `admission=`, `climiter`, the 4096-connection and
  128-handshake limits. They count in `ghost_listener_dropped_total`.
- Retries inside a chain hop.

If a client fails and nothing is logged at all, the connection did not reach the process. Check
the port, the firewall, Docker's port mapping (`docker port <container>`) and that the listener
is not bound to `127.0.0.1` only.

## Collect information for a bug report

```sh
ghost-proxy --version
# the command line, with passwords replaced
# the log lines around the failure
curl -s http://127.0.0.1:9100/metrics | grep -v '^#'     # if -metrics is on
```

Report security problems privately, as described in `SECURITY.md`.
