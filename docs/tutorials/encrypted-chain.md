# Tutorial: an encrypted chain with failover

In this tutorial you will run two upstream proxies that only speak SOCKS5 inside WebSocket over
TLS (`socks5+wss`), point a local proxy at both of them, and watch it switch to the second one
when the first goes down and back when it returns. Then you will send one site around the chain.
Everything runs on your own machine. It takes about twenty minutes.

In real life the two upstreams would be two servers somewhere else (a VPS in two regions, say)
and the local proxy would run on your laptop. The commands are the same apart from the addresses.

```
curl ──▶ local proxy :8080 ──wss──▶ server A :8443 ──▶ example.com
                            └─wss──▶ server B :8444      (used while A is down)
```

**You need:** the `ghost-proxy` binary on your `PATH` (see the README's *Install* section, or run
`cargo install --path .` in the repository), `openssl`, `curl`, and four terminals. Make an
empty folder and run every command in it.

## 1. Make a certificate

The upstreams need a TLS certificate. Make a self-signed one for `127.0.0.1`:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
  -subj /CN=localhost \
  -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" \
  -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=serverAuth" \
  -keyout key.pem -out cert.pem
ls
```

```
cert.pem
key.pem
```

`CA:FALSE` matters: Ghost-Proxy rejects a server certificate that says it is a CA, which is
what `openssl` makes by default.

## 2. Start server A

In the first terminal:

```sh
GHOST_AUTH=hop:hop-password-2026 ghost-proxy \
  -L 'socks5+wss://127.0.0.1:8443?certFile=cert.pem&keyFile=key.pem'
```

```
listening socks5+wss://127.0.0.1:8443
```

`socks5+wss` means: TLS on the outside, then a WebSocket handshake, then SOCKS5 inside the
WebSocket. To anything watching the network it looks like a browser talking to a web site.

## 3. Start server B

In the second terminal, the same on another port:

```sh
GHOST_AUTH=hop:hop-password-2026 ghost-proxy \
  -L 'socks5+wss://127.0.0.1:8444?certFile=cert.pem&keyFile=key.pem'
```

```
listening socks5+wss://127.0.0.1:8444
```

## 4. Start the local proxy

In the third terminal, start the proxy your applications will use. Its `-F` flag names the chain:
one hop with two nodes, A and B.

```sh
GHOST_AUTH=me:local-password-26 ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+wss://hop:hop-password-2026@127.0.0.1:8443,127.0.0.1:8444?strategy=fifo&caFile=cert.pem' \
  -metrics 127.0.0.1:9100
```

```
listening auto://127.0.0.1:8080
metrics http://127.0.0.1:9100/metrics
```

- `127.0.0.1:8443,127.0.0.1:8444` are two interchangeable nodes for the same hop.
- `strategy=fifo` uses the first node that works, and the second only while the first is down.
- `caFile=cert.pem` tells the local proxy to trust your self-signed certificate. Without it, it
  would only trust public certificate authorities.
- A listener without a scheme is `auto`: it speaks HTTP and SOCKS5 on the same port.

## 5. Send a request

In the fourth terminal:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.com
```

```
200
```

The local proxy logs your request:

```
127.0.0.1:57070 me -> auto://127.0.0.1:8080 -> example.com:443
```

and server A logs the hop's request (server B stays quiet):

```
127.0.0.1:57071 hop -> socks5+wss://127.0.0.1:8443 -> example.com:443
```

Ask the local proxy how its chain is doing:

```sh
curl -s 127.0.0.1:9100/metrics | grep '^ghost_chain'
```

```
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8444"} 1
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8444"} 0
ghost_chain_node_failures_total{hop="1",node="socks5+wss://127.0.0.1:8443"} 0
ghost_chain_node_failures_total{hop="1",node="socks5+wss://127.0.0.1:8444"} 0
```

Both nodes are up. A carried the one tunnel.

## 6. Take server A down

Press Ctrl-C in the first terminal. Then send the request again:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.com
```

```
200
```

It still works. This time server B logs it:

```
127.0.0.1:57075 hop -> socks5+wss://127.0.0.1:8444 -> example.com:443
```

The metrics show what happened:

```
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8443"} 0
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8444"} 1
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8444"} 1
ghost_chain_node_failures_total{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_failures_total{hop="1",node="socks5+wss://127.0.0.1:8444"} 0
```

The local proxy tried A, could not connect, counted a failure, and retried the same request on B
before answering curl. A is now marked down (`up 0`), so the next requests go straight to B
without trying A first.

## 7. Bring server A back

Start server A again in the first terminal (the same command as in step 2). A node that failed
rests for 30 seconds after its last failure, so wait half a minute, then send another request:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.com
```

```
200
```

Server A logs it again:

```
listening socks5+wss://127.0.0.1:8443
127.0.0.1:57115 hop -> socks5+wss://127.0.0.1:8443 -> example.com:443
```

and both nodes are up:

```
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_up{hop="1",node="socks5+wss://127.0.0.1:8444"} 1
```

## 8. Send one site around the chain

Some destinations should not go through the chain: your company's intranet, a site that blocks
your VPS's address, or anything you simply want to reach directly. In the third terminal, stop
the local proxy with Ctrl-C and start it again with `bypass=example.com` on the hop:

```sh
GHOST_AUTH=me:local-password-26 ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+wss://hop:hop-password-2026@127.0.0.1:8443,127.0.0.1:8444?strategy=fifo&caFile=cert.pem&bypass=example.com' \
  -metrics 127.0.0.1:9100
```

Request two sites:

```sh
curl -s -o /dev/null -w 'example.com %{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.com
curl -s -o /dev/null -w 'example.org %{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.org
```

```
example.com 200
example.org 200
```

The local proxy logged both, but server A only saw `example.org`:

```
127.0.0.1:57119 hop -> socks5+wss://127.0.0.1:8443 -> example.org:443
```

and the chain counted one tunnel:

```
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8443"} 1
ghost_chain_node_connections_total{hop="1",node="socks5+wss://127.0.0.1:8444"} 0
```

`example.com` went directly from the local proxy to the site.

## 9. See what an untrusted certificate looks like

Stop the local proxy and start it once more, this time without `caFile`:

```sh
GHOST_AUTH=me:local-password-26 ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+wss://hop:hop-password-2026@127.0.0.1:8443'
curl -s -o /dev/null -w '%{http_code}\n' -x http://me:local-password-26@127.0.0.1:8080 https://example.com
```

```
000
```

The local proxy refuses to talk to a server it cannot verify, and never sends it the hop
password:

```
127.0.0.1:57121: tls 127.0.0.1:8443: invalid peer certificate: UnknownIssuer
```

Server A sees the other side of the same event:

```
127.0.0.1:57122: tls: received fatal alert: UnknownCA
```

Stop all three proxies with Ctrl-C.

## What you have learned

- `scheme+transport` stacks a proxy protocol on a transport: `socks5+wss` is SOCKS5 in
  WebSocket in TLS.
- One hop can list several nodes. With `strategy=fifo` the first working node carries the
  traffic, a failed node rests for 30 seconds, and a request that hits a dead node is retried on
  another before the client notices.
- `ghost_chain_node_up` tells you which nodes are in use right now.
- `bypass=` on a hop sends matching destinations around the chain.
- Chain hops always verify the server's certificate.

Next: [how failover decides which node to blame](../explanation/failover.md), the
[routing how-to](../how-to/routing.md) for load balancing and longer chains, and the
[transports how-to](../how-to/transports.md) for putting `wss` behind nginx or a CDN.
