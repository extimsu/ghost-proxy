# Running in Kubernetes: networking, client IPs, scaling

ghost-proxy was written as a single process on a single host. It has no shared state and no
control API, and the chart configures it on the command line rather than with a config file. This
page explains how that design maps onto Kubernetes, where the chart deliberately stops, and which
behaviours change once there are Services, ingress controllers and replicas between a client and
the process. For the steps, see
[How to run ghost-proxy on Kubernetes](../how-to/kubernetes.md).

## A command line, not a config file

The chart turns values into exactly the command line you would type: each `listeners` entry is an
`-L` flag, each `chain` entry an `-F` flag, and `metrics.enabled` adds `-metrics`. Nothing is
translated. The listener URL in `values.yaml` is the same string as in the [node URL
reference](../reference/node-url.md). The chart therefore never has to learn new ghost-proxy
parameters: a new version's parameters work with an old chart.

The chart only adds what Kubernetes needs around the process:

- a Secret for `GHOST_AUTH`, plus optional Secrets and ConfigMaps for the user file, rule files and
  certificates, mounted at fixed paths;
- ports, a Service, probes, and optionally an Ingress, a ServiceMonitor and alert rules.

Because the URLs pass through untouched, the chart cannot validate them. Validation happens where it
always does: ghost-proxy checks every flag at startup and exits with code 2 on the first mistake. In
Kubernetes that shows up as `CrashLoopBackOff`. The chart checks only what it has to understand
itself: listener names, credentials it renders, and the ingress listener.

## Credentials

ghost-proxy refuses to start a proxy listener without credentials. The chart keeps that rule and makes
it convenient. It always sets `GHOST_AUTH` from a Secret, and if you give no password, it generates one.
Two details follow from how Helm works:

- **Keeping a generated password.** Templates are re-rendered on every upgrade, so a random value would
  change each time. The chart reads the live Secret with `lookup` and reuses its password. `lookup` only
  works against a live cluster: `helm template` and tools built on it, such as Argo CD, see nothing and
  generate a fresh password on every render. That is why GitOps setups should bring their own Secret.
- **Keeping it after uninstall.** The Secret is annotated `helm.sh/resource-policy: keep`. Uninstalling
  and reinstalling a release therefore does not silently change the password every client is
  configured with.

Chain hop credentials are a different problem. They are part of an `-F` URL, and container args are
readable by anyone who can read the Deployment. A chain entry can therefore name a Secret key instead.
The chart puts the URL into an environment variable and passes `-F "$(GHOST_CHAIN_0)"`. Kubernetes
expands `$(VAR)` in args when it starts the container, so the URL appears only inside the running
process. As on any host, `/proc` inside the container can still show it.

## Who is the client?

ghost-proxy makes several decisions based on the client's IP address:

- the brute-force lockout: after 5 failed logins, the client is refused for 60 seconds;
- the limit of 128 handshakes in progress per client;
- `admission=` rules;
- the address in every log line.

A "client" is one IPv4 address or one IPv6 /64. In Kubernetes, the address ghost-proxy sees depends
on the path the connection took:

| Path | Address ghost-proxy sees |
|---|---|
| Pod → ClusterIP Service → ghost-proxy | the client pod's IP |
| `kubectl port-forward` | `127.0.0.1`: the connection starts inside the pod's network namespace |
| LoadBalancer / NodePort, `externalTrafficPolicy: Local` | the real client IP |
| LoadBalancer / NodePort, `externalTrafficPolicy: Cluster` | often a node IP, because kube-proxy masquerades |
| Ingress controller → `ws://` / `mws://` listener | the controller pod's IP |

The last row matters most. An ingress controller ends the client's TCP connection and opens its own.
ghost-proxy does not read `X-Forwarded-For` or the PROXY protocol, so from its point of view every user
is the same client:

- one person guessing passwords triggers the lockout for everybody behind the ingress, for 60 seconds
  at a time;
- the 128 concurrent handshakes are shared by all users;
- `admission=` cannot tell users apart.

The passwords themselves are still the defence: at 5 attempts a minute, guessing a random 12-character
password is not practical. But the lockout then becomes a cheap way to disrupt service.

That is why the chart defaults `externalTrafficPolicy` to `Local`, and why the how-to recommends
letting ghost-proxy terminate TLS behind a LoadBalancer when the proxy faces the internet. The ingress
route remains useful when port 443 has to be shared with web sites, or when the WebSocket disguise
matters more than per-client lockout.

