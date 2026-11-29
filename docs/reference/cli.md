# Command line

```
ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...] [-metrics [host]:port]
ghost-proxy -h | --help
ghost-proxy -V | --version
```

There are no configuration files. Everything is given on the command line and in one
environment variable.

## Flags

| Flag | Value | Repeatable | Meaning |
|---|---|---|---|
| `-L` | a [node URL](node-url.md) | yes; at least one is required | Add a listener. All listeners run at the same time and share one chain. A port range (`:8000-8009`) adds one listener per port. |
| `-F` | a [node URL](node-url.md) | yes; optional | Add a hop to the chain. Hops are used in the order given. A hop may list several interchangeable nodes: `host1:port,host2:port`. |
| `-metrics`, `--metrics` | `[host]:port` | no; the last one wins | Serve [Prometheus metrics](metrics.md) at `http://host:port/metrics`. `:9100` means `0.0.0.0:9100`. |
| `-h`, `--help` | — | — | Print the usage text to stdout and exit with code `0`. |
| `-V`, `--version` | — | — | Print `ghost-proxy <version>` to stdout and exit with code `0`. |

Flags and their values are separate arguments: `-L :8080`, not `-L=:8080`. Any other argument is
an error (`unknown flag ...`). A flag without its value is an error (`-L needs a value`).

Every `-F` hop applies to every `-L` listener, except `udp://` listeners and `udp=true`, which
refuse to start with a chain, and listeners whose destination matches a hop's `bypass=`.

## Environment

| Variable | Meaning |
|---|---|
| `GHOST_AUTH=user:password` | The credentials of every proxy listener that has neither `user:pass@` in its URL nor `authFile=`. A listener with its own credentials accepts only those: `GHOST_AUTH` does not apply to it. Split at the first `:`, so the password may contain `:`. If the variable is set, it must contain a `:`, even when no listener needs it: `GHOST_AUTH=` (empty) is an error. |

Prefer `GHOST_AUTH` to `user:pass@` on a listener: the command line is visible to every local user
in `ps`, the environment is not.

Credentials are mandatory on proxy listeners. The process refuses to start if a proxy listener has
none, if a username is empty or longer than 255 bytes, if a password is shorter than 12 or longer
than 255 bytes, or if a username appears twice on one listener. See [Errors](errors.md).

## Exit codes

| Code | When |
|---|---|
| `0` | Stopped by `SIGTERM` or `SIGINT` (Ctrl-C); or `--help`, `--version`. |
| `2` | Any startup error: invalid arguments or node URL, missing credentials, unreadable file, bad certificate, a TLS node in a build without TLS, or a listener or the metrics endpoint that could not bind. The message is printed to stderr as `error: <message>`, followed by the usage text. |

Once all listeners are bound, the process runs until it receives a signal. Errors while running
(a client that fails its handshake, an unreachable chain) are logged and never stop the process.

## Signals

| Signal | Effect |
|---|---|
| `SIGTERM` | Exit at once with code `0`. Open connections are closed. The handler exists so that the process also stops when it runs as PID 1 in a container: `docker stop` returns at once instead of waiting 10 s. |
| `SIGINT` | The same. |
| `SIGHUP` | Not handled: the default action ends the process. There is no reload; restart the process to change the configuration. |

## Output streams

| Stream | Contents |
|---|---|
| stdout | Only the output of `--help` and `--version`. |
| stderr | Everything else: startup lines, one line per connection, errors. See [Logging](logging.md). |

## Examples

```sh
# HTTP + SOCKS5 on one port, credentials from the environment
GHOST_AUTH=alice:correct-horse-battery ghost-proxy -L :8080

# HTTP proxy over TLS
GHOST_AUTH=... ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'

# A local proxy that sends everything through a TLS hop
GHOST_AUTH=... ghost-proxy -L :8080 -F 'https://u:pw@vps.example.com:8443?caFile=cert.pem'

# Several users, no private networks, 5 MB/s per connection
ghost-proxy -L 'http://:8080?authFile=/etc/ghost/users&bypass=private&limiter.conn.out=5MB'

# Two TLS hops, the second a standby; *.lan goes direct
ghost-proxy -L :8080 -F 'socks5+tls://u:pw@vps1:443,vps2:443?strategy=fifo&bypass=*.lan'

# Forward a port through a SOCKS5 jump host
ghost-proxy -L tcp://:2222/192.168.1.10:22 -F socks5://jump:1080

# Remote forwarding: port 8022 on the VPS reaches local port 22
ghost-proxy -L rtcp://:8022/127.0.0.1:22 -F socks5://u:pw@vps:1080

# Metrics for Prometheus on localhost
GHOST_AUTH=... ghost-proxy -L :8080 -metrics 127.0.0.1:9100
```

Quote node URLs in the shell: `?` and `&` are special characters.
