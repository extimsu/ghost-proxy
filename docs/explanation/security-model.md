# Security model

A proxy that is reachable from the internet will be found within hours, and then tried: for open
proxies, for weak passwords, as a way into the network behind it. This page explains who
Ghost-Proxy assumes is attacking, what it does about each attack, and, just as important, what it
leaves to you. For the settings themselves see the [security how-to](../how-to/security.md); for
the exact limits see the [limits reference](../reference/limits.md).

## Who the attackers are

Ghost-Proxy is built for these people:

- **Strangers on the internet** who scan for proxies and try to use them, guess passwords, or
  try to exhaust the server.
- **Someone on the network path** (public Wi-Fi, an ISP, a compromised router) who can read and
  change traffic between a client and the proxy, or between two proxies of a chain.
- **Authorised users who go too far**: who try to reach the proxy host itself or the network
  behind it, or use more than their share.

It does not try to defend against someone who already controls the machine it runs on: root can
read its memory, its environment and its files.

## What it protects against

### Use without a password

Every proxy listener (`auto`, `http`, `socks5` and their TLS and WebSocket forms) requires a user
name and password, and the program does not start without them. Passwords must be 12 to 255
bytes. There is no "open proxy" mode, so an open proxy cannot happen by mistake. An `sshd://`
listener follows the same rule, except that SSH public keys (`authorizedKeys=`) may replace the
password.

Credentials come from one of three places: `user:pass@` in the listener URL, `authFile=` (one
`user password` per line), or the `GHOST_AUTH` environment variable for listeners that have
neither. Passwords are compared in constant time: the comparison takes as long whatever the
guess, so its timing reveals neither how much of a guess was right nor how long the password is.

Each of those may hold an argon2id hash of the password instead of the password itself
(`ghost-proxy -hash`). Someone who reads the users file, the environment or the Kubernetes Secret
then gets a hash that is slow to guess from, not a working password. It does not change what
crosses the network: a client always sends the password itself, which is why plain listeners
need TLS in front of them (see below).

Two optional checks can be stacked on top of the password:

- `admission=` drops connections from addresses that are not allowed, before anything is read.
- `caFile=` on a TLS listener requires a client certificate signed by your CA (mutual TLS). A
  stolen password is then useless without the certificate and its key.

### Password guessing

After 5 wrong passwords from one client, every connection from it is dropped until 60 seconds
have passed since the last wrong one. Connections that arrive during the lockout are closed before
they are read, so they do not extend it, and the client cannot tell a lockout from a network
problem.

A *client* here is one IPv4 address, or one IPv6 /64 network, because a single IPv6 host usually
has a whole /64 to pick addresses from. IPv4-mapped IPv6 addresses (`::ffff:192.0.2.1`) count as
the IPv4 address. The table is shared by every listener and holds up to 65,536 clients; under a
distributed attack large enough to fill it, new attackers are not tracked until old entries
expire, and only password strength protects you.

Only *wrong* credentials count. A browser's first request without credentials (to which the
proxy answers `407`, asking for them) is normal and is not an attempt.

With a password from `openssl rand -hex 16` (128 bits), five guesses a minute from each of a
million addresses would still take longer than the age of the universe. The lockout exists to
make weak passwords survivable and to keep logs quiet, not as the main defence.

### Reaching the proxy host through the proxy

A password, once leaked, should not open the proxy host itself. By default, proxy listeners
refuse destinations on the host they run on:

- loopback (`127.0.0.0/8`, `::1`) and "this host" (`0.0.0.0/8`, `::`),
- link-local (`169.254.0.0/16`, `fe80::/10`), which includes the cloud metadata service at
  `169.254.169.254` that hands out an instance's cloud credentials,
- the metadata addresses outside link-local: `fd00:ec2::254` (AWS over IPv6) and
  `100.100.100.200` (Alibaba Cloud).

So a client cannot reach a database bound to `127.0.0.1`, the Docker or Kubernetes metadata
endpoints, or the metrics port. `allowLocal=true` turns this off for a listener, for the rare
setup that needs it.

**DNS rebinding.** A name is resolved once, every address it resolves to is checked, and the
connection is made only to the addresses that passed. An attacker who controls a domain cannot
make it resolve to a public address for the check and to `127.0.0.1` for the connection, because
there is no second lookup.

