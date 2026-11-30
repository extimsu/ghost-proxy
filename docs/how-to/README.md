# How-to guides

Recipes for specific jobs. Each one assumes you know what you want and have ghost-proxy installed.
To learn it from scratch, start with the [tutorials](../tutorials/README.md). For exact syntax, see
the [reference](../reference/README.md). For the reasons behind the design, see the
[explanation](../explanation/README.md).

Commands use the `ghost-proxy` binary. With Docker Compose, put the same `-L` / `-F` values in
`command:` and run `docker compose up -d`.

| Page | Recipes |
|---|---|
| [Security](security.md) | Expose safely, TLS, certificate renewal, mutual TLS, users and password rotation, client address rules, destination rules, `allowLocal`, limits, keeping secrets out of `ps`, reverse proxies and the lockout |
| [Routing](routing.md) | Encrypted hop to a server, chains, SSH servers as hops, failover, load balancing, tuning `maxFails` / `failTimeout`, split routing with `bypass=`, forward targets with failover |
| [Forwarding](forwarding.md) | TCP forwards, jump hosts, port ranges, UDP / DNS forwarding, UDP through a chain, SOCKS5 UDP, an `sshd://` server for SSH clients, remote forwarding for SSH and web servers, remote forwarding over TLS or WebSocket |
| [Transports](transports.md) | Choosing between `tls`, `ws`, `wss`, `mws`, `mwss`, `h2`, `h2c`, `quic`, `kcp`; disguise as a website; nginx; Caddy; CDNs; `path=` and `host=`; HTTP/2; QUIC; KCP; working with gost |
| [Operations](operations.md) | Install, Docker, Compose, systemd, config files (`-C`), Prometheus alerts, Grafana queries, log searches, restarts, health checks, upgrading from 0.1.0, building from source |
| [Kubernetes](kubernetes.md) | Deploying with the Helm chart |
| [Clients](clients.md) | curl, environment variables, git, SSH, apt, pip, npm, Docker, Firefox, Chrome, PAC files, macOS |
| [Troubleshooting](troubleshooting.md) | Every error message by symptom, with its cause and fix |

## Find a recipe by task

| I want to… | Recipe |
|---|---|
| Let other machines use the proxy | [Expose the proxy safely](security.md#expose-the-proxy-safely) |
| Encrypt the connection to the proxy | [Encrypt the proxy with TLS](security.md#encrypt-the-proxy-with-tls) |
| Use the proxy from home, through a server | [Link two proxies over an encrypted hop](routing.md#link-two-proxies-over-an-encrypted-hop) |
| Get through a firewall that allows only HTTPS | [Disguise the proxy as a website](transports.md#disguise-the-proxy-as-a-website) |
| Share port 443 with a website | [Run it behind nginx](transports.md#run-it-behind-nginx) |
| Give each person a password | [Give each person their own password](security.md#give-each-person-their-own-password) |
| Block sites or private networks | [Control which destinations clients reach](security.md#control-which-destinations-clients-reach) |
| Keep working when a server dies | [Fail over between servers](routing.md#fail-over-between-servers) |
| Send only some sites through the server | [Send only some destinations through the chain](routing.md#send-only-some-destinations-through-the-chain) |
| Reach SSH on a machine behind NAT | [Expose SSH behind NAT through a server](forwarding.md#expose-ssh-behind-nat-through-a-server-remote-forwarding) |
| Forward DNS or another UDP service | [Forward a UDP port](forwarding.md#forward-a-udp-port-a-dns-forwarder) |
| Reach a UDP service behind a server | [Forward UDP through a chain](forwarding.md#forward-udp-through-a-chain) |
| Use an SSH server as a proxy | [Go through an SSH server](routing.md#go-through-an-ssh-server) |
| Let people forward ports with `ssh -L` | [Let SSH clients forward ports](forwarding.md#let-ssh-clients-forward-ports-an-sshd-listener) |
| Tunnel over a lossy link | [Tunnel over QUIC](transports.md#tunnel-over-quic), [over KCP](transports.md#tunnel-over-kcp-on-a-lossy-link) |
| Keep the configuration in a file | [Keep the configuration in a file](operations.md#keep-the-configuration-in-a-file) |
| Get alerts when something breaks | [Monitor with Prometheus](operations.md#monitor-with-prometheus) |
| Run it as a service | [Run it as a systemd service](operations.md#run-it-as-a-systemd-service) |
| Run it in a cluster | [Kubernetes](kubernetes.md) |
| Understand an error message | [Troubleshooting](troubleshooting.md) |
