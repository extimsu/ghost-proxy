# Explanation

Background reading: how Ghost-Proxy works, why it is built the way it is, and what the trade-offs
are. None of these pages asks you to do anything. Read them when you want to understand a
behaviour, plan a deployment, or judge whether Ghost-Proxy fits your threat model.

| Page | Read it to understand |
|---|---|
| [How Ghost-Proxy is built](architecture.md) | the life of a connection, from accept to relay; auto-detection; how a chain nests tunnels; plain HTTP versus CONNECT; keepalive; why so few dependencies |
| [Security model](security-model.md) | who the attackers are, what each protection does, and what is left to you (plain listeners, forwards, BIND, reverse proxies) |
| [Failover and load balancing](failover.md) | how a hop picks a node, which failures blame which node, why some failures are not retried |
| [UDP, BIND and remote forwarding](udp-and-bind.md) | SOCKS5 UDP ASSOCIATE and BIND, UDP through a chain, `udp://` sessions, how `rtcp://` keeps a remote port open |
| [WebSocket and multiplexing](websocket-and-mux.md) | why tunnel through WebSocket, how `ws` and smux work, head-of-line blocking, HTTP/2, QUIC and KCP, what each transport costs |
| [Ghost-Proxy and go-gost](gost.md) | what was kept from gost, what was left out and why, where the defaults differ |
| [Running in Kubernetes](kubernetes.md) | networking, client IP addresses, probes and scaling in a cluster |

For step-by-step lessons see the [tutorials](../tutorials/README.md); for tasks, the
[how-to guides](../how-to/README.md); for exact values, the [reference](../reference/README.md).
