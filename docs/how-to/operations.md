# How to run ghost-proxy in production

Recipes for installing, running, monitoring and upgrading. For Kubernetes, see
[Kubernetes](kubernetes.md). The Docker image and the metrics are described in
[Docker](../reference/docker.md) and [Metrics](../reference/metrics.md).

- [Install the binary](#install-the-binary)
- [Run it with Docker](#run-it-with-docker)
- [Run it with Docker Compose](#run-it-with-docker-compose)
- [Run it as a systemd service](#run-it-as-a-systemd-service)
- [Monitor with Prometheus](#monitor-with-prometheus)
- [Use the Grafana dashboard](#use-the-grafana-dashboard)
- [Read and search the logs](#read-and-search-the-logs)
- [Keep the configuration in a file](#keep-the-configuration-in-a-file)
- [Restart and change the configuration](#restart-and-change-the-configuration)
- [Put a load balancer or health check in front](#put-a-load-balancer-or-health-check-in-front)
- [Upgrade from 0.1.0](#upgrade-from-010)
- [Build from source](#build-from-source)

---

## Install the binary

Static binaries for Linux (x86_64, aarch64, musl) and macOS (x86_64, arm64) are on the
[releases page](https://github.com/extimsu/ghost-proxy/releases):

```sh
v=v0.2.1 t=x86_64-unknown-linux-musl   # or aarch64-unknown-linux-musl, aarch64-apple-darwin, x86_64-apple-darwin
curl -LO "https://github.com/extimsu/ghost-proxy/releases/download/$v/ghost-proxy-$v-$t.tar.gz"
gh attestation verify "ghost-proxy-$v-$t.tar.gz" -R extimsu/ghost-proxy   # optional: build provenance
tar xzf "ghost-proxy-$v-$t.tar.gz"
sudo install -m 755 "ghost-proxy-$v-$t/ghost-proxy" /usr/local/bin/
ghost-proxy --version
```

`SHA256SUMS` on the release page lists the checksum of every archive. The binary has no runtime
dependencies.

## Run it with Docker

The image `ghcr.io/extimsu/ghost-proxy` (linux/amd64, linux/arm64) is the static binary on an
empty base, running as user 65534. Tags: `0.3.0`, `0.3`, `latest`. Pin `0.3.0` or `0.3` in
production.

```sh
export GHOST_AUTH="alice:$(openssl rand -hex 16)"
docker run -d --name ghost-proxy --restart unless-stopped \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e GHOST_AUTH -p 8443:8443 -v "$PWD/tls:/tls:ro" \
  ghcr.io/extimsu/ghost-proxy:0.3.0 \
  -L 'https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem'
docker logs -f ghost-proxy
```

- Arguments after the image name replace the default command (`-L :8080`).
- Files you mount (certificates, `authFile=`, rule files) must be readable by user 65534.
- Ports below 1024 work without extra capabilities: Docker lets containers bind them.
- SOCKS5 `udp=true` opens relay ports with random numbers. Use `--network host` for it.
- The image has no shell, so `docker exec` and shell health checks do not work.

## Run it with Docker Compose

The repository's `docker-compose.yml` is a hardened starting point: read-only root, no
capabilities, `no-new-privileges`, and `GHOST_AUTH` from `.env`. A typical server version:

```yaml
services:
  ghost-proxy:
    image: ghcr.io/extimsu/ghost-proxy:0.3.0
    restart: unless-stopped
    environment:
      GHOST_AUTH: ${GHOST_AUTH:?set GHOST_AUTH=user:password in .env}
    command:
      - "-L"
      - "mwss://:443?certFile=/tls/cert.pem&keyFile=/tls/key.pem&path=/api/stream"
      - "-metrics"
      - ":9100"
    volumes:
      - ./tls:/tls:ro
    ports:
      - "443:443"
      - "127.0.0.1:9100:9100"
    read_only: true
    cap_drop: [ALL]
    security_opt: ["no-new-privileges:true"]
```

```sh
echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
docker compose up -d
docker compose logs -f
```

To pass a user file as a Compose secret instead, see
[Security](security.md#keep-passwords-out-of-files-and-process-lists).

## Run it as a systemd service

1. Install the binary as above, and create a user and the configuration directory:

   ```sh
   sudo useradd --system --no-create-home --shell /usr/sbin/nologin ghost-proxy
   sudo mkdir -p /etc/ghost-proxy
   sudo install -m 644 cert.pem /etc/ghost-proxy/cert.pem
   sudo install -m 640 -g ghost-proxy key.pem /etc/ghost-proxy/key.pem
   echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" | sudo install -m 600 /dev/stdin /etc/ghost-proxy/env
   ```

2. Create `/etc/systemd/system/ghost-proxy.service`:

   ```ini
   [Unit]
   Description=ghost-proxy
   Documentation=https://github.com/extimsu/ghost-proxy
   After=network-online.target
   Wants=network-online.target

   [Service]
   # GHOST_AUTH=user:password, readable by root only
   EnvironmentFile=/etc/ghost-proxy/env
   ExecStart=/usr/local/bin/ghost-proxy -L "https://:443?certFile=/etc/ghost-proxy/cert.pem&keyFile=/etc/ghost-proxy/key.pem" -metrics 127.0.0.1:9100
   Restart=on-failure
   RestartSec=2
   # Exit status 2 is a configuration error: restarting will not fix it.
   RestartPreventExitStatus=2
   LimitNOFILE=65536

   User=ghost-proxy
   Group=ghost-proxy
   AmbientCapabilities=CAP_NET_BIND_SERVICE
   CapabilityBoundingSet=CAP_NET_BIND_SERVICE
   NoNewPrivileges=yes
   ProtectSystem=strict
   ProtectHome=yes
   PrivateTmp=yes
   PrivateDevices=yes
   ProtectClock=yes
   ProtectHostname=yes
   ProtectKernelTunables=yes
   ProtectKernelModules=yes
   ProtectKernelLogs=yes
   ProtectControlGroups=yes
   ProtectProc=invisible
   ProcSubset=pid
   RestrictAddressFamilies=AF_INET AF_INET6
   RestrictNamespaces=yes
   RestrictRealtime=yes
   RestrictSUIDSGID=yes
   LockPersonality=yes
   MemoryDenyWriteExecute=yes
   SystemCallArchitectures=native
   SystemCallFilter=@system-service
   SystemCallFilter=~@privileged @resources
   UMask=0077

   [Install]
   WantedBy=multi-user.target
   ```

   Quote the whole `-L` value: systemd splits on spaces, and the quotes keep the URL together.
   Write a literal `%` as `%%`.

3. Start it and follow the log:

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl enable --now ghost-proxy
   journalctl -u ghost-proxy -f -o cat
   ```

`systemd-analyze security ghost-proxy` rates this unit 1.4 ("OK"). The process runs as
`ghost-proxy`, may bind ports below 1024 and nothing else, and sees the file system read-only.
`LimitNOFILE` leaves room for the 4096 connections the proxy accepts. Each one uses two file
descriptors. A configuration error stops the service with status 2 and the message in the
journal, instead of restarting it in a loop.

## Monitor with Prometheus

1. Add `-metrics` with an address only Prometheus can reach. The endpoint has no password:

   ```sh
   ghost-proxy -L :8080 -F 'socks5://a:1080,b:1080' -metrics 127.0.0.1:9100
   curl -s http://127.0.0.1:9100/metrics | grep -v '^#'
   ```

2. Scrape it:

   ```yaml
   # prometheus.yml
   rule_files: [ghost-proxy.rules.yml]
   scrape_configs:
     - job_name: ghost-proxy
       static_configs:
         - targets: ["proxy-host:9100"]
   ```

3. Add alerts (`ghost-proxy.rules.yml`):

   ```yaml
   groups:
     - name: ghost-proxy
       rules:
         - alert: GhostProxyDown
           expr: up{job="ghost-proxy"} == 0
           for: 2m
           labels: {severity: critical}
           annotations:
             summary: "ghost-proxy on {{ $labels.instance }} is not answering metrics scrapes"
         - alert: GhostProxyChainNodeFailing
           # failing, and nothing got through it: a dead upstream
           expr: increase(ghost_chain_node_failures_total[10m]) > 0 and increase(ghost_chain_node_connections_total[10m]) == 0
           for: 10m
           labels: {severity: warning}
           annotations:
             summary: "Chain node {{ $labels.node }} (hop {{ $labels.hop }}) fails every connection"
         - alert: GhostProxyHopDown
           # every node of a hop resting at once: tunnels through that hop fail
           expr: max by (instance, hop) (ghost_chain_node_up) == 0
           for: 1m
           labels: {severity: critical}
           annotations:
             summary: "No node of hop {{ $labels.hop }} is usable on {{ $labels.instance }}"
         - alert: GhostProxyPasswordGuessing
           expr: rate(ghost_listener_auth_failures_total[5m]) > 1
           for: 10m
           labels: {severity: warning}
           annotations:
             summary: "More than one failed login per second on {{ $labels.listener }}"
         - alert: GhostProxyDroppingConnections
           # admission, lockout, climiter or the 4096-connection cap
           expr: rate(ghost_listener_dropped_total[5m]) > 0.5
           for: 15m
           labels: {severity: info}
           annotations:
             summary: "{{ $labels.listener }} is closing connections before the handshake"
   ```

   Check the file with `promtool check rules ghost-proxy.rules.yml`.

`ghost_chain_node_up` is `0` only while a node rests after failures. After `failTimeout` it is `1`
again until the next failure, even if the node is still down. So `up == 0 for: 5m` on a single
node may never fire. The failing-node alert above uses the counters instead.

## Use the Grafana dashboard

The repository ships a dashboard for the metrics above:
[`charts/ghost-proxy/dashboards/ghost-proxy.json`](../../charts/ghost-proxy/dashboards/ghost-proxy.json).
It needs Grafana 10 or later and a Prometheus data source that scrapes `-metrics`.

| Row | Panels |
|---|---|
| Overview | version, uptime, open tunnels, new tunnels per second, throughput, share of failed handshakes, resting chain nodes, memory |
| Tunnels | new and open tunnels per listener, throughput to and from clients, failed handshakes, wrong credentials, refused destinations and dropped connections |
| Chain | each node's state over time (up or resting), connections, failures and failure ratio per node |
| Process | memory, CPU and file descriptors against their limit, per instance |

At the top, pick the data source, and filter by `job`, `instance` and `listener`. The memory, CPU
and file descriptor panels need Linux (the [`process_*` metrics](../reference/metrics.md#families)
come from `/proc`).

To import it by hand: in Grafana, **Dashboards → New → Import**, upload the file, and choose the
Prometheus data source. Or provision it from a file:

```yaml
# /etc/grafana/provisioning/dashboards/ghost-proxy.yaml
apiVersion: 1
providers:
  - name: ghost-proxy
    type: file
    options: {path: /var/lib/grafana/dashboards/ghost-proxy}   # put ghost-proxy.json there
```

In Kubernetes with kube-prometheus-stack, let the chart create it as a ConfigMap that Grafana's
sidecar loads:

```yaml
metrics:
  enabled: true
  serviceMonitor: {enabled: true, labels: {release: kube-prometheus-stack}}
  grafanaDashboard:
    enabled: true
    namespace: monitoring        # where Grafana runs, unless its sidecar searches all namespaces
```

To build your own panels, these queries are a start (PromQL):

| Panel | Query |
|---|---|
| Open tunnels | `sum by (instance) (ghost_listener_connections_active)` |
| New tunnels per second | `sum by (listener) (rate(ghost_listener_connections_total[5m]))` |
| Download to clients (bytes/s) | `sum by (listener) (rate(ghost_listener_sent_bytes_total[5m]))` |
| Upload from clients (bytes/s) | `sum by (listener) (rate(ghost_listener_received_bytes_total[5m]))` |
| Failed handshakes, share | `sum by (listener) (rate(ghost_listener_handshake_errors_total[5m])) / (sum by (listener) (rate(ghost_listener_connections_total[5m])) + sum by (listener) (rate(ghost_listener_handshake_errors_total[5m])))` |
| Failed logins per second | `sum by (listener) (rate(ghost_listener_auth_failures_total[5m]))` |
| Refused destinations per second | `sum by (listener) (rate(ghost_listener_denied_total[5m]))` |
| Dropped before handshake per second | `sum by (listener) (rate(ghost_listener_dropped_total[5m]))` |
| Tunnels per chain node | `sum by (node) (rate(ghost_chain_node_connections_total[5m]))` |
| Failures per chain node | `sum by (node) (rate(ghost_chain_node_failures_total[5m]))` |
| Chain node state | `ghost_chain_node_up` (state timeline, 0 = resting) |
| Running version | `ghost_build_info` (label `version`) |
| Memory | `process_resident_memory_bytes` |
| CPU, in cores | `rate(process_cpu_seconds_total[5m])` |

Byte counters grow while a tunnel is open, not only when it closes, so throughput panels are live.

## Read and search the logs

Everything goes to stderr, one line per event, with no timestamps or levels: the journal or
`docker logs -t` add the time. The formats are listed in [Logging](../reference/logging.md).

```sh
# tunnels per user
journalctl -u ghost-proxy -o cat | awk '$3 == "->" {print $2}' | sort | uniq -c | sort -rn
# most used destinations
journalctl -u ghost-proxy -o cat | grep -E ' -> [a-z0-9+]+://[^ ]+ -> ' | awk '{print $NF}' | sort | uniq -c | sort -rn | head
# failed logins per client address
journalctl -u ghost-proxy -o cat | grep -E ': (http: proxy|socks5:) authentication failed$' \
  | sed -E 's/^(.*):[0-9]+: .*/\1/' | sort | uniq -c | sort -rn
# refused destinations
journalctl -u ghost-proxy -o cat | grep 'destination not allowed'
```

A tunnel line is `<client> [<user>] -> <scheme>://<listen-addr> -> <target>`, and a failure is
`<client>: <error>`. `http: proxy authentication required` (no credentials sent) is the normal
first step of a browser and not a failed login. Locked-out clients, refused `admission=`
addresses and connections over the limits are closed without a log line. They show in
`ghost_listener_dropped_total`.

For fail2ban, the failed-login pattern is
`^<ADDR>:\d+: (http: proxy|socks5:) authentication failed$` (use `<HOST>` on older fail2ban). It
only helps when ghost-proxy sees real client addresses: not behind a reverse proxy.

## Keep the configuration in a file

Instead of `-L` and `-F` flags, `-C` reads a gost v3 config file in YAML (or JSON). It is the way
to run several services with different chains in one process, and it reads existing gost files
that use only what ghost-proxy supports.

1. Write the file, for example `/etc/ghost/ghost.yaml`:

   ```yaml
   services:
     - name: local-proxy
       addr: "127.0.0.1:8080"
       handler:
         type: auto
         auth: {username: me, password: a-long-local-password}
         chain: via-vps
     - name: dns
       addr: "127.0.0.1:5353"
       handler: {type: udp, chain: via-vps}
       listener: {type: udp}
       forwarder:
         nodes:
           - {name: resolver, addr: "10.0.0.53:53"}
   chains:
     - name: via-vps
       hops:
         - name: vps
           nodes:
             - name: vps
               addr: vps.example.com:443
               connector:
                 type: socks5
                 auth: {username: alice, password: correct-horse-battery}
               dialer:
                 type: wss
                 metadata: {path: /api/stream}
   metrics:
     addr: 127.0.0.1:9100
   ```

2. Run it: `ghost-proxy -C /etc/ghost/ghost.yaml`. `-C` cannot be combined with `-L` or `-F`;
   `-metrics` on the command line takes the place of the file's `metrics.addr`.

3. Keep the file readable only by the service user (`chmod 600`): it holds passwords. To keep a
   password out of it, point an `auther` at a user file (`file: {path: /etc/ghost/users}`).

Every service and node becomes the node URL it stands for and is checked like one, so mistakes
stop the program at startup with the place in the file:
`error: /etc/ghost/ghost.yaml: services[1].handler: "chian" is not supported here`. Every key that
is accepted, and what it becomes, is listed in [Command line](../reference/cli.md#config-file).
In the metrics, the chain series carry the chain's name: `chain="via-vps"`.

## Restart and change the configuration

There is no reload. To change anything, including the config file, users, rule files and
certificates, restart the process:

```sh
sudo systemctl restart ghost-proxy
docker compose up -d          # after editing docker-compose.yml
docker compose restart        # after editing mounted files
```

On `SIGTERM` or Ctrl-C, ghost-proxy exits at once and closes open tunnels. Clients see the
connection drop and reconnect:

- `rtcp://` clients retry by themselves after 1 s, doubling up to 30 s.
- `mws`/`mwss`, `h2`, `quic`, `kcp` and `sshd` chain connections are reopened by the next
  connection.
- Clients with two servers in one hop (`strategy=fifo`) move to the other server while one
  restarts.

To restart servers without users noticing, give clients two servers and restart one at a time.

## Put a load balancer or health check in front

A TCP health check on any proxy listener works: a connection that closes without sending a byte
is dropped silently, with no log line and no error in the metrics. Probing `tcp://` forward
ports passes the connection on to the target.

For an HTTP check, use the metrics endpoint: `GET /metrics` answers `200`. Behind a load
balancer, keep the client's address (layer-4 / TCP mode, PROXY protocol off), or the per-client
lockout and limits apply to the balancer
([Security](security.md#keep-password-guessing-in-check-behind-a-reverse-proxy)).

## Upgrade from 0.1.0

1. Read what changed. These can break a working 0.1.0 setup:

   | Change in 0.2.0 | What to do |
   |---|---|
   | Proxy clients can no longer reach the proxy host itself (loopback, link-local, cloud metadata): `403` / SOCKS5 `0x02` | Add `allowLocal=true` to listeners whose clients need local services |
   | Unknown, misplaced or repeated parameters are an error at startup (exit status 2) | Fix the reported parameter. 0.1.0 ignored it |
   | The tunnel log line has the user after the client address | Update log parsers: `<client> <user> -> …` |
   | The `listening` line shows the bound address | Update scripts that matched the old text |
   | SOCKS5 BIND / UDP ASSOCIATE when not enabled get `0x02`, not `0x07` | Enable `bind=true` / `udp=true` if you need them |
   | A `-F` node without a scheme speaks HTTP instead of being an error | Nothing |
   | Connections that close without sending anything are no longer logged as errors | Nothing |

2. Replace the binary or change the image tag to `0.3.0`, and restart.
3. Check the log for `error:` at startup and for `listening` lines.

0.2.0 accepts every 0.1.0 command line that did not depend on the points above.

## Build from source

You need Rust 1.89 or newer (`rustup`, stable):

```sh
git clone https://github.com/extimsu/ghost-proxy && cd ghost-proxy
cargo test                      # optional
cargo build --release           # target/release/ghost-proxy
GHOST_AUTH="alice:$(openssl rand -hex 16)" ./target/release/ghost-proxy -L :8080
```

Or install straight from the repository: `cargo install --locked --git https://github.com/extimsu/ghost-proxy`.

The default build has every feature: `tls`, `h2`, `quic`, `kcp`, `ssh` and `yaml` (config files);
a static Linux binary is about 6 MB. `cargo build --release --no-default-features` builds a much
smaller one (about 1.2 MB) with HTTP, SOCKS5, the forwards and the plain WebSocket transports only.
Add back what you need, for example `--no-default-features --features tls,h2`. Nodes that need a
missing feature refuse to start, for example with
`this binary was built without TLS support (cargo feature "tls")`; see
[Cargo features](../reference/schemes.md#cargo-features). To build the Docker image from a
checkout: `docker build -t ghost-proxy .`, or with
`--build-arg CARGO_FLAGS=--no-default-features`.
