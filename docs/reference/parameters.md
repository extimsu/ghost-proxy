# Parameters

Parameters follow `?` in a [node URL](node-url.md), joined with `&`: `?key=value&key=value`.

Rules for every parameter:

- Names are case-sensitive: `maxFails`, not `maxfails`.
- A parameter may be given once. An alias counts as the same parameter: `certFile=…&cert=…` is
  `parameter "cert" given twice`.
- An unknown name is `unknown parameter "…"`. A parameter without `=` is `bad parameter "…"`.
- A parameter that would have no effect where it is given is a startup error, for example
  `bypass= is not valid on tcp:// listeners`.
- An invalid value is reported as `<name>: <problem>`, for example `climiter: must be a positive number`.
- Files named in parameters are read once, at startup. To pick up changes, restart the process.

## Where each parameter is valid

| Parameter | Proxy listeners (`auto`, `http`, `socks5`) | `tcp://` | `udp://` | `rtcp://` | Chain nodes (`-F`) |
|---|---|---|---|---|---|
| [`certFile`, `keyFile`](#certfile-keyfile) | required with TLS | — | — | — | optional with TLS |
| [`caFile`](#cafile) | with TLS | — | — | — | with TLS |
| [`authFile`](#authfile) | yes | — | — | — | — |
| [`bypass`](#bypass) | yes: destination policy | — | — | — | yes: split routing |
| [`allowLocal`](#allowlocal) | yes | — | — | — | — |
| [`admission`](#admission) | yes | yes | yes | — | — |
| [`limiter.in`, `limiter.out`](#limiterin-limiterout) | yes | yes | — | — | — |
| [`limiter.conn.in`, `limiter.conn.out`](#limiterconnin-limiterconnout) | yes | yes | — | — | — |
| [`climiter`](#climiter) | yes | yes | — | — | — |
| [`udp`](#udp) | `auto`, `socks5` | — | — | — | — |
| [`bind`](#bind) | `auto`, `socks5` | — | — | — | — |
| [`path`](#path) | with a WebSocket transport | — | — | — | with a WebSocket transport |
| [`host`](#host) | — | — | — | — | with a WebSocket transport |
| [`ttl`](#ttl) | — | — | yes | — | — |
| [`strategy`](#strategy) | — | yes | yes | — | yes |
| [`maxFails`](#maxfails) | — | yes | yes | — | yes |
| [`failTimeout`](#failtimeout) | — | yes | yes | — | yes |

"With TLS" means a scheme with TLS: `https`, `http+tls`, `socks5+tls`, `wss`, `mwss`, or a base
scheme with `+wss` / `+mwss`. "With a WebSocket transport" means `ws`, `wss`, `mws` or `mwss`.

## Value types

| Type | Syntax | Errors |
|---|---|---|
| `SIZE` | Digits, then an optional unit, case-insensitive: none or `B` (bytes); `K`, `KB`, `KiB` (×1024); `M`, `MB`, `MiB` (×1024²); `G`, `GB`, `GiB` (×1024³). Must be greater than 0. Means bytes per second. | `bad size "5X" (use e.g. 512KB, 10MB)` for an unknown unit; `bad size "0"` for zero, no digits or overflow |
| `DURATION` | Digits, then an optional unit: `ms`, `s`, `m`, `h`. A bare number means seconds. `0` is accepted. | `bad duration "3x" (use e.g. 30s, 500ms)` |
| `BOOL` | Exactly `true`, `1`, `false` or `0`. | `"yes" is not true or false` |
| `N` | A whole number greater than 0. | `must be a positive number` |
| `RULES` | See [Rules](rules.md). | `bad rule "…"`, `bad prefix length in "…"`, `empty rule list`, or a file error |
| `PEM` | A path to a PEM file. | See [`certFile`](#certfile-keyfile) |
| `FILE` | A path to a text file. | `<path>: <OS error>` |

## certFile, keyFile

| | |
|---|---|
| Aliases | `cert`, `key` |
| Type | `PEM` |
| Valid on | TLS listeners (both required); TLS chain nodes (optional, both or neither) |
| Default | none |
| Example | `https://:8443?certFile=/tls/fullchain.pem&keyFile=/tls/key.pem` |

On a **listener**: the server certificate chain, leaf first, then intermediates; and its private key
in PKCS#8, PKCS#1 (RSA) or SEC1 (EC) PEM. Listeners speak TLS 1.3 only.

On a **chain node**: a client certificate to present to the hop, for a hop that requires mutual TLS
(`caFile=` on that hop's listener).

The certificate must be an end-entity certificate. A certificate with `CA:TRUE` used as a server
certificate is rejected by clients (`CaUsedAsEndEntity`).

Errors:

| Message | Cause |
|---|---|
| `https://0.0.0.0:8443 needs certFile= and keyFile=` | A TLS listener without one of them |
| `chain node vps:443: certFile= and keyFile= go together` | A chain node with only one of them |
| `certFile/keyFile/caFile need a TLS scheme (https:// or socks5+tls://), not auto://` | Given on a node without TLS |
| `<path>: I/O error: No such file or directory (os error 2)` | The file cannot be read |
| `<path>: no certificates found` | The file has no `CERTIFICATE` block |
| `<path>: <message>` | The key cannot be parsed, or does not match the certificate |
| `this binary was built without TLS support (cargo feature "tls")` | Any TLS node in a build with `--no-default-features` |

## caFile

| | |
|---|---|
| Alias | `ca` |
| Type | `PEM` (one or more CA certificates) |
| Valid on | TLS listeners; TLS chain nodes |
| Default | listeners: no client certificates; chain nodes: the bundled Mozilla root CAs (`webpki-roots`) |
| Example | `https://:8443?certFile=s.pem&keyFile=s.key&caFile=/tls/clients-ca.pem` |

On a **listener**: mutual TLS. Every client must present a certificate signed by one of these CAs.
A client without one, or with another, fails the TLS handshake; this is logged as a `tls:` error
and counted in `ghost_listener_handshake_errors_total`. Proxy credentials are still required on
top of the certificate.

On a **chain node**: trust only these CAs for the hop's certificate, instead of the public roots.
Use it for a self-signed certificate (give the certificate itself) or a private CA. The hop's
certificate must still match the host name (or IP address) in the node URL. There is no option to
skip verification.

## authFile

| | |
|---|---|
| Type | `FILE` |
| Valid on | proxy listeners |
| Default | none |
| Example | `http://:8080?authFile=/etc/ghost/users` |

More users for the listener, in gost's format: one `user password` pair per line, separated by
spaces or tabs. Leading and trailing whitespace is ignored. Empty lines and lines whose first
non-blank character is `#` are skipped. A `#` elsewhere is part of the password.

```
# /etc/ghost/users
alice  correct-horse-battery
bob    another-long-password
```

The users are added to any `user:pass@` in the URL. A listener with `authFile=` or `user:pass@`
does **not** accept `GHOST_AUTH`. Every user must satisfy the usual rules: username 1–255 bytes,
password 12–255 bytes, no username twice. Neither may contain whitespace (it separates the
fields).

The user who logged in appears in the [log](logging.md). To add, remove or change users, edit the
file and restart.

Errors:

| Message | Cause |
|---|---|
| `authFile: /etc/ghost/users: No such file or directory (os error 2)` | The file cannot be read |
| `authFile: /etc/ghost/users:3: expected "user password"` | Line 3 does not have exactly two fields |
| `authFile: /etc/ghost/users: no users` | Only comments and empty lines |
| `password must be 12-255 bytes (user "bob")` | A password is too short or too long |
| `user "alice" is listed twice` | The same username twice, in the file or in the file and the URL |

## bypass

| | |
|---|---|
| Type | `RULES` |
| Valid on | proxy listeners; chain nodes |
| Default | none |
| Example | listener: `:8080?bypass=private,*.internal`; chain node: `socks5://vps:1080?bypass=~*.example.com` |

On a **listener**: destinations clients may not reach. With a leading `~`, the only destinations
they may reach. It is part of the [destination policy](rules.md#destination-policy). A refused
destination gets `403 Forbidden` (HTTP) or reply `0x02` (SOCKS5), is logged with
`destination not allowed`, and is counted in `ghost_listener_denied_total`. It also applies to
every datagram of a SOCKS5 UDP association.

On a **chain node**: gost's split routing. A target that matches goes around this hop **and every
later hop**: it is dialled from the previous hop, or directly if this is the first hop. With `~`,
only matching targets use this hop. The rule is matched against the host the client asked for (a
name or an IP literal); names are not resolved for this. Direct connections are still subject to
the listener's destination policy. Hop bypass does not apply to SOCKS5 BIND, which always uses the
whole chain.

## allowLocal

| | |
|---|---|
| Type | `BOOL` |
| Valid on | proxy listeners |
| Default | `false` |
| Example | `:8080?allowLocal=true` |

`true` lets clients reach the proxy host itself: loopback, `0.0.0.0/8`, `::`, link-local and the
cloud metadata addresses. See [Destination policy](rules.md#destination-policy). Off by default so
that a proxy client cannot reach services that listen only on localhost, or steal cloud
credentials from the metadata service.

## admission

| | |
|---|---|
| Type | `RULES` |
| Valid on | proxy listeners, `tcp://` and `udp://` listeners |
| Default | none: every address may connect |
| Example | `:8080?admission=~10.0.0.0/8,192.168.0.0/16` |

Client addresses that are refused; with `~`, the only addresses that are allowed. A refused TCP
connection is closed at once, before a byte is read or written, and counted in
`ghost_listener_dropped_total`; nothing is logged. A refused UDP datagram is dropped and counted
the same way.

Only address and network rules can match: a client is an IP address, so name rules never match.
IPv4-mapped IPv6 addresses are treated as the IPv4 address. Behind a reverse proxy, a load
balancer that does not keep the source address, or a Kubernetes ingress, the client address is that
of the proxy in front.

## limiter.in, limiter.out

| | |
|---|---|
| Type | `SIZE` |
| Valid on | proxy listeners, `tcp://` listeners |
| Default | unlimited |
| Example | `:8080?limiter.in=1MB&limiter.out=10MB` |

Bandwidth of the whole listener, shared by all its connections. `in` is what clients send, `out` is
what clients receive. A port range shares one limit across all its ports. Bursts up to one second's
worth are allowed. Applies to tunnelled bytes after the handshake, on TCP connections and on each
mws stream. Does not apply to UDP (SOCKS5 UDP ASSOCIATE, `udp://`).

## limiter.conn.in, limiter.conn.out

| | |
|---|---|
| Type | `SIZE` |
| Valid on | proxy listeners, `tcp://` listeners |
| Default | unlimited |
| Example | `http://:8080?limiter.conn.out=5MB` |

The same per connection: each tunnel gets its own budget. Combines with `limiter.in` / `limiter.out`;
whichever is stricter at the moment applies.

## climiter

| | |
|---|---|
| Type | `N` |
| Valid on | proxy listeners, `tcp://` listeners |
| Default | unlimited (the global limit of 4096 still applies) |
| Example | `:8080?climiter=100` |

At most `N` TCP connections at once on this listener, counting connections in their handshake and
open tunnels. A further client is closed at once and counted in `ghost_listener_dropped_total`.
A port range shares one limit. On `mws` / `mwss` listeners it counts TCP connections, not streams.

## udp

| | |
|---|---|
| Type | `BOOL` |
| Valid on | `auto` and `socks5` listeners, over any transport |
| Default | `false` |
| Example | `socks5://:1080?udp=true` |

Allow SOCKS5 UDP ASSOCIATE. Datagrams are relayed directly to their destinations, under the
listener's [destination policy](rules.md#destination-policy). See
[Protocols](protocols.md#udp-associate). Without it, UDP ASSOCIATE gets reply `0x02`.

Error: `udp:// and udp=true relay directly and cannot be used with -F` when a chain is given.

## bind

| | |
|---|---|
| Type | `BOOL` |
| Valid on | `auto` and `socks5` listeners, over any transport |
| Default | `false` |
| Example | `socks5://:1080?bind=true` |

Allow SOCKS5 BIND, which `rtcp://` clients use to open a port on this server. See
[Protocols](protocols.md#bind). Without it, BIND gets reply `0x02`.

The ports opened by BIND have no authentication: anyone who can reach them reaches the target of the
`rtcp://` client that opened them. Restrict who can log in to the listener, and firewall the ports.

## path

| | |
|---|---|
| Alias | `ws.path` |
| Type | a string starting with `/` |
| Valid on | listeners and chain nodes with a WebSocket transport |
| Default | `/ws` (as in gost) |
| Example | `mwss://:443?certFile=…&keyFile=…&path=/api/stream` |

The HTTP path of the WebSocket endpoint. A listener answers `404 Not Found` to any other path or
to a method other than `GET`; the query string is ignored. A chain node requests this path.

Error: `path: must start with /` (or `ws.path: must start with /`).

## host

| | |
|---|---|
| Alias | `ws.host` |
| Type | a string |
| Valid on | chain nodes with a WebSocket transport |
| Default | the node's `host:port` |
| Example | `socks5+wss://u:pw@203.0.113.7:443?host=cdn.example.com` |

The `Host` header of the WebSocket request, for reverse proxies and CDNs that route by name. The TCP
connection still goes to the node's address, and the TLS server name (SNI and certificate check)
stays the node's host.

## ttl

| | |
|---|---|
| Type | `DURATION` |
| Valid on | `udp://` listeners |
| Default | `60s` |
| Example | `udp://:5353/1.1.1.1:53?ttl=10s` |

A client's session (its own socket to the target) ends after this long without a datagram in
either direction. The next datagram from that client starts a new session with a new source port.
`0` ends every session at once, so no replies arrive: use a positive value.

## strategy

| | |
|---|---|
| Type | `round`, `random` or `fifo` |
| Aliases of the values | `rr` = `round`, `rand` = `random`, `ha` = `fifo` |
| Valid on | chain nodes; `tcp://` and `udp://` listeners |
| Default | `round` |
| Example | `socks5://u:pw@a:1080,b:1080?strategy=fifo` |

How one of several nodes of a hop (or targets of a forward) is picked for each connection:

| Value | Picks |
|---|---|
| `round` | Each in turn, skipping unavailable ones. |
| `random` | A random one, then the next available one after it. |
| `fifo` | The first available one in the order given: the others are standbys. |

A node is unavailable after [`maxFails`](#maxfails) failures in a row, until
[`failTimeout`](#failtimeout) has passed since the last one. If every node is unavailable, the one
the strategy points at is tried anyway. See [failover](../explanation/failover.md).

Error: `strategy: "x" is not round, random or fifo`.

## maxFails

| | |
|---|---|
| Type | `N` |
| Valid on | chain nodes; `tcp://` and `udp://` listeners |
| Default | `1` |
| Example | `?maxFails=3` |

Failures in a row after which a node (or target) is unavailable. A success resets the count. On
`udp://`, a target fails only when its name cannot be resolved or a socket cannot be opened: UDP
has no connection that could fail.

## failTimeout

| | |
|---|---|
| Type | `DURATION` |
| Valid on | chain nodes; `tcp://` and `udp://` listeners |
| Default | `30s` |
| Example | `?failTimeout=2m` |

How long an unavailable node rests after its last failure before it is tried again. While it rests,
`ghost_chain_node_up` is `0` for it.

## Failover attempts

Not a parameter, but set by the number of nodes: a connection through the chain is tried at most
`min(3, nodes in the largest hop)` times. A `tcp://` forward tries at most `min(3, targets)`
targets. Which node is blamed for a failure is listed in [Schemes](schemes.md#failover).
