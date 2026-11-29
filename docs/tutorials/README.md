# Tutorials

Lessons that take you from nothing to a working setup, one step at a time. Every step shows the
output you should see. If yours differs, something is wrong, and the step tells you where to look.

Follow them in order if you are new to Ghost-Proxy. Each takes 10 to 20 minutes and runs on a
single machine, so you can try everything before touching a server.

| Tutorial | You will learn | You need |
|---|---|---|
| [Your first proxy](first-proxy.md) | start a password-protected HTTP and SOCKS5 proxy in Docker, read its logs and metrics | Docker, curl |
| [An encrypted chain with failover](encrypted-chain.md) | chain through two upstreams over WebSocket and TLS, watch failover, route one site around the chain | the binary, openssl, curl |
| [Publish a local web server through a remote proxy](remote-forwarding.md) | remote port forwarding (`rtcp://`), automatic reconnects, restricting who reaches the port | the binary, python3, curl |
| [Share a proxy with other people](share-a-proxy.md) | per-user passwords, bandwidth and connection limits, blocking private networks, the brute-force lockout, metrics | the binary, curl |
| [Deploy on Kubernetes with Helm](kubernetes.md) | install the Helm chart, read the generated password, test it, change its configuration | kind or a cluster, helm, kubectl |

Where to go next:

- To get a specific job done, use the [how-to guides](../how-to/README.md).
- To look up a parameter, a log line or a metric, use the [reference](../reference/README.md).
- To understand why something works the way it does, read the
  [explanation](../explanation/README.md).