## Services and the protocols that need extra ports

A Service forwards fixed ports. Most of ghost-proxy fits that model: every listener has one port.
Three features open ports at run time:

- **SOCKS5 UDP ASSOCIATE** (`udp=true`). The relay socket opens on a random port of the local address
  the client's TCP connection arrived on. In a pod that address is the pod IP, whatever Service the
  client used, and the SOCKS5 reply tells the client to send datagrams there. Pod IPs are routable
  inside the cluster, so in-cluster clients work through an ordinary ClusterIP Service. Clients
  outside the cluster cannot reach a pod IP. For them, `hostNetwork: true` moves the sockets onto the
  node, at the cost of the pod's network isolation.
- **SOCKS5 BIND** (`bind=true`) and `rtcp://` clients that use it. The server opens the port the client
  asks for. If the server runs in the cluster, reaching that port from outside needs a Service port
  (`extraPorts`) or `hostNetwork`.
- **Port ranges.** One `-L` can open up to 1024 ports. The chart declares the first. Add the rest to
  `extraPorts` if they must be reachable through the Service.

An `rtcp://` listener is the opposite case. It opens nothing locally; the remote server listens. The
chart therefore lets a listener have no `port`, and then creates no container port, Service port or
probe for it.

## Health checks

ghost-proxy has no HTTP health endpoint, and the image (`FROM scratch`) has nothing to exec. The chart
therefore uses TCP probes: a successful connect means the process is accepting. That checks the part
that fails in practice, a crashed or stuck accept loop. It does not check the chain or the
destinations. Chain health is visible in `ghost_chain_node_up` instead.

A TCP probe connects and closes without sending anything. Every proxy protocol ghost-proxy speaks
(HTTP, SOCKS5, TLS, WebSocket) starts with the client sending, so a proxy listener treats a
connection that closes before its first byte as a probe. It does not log the connection or count it as
a handshake error. Without that rule, a pod would log a junk line every few seconds. `tcp://`
forwards do not get this treatment, because the protocol behind them may have the server speak first.

## Replicas share nothing

Each replica is an independent process:

- **Lockout.** Each replica keeps its own table of failed logins. With three replicas, a guesser
  spread across them gets up to 15 attempts a minute instead of 5.
- **Limits.** `climiter=`, `limiter.in` and `limiter.out` apply per replica, so the effective totals
  multiply by the replica count.
- **Chain node health.** Each replica learns on its own that an upstream node is down. Each pays the
  first failure, then avoids the node for `failTimeout`.
- **Multiplexed sessions.** An `mws`/`mwss` chain node keeps one session per replica. A client's
  `mws` session lands on one replica and stays there.

None of this breaks anything. A tunnel is a single TCP connection and is served start to finish by one
pod, so there is nothing to synchronise. The cost is that protections and budgets become per-pod
numbers. Shared state would need a store such as Redis and would add a dependency to every
connection, which goes against the project's main constraints: a small binary with few dependencies.

## Restarts cut tunnels

ghost-proxy exits as soon as it receives SIGTERM: it handles the signal (as PID 1 it would otherwise
be ignored) but does not drain connections. Long downloads, SSH sessions and WebSocket tunnels
through a pod end when the pod is replaced. A drain would only postpone the cut, by the length of
`terminationGracePeriodSeconds`, for connections that may last hours. The chart keeps the grace period
short (10 seconds) and relies on clients reconnecting. `rtcp://` reconnects by itself, with backoff.

The same applies to certificates. ghost-proxy loads them at startup, so a renewed certificate takes
effect only after a restart. Reloading certificates in a running process would mean watching files
and swapping TLS configs at run time. A restart is simpler and already handled well by Kubernetes
rollouts, so the chart supports restarting instead: an annotation for Reloader, or a scheduled
rollout.

## What the chart leaves out

- **No StatefulSet, no persistent volume.** There is nothing to persist.
- **No HorizontalPodAutoscaler.** A proxy is bound by network, not CPU, and scaling out changes the
  per-replica limits described above. Choose a replica count on purpose.
- **No Gateway API routes yet.** The Ingress template covers the WebSocket case. Other routes can be
  added next to the chart, pointing at its Service.
- **No sidecar mode.** ghost-proxy works as a sidecar (an extra container in your pod running
  `-L http://127.0.0.1:8080 -F …`), but that belongs in your workload's manifest, not in this chart.
