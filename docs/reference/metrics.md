# Metrics

`-metrics [host]:port` serves metrics in the Prometheus text format (version 0.0.4).

## Endpoint

| Property | Value |
|---|---|
| URL | `http://host:port/metrics`. Also with a query string (`/metrics?x`). |
| Other paths and methods | `404 Not Found` |
| Authentication | none: bind it to `127.0.0.1` or a private network, or restrict it with a firewall or a Kubernetes NetworkPolicy |
| Request | only the first 1024 bytes are read, within 5 s |
| Response | `200 OK`, `Content-Type: text/plain; version=0.0.4`, `Connection: close` |
| Startup log | `metrics http://<bound address>/metrics` |
| Bind failure | `error: bind <addr>: <reason>`, exit code 2 |

The values are counters in memory: they start at 0 when the process starts and are not kept across
restarts.

## Labels

| Label | Value | Example |
|---|---|---|
| `listener` | the listener's [display name](schemes.md#display-names) and bound address. A port range has one series per port. | `http://0.0.0.0:8080`, `mwss://0.0.0.0:443`, `quic://0.0.0.0:443`, `sshd://0.0.0.0:2222`, `tcp://0.0.0.0:2222`, `udp://0.0.0.0:5353`, `rtcp://0.0.0.0:8022` |
| `chain` | the name of a chain from a `-C` config file; absent for the `-F` chain | `upstream` |
| `hop` | the chain hop, counting from 1 in `-F` order (or in the chain's `hops` order) | `1` |
| `node` | the chain node's display name and address, without credentials | `socks5+wss://vps.example.com:443`, `sshd://bastion:22` |
| `version` | the program version | `0.3.1` |

Label values escape `\`, `"` and newlines.

## Families

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `ghost_build_info` | gauge | `version` | Always `1`. |
| `ghost_listener_connections_total` | counter | `listener` | Tunnels set up: proxy connections whose handshake succeeded, `tcp://` connections to a target, `sshd://` channels, UDP associations and UDP tunnels, `udp://` client sessions, BIND connections relayed, `rtcp://` connections forwarded. |
| `ghost_listener_connections_active` | gauge | `listener` | Of those, open now. |
| `ghost_listener_handshake_errors_total` | counter | `listener` | Connections whose handshake failed for any reason: TLS or WebSocket errors, bad requests, wrong credentials, refused or unreachable destinations, timeouts. Also failed `udp://` sessions and failed `rtcp://` requests and forwards. Includes the next two. Does not include connections closed without sending a byte. |
| `ghost_listener_auth_failures_total` | counter | `listener` | Handshakes with wrong credentials (HTTP `Proxy-Authorization` that matches no user, SOCKS5 authentication failure, a rejected SSH login). A request without credentials does not count. |
| `ghost_listener_denied_total` | counter | `listener` | Destinations refused by the destination policy, including refused UDP datagrams and refusals passed on from the chain. |
| `ghost_listener_dropped_total` | counter | `listener` | Connections closed before the handshake: `admission=`, brute-force lockout, `climiter=`, the per-IP handshake limit, or (for streams of `mws`, `h2`, `quic` and `kcp`, and `sshd://` channels) the global connection limit. Refused UDP datagrams (`admission=`) and `udp://` clients beyond 4096. |
| `ghost_listener_received_bytes_total` | counter | `listener` | Bytes from clients through tunnels, counted as they flow. |
| `ghost_listener_sent_bytes_total` | counter | `listener` | Bytes to clients through tunnels, counted as they flow. |
| `ghost_chain_node_up` | gauge | `chain`, `hop`, `node` | `1` while the node is available, `0` while it rests after `maxFails` failures (until `failTimeout` has passed). |
| `ghost_chain_node_connections_total` | counter | `chain`, `hop`, `node` | Connections set up through the node. |
| `ghost_chain_node_failures_total` | counter | `chain`, `hop`, `node` | Failures blamed on the node (see [failover](schemes.md#failover)). |

The standard process metrics, without labels, with the names Prometheus client libraries use:

| Metric | Type | Meaning |
|---|---|---|
| `process_start_time_seconds` | gauge | When the process started, in seconds since the Unix epoch. |
| `process_cpu_seconds_total` | counter | User and system CPU time. Linux only. |
| `process_resident_memory_bytes` | gauge | Resident memory (`VmRSS`). Linux only. |
| `process_virtual_memory_bytes` | gauge | Virtual memory (`VmSize`). Linux only. |
| `process_open_fds` | gauge | Open file descriptors. Linux only. |
| `process_max_fds` | gauge | The soft limit on open file descriptors. Linux only. |

The Linux-only ones come from `/proc/self`; on macOS only `process_start_time_seconds` is served.

Notes:

- Byte counters count tunnel payload: proxy handshakes, TLS and WebSocket overhead are not
  included. For HTTP plain requests, the forwarded request head is not counted; the response is.
- A `tcp://` forward with several targets has no per-target metrics; failures there show up as
  `handshake_errors_total` of the listener.
- With `-C`, the chain series carry `chain="<name>"` before `hop`, and the same node in two chains
  has a series in each: `ghost_chain_node_up{chain="upstream",hop="1",node="socks5+wss://vps1:443"}`.
  The `-F` chain has no `chain` label.
- `ghost_chain_node_up` is computed when scraped. A node that rested long enough shows `1` again
  even before it is tried.

## Example output

```
# HELP ghost_build_info Version of the running proxy.
# TYPE ghost_build_info gauge
ghost_build_info{version="0.3.1"} 1
# HELP ghost_listener_connections_total Tunnels set up.
# TYPE ghost_listener_connections_total counter
ghost_listener_connections_total{listener="auto://0.0.0.0:8080"} 42
# HELP ghost_chain_node_up 1 if the node is used, 0 while it waits out failTimeout.
# TYPE ghost_chain_node_up gauge
ghost_chain_node_up{hop="1",node="socks5+tls://vps1:443"} 1
ghost_chain_node_up{hop="1",node="socks5+tls://vps2:443"} 0
```

## PromQL examples

| Question | Query |
|---|---|
| Is the proxy up, and which version? | `ghost_build_info` |
| New tunnels per second, per listener | `rate(ghost_listener_connections_total[5m])` |
| Open tunnels | `sum by (listener) (ghost_listener_connections_active)` |
| Throughput to clients, bytes/s | `sum by (listener) (rate(ghost_listener_sent_bytes_total[5m]))` |
| Throughput from clients, bytes/s | `sum by (listener) (rate(ghost_listener_received_bytes_total[5m]))` |
| Share of handshakes that fail | `rate(ghost_listener_handshake_errors_total[5m]) / (rate(ghost_listener_handshake_errors_total[5m]) + rate(ghost_listener_connections_total[5m]))` |
| Password guessing | `rate(ghost_listener_auth_failures_total[5m]) > 0.2` |
| Clients hitting the destination policy | `increase(ghost_listener_denied_total[1h])` |
| Clients turned away by limits or admission | `rate(ghost_listener_dropped_total[5m])` |
| Chain nodes down now | `ghost_chain_node_up == 0` |
| A hop with no node left | `sum by (chain, hop) (ghost_chain_node_up) == 0` |
| Failure ratio per node | `rate(ghost_chain_node_failures_total[10m]) / (rate(ghost_chain_node_connections_total[10m]) + rate(ghost_chain_node_failures_total[10m]))` |
| Which node of a `fifo` hop carries traffic | `rate(ghost_chain_node_connections_total[5m]) > 0` |
| Restarts (counter resets) | `resets(ghost_listener_connections_total[1d])` |
| Uptime | `time() - process_start_time_seconds` |
| Memory per open tunnel | `process_resident_memory_bytes / on(instance) sum by (instance) (ghost_listener_connections_active)` |
| Close to the file descriptor limit | `process_open_fds / process_max_fds > 0.8` |

### Alerting rules

```yaml
groups:
  - name: ghost-proxy
    rules:
      - alert: GhostProxyDown
        expr: absent(ghost_build_info) or up{job="ghost-proxy"} == 0
        for: 2m
      - alert: GhostProxyChainNodeFailing
        # up returns to 1 after every failTimeout, so "up == 0 for 5m" would never fire
        expr: increase(ghost_chain_node_failures_total[10m]) > 0 and increase(ghost_chain_node_connections_total[10m]) == 0
        for: 10m
      - alert: GhostProxyHopDown
        expr: sum by (instance, chain, hop) (ghost_chain_node_up) == 0
        for: 1m
      - alert: GhostProxyAuthFailures
        expr: sum by (instance, listener) (rate(ghost_listener_auth_failures_total[5m])) > 1
        for: 10m
```

### Scrape configuration

```yaml
scrape_configs:
  - job_name: ghost-proxy
    static_configs:
      - targets: ["127.0.0.1:9100"]
```

In Kubernetes, the Helm chart can create a `ServiceMonitor`, a `PrometheusRule` and the Grafana
dashboard; see [Helm values](helm-values.md).

### Grafana

[`charts/ghost-proxy/dashboards/ghost-proxy.json`](../../charts/ghost-proxy/dashboards/ghost-proxy.json)
is a dashboard of these metrics; see [Use the Grafana dashboard](../how-to/operations.md#use-the-grafana-dashboard).
