# Explanation

Background on how Ghost-Proxy works and why it is built this way. For exact values see the
[reference](reference.md).

## What happens to a connection

Every connection goes through two phases.

1. **Handshake.** Ghost-Proxy reads what the client wants (an HTTP request, a SOCKS5 request, or
   nothing for a `tcp://` forward), checks credentials, and opens a connection to the destination,
   through the chain if there is one. The whole phase must finish within 30 seconds, so a client
   that connects and sends nothing cannot hold resources for ever.
2. **Relay.** Once both sides are connected, Ghost-Proxy copies bytes in both directions until
   either side closes. It does not inspect or change the data, so TLS, SSH or any other protocol
   inside the tunnel passes through untouched.

Each connection runs as a lightweight async task (Tokio), so thousands of idle tunnels cost little
memory and no extra threads.

## How auto-detection works

A SOCKS5 client always sends the byte `0x05` first, the protocol version. An HTTP request
starts with a method name such as `CONNECT` or `GET`, which is ASCII text and never `0x05`. An
`auto` listener *peeks* at the first byte without consuming it and hands the connection to the
SOCKS5 or HTTP handler. The handler then reads the stream from the start, as if it had a
dedicated port.

## How chaining works

With `-F A -F B`, a request for `example.com:443` is handled like this:

```
Ghost-Proxy ──TCP──▶ A          (1) plain TCP connection to the first hop
            ──"connect me to B"──▶ A ──TCP──▶ B
            ──"connect me to example.com:443"──▶ B ──TCP──▶ example.com
```

1. Ghost-Proxy opens one TCP connection to **A**.
2. Over that connection it asks A, in A's protocol (HTTP `CONNECT` or SOCKS5), to connect to
   **B**. From then on, bytes written to the socket arrive at B.
3. Over the same socket it asks B to connect to the destination.

The result is a single socket that ends at the destination, nested through every hop. This has a
few consequences:

- Only A must be reachable from Ghost-Proxy. B only has to be reachable from A.
- The destination sees the connection coming from the last hop.
- Hostnames are not resolved locally. They are sent along, and the last hop looks them up, which
  stops DNS lookups from leaking from the Ghost-Proxy host.
- Every hop adds a round trip to connection setup, but not to data transfer afterwards.

## Plain HTTP versus CONNECT

For `https://` URLs, clients send `CONNECT host:443` and then speak TLS through the tunnel. The
proxy never sees the content.

For `http://` URLs, the client sends the whole request to the proxy with the full URL
(`GET http://host/path`). Ghost-Proxy rewrites it to the form a web server expects (`GET /path`),
removes headers meant only for the proxy, and forwards it. It also adds `Connection: close`,
which keeps the code simple: one connection carries one request to one server. Real proxies that
reuse connections must handle a second request on the same connection going to a different host.
The cost is a new TCP connection per plain-HTTP request, which matters little now that most
traffic is HTTPS.

## Security model

**What it protects against:**

- **Unauthorised use:** set `user:pass@` and only clients with the credentials can use the
  proxy. Credentials are compared in constant time, so response timing does not reveal how much
  of a guess was correct.
- **Resource exhaustion from slow clients:** the 30-second handshake timeout and the 16 KiB
  request-head limit.
- **Container breakout impact:** the container runs as `nobody`, with a read-only filesystem, no
  Linux capabilities and `no-new-privileges`, on an image with no shell or tools. A bug in the
  proxy gives an attacker very little to work with.
- **Accidental exposure:** the default Compose file publishes ports on `127.0.0.1` only.

**What it does not protect against:**

- **Eavesdropping.** HTTP Basic and SOCKS5 username/password authentication send credentials
  essentially in clear text, and plain-HTTP traffic is unencrypted. Anyone on the network path
  between client and proxy can read them. Ghost-Proxy has no TLS transport yet, so on untrusted
  networks reach it through an SSH tunnel, WireGuard or another VPN.
- **Credential visibility on the host.** The password is part of the command line, so anyone who
  can run `docker inspect` or `ps` on the host can read it.
- **Abuse by authorised users.** There are no destination allow-lists, rate limits or connection
  caps. A client with valid credentials can reach anything the proxy can, including services on
  the proxy host's internal network.
- **Open-proxy misuse.** Without credentials and with public ports, the proxy *is* an open
  proxy and will be found and abused.

## Differences from go-gost

Ghost-Proxy keeps gost's command line (`-L`, `-F`, the node URL format, `auto` as the default
scheme) so common gost commands work unchanged. It deliberately implements only the core:

| | go-gost | Ghost-Proxy |
|---|---|---|
| Language / runtime | Go | Rust, Tokio |
| Dependencies | many | one (`tokio`) |
| Binary / image | tens of MB | under 1 MB, `scratch` image |
| Protocols | dozens of proxies and transports | HTTP, SOCKS5, TCP forwarding |
| Configuration | CLI, YAML/JSON, web API | CLI only |
| Chaining | yes, with load balancing and bypass rules | yes, single fixed chain |

Being smaller makes Ghost-Proxy easier to audit and gives it a smaller attack surface. If you need
encrypted transports, UDP or reverse tunnels, use go-gost for now, or request those features. The
[reference](reference.md#unsupported-gost-features) lists exactly what is missing.
