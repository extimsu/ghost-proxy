# Command line

```
ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...] [-metrics [host]:port]
ghost-proxy -C <config.yaml> [-metrics [host]:port]
ghost-proxy -h | --help
ghost-proxy -V | --version
```

Everything is given on the command line and in one environment variable, or in a gost v3
configuration file with `-C` (see [Config file](#config-file)).

## Flags

| Flag | Value | Repeatable | Meaning |
|---|---|---|---|
| `-L` | a [node URL](node-url.md) | yes; at least one is required | Add a listener. All listeners run at the same time and share one chain. A port range (`:8000-8009`) adds one listener per port. |
| `-F` | a [node URL](node-url.md) | yes; optional | Add a hop to the chain. Hops are used in the order given. A hop may list several interchangeable nodes: `host1:port,host2:port`. |
| `-C` | a file path | no; the last one wins | Read listeners, chains and metrics from a gost v3 YAML or JSON file. Cannot be combined with `-L` or `-F` (`-C cannot be combined with -L or -F`). |
| `-metrics`, `--metrics` | `[host]:port` | no; the last one wins | Serve [Prometheus metrics](metrics.md) at `http://host:port/metrics`. `:9100` means `0.0.0.0:9100`. With `-C`, it takes the place of the file's `metrics.addr`. |
| `-hash`, `--hash` | the password on stdin | — | Print an argon2id hash of the password to stdout and exit with code `0`. Reads one line; a trailing newline is not part of the password. The password must be 12–255 bytes. Refuses to read from a terminal, where the password would be echoed: pipe it in. See [stored hashes](parameters.md#password-hashes). |
| `-h`, `--help` | — | — | Print the usage text to stdout and exit with code `0`. |
| `-V`, `--version` | — | — | Print `ghost-proxy <version>` to stdout and exit with code `0`. |

Flags and their values are separate arguments: `-L :8080`, not `-L=:8080`. Any other argument is
an error (`unknown flag ...`). A flag without its value is an error (`-L needs a value`).

Every `-F` hop applies to every `-L` listener, except for destinations that match a hop's
`bypass=`. UDP (`udp://` listeners, `udp=true`) goes through the chain only when its last hop is
`socks5`; with any other last hop, the process refuses to start.

## Environment

| Variable | Meaning |
|---|---|
| `GHOST_AUTH=user:password` | The credentials of every proxy listener that has neither `user:pass@` in its URL nor `authFile=`. A listener with its own credentials accepts only those: `GHOST_AUTH` does not apply to it. Split at the first `:`, so the password may contain `:`. The password may be a [hash](parameters.md#password-hashes) from `-hash`. If the variable is set, it must contain a `:`, even when no listener needs it: `GHOST_AUTH=` (empty) is an error. |

Prefer `GHOST_AUTH` to `user:pass@` on a listener: the command line is visible to every local user
in `ps`, the environment is not.

Credentials are mandatory on proxy listeners. The process refuses to start if a proxy listener has
none, if a username is empty or longer than 255 bytes, if a password is shorter than 12 or longer
than 255 bytes, or if a username appears twice on one listener. See [Errors](errors.md).

## Exit codes

| Code | When |
|---|---|
| `0` | Stopped by `SIGTERM` or `SIGINT` (Ctrl-C); or `--help`, `--version`. |
| `2` | Any startup error: invalid arguments, node URL or config file, missing credentials, unreadable file, bad certificate or key, a node that needs a cargo feature the build lacks, or a listener or the metrics endpoint that could not bind. The message is printed to stderr as `error: <message>`, followed by the usage text. |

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

# A local proxy that goes through an SSH server (OpenSSH, with TCP forwarding allowed)
GHOST_AUTH=... ghost-proxy -L :8080 -F 'sshd://me@bastion:22?privateKeyFile=~/.ssh/id_ed25519'

# Remote forwarding: port 8022 on the VPS reaches local port 22
ghost-proxy -L rtcp://:8022/127.0.0.1:22 -F socks5://u:pw@vps:1080

# Metrics for Prometheus on localhost
GHOST_AUTH=... ghost-proxy -L :8080 -metrics 127.0.0.1:9100
```

Quote node URLs in the shell: `?` and `&` are special characters.

## Config file

`-C FILE` reads a go-gost v3 configuration in YAML, or in JSON (which is YAML too). Each service
becomes a listener and each chain a chain, by building the node URL they stand for, so every check
and error of `-L` and `-F` applies. The file is strict: a key that is not listed below is an error
that names its place, such as `services[0]: "foo" is not supported here`. Errors are printed as
`error: <file>: <place>: <message>`, with exit code `2`. The file is read once, at startup.

```yaml
services:
  - name: proxy
    addr: ":8080"
    handler:
      type: auto
      auther: users
      chain: upstream
    listener:
      type: tcp
    bypass: no-private
    limiter: per-conn
chains:
  - name: upstream
    hops:
      - name: hop-0
        selector: {strategy: fifo, maxFails: 3, failTimeout: 30s}
        nodes:
          - name: vps1
            addr: vps1.example.com:443
            connector: {type: socks5, auth: {username: alice, password: correct-horse-battery}}
            dialer: {type: wss, metadata: {path: /api}}
          - name: vps2
            addr: vps2.example.com:443
            connector: {type: socks5, auth: {username: alice, password: correct-horse-battery}}
            dialer: {type: wss, metadata: {path: /api}}
authers:
  - name: users
    auths:
      - {username: bob, password: another-long-password}
    file: {path: /etc/ghost/users}
bypasses:
  - name: no-private
    matchers: [private, "*.internal"]
limiters:
  - name: per-conn
    limits: ["$$ 1MB 5MB"]
metrics:
  addr: 127.0.0.1:9100
  path: /metrics
```

| Key | Becomes |
|---|---|
| `services[].addr` | the listener's address, such as `:8080` |
| `services[].handler.type` | the scheme: `auto` (default), `http`, `socks5` / `socks`; `tcp`, `udp`, `rtcp`, `sshd` with a listener of the same type |
| `services[].listener.type` | the transport: `tcp` (default), `tls`, `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp` |
| `services[].forwarder.nodes[].addr` | the targets of `tcp`, `udp` and `rtcp`; `forwarder.selector` as below |
| `handler.auth`, `listener.auth` | a user: `{username, password}` |
| `handler.auther(s)`, `listener.auther(s)` | users from named `authers`: their `auths` list, and `file.path` as `authFile=` |
| `handler.chain`, `listener.chain` | the named chain the service uses; without one, the service connects directly |
| `handler.tls`, `listener.tls`, `dialer.tls` | `certFile`, `keyFile`, `caFile`. `secure` is accepted and ignored: certificates are always verified. |
| `metadata` (on a service, handler, listener, node, connector or dialer) | node parameters, with the same names: `udp`, `bind`, `path`, `ttl`, `kcp.key`, `privateKeyFile`, … A list becomes a comma-separated value. |
| `services[].admission(s)`, `bypass(es)` | named entries of `admissions` / `bypasses`: their `matchers` and `file.path` as one rule list; `whitelist: true` (or `reverse: true`) as a leading `~`. Mixing whitelists and blacklists is an error. |
| `services[].limiter` | a named `limiters` entry: `$ IN [OUT]` sets `limiter.in` / `limiter.out`, `$$ IN [OUT]` sets `limiter.conn.in` / `limiter.conn.out`. Other scopes are errors. |
| `services[].climiter` | a named `climiters` entry: `$ N` sets `climiter=N`. Other scopes are errors. |
| `chains[].hops[]` | a hop, inline or by the name of a top-level `hops` entry; `selector` (`strategy`, `maxFails`, `failTimeout`) and `bypass(es)` apply to the hop |
| `hops[].nodes[].addr` | the node's address |
| `nodes[].connector.type` | the protocol: `http` (default), `socks5` / `socks`, `sshd` |
| `nodes[].dialer.type` | the transport: `tcp` (default) or any listener type above; `sshd` with an `sshd` connector |
| `connector.auth`, `dialer.auth` | the credentials the node sends |
| `metrics.addr`, `metrics.path` | `-metrics`; the path must be `/metrics` |
| `name` | how chains, hops, authers, bypasses, admissions and limiters refer to each other; the names of services and nodes are not used |
| `log` | accepted and ignored: Ghost-Proxy has one log format |

The nodes of one hop may differ in protocol, transport and credentials. Named chains show up in the
metrics with a `chain` label (see [Metrics](metrics.md#labels)). A bypass's or admission's
`file.path` that does not start with `/` or `./` is taken relative to the working directory.

Not supported (an error): other handler, listener, connector and dialer types, `services[].interface`,
`sockopts`, `recorders`, `resolvers`, `hosts`, `ingresses`, `routers`, `sds`, `observers`, `api`,
`profiling`, `tls` at the top level, plugins, and hot reload. Build without the `yaml` cargo feature
and `-C` fails with `this build has no config file support (built without the yaml feature)`.
