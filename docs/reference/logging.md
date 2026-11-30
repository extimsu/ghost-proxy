# Logging

Everything is written to **stderr**, one line per event, without timestamps or levels. Add
timestamps with the collector (`docker logs -t`, `journalctl`, Kubernetes) or a wrapper such as
`ts` from moreutils. There are no options to change the output.

What is logged: startup, every tunnel that is set up, every failed handshake, chain and `rtcp://`
errors. What is not logged: connections refused by `admission=`, the lockout or a limit (see
`ghost_listener_dropped_total` in [Metrics](metrics.md)), connections closed before they sent a
byte (health checks), tunnel ends, byte counts, and the contents of requests.

## Line formats

In the formats below:

- `<client>` and `<peer>` are a socket address: `203.0.113.7:51234` or `[2001:db8::1]:51234`.
  Behind a reverse proxy, a load balancer that does not keep source addresses, or a Kubernetes
  ingress, this is the address of the proxy in front, not of the real client.
- `<listener>` is `<display name>://<bound address>`, as in the metrics: `auto://0.0.0.0:8080`.
  See [display names](schemes.md#display-names).
- `<user>` is the user who logged in (on `sshd://`, the SSH user name). It is absent, together
  with its leading space, on `tcp://` listeners.

| # | Format | When |
|---|---|---|
| 1 | `listening <listener>` | A TCP or `udp://` listener is bound. One line per port of a range. A `quic` or `kcp` listener, which runs on UDP, adds ` (udp)`: `listening quic://0.0.0.0:443 (udp)`. |
| 2 | `listening rtcp://<bound> (on <last hop>) -> <target>` | An `rtcp://` listener's first BIND succeeded; again after the chain recovered from a failure. `<bound>` is what the server reported. |
| 3 | `metrics http://<address>/metrics` | The metrics endpoint is bound. |
| 4 | `<client> <user> -> <listener> -> <target>` | A proxy tunnel, an `sshd://` channel or a `tcp://` forward is set up and data flows. `<target>` is `host:port` as the client asked for it. On a multiplexed transport (`mws`, `h2`, `quic`, `kcp`), one line per stream. |
| 5 | `<client> <user> -> <listener> -> udp <address>` | A SOCKS5 UDP association started. `<address>` is the client's hint, often `0.0.0.0:0`. |
| 6 | `<client> <user> -> <listener> -> udp tunnel` | A UDP tunnel (gost's UDP over TCP) from a client with a chain started. |
| 7 | `<client> <user> -> <listener> -> bind <address>` | A SOCKS5 BIND request is waiting for a connection on `<address>`. |
| 8 | `<peer> -> bind <address> -> <client> <user>` | A connection to a BIND port arrived from `<peer>` and is relayed to the client that bound it. |
| 9 | `<client>: bind <address>: <error>` | A waiting BIND request ended without a connection, for example `client went away`. |
| 10 | `<client>: <error>` | A handshake failed. See [runtime errors](errors.md#runtime-errors) for every `<error>`. |
| 11 | `<client> -> udp://<address> -> <target>` | A `udp://` listener started a session for a new client. `<target>` is the target as given in the URL. |
| 12 | `<client>: udp <target>: <error>` | A `udp://` session could not be started (name not resolved, socket error). |
| 13 | `<peer> -> rtcp://<address> -> <target>` | A connection that arrived at the server's BIND port is forwarded to the local target. `<peer>` is the remote client as reported by the server. |
| 14 | `<peer>: rtcp -> <target>: <error>` | The local target of an `rtcp://` forward could not be reached. |
| 15 | `rtcp <address>: <error>; retrying in <n>s` | An `rtcp://` BIND request through the chain failed; it is retried after `<n>` seconds. |
| 16 | `sshd <node>: unknown host key SHA256:<fingerprint> (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)` | An `sshd` chain node's server presented a key that is not the expected one; the login fails. |
| 17 | `accept <address>: <error>` | The OS refused to accept a connection, typically because the process is out of file descriptors. Retried after 100 ms. |
| 18 | `error: <message>` followed by the usage text | A startup error; the process exits with code 2. See [Errors](errors.md). |
| 19 | `warning: <listener> takes passwords in clear text, readable by anyone on the network: <fix>` | At startup, for an `auto`, `http` or `socks5` listener with users that is not encrypted (no TLS, QUIC or keyed KCP) and not bound to a loopback address. It keeps running. |
| 20 | `warning: chain node <node> gets the password in clear text, readable by anyone on the way: <fix>` | At startup, for a chain node with `user:pass@` that is not encrypted and not on a loopback address. |

Examples:

```
listening auto://0.0.0.0:8080
listening socks5://0.0.0.0:1080
listening socks5+quic://0.0.0.0:443 (udp)
metrics http://127.0.0.1:9100/metrics
listening rtcp://0.0.0.0:8022 (on vps.example.com:1080) -> 127.0.0.1:22
203.0.113.7:51234 alice -> auto://0.0.0.0:8080 -> example.com:443
198.51.100.4:40022 -> tcp://0.0.0.0:2222 -> 10.0.0.5:22
203.0.113.7:51240 alice -> socks5://0.0.0.0:1080 -> udp 0.0.0.0:0
198.51.100.20:40100 alice -> socks5://0.0.0.0:1080 -> udp tunnel
203.0.113.7:51260 alice -> sshd://0.0.0.0:2222 -> 10.0.0.5:22
192.0.2.10:60001 -> bind 0.0.0.0:8022 -> 203.0.113.9:41000 bob
203.0.113.7:51250: http: proxy authentication failed
203.0.113.7:51251 alice -> auto://0.0.0.0:8080 -> 10.0.0.1:80
203.0.113.7:51252: 127.0.0.1:22: destination not allowed
203.0.113.7:51253: dial 10.0.0.9:80: timed out
203.0.113.7:51254: handshake timed out
rtcp 0.0.0.0:8022: dial vps.example.com:1080: timed out; retrying in 4s
sshd bastion.example.com:22: unknown host key SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)
```

## Regular expressions

For log processors (Loki, Vector, Fluent Bit, grep -E with `\d` replaced by `[0-9]`). Written in
PCRE / Python syntax; anchor them to the whole line. Try them in this order: the first that matches
is the right one.

```text
addr     = (?:\d{1,3}(?:\.\d{1,3}){3}|\[[0-9A-Fa-f:.]+(?:%\w+)?\]):\d+

startup  ^listening (?P<listener>\w[\w+]*://\S+)(?: \(udp\))?$
rtcp_up  ^listening rtcp://(?P<bound>\S+) \(on (?P<hop>\S+)\) -> (?P<target>\S+)$
metrics  ^metrics http://(?P<addr>\S+)/metrics$
fatal    ^error: (?P<message>.*)$
warning  ^warning: (?P<message>.*)$
bound_in ^(?P<peer>ADDR) -> bind (?P<bind>\S+) -> (?P<client>ADDR)(?: (?P<user>.+))?$
tunnel   ^(?P<client>ADDR)(?: (?P<user>.+?))? -> (?P<listener>\w[\w+]*://\S+) -> (?P<target>(?:udp |bind )?\S+)$
fwd_in   ^(?P<peer>\S+) -> rtcp://(?P<addr>\S+) -> (?P<target>\S+)$
rtcp_err ^rtcp (?P<addr>\S+): (?P<error>.*); retrying in (?P<secs>\d+)s$
host_key ^sshd (?P<node>\S+): unknown host key (?P<fingerprint>\S+) \(.*\)$
accept   ^accept (?P<addr>\S+): (?P<error>.*)$
failure  ^(?P<client>\S+?): (?P<error>.*)$
```

Replace `ADDR` with the `addr` pattern. `tunnel` also matches `udp://` session lines (format 11)
and `rtcp://` forward lines (format 13) with an empty `user`; use the `listener` scheme to tell them
apart. `failure` also matches formats 9, 12 and 14: the `error` group then starts with `bind `,
`udp ` or `rtcp -> `.

Usernames that contain spaces make the `user` group ambiguous only in format 8; use usernames
without spaces.

### Useful one-liners

```sh
# Tunnels per user, from a container
docker logs gp 2>&1 | grep -E '^\S+ \S+ -> ' | awk '{print $2}' | sort | uniq -c | sort -rn

# Top destinations
docker logs gp 2>&1 | grep -E ' -> [a-z0-9+]+://' | awk '{print $NF}' | sort | uniq -c | sort -rn | head

# Failed logins by client IP
docker logs gp 2>&1 | grep 'authentication failed' | sed -E 's/^\[?([^]]*)\]?:[0-9]+: .*/\1/' | sort | uniq -c
```
