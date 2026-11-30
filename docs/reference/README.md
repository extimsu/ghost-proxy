# Reference

Exact, complete descriptions of what Ghost-Proxy 0.2.1 accepts and does. These pages describe;
they do not teach. To learn, start with the [tutorials](../tutorials/README.md). To get a task
done, see the [how-to guides](../how-to/README.md). For the reasons behind the design, read the
[explanation](../explanation/README.md).

| Page | Contents |
|---|---|
| [Command line](cli.md) | Flags, the `GHOST_AUTH` variable, exit codes, signals, streams, the `-C` config file |
| [Node URL](node-url.md) | The grammar of `-L` and `-F` values, with examples |
| [Parameters](parameters.md) | Every `?key=value` parameter: where it is valid, type, default, errors |
| [Rules](rules.md) | The rule language of `bypass=` and `admission=`, and the destination policy |
| [Schemes](schemes.md) | Listener and chain schemes, transports, which parameters each takes, cargo features |
| [Protocols](protocols.md) | HTTP, SOCKS5, UDP ASSOCIATE, the UDP tunnel, BIND, WebSocket, smux, HTTP/2, QUIC, KCP and SSH on the wire |
| [Metrics](metrics.md) | The Prometheus endpoint, every metric family, PromQL examples |
| [Logging](logging.md) | Every log line, with regular expressions to parse them |
| [Limits](limits.md) | Built-in timeouts and limits, and what counts against them |
| [Errors](errors.md) | Every startup error with cause and fix; runtime errors in the log |
| [Docker image and Helm chart](docker.md) | Images, tags, the Dockerfile, `docker-compose.yml`, the chart |
| [Helm values](helm-values.md) | Every value of the Helm chart |
| [gost compatibility](gost-compatibility.md) | What matches go-gost, what differs, what is missing |

Conventions on these pages:

- `SIZE`: bytes per second, such as `512KB` or `10MB`. Units are powers of 1024.
- `DURATION`: a whole number with `ms`, `s`, `m` or `h`, such as `30s` or `500ms`. A bare number
  means seconds.
- `RULES`: a rule list as described in [Rules](rules.md).
- A *proxy listener* is a listener with scheme `auto`, `http` or `socks5`, over any transport.
  A *forward listener* is `tcp://`, `udp://` or `rtcp://`. An `sshd://` listener is neither: it
  has users and a destination policy like a proxy listener, and speaks SSH.
