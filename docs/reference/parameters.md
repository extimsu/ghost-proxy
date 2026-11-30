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

| Parameter | Proxy listeners (`auto`, `http`, `socks5`) | `sshd://` | `tcp://` | `udp://` | `rtcp://` | Chain nodes (`-F`) |
|---|---|---|---|---|---|---|
| [`certFile`, `keyFile`](#certfile-keyfile) | required with TLS | — | — | — | — | optional with TLS |
| [`caFile`](#cafile) | with TLS | — | — | — | — | with TLS |
| [`authFile`](#authfile) | yes | yes | — | — | — | — |
| [`bypass`](#bypass) | yes: destination policy | yes: destination policy | — | — | — | yes: split routing |
| [`allowLocal`](#allowlocal) | yes | yes | — | — | — | — |
| [`admission`](#admission) | yes | yes | yes | yes | — | — |
| [`limiter.in`, `limiter.out`](#limiterin-limiterout) | yes | yes | yes | — | — | — |
| [`limiter.conn.in`, `limiter.conn.out`](#limiterconnin-limiterconnout) | yes | yes | yes | — | — | — |
| [`climiter`](#climiter) | yes | yes | yes | — | — | — |
| [`udp`](#udp) | `auto`, `socks5` | — | — | — | — | — |
| [`bind`](#bind) | `auto`, `socks5` | — | — | — | — | — |
| [`path`](#path) | with a WebSocket or HTTP/2 transport | — | — | — | — | with a WebSocket or HTTP/2 transport |
| [`host`](#host) | — | — | — | — | — | with a WebSocket or HTTP/2 transport |
| [`kcp.*`](#kcp) | with `kcp` | — | — | — | — | with `kcp` |
| [`privateKeyFile`, `passphrase`](#privatekeyfile-passphrase) | — | `privateKeyFile` required | — | — | — | `sshd` |
| [`authorizedKeys`](#authorizedkeys) | — | yes | — | — | — | — |
| [`hostKey`, `hostKeyFile`, `insecureSkipHostKeyVerify`](#hostkey-hostkeyfile-insecureskiphostkeyverify) | — | — | — | — | — | `sshd` |
| [`ttl`](#ttl) | — | — | — | yes | — | — |
| [`strategy`](#strategy) | — | — | yes | yes | — | yes |
| [`maxFails`](#maxfails) | — | — | yes | yes | — | yes |
| [`failTimeout`](#failtimeout) | — | — | yes | yes | — | yes |

"With TLS" means a scheme with TLS: `https`, `http+tls`, `socks5+tls`, `wss`, `mwss`, `h2`, `quic`,
or a base scheme with `+wss`, `+mwss`, `+h2` or `+quic`. "With a WebSocket or HTTP/2 transport"
means `ws`, `wss`, `mws`, `mwss`, `h2` or `h2c`.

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
in PKCS#8, PKCS#1 (RSA) or SEC1 (EC) PEM. Listeners speak TLS 1.3 only. A `quic` listener needs
them too: QUIC always runs TLS 1.3.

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
| Valid on | proxy listeners, `sshd://` listeners |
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

### Password hashes

A password in `authFile=`, `GHOST_AUTH`, a `-C` config file or the Helm chart's `auth.users` may
be stored as an argon2id hash instead, as `ghost-proxy -hash` prints it:

```sh
read -rs p; printf %s "$p" | ghost-proxy -hash
# $argon2id$v=19$m=19456,t=2,p=1$1eeUFhMnYC1J0Tn1Nyj+BQ$JSU50k7eAFPQ7JDEeYiplYsClhxsv33x2CFX50hbO4E
```

```
# /etc/ghost/users
alice  $argon2id$v=19$m=19456,t=2,p=1$1eeUFhMnYC1J0Tn1Nyj+BQ$JSU50k7eAFPQ7JDEeYiplYsClhxsv33x2CFX50hbO4E
bob    a-plain-password
```

- A stored password that starts with `$argon2` is a hash in the PHC string format, as `-hash`
  prints it (argon2id, 19 MiB, 2 passes). A malformed one stops the program at startup
  (`user "alice": not an argon2 hash (...)`). The 12-byte minimum applies to the password
  that `-hash` reads, not to the hash.
- Clients log in with the password, not the hash: sending the hash as the password fails.
- Checking a hash takes about 19 MiB and 15 ms of one core. After a user has logged in once, the
  proxy remembers that password (as its SHA-256, in memory) and later logins cost no more than a
  plain password. A wrong password always costs a full check, at most four at a time.
- When some users are hashed, a login with an unknown user name is checked against one of the
  hashes too, so that the time taken does not reveal which names exist.
- Do not put a hash in a `user:pass@` URL: it can contain `/` and `+`.

A hash protects the stored file, not the connection: clients still send the password itself, so
on a plain listener it crosses the network readable. See
[encrypt the proxy with TLS](../how-to/security.md#encrypt-the-proxy-with-tls).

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
| Valid on | proxy listeners, `sshd://` listeners; chain nodes |
| Default | none |
| Example | listener: `:8080?bypass=private,*.internal`; chain node: `socks5://vps:1080?bypass=~*.example.com` |

On a **listener**: destinations clients may not reach. With a leading `~`, the only destinations
they may reach. It is part of the [destination policy](rules.md#destination-policy). A refused
destination gets `403 Forbidden` (HTTP) or reply `0x02` (SOCKS5), is logged with
`destination not allowed`, and is counted in `ghost_listener_denied_total`. It also applies to
every datagram of a SOCKS5 UDP association, and to every `direct-tcpip` channel of an `sshd://`
listener (the channel is refused).

On a **chain node**: gost's split routing. A target that matches goes around this hop **and every
later hop**: it is dialled from the previous hop, or directly if this is the first hop. With `~`,
only matching targets use this hop. The rule is matched against the host the client asked for (a
name or an IP literal); names are not resolved for this. Direct connections are still subject to
the listener's destination policy. Hop bypass does not apply to SOCKS5 BIND or to UDP through the
chain, which always use the whole chain.

## allowLocal

| | |
|---|---|
| Type | `BOOL` |
| Valid on | proxy listeners, `sshd://` listeners |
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
| Valid on | proxy listeners, `sshd://`, `tcp://` and `udp://` listeners |
| Default | none: every address may connect |
| Example | `:8080?admission=~10.0.0.0/8,192.168.0.0/16` |

Client addresses that are refused; with `~`, the only addresses that are allowed. A refused TCP
connection is closed at once, before a byte is read or written, and counted in
`ghost_listener_dropped_total`; nothing is logged. A refused UDP datagram is dropped and counted
the same way; on `quic` and `kcp` listeners, a refused client's connection or session is not
opened.

Only address and network rules can match: a client is an IP address, so name rules never match.
IPv4-mapped IPv6 addresses are treated as the IPv4 address. Behind a reverse proxy, a load
balancer that does not keep the source address, or a Kubernetes ingress, the client address is that
of the proxy in front.

## limiter.in, limiter.out

| | |
|---|---|
| Type | `SIZE` |
| Valid on | proxy listeners, `sshd://` and `tcp://` listeners |
| Default | unlimited |
| Example | `:8080?limiter.in=1MB&limiter.out=10MB` |

Bandwidth of the whole listener, shared by all its connections. `in` is what clients send, `out` is
what clients receive. A port range shares one limit across all its ports. Bursts up to one second's
worth are allowed. Applies to tunnelled bytes after the handshake, on TCP connections and on each
stream (`mws`, `h2`, `quic`, `kcp`) or SSH channel. Does not apply to UDP (SOCKS5 UDP ASSOCIATE,
UDP tunnels, `udp://`).

## limiter.conn.in, limiter.conn.out

| | |
|---|---|
| Type | `SIZE` |
| Valid on | proxy listeners, `sshd://` and `tcp://` listeners |
| Default | unlimited |
| Example | `http://:8080?limiter.conn.out=5MB` |

The same per connection: each tunnel gets its own budget. Combines with `limiter.in` / `limiter.out`;
whichever is stricter at the moment applies.

## climiter

| | |
|---|---|
| Type | `N` |
| Valid on | proxy listeners, `sshd://` and `tcp://` listeners |
| Default | unlimited (the global limit of 4096 still applies) |
| Example | `:8080?climiter=100` |

At most `N` TCP connections at once on this listener, counting connections in their handshake and
open tunnels. A further client is closed at once and counted in `ghost_listener_dropped_total`.
A port range shares one limit. On `mws`, `mwss`, `h2` and `h2c` listeners it counts TCP connections,
not streams; on `quic` QUIC connections, on `kcp` KCP sessions, on `sshd://` SSH connections, not
their channels.

## udp

| | |
|---|---|
| Type | `BOOL` |
| Valid on | `auto` and `socks5` listeners, over any transport |
| Default | `false` |
| Example | `socks5://:1080?udp=true` |

Allow SOCKS5 UDP ASSOCIATE, and gost's UDP tunnel (command `0xF3`, UDP over TCP), under the
listener's [destination policy](rules.md#destination-policy). Without a chain, datagrams are
relayed directly to their destinations; with `-F`, they go through the chain in a UDP tunnel to its
last hop. See [Protocols](protocols.md#udp-associate). Without `udp=true`, both commands get reply
`0x02`.

A server that receives UDP tunnels from `udp://` or `udp=true` clients with a chain needs
`udp=true` too.

Error: `UDP goes through a -F chain only if its last hop is socks5:// (with udp=true on that
server)` when the chain's last hop is not SOCKS5.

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
| Valid on | listeners and chain nodes with a WebSocket or HTTP/2 transport |
| Default | WebSocket: `/ws` (as in gost); HTTP/2: none |
| Example | `mwss://:443?certFile=…&keyFile=…&path=/api/stream` |

WebSocket: the HTTP path of the WebSocket endpoint. A listener answers `404 Not Found` to any other
path or to a method other than `GET`; the query string is ignored. A chain node requests this path.

HTTP/2 (`h2`, `h2c`), as in gost: without `path=`, each tunnel is a `CONNECT` request, and a
listener accepts only `CONNECT`. With `path=`, each tunnel is a `GET` of that path, and a listener
accepts any request whose path and query are exactly `path=`. Anything else gets
`400 Bad Request`. Both sides must agree.

Error: `path: must start with /` (or `ws.path: must start with /`).

## host

| | |
|---|---|
| Alias | `ws.host` |
| Type | a string |
| Valid on | chain nodes with a WebSocket or HTTP/2 transport |
| Default | the node's `host:port` |
| Example | `socks5+wss://u:pw@203.0.113.7:443?host=cdn.example.com` |

The `Host` header of the WebSocket request, or the authority (`:authority`, the `CONNECT` target)
of the HTTP/2 request, for reverse proxies and CDNs that route by name. The TCP
connection still goes to the node's address, and the TLS server name (SNI and certificate check)
stays the node's host.

## kcp.*

Settings of the `kcp` transport, with gost's names and defaults. Valid on `kcp` listeners and chain
nodes.

| Parameter | Type | Default | Meaning |
|---|---|---|---|
| `kcp.key` | a string | empty | The shared secret. The packet key is PBKDF2-SHA1(`kcp.key`, `kcp-go`, 4096 rounds). Must match the peer. gost's own default when no `kcp.key` is given in the URL is also empty. |
| `kcp.crypt` | `aes`, `aes-192`, `aes-128`, `none` | `aes` (AES-256) | The packet cipher, AES in CFB mode as kcp-go. Must match the peer. |
| `kcp.mode` | `normal`, `fast`, `fast2`, `fast3` | `fast` | KCP's retransmission profile: `fast2` and `fast3` resend sooner and use more bandwidth. |
| `kcp.mtu` | a number, 100–1500 | `1350` | Largest UDP packet sent. |
| `kcp.sndwnd`, `kcp.rcvwnd` | a number, at most 65535 | `1024` | Send and receive windows, in packets. |
| `kcp.nocomp` | `BOOL` | `false` | `true` turns off snappy compression of the stream. Must match the peer. |

Only `kcp.key`, `kcp.crypt` and `kcp.nocomp` must be the same on both sides; mode, MTU and windows
are local. Packets with an FEC header from gost are read (data shards; parity shards are ignored);
none are sent, so lost packets are resent by KCP. A chain node reaches its node over IPv4.

Not supported: the other kcp-go ciphers (`sm4`, `tea`, `xor`, `blowfish`, `twofish`, `cast5`,
`3des`, `xtea`, `salsa20`), gost's `kcp.tcp` (fake TCP) mode, `kcp.configFile`, and the
`kcp.keepalive`, `kcp.smuxver`, `kcp.smuxbuf`, `kcp.streambuf`, `kcp.interval` and `kcp.dscp`
settings (`unknown parameter`).

Errors: `kcp.crypt: "sm4" is not supported (aes, aes-192, aes-128, none)`,
`kcp.mode: "x" is not normal, fast, fast2 or fast3`, `kcp.mtu: must be 100-1500`,
`kcp.mtu: "x" is not a number`, `kcp.sndwnd: too large`, `kcp.nocomp: "x" is not true or false`.

## privateKeyFile, passphrase

| | |
|---|---|
| Type | `FILE` (an SSH private key, as `ssh-keygen` writes it); `passphrase`: a string |
| Valid on | `sshd://` listeners (`privateKeyFile` required); `sshd` chain nodes |
| Default | none |
| Example | `sshd://:2222?privateKeyFile=/etc/ghost/ssh_host_ed25519_key` |

On a **listener**: the server's host key. Make one with
`ssh-keygen -t ed25519 -N '' -f ssh_host_ed25519_key`. Without it:
`sshd://0.0.0.0:2222 needs privateKeyFile= (its SSH host key)`.

On a **chain node**: the user's key to log in with. It is tried first; a password in the URL is
tried after it. A node needs `user@` and at least one of the two:
`sshd://h:22 needs user@ (with :password or privateKeyFile=)`.

`passphrase=` decrypts an encrypted key. A leading `~/` is the home directory. A file that cannot
be read or parsed: `privateKeyFile <path>: <reason>`.

## authorizedKeys

| | |
|---|---|
| Type | `FILE`, in OpenSSH's `authorized_keys` format |
| Valid on | `sshd://` listeners |
| Default | none: password logins only |
| Example | `sshd://:2222?privateKeyFile=host_key&authorizedKeys=/etc/ghost/authorized_keys` |

Public keys that may log in, under any user name. With it, the listener needs no password:
`user:pass@` and `authFile=` become optional, and `GHOST_AUTH` is not used. When passwords are set
too, both methods are offered. Options in the file (`from=`, `command=`, …) are ignored. An unreadable or
malformed file: `authorizedKeys <path>: <reason>`.

## hostKey, hostKeyFile, insecureSkipHostKeyVerify

| | |
|---|---|
| Alias | `knownHostsFile` for `hostKeyFile` |
| Type | `hostKey`: a fingerprint or a public key; `hostKeyFile`: `FILE`; `insecureSkipHostKeyVerify`: `BOOL` |
| Valid on | `sshd` chain nodes |
| Default | the server's key must be in `~/.ssh/known_hosts` |
| Example | `sshd://me@bastion:22?privateKeyFile=~/.ssh/id_ed25519&hostKey=SHA256:AbC…` |

How the SSH server's host key is checked, in this order:

| Given | The server's key must |
|---|---|
| `insecureSkipHostKeyVerify=true` | nothing: any key is accepted. Only for tests. |
| `hostKey=SHA256:…` | have this SHA-256 fingerprint, as `ssh-keygen -lf` prints it |
| `hostKey=ssh-ed25519 AAAA…` | be this public key, in `authorized_keys` format. `%XX` escapes are decoded, so gost's `%2B` for `+` and `%20` for the space work. |
| `hostKeyFile=FILE` | be listed for the node's host and port in this `known_hosts` file |
| none of them | be listed in `~/.ssh/known_hosts` |

A key that does not match is logged as
`sshd <addr>: unknown host key SHA256:… (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)`
and the login fails; the logged fingerprint is the one to check and put in `hostKey=`. A host
certificate is accepted only with `insecureSkipHostKeyVerify=true`.

## ttl

| | |
|---|---|
| Type | `DURATION` |
| Valid on | `udp://` listeners |
| Default | `60s` |
| Example | `udp://:5353/1.1.1.1:53?ttl=10s` |

A client's session (its own socket to the target, or its UDP tunnel through the chain) ends after
this long without a datagram in either direction. The next datagram from that client starts a new session with a new source port.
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
`udp://`, a target fails only when its name cannot be resolved or a socket (with a chain: the UDP
tunnel) cannot be opened: UDP has no connection that could fail.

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
