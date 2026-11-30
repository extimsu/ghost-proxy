# ghost-proxy documentation

ghost-proxy is a small, fast HTTP / SOCKS5 proxy, tunnel (TLS, WebSocket, HTTP/2, QUIC, KCP, SSH)
and port forwarder: a Rust port of the core of [go-gost](https://github.com/go-gost/gost), in a
single static binary of about 6 MB (about 1.2 MB built with `--no-default-features`).
This documentation covers version 0.3.2.

The pages are split by what you need right now:

| You want to… | Read | Style |
|---|---|---|
| learn ghost-proxy by using it | [Tutorials](tutorials/README.md) | step by step, with the expected output |
| get a specific job done | [How-to guides](how-to/README.md) | recipes, assumes you know the basics |
| look up an exact name, default or message | [Reference](reference/README.md) | complete and terse |
| understand how and why it works | [Explanation](explanation/README.md) | background, design, trade-offs |

New here? Start with [Your first proxy](tutorials/first-proxy.md) (Docker Compose) or
[Deploy on Kubernetes with Helm](tutorials/kubernetes.md).

## Tutorials

| Page | You will |
|---|---|
| [Your first proxy](tutorials/first-proxy.md) | run an HTTP and SOCKS5 proxy with Docker Compose and use it with curl |
| [An encrypted chain with failover](tutorials/encrypted-chain.md) | tunnel through two WebSocket-over-TLS servers and watch failover when one dies |
| [Remote port forwarding](tutorials/remote-forwarding.md) | publish a web server on your laptop through a remote server, and survive restarts |
| [Share a proxy with other people](tutorials/share-a-proxy.md) | give users their own passwords, limits and rules, and watch the lockout |
| [Deploy on Kubernetes with Helm](tutorials/kubernetes.md) | install the chart, test it, and reconfigure it |

## How-to guides

| Page | Recipes |
|---|---|
| [Secure a proxy](how-to/security.md) | expose safely, TLS, mutual TLS, users and rotation, admission, destination rules, limits, secrets |
| [Route traffic](how-to/routing.md) | chains, SSH servers as hops, failover and load balancing, tuning, split routing |
| [Forward ports](how-to/forwarding.md) | TCP, port ranges, UDP and DNS, UDP through a chain, SOCKS5 UDP, an SSH server for `ssh -L`, remote forwarding for SSH and web |
| [Use transports](how-to/transports.md) | ws / wss / mws / mwss, nginx, Caddy, CDNs, HTTP/2, QUIC, KCP, gost interoperability |
| [Run on Kubernetes](how-to/kubernetes.md) | Helm install, credentials, TLS with cert-manager, LoadBalancer, ingress, Prometheus, GitOps |
| [Operate ghost-proxy](how-to/operations.md) | Docker, Compose, systemd, config files, Prometheus alerts, Grafana, logs, upgrades, cargo features |
| [Point applications at the proxy](how-to/clients.md) | browsers, curl, git, ssh, apt, Docker, environment variables, PAC |
| [Troubleshoot](how-to/troubleshooting.md) | symptom → cause → fix |

## Reference

| Page | Contents |
|---|---|
| [Command line](reference/cli.md) | flags, environment, exit codes, the `-C` config file |
| [Node URLs](reference/node-url.md) | the `-L` / `-F` syntax, formally and by example |
| [Parameters](reference/parameters.md) | every `?key=value`, where it is valid, defaults, errors |
| [Rules](reference/rules.md) | `bypass=` / `admission=` rule syntax and matching |
| [Schemes](reference/schemes.md) | listener and chain schemes, transports, what combines with what, cargo features |
| [Protocols](reference/protocols.md) | HTTP, SOCKS5 replies, UDP datagrams and tunnels, BIND, WebSocket, smux, HTTP/2, QUIC, KCP, SSH |
| [Metrics](reference/metrics.md) | every metric family, with PromQL |
| [Logging](reference/logging.md) | every log line, with parsing regexes |
| [Limits](reference/limits.md) | timeouts, caps and buffer sizes |
| [Errors](reference/errors.md) | every startup and runtime error message |
| [Docker image](reference/docker.md) | image tags, user, ports, Compose file |
| [Helm chart values](reference/helm-values.md) | every chart value, rendered objects, template errors |
| [gost compatibility](reference/gost-compatibility.md) | what matches go-gost, what differs, what is missing |

## Explanation

| Page | About |
|---|---|
| [Architecture](explanation/architecture.md) | the life of a connection, tasks, limits, and why so few dependencies |
| [Security model](explanation/security-model.md) | what ghost-proxy protects against, and what it does not |
| [Failover and load balancing](explanation/failover.md) | strategies, who gets blamed for a failure, retries |
| [UDP and BIND](explanation/udp-and-bind.md) | how UDP ASSOCIATE, UDP through a chain, BIND and remote forwarding work |
| [WebSocket and multiplexing](explanation/websocket-and-mux.md) | the hand-written RFC 6455 and smux v1, head-of-line blocking, HTTP/2, QUIC and KCP |
| [ghost-proxy and go-gost](explanation/gost.md) | where it comes from and what was left out on purpose |
| [Running in Kubernetes](explanation/kubernetes.md) | client IPs behind Services and ingresses, probes, replicas |

## Find it by task

| Task | Page |
|---|---|
| Install | [README](../README.md#install), [Docker image](reference/docker.md), [Helm](how-to/kubernetes.md#install-the-chart) |
| Encrypt the connection to a remote proxy | [Secure a proxy](how-to/security.md), [encrypted chain tutorial](tutorials/encrypted-chain.md) |
| Make traffic look like web traffic | [Transports](how-to/transports.md) |
| Tunnel over a lossy link (QUIC, KCP) | [Transports](how-to/transports.md#tunnel-over-quic) |
| Go out through an SSH server | [Route traffic](how-to/routing.md#go-through-an-ssh-server) |
| Give each person a password | [Secure a proxy](how-to/security.md), [share a proxy tutorial](tutorials/share-a-proxy.md) |
| Block destinations (ads, internal networks) | [Secure a proxy](how-to/security.md), [Rules](reference/rules.md) |
| Survive a dead upstream | [Route traffic](how-to/routing.md), [Failover](explanation/failover.md) |
| Reach a service behind NAT | [Remote forwarding tutorial](tutorials/remote-forwarding.md), [Forward ports](how-to/forwarding.md) |
| Forward DNS or other UDP | [Forward ports](how-to/forwarding.md) |
| Use a gost YAML config file | [Operate](how-to/operations.md#keep-the-configuration-in-a-file), [Command line](reference/cli.md#config-file) |
| Monitor it | [Metrics](reference/metrics.md), [Operate](how-to/operations.md) |
| Understand a log line or error | [Logging](reference/logging.md), [Errors](reference/errors.md), [Troubleshoot](how-to/troubleshooting.md) |
| Replace go-gost | [gost compatibility](reference/gost-compatibility.md), [ghost-proxy and go-gost](explanation/gost.md) |
