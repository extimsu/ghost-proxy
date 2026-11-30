# Errors

## Startup errors

A startup error is printed to stderr as `error: <message>`, followed by a blank line and the usage
text, and the process exits with code `2`. Nothing has been bound yet, except for bind errors of
later listeners (earlier ones are closed when the process exits).

In the messages below, `…` stands for the value you gave, quoted as you gave it.

### Command line

| Message | Cause | Fix |
|---|---|---|
| `at least one -L is required (or -C with a config file)` | No listener, and no `-C` | Add `-L <node>`, or `-C <file>`. |
| `-C cannot be combined with -L or -F` | `-C` with `-L` or `-F` | Put everything in the file, or nothing. `-metrics` may be combined. |
| `-L needs a value` (also `-F`, `-C`, `-metrics`, `--metrics`) | The flag is the last argument | Give the value as the next argument. |
| `unknown flag <arg>` | An argument that is not a flag where a flag was expected, such as `-L=:8080`, a misspelt flag, or an unquoted node URL that the shell split | Use `-L :8080`; quote node URLs. |
| `GHOST_AUTH must be user:pass` | `GHOST_AUTH` is set but contains no `:`, or is set to an empty string | Set it to `user:password`, or unset it. |

### Node URL

| Message | Cause | Fix |
|---|---|---|
| `unknown transport "grpc" in "…" (use tls, ws, wss, mws, mwss, h2, h2c, quic or kcp)` | The part after `+` in the scheme is not a transport, or its cargo feature is not in this build (`h2`, `h2c`, `quic`, `kcp`) | Use one of the listed transports, or a build with that feature. |
| `credentials too long in "…"` | The user or the password is longer than 255 bytes | Shorten it. |
| `bad parameter "…" in "…"` | A parameter without `=` | Write `key=value`. |
| `unknown parameter "…" in "…"` | A misspelt or unsupported parameter name (names are case-sensitive) | See [Parameters](parameters.md). |
| `parameter "…" given twice in "…"` | The same parameter, or a parameter and its alias, twice | Give it once. |
| `invalid host:port in "…"` | An address without `:port`, or a port that is not a number from 0 to 65535, or a range with `lo` > `hi` | Write `host:port` or `:port`. |
| `a port range cannot be combined with a list of addresses in "…"` | A listen range with several listen addresses, or a target range with several targets | Use a range or a list, not both. |
| `<listener>: a target port range needs a listen port range` | `tcp://:8000/h:9000-9009` | Give a listen range of the same size. |
| `port range <lo>-<hi> is larger than 1024 ports` | Too many ports | Split it into several `-L`. |
| `port ranges <lo>-<hi> and <lo>-<hi> differ in size` | The listen and target ranges have different lengths | Make them the same length, or give one target port. |
| `path: must start with /` (or `ws.path:`) | `path=ws` | Write `path=/ws`. |
| `kcp.crypt: "…" is not supported (aes, aes-192, aes-128, none)`, `kcp.mode: "…" is not normal, fast, fast2 or fast3`, `kcp.mtu: must be 100-1500`, `kcp.…: "…" is not a number`, `kcp.sndwnd: too large`, `kcp.nocomp: "…" is not true or false` | A bad [`kcp.*`](parameters.md#kcp) value | Use a value from the message. |

### Parameter values

Each is prefixed with the parameter name as given, for example `limiter.in: bad size "5X" …`.

| Message | Cause |
|---|---|
| `bad size "…" (use e.g. 512KB, 10MB)` | Unknown unit in a `SIZE` |
| `bad size "…"` | A `SIZE` that is zero, has no digits, or overflows |
| `bad duration "…" (use e.g. 30s, 500ms)` | A `DURATION` with an unknown unit, no digits, or an overflow |
| `must be a positive number` | `climiter`, `maxFails` not a whole number above 0 |
| `"…" is not true or false` | `allowLocal`, `udp`, `bind`, `insecureSkipHostKeyVerify` not `true`/`false`/`1`/`0` |
| `"…" is not round, random or fifo` | `strategy` |
| `bad rule "…"` | A `bypass` / `admission` rule that is not an address, network, `private` or valid name |
| `bad prefix length in "…"` | A network prefix that is not a number, or longer than 32 / 128 |
| `empty rule list` | A rule list or file without rules |
| `<path>: <OS error>` | A rule file (`bypass=`, `admission=`) or `authFile=` that cannot be read |
| `<path>:<line>: expected "user password"` | An `authFile` line without exactly two fields |
| `<path>: no users` | An `authFile` with only comments and blank lines |

### Listeners

| Message | Cause | Fix |
|---|---|---|
| `only -F chain nodes take several addresses (a:1,b:2)` | A comma-separated address list on `-L` | Use one `-L` per address. |
| `<name>://: transports carry http, socks5 or auto only` | `tcp+ws://`, `udp+wss://`, `tcp+quic://`, … | Put a proxy listener on the transport, or forward with plain `tcp://`. |
| `sshd:// runs on TCP: no TLS or other transport` | `sshd+tls://`, or an `sshd` chain node with a transport | Use plain `sshd://`: SSH encrypts by itself. |
| `auto mode cannot use TLS: use https://, socks5+tls:// or wss://` | `auto+tls://` | `auto` reads the first byte, which TLS hides. Pick one protocol, or use `wss://` (auto inside WebSocket over TLS). |
| `<listener> has no credentials: add user:pass@, authFile= or set GHOST_AUTH` | A proxy or `sshd://` listener without credentials (an `sshd://` listener with `authorizedKeys=` needs none) | Set `GHOST_AUTH=user:password`, or add credentials to that listener. |
| `username must be 1-255 bytes` | An empty username (`:password@`, `GHOST_AUTH=:password`) | Give a username. |
| `password must be 12-255 bytes (user "…")` | A password shorter than 12 bytes (including `user@` with no password) or longer than 255 | Use a longer password: `openssl rand -hex 16`. |
| `user "…" is listed twice` | The same username twice on one listener | Remove the duplicate. |
| `tcp:// listener needs a /host:port target` (also `udp://`, `rtcp://`) | No target, or a target without a port | Add `/host:port`. |
| `rtcp:// takes a single /host:port target` | An `rtcp://` listener with a target list `a:1,b:1` | Give one target; run several `-L rtcp://` for several. |
| `unsupported listener scheme <name>` | `foo://`, `tls://`, `tcp+tls://`, … | See [Schemes](schemes.md). |
| `<key>= is not valid on <name>:// listeners` | A parameter that would have no effect on that listener, for example `bypass=` on `tcp://`, `udp=` on `http://`, `path=` without a WebSocket or HTTP/2 transport, `kcp.*` without `kcp`, SSH key parameters outside `sshd://`, `ttl=` outside `udp://`, any parameter on `rtcp://` | Remove it; see [where each parameter is valid](parameters.md#where-each-parameter-is-valid). |
| `certFile/keyFile/caFile need a TLS scheme (https:// or socks5+tls://), not <name>://` | A certificate parameter on a node without TLS | Use a TLS scheme (also `wss://`, `mwss://`), or remove the parameter. |
| `UDP goes through a -F chain only if its last hop is socks5:// (with udp=true on that server)` | `udp://` or `udp=true` with a chain whose last hop is not SOCKS5 | End the chain with a `socks5…://` hop whose server has `udp=true`, or run the UDP listener in a separate process without `-F`. |
| `rtcp:// needs a -F chain whose last hop is socks5:// (with bind=true on that server)` | `rtcp://` without a chain, or with a last hop that is not SOCKS5 | End the chain with a `socks5://` (or `socks5+tls://`, `socks5+wss://` …) hop. |
| `<listener> needs privateKeyFile= (its SSH host key)` | An `sshd://` listener without a host key | Make one with `ssh-keygen -t ed25519 -N '' -f host_key` and add `privateKeyFile=host_key`. |
| `privateKeyFile <path>: <reason>`, `authorizedKeys <path>: <reason>` | The key file cannot be read or parsed, or needs a `passphrase=` | Check the path, the format and the passphrase. |
| `bind <addr>: <OS error>` | A TCP or UDP listener cannot bind: `Address already in use`, `Permission denied` (a port below 1024 without privileges), `Can't assign requested address` (an IP that is not on this host) | Free or change the port; bind to an address of this host. |

### Chain nodes

| Message | Cause | Fix |
|---|---|---|
| `chain nodes take no port range or /target` | `-F h:1000-1010` or `-F h:1/x:1` | Give a single `host:port`. |
| `unsupported chain scheme <name>` | `tcp://`, `udp://`, `rtcp://`, `tls://` … on `-F` | Use `http` or `socks5`, with an optional transport. |
| `<key>= is not valid on chain nodes` | A listener-only parameter (`climiter=`, `authFile=`, …), `host=` / `path=` without a WebSocket or HTTP/2 transport, `kcp.*` without `kcp`, or an SSH parameter on a node that is not `sshd` | Remove it. |
| `a quic or kcp chain node must be in the first hop` | A `quic` or `kcp` node in the second or a later `-F` | Make it the first hop, or use a TCP transport (`tls`, `wss`, `h2`) further down. |
| `sshd://<addr> needs user@ (with :password or privateKeyFile=)` | An `sshd` chain node without a user | Add `user@`, and a password or a key. |
| `hostKey: <reason>` | `hostKey=` is neither `SHA256:…` nor a public key | Give the fingerprint from `ssh-keygen -lf`, or the key line from the server's `.pub` file. |
| `built without SSH (cargo feature "ssh")` | An `sshd` node in a build without the `ssh` feature | Use a release binary, or build with default features. |

### TLS

| Message | Cause | Fix |
|---|---|---|
| `<listener> needs certFile= and keyFile=` | A TLS listener without a certificate or key | Add both. |
| `chain node <addr>: certFile= and keyFile= go together` | A client certificate without its key, or the reverse | Add both, or neither. |
| `<path>: I/O error: <OS error>` | A certificate, key or CA file cannot be read | Check the path and permissions (the container user is `65534`). |
| `<path>: no certificates found` | A `certFile` or `caFile` without a `-----BEGIN CERTIFICATE-----` block | Point it at the PEM certificate. |
| `<path>: <message>` | The key file has no key, a format that is not PKCS#8, PKCS#1 or SEC1 PEM, or does not match the certificate; or a CA certificate that cannot be used as a trust anchor | Check that the files belong together (`openssl x509 -noout -pubkey` and `openssl pkey -pubout` must match). |
| `this binary was built without TLS support (cargo feature "tls")` | Any TLS node in a binary built with `--no-default-features` | Use a release binary or image, or build with default features. |

### Config file

Errors in a `-C` file are printed as `error: <file>: <message>`. The message names the place in
the file, such as `services[0].handler` or `authers "users".auths[1]`; errors of the node URL a
service or node stands for are prefixed with that place too.

| Message | Cause |
|---|---|
| `<place>: "…" is not supported here` | A key Ghost-Proxy does not know there, or a gost feature it does not have |
| `<place> is required` | A missing `addr` or `name` |
| `<place>: expected a mapping`, `expected a list`, `expected a single value` | A value of the wrong shape |
| `<place>: handler type "…" is not supported`, `connector type "…" is not supported` | A protocol Ghost-Proxy does not have |
| `<place>: a tcp handler needs a tcp listener, not …` (also `udp`, `rtcp`, `sshd`) | A forward or `sshd` handler with another listener type |
| `<place>: sshd needs both connector and dialer sshd, not …` | An `sshd` connector with another dialer, or the reverse |
| `<place>: no chain named "…"`, `no hops entry named "…"`, `no authers entry named "…"`, … | A reference to a name that is not defined |
| `<place>: chain "…" is defined twice` | Two chains with one name |
| `<place>: a hop needs nodes` | A hop without nodes |
| `<place>: put credentials in handler.auth, not in addr` | `user:pass@` in a service's `addr` |
| `<place>: … mixes whitelists and blacklists` | A service's bypasses or admissions are not all of one kind |
| `<place>: limiter "…": only $ and $$ limits are supported, not "…"`, `climiter "…": only a $ limit is supported, not "…"` | A per-IP or per-user limit |
| `<place>: <key>: '&' and '#' are not allowed in values` | A value that cannot be put in a node URL |
| `metrics.path: only /metrics is supported` | Another metrics path |
| `the file is empty` | No YAML document |
| `this build has no config file support (built without the yaml feature)` | `-C` in a build without the `yaml` feature |

### Metrics

| Message | Cause |
|---|---|
| `bind <addr>: <OS error>` | The metrics address cannot be bound. A value without `:` (such as `9100`) is not an address; write `:9100`. |

## Runtime errors

Errors while running are logged as `<client>: <error>` (see [Logging](logging.md)) and close that
one connection. They never stop the process.

### Client side (the client did something wrong)

| Error | Meaning | Counted as |
|---|---|---|
| `handshake timed out` | The handshake took longer than 30 s: a slow or idle client, or a slow chain | handshake error |
| `http: proxy authentication required` | An HTTP request without `Proxy-Authorization`. Browsers do this once, then retry with credentials. | handshake error |
| `http: proxy authentication failed` | Wrong HTTP credentials | auth failure, lockout |
| `socks5: authentication failed` | Wrong SOCKS5 credentials | auth failure, lockout |
| `socks5: no acceptable auth method` | The SOCKS5 client did not offer username/password | handshake error |
| `socks: unsupported version <n>` | Not SOCKS5 on a `socks5` listener (for example SOCKS4, or HTTP) | handshake error |
| `socks5: unsupported command <n>` | A SOCKS5 command other than CONNECT, BIND, UDP ASSOCIATE | handshake error |
| `socks5: BIND is not enabled (bind=true)` | BIND on a listener without `bind=true` | handshake error, denied |
| `socks5: UDP is not enabled (udp=true)` | UDP ASSOCIATE or a UDP tunnel without `udp=true` | handshake error, denied |
| `socks5: UDP tunnel with a bind port is not supported` | gost's bind mode of the UDP tunnel | handshake error |
| `socks5: bind <addr>: not an IP address and port` | BIND with a name | handshake error |
| `socks5: bind <addr>: Address already in use (os error …)` | BIND to a port that is in use, or bound by another user | handshake error |
| `socks5: udp: <OS error>` | The UDP relay socket could not be opened | handshake error |
| `socks5: bad address type`, `socks5: bad domain` | A malformed SOCKS5 request | handshake error |
| `http: truncated or oversized request head` | The connection closed during the request head, or the head exceeded 16 KiB. Also a client that speaks TLS to a plain listener, or plain HTTP to a TLS listener, may show this. | handshake error |
| `http: malformed request head` | Control characters or obs-fold in the head; answered with 400 | handshake error |
| `http: empty request` | An empty line instead of a request | handshake error |
| `http: unsupported request <method> <uri>` | Not `CONNECT` and not an absolute `http://` URI; answered with 400 | handshake error |
| `tls: <message>` | The TLS handshake failed: for example `peer is incompatible` (TLS 1.2 client on a TLS 1.3 listener), `received corrupt message` (not TLS), or a missing or untrusted client certificate with `caFile=` | handshake error |
| `ws: <method> <uri>: not the WebSocket path <path>` | Wrong path or method on a WebSocket listener; answered with 404 | handshake error |
| `ws: not a WebSocket upgrade` | A plain HTTP request on the WebSocket path; answered with 400 | handshake error |
| `ws: handshake head too large`, `ws: handshake head is not UTF-8` | A broken WebSocket request | handshake error |
| `ws: frame masking is wrong for this side`, `ws: reserved bits set (extensions are not supported)`, `ws: bad frame (opcode <n>)` | The peer broke RFC 6455, or negotiated compression through a proxy in between | (after the handshake: not counted) |
| `mux: unsupported version <n>`, `mux: unknown command <n>`, `mux: keepalive timeout` | An `mws` or `kcp` session broke or went silent for 30 s; all its streams end | (not counted) |
| `quic: <message>` | A QUIC handshake failed, for example a client that does not offer ALPN `h3` or `quic/v1` | handshake error |
| `sshd: <message>` | The SSH handshake failed: no common algorithm, not SSH, … | handshake error |
| `sshd: login timed out` | An SSH client connected but did not log in within 30 s | handshake error |
| `<host:port>: timed out` | An `sshd://` channel's destination did not answer within 10 s | handshake error |
| `early eof`, `Connection reset by peer (os error 54/104)` | The client closed the connection in the middle of the handshake | handshake error |

### Destination and chain side

| Error | Meaning | Counted as |
|---|---|---|
| `<host:port>: destination not allowed` | Refused by the [destination policy](rules.md#destination-policy); the client got 403 / `0x02` | handshake error, denied |
| `dial <addr>: timed out` | No TCP connection to the destination or first hop within 10 s | handshake error; chain: node failure |
| `Connection refused (os error 61/111)` | Nothing listens at the destination or first hop | handshake error; chain: node failure |
| `resolve <host:port>: timed out`, `resolve <host:port>: no addresses` | DNS failed for a direct connection | handshake error |
| `failed to lookup address information: …` | The name does not exist, or there is no DNS | handshake error |
| `bad address <target>` | The requested target has no port | handshake error |
| `http <node>: CONNECT <next> refused: HTTP/1.1 <status> …` | An HTTP hop answered with a status other than 200 | handshake error; see [failover](schemes.md#failover) for blame |
| `socks5 <node>: auth method rejected` | The SOCKS5 hop wanted another authentication method (credentials missing or unexpected) | node failure |
| `socks5 <node>: authentication failed` | The SOCKS5 hop rejected the node's credentials | node failure |
| `socks5 <node>: connect <next> failed (code <n>)` | The SOCKS5 hop could not reach `next` | see [failover](schemes.md#failover) |
| `socks5 <node>: connect <next>: not a SOCKS5 reply` | The hop does not speak SOCKS5 | node failure |
| `http: response head too large` | An HTTP hop sent a response head over 16 KiB | node failure |
| `tls <node>: invalid peer certificate: <reason>` | The hop's certificate does not chain to `caFile=` or a public CA (`UnknownIssuer`), has expired, or does not match the host (`NotValidForName`) | node failure |
| `tls <node>: bad server name` | The node's host is not a valid TLS server name | node failure |
| `ws <host><path>: server answered <status> instead of 101` | The WebSocket hop or a proxy in front refused the upgrade (404: wrong `path=`; 400: not a WebSocket endpoint; 502: the front could not reach the hop) | node failure |
| `ws <host><path>: wrong Sec-WebSocket-Accept` | Something between rewrote the handshake | node failure |
| `mux: session closed`, `mux: too many streams` | The `mws` or `kcp` session to the hop ended, or has 1024 streams open | node failure |
| `h2 <node>: tunnel refused: <status>` | The HTTP/2 hop answered with a status other than 200: usually a `path=` that differs between the two sides (400) | node failure |
| `h2 <node>: no answer`, `h2 <node>: <message>` | The HTTP/2 hop did not answer within 10 s, or the connection failed (for example a TLS hop that does not offer ALPN `h2`) | node failure |
| `quic <node>: <message>`, `quic <node>: handshake timed out`, `quic <node>: no stream` | The QUIC connection to the hop failed, its handshake took over 10 s (often: UDP blocked), or no stream could be opened | node failure |
| `kcp <node>: no IPv4 address` | A `kcp` node whose name has only IPv6 addresses | node failure |
| `snappy: <message>` | A `kcp` peer's stream does not decompress: `kcp.nocomp` or `kcp.key` differs between the two sides | node failure |
| `sshd <node>: authentication failed` | The SSH server rejected the user's key and password | node failure |
| `sshd <node>: <message>` | The SSH connection failed, for example after `unknown host key` (logged on a line of its own), or its handshake took over 10 s | node failure |
| `sshd <node>: <next>: ConnectFailed` (or `AdministrativelyProhibited`, …) | The SSH server refused the channel: it could not reach `next`, or does not allow TCP forwarding (`AllowTcpForwarding no`) | see [failover](schemes.md#failover) |
| `bind needs a chain ending in a socks5 node`, `udp tunnel needs a chain ending in a socks5 node` | Internal: an `rtcp://` BIND or a UDP tunnel without a SOCKS5 last hop (prevented at startup) | — |
| `quic: only the first hop can use QUIC`, `kcp: only the first hop can use KCP` | Internal: prevented at startup | — |
| `tcp: no target` | Internal: a `tcp://` listener without targets (prevented at startup) | — |

### UDP and remote forwarding

| Log line | Meaning |
|---|---|
| `<client>: udp <target>: <error>` | A `udp://` session could not be started (or, with a chain, its UDP tunnel could not be opened); the datagram is dropped and the target marked failed |
| `sshd <node>: unknown host key SHA256:… (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)` | An `sshd` chain node's server key is not the expected one. The login fails. Check the fingerprint, then put it in `hostKey=`. |
| `<client>: bind <addr>: client went away` | A SOCKS5 BIND request ended (the client disconnected) before a connection arrived |
| `rtcp <addr>: <error>; retrying in <n>s` | An `rtcp://` BIND through the chain failed, for example `socks5 <node>: bind <addr> failed (code 2)` (the server lacks `bind=true`) or `… (code 1)` (the port is in use or the address is not an IP of the server) |
| `<peer>: rtcp -> <target>: <error>` | An `rtcp://` client could not reach its local target |