The same mechanism enforces `bypass=` rules, which extend the list to anything you choose:
`bypass=private` adds the private networks, a CIDR adds a network, `*.example.com` a set of
names. A rule list starting with `~` is an allow list instead: *only* these destinations. Rules
match names as well as addresses, so `bypass=10.0.0.0/8` also stops `intranet.example.com` when
it resolves into that network.

Through a chain, the proxy does not resolve names: the last hop does, and its own rules and its
own protection of *its* host apply there. Locally, the name or IP literal is still checked against
your `bypass=` rules before it is sent along.

Refused destinations are answered `403 Forbidden` (HTTP) or reply code `0x02`, "connection not
allowed by ruleset" (SOCKS5), logged as `destination not allowed`, and counted in
`ghost_listener_denied_total`.

### Request smuggling

For plain-HTTP requests (not `CONNECT`), the proxy forwards the request head to the server. A
head that two parsers could read differently is how request smuggling starts, so before anything
is forwarded, Ghost-Proxy refuses heads with a bare CR, a NUL or another control character, or a
folded (continued) header line. It also forces `Connection: close`, so one client connection
never carries requests for two servers. See
[plain HTTP versus CONNECT](architecture.md#plain-http-versus-connect).

### Eavesdropping and tampering on the way

TLS listeners (`https://`, `socks5+tls://`, `wss://`, `mwss://`) accept TLS 1.3 only. Chain hops
over TLS always verify the server's certificate, against `caFile=` or against the public
certificate authorities, and check that it is for the host in the URL. Verification happens
before the proxy protocol starts, so the hop's password is never sent to a server that could not
prove who it is. There is no "skip verification" option.

A hop can also present a client certificate (`certFile=` and `keyFile=` on the `-F` node), for
servers that require mutual TLS.

`h2` and `quic` are TLS as well, with the same checks. An `sshd` hop checks the SSH server's host
key against `known_hosts` or `hostKey=` before it logs in, for the same reason; skipping that
takes an explicit `insecureSkipHostKeyVerify=true`. `kcp` is encrypted with AES under a key
derived from `kcp.key=`, a secret both sides share. That protects the content, but it is not TLS:
there is no certificate, no forward secrecy, and no authentication beyond knowing the key. With
no `kcp.key`, the key is derived from an empty string, as in gost, and anyone can read the
traffic.

### Running out of resources

A proxy is an easy target for exhaustion: every connection costs memory, and a client that opens
connections and sends nothing costs the same as one that works. The limits are layered:

| Limit | Value | Against |
|---|---|---|
| connections at once, all listeners | 4096 | memory and file descriptors; excess clients wait in the kernel backlog |
| unfinished handshakes per client | 128 | one client filling the connection slots with idle connections |
| handshake deadline | 30 s | connections that never finish the handshake |
| request head size | 16 KiB | memory per request |
| TCP connect timeout | 10 s | destinations that never answer |
| keepalive and `TCP_USER_TIMEOUT` | ~90 s | tunnels whose client vanished |
| smux streams per session | 1024 | one session holding unbounded state |
| `climiter=`, `limiter.*` | your choice | one listener or one user taking everything |

Connections that are refused by `admission=`, the lockout, `climiter=` or the handshake cap are
closed without a byte read or written, which keeps a flood cheap to turn away. Connections that
close without sending anything (load balancer and kubelet health checks) are ignored: no log line,
no counter.

### What a bug in the proxy would give an attacker

Ghost-Proxy is written in Rust, which rules out the memory-safety bugs behind most remote code
execution in network services. In case something still goes wrong, the supplied deployments
contain the damage: the Docker image is a single static binary on an empty base (no shell, no
package manager, no tools), the container runs as `nobody` with a read-only filesystem, no Linux
capabilities and `no-new-privileges`, and the Helm chart sets the same, plus a `RuntimeDefault`
seccomp profile and no service account token.

### Exposure by accident

The supplied `docker-compose.yml` publishes ports on `127.0.0.1` only, and the Helm chart creates
a `ClusterIP` Service: making the proxy reachable from outside is a step you take on purpose. The
metrics endpoint has no password and is not published by either.

## What it does not protect against

### Traffic on plain listeners and hops

On `http://`, `socks5://`, `ws://`, `mws://` and `h2c://`, and on `kcp://` without `kcp.key=`,
credentials cross the network essentially in clear text: HTTP Basic is Base64, and SOCKS5 sends the password as is. Anyone on the path can read
them, and everything else that is not itself encrypted. Use a TLS listener (`https://`,
`socks5+tls://`, `wss://`, `mwss://`) for anything that crosses a network you do not control,
including the hops of a chain. A `ws://` listener behind a reverse proxy that terminates TLS is
fine, as long as the stretch between the two is trusted.

ghost-proxy logs a `warning:` line at startup for each listener and chain node whose password would
cross the network this way, unless it is bound to or points at a loopback address. It still runs:
the warning cannot see a TLS-terminating proxy in front. For clients that only speak plain HTTP to
a proxy, run a ghost-proxy next to them on `127.0.0.1` that chains to the server over an encrypted
transport.

### Credentials on the host

`GHOST_AUTH` keeps the password out of `ps`, but root, and anyone who can run `docker inspect` or
read the pod spec, can still read it. Inline `user:pass@` credentials are visible to every local
user in the process list. Users files are read once, at startup: removing a user takes a restart.

### Distributed password guessing

The lockout is per client. An attacker with many addresses gets five guesses a minute from each.
A long random password makes this pointless; a short one does not.

### Slow clients from many addresses

One client can hold at most 128 unfinished handshakes, but 32 or more addresses together can
still fill all 4096 slots, for up to 30 seconds at a time, before the deadline frees them. A
firewall in front, `admission=` to known networks, or a load balancer with its own connection
limits is the answer if that matters to you.

### Forwards and BIND ports

`tcp://` and `udp://` forwards have no authentication: anyone who can reach the port reaches the
target. `admission=` and a firewall are the controls for them.

With `bind=true`, any user of the SOCKS5 listener can open a port on the server (any port that is
free and that the operating system lets the proxy bind), and *that* port has no authentication
either. Enable it only for users you would trust with it, and prefer binding to `127.0.0.1`.

### Abuse by authorised users, unless you limit it

By default an authorised client can reach every destination except the proxy host itself,
including the private network the host sits in, and use all the bandwidth. `bypass=private`, an
allow list (`bypass=~…`), `limiter.*` and `climiter=` narrow that down. Ghost-Proxy does not
filter content, and does not log what was sent: only who connected where, and how many bytes.

### Anything behind a reverse proxy or ingress

Behind nginx, a CDN or a Kubernetes ingress controller, every connection comes from the reverse
proxy's address. Everything that is keyed on the client's address then sees one client:

- **The lockout locks everyone out.** Five wrong passwords from *any* client make the proxy drop
  every connection that arrives through the reverse proxy, for a minute. A single attacker can
  keep the service unusable for everyone.
- **The handshake cap is shared**: 128 unfinished handshakes for all clients together.
- **`admission=` cannot tell clients apart**, and the logs show the reverse proxy's address.

Ghost-Proxy does not read `X-Forwarded-For` or the PROXY protocol, because trusting them safely
needs configuration of which addresses may send them. If you need per-client protection, let
clients reach Ghost-Proxy directly: terminate TLS in Ghost-Proxy itself (`wss://`, `mwss://`,
`https://`), and on Kubernetes use a `LoadBalancer` Service with `externalTrafficPolicy: Local`,
which keeps the client's address. See [running in Kubernetes](kubernetes.md).

### Being recognised as a proxy

WebSocket transports make the traffic look like a web site to a passive observer, and a request
for the wrong path gets a plain `404`. But Ghost-Proxy does not pretend to be a real web server:
someone who probes it actively, or knows what to look for, can tell. The WebSocket transports are
a way through firewalls and CDNs, not a guarantee of being undetectable.

## Further reading

- [How Ghost-Proxy is built](architecture.md): where in a connection's life each check happens.
- [Security how-to](../how-to/security.md): TLS, client certificates, users, rules.
- [`SECURITY.md`](../../SECURITY.md): how to report a vulnerability.
