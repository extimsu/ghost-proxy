# UDP, BIND and remote forwarding

Most proxy traffic is one TCP connection from a client to a destination. SOCKS5 has two more
commands for what does not fit that shape: **UDP ASSOCIATE** relays datagrams, and **BIND** opens
a port that someone else connects to. Ghost-Proxy implements both as a server, and builds three
features on them: `udp://` port forwarding, UDP through a chain, and `rtcp://` remote port
forwarding. This page
explains how they work and why they have the limits they have. For recipes see the
[forwarding how-to](../how-to/forwarding.md); for the wire formats see the
[protocols reference](../reference/protocols.md).

## SOCKS5 UDP ASSOCIATE

### The protocol

A client that wants to send UDP (a DNS lookup, a game, QUIC, a VoIP call) opens a normal TCP
connection to the SOCKS5 proxy, logs in, and sends the UDP ASSOCIATE command. The proxy opens a
UDP port and tells the client its address. From then on:

- The client sends each datagram to that port, with a small header in front: the destination's
  address and port.
- The proxy strips the header and sends the payload to the destination from the same port.
- When a datagram comes back, the proxy puts a header with the *sender's* address in front and
  sends it to the client.
- The association lasts as long as the TCP connection. When the client closes it, the UDP port
  closes too.

The TCP connection carries nothing after the command. It exists so that the association has an
owner who logged in, and an end.

### What Ghost-Proxy adds

UDP is easy to abuse: anyone can put any source address on a datagram, and a proxy that relays
whatever it receives is an amplifier for attacks on third parties. So the relay is strict:

- **Off by default.** A listener relays UDP only with `udp=true`. Without it, the command is
  answered with `0x02` (not allowed).
- **Bound where the client came in.** The UDP port is opened on the local address the client's
  TCP connection arrived at, with a random port, and that address is what the reply names.
  Datagrams to destinations leave from a second socket on the wildcard address (`0.0.0.0` or
  `::`), so a client that came in over `127.0.0.1` can still reach the internet. Replies arrive on
  that second socket. With a chain, that second socket is on the chain's last hop instead (see
  [below](#udp-through-a-chain)).
- **Only the client may send.** Datagrams are accepted only from the client's IP address, the one
  that opened the TCP connection. If the client said which port it will send from (the address in
  the request), only that port; if it said `0.0.0.0:0`, as most do, the first datagram from the
  client's IP fixes the port, and later ones must come from it.
- **Replies only from where the client sent.** A datagram from the outside is passed to the
  client only if the client has sent something to that exact address and port. A stranger
  cannot inject packets into the association.
- **The same destination rules as TCP.** Every destination is resolved and checked against the
  listener's rules (`bypass=`, and the protection of the proxy host), and the payload goes to an
  allowed address only. Refusals count in `ghost_listener_denied_total` and are dropped silently,
  as UDP has no way to say no.
- **No fragments.** Datagrams with a non-zero fragment number are dropped. Almost no client uses
  SOCKS5 fragmentation.

The association counts as one connection in the metrics, and its bytes as received and sent.
`limiter.*` does not apply to UDP.

### UDP through a chain

A chain is a series of TCP tunnels, and a datagram cannot travel in a TCP tunnel as it is. gost
solves this with an extension of SOCKS5 ("UDP over TCP"), and Ghost-Proxy speaks the same one, so
either side can be gost:

- The client side (a `udp://` listener, or a SOCKS5 listener with `udp=true`, run with `-F`)
  opens a tunnel through the whole chain and sends the last hop a SOCKS5 request with command
  `0xF3` instead of `CONNECT`.
- The last hop, a SOCKS5 listener with `udp=true`, answers and from then on reads framed datagrams
  from the stream: a two-byte length, a marker, the destination address, the payload. It sends
  each one out of a UDP socket of its own, under its own destination rules, and frames the
  replies back the same way.
- One `udp://` session or one UDP association is one tunnel.

That is why the last hop must be a SOCKS5 server with `udp=true`, and why the program refuses to
start when the chain ends in anything else. Earlier hops only carry a TCP stream, so they can be
any protocol and transport, and hop `bypass=` does not apply: the last hop must see the datagrams.

The price is in the name. UDP over TCP turns a lossy, unordered protocol into a reliable, ordered
one, so one lost packet holds up every datagram behind it until it is resent. DNS lookups and the
occasional request do fine; games, calls and other real-time traffic suffer, and are better
served by a SOCKS5 server they reach directly, or by running the `udp://` listener on the far
side.

### Why it often fails behind NAT

The reply to UDP ASSOCIATE names an address, and the client sends datagrams there. Ghost-Proxy
names the address it sees itself on. Behind Docker's port publishing, a Kubernetes Service or any
other NAT, that is an internal address the client cannot reach, and the random port is not
published anyway. UDP ASSOCIATE needs the proxy to be reachable directly at its own address, with
UDP open on any port: run it with host networking, or on a machine with a public address.

## udp:// forwards

`-L udp://:5353/1.1.1.1:53` is simpler. It listens on one UDP port and forwards every datagram to
the target. To send replies back to the right client, each client address gets a session of its
own: a separate socket to the target, so the target's replies arrive on that socket and go back to
that client. With `-F`, the session is a UDP tunnel through the chain instead of a socket.

A session ends when nothing has passed in either direction for `ttl` (60 seconds by default).
DNS needs a few seconds; a game or a VPN over UDP needs the default or more. Sessions count as
connections in the metrics. There are at most 4096 at once, and admission rules apply to each
datagram's sender.

With several targets (`/1.1.1.1:53,8.8.8.8:53`), each new session picks one by strategy. See
[failover](failover.md#forwards-with-several-targets) for what counts as a failure for UDP.

## SOCKS5 BIND

### The protocol

BIND was designed for FTP's active mode: a client asks the proxy to open a port, the proxy
answers with the port's address (the *first reply*), the client tells a server to connect there,
and when a connection arrives, the proxy sends a *second reply* with the connecting peer's address.
The same TCP connection then carries that peer's data. One BIND, one incoming connection.

### What Ghost-Proxy adds

Ghost-Proxy uses BIND for what gost uses it for: remote port forwarding. That needs a few things
the protocol does not say:

- **Off by default.** A listener accepts BIND only with `bind=true`. Without it, the command is
  answered with `0x02` (not allowed).
- **An IP address, not a name.** The client asks for a specific address and port, such as
  `0.0.0.0:2222` (every interface) or `127.0.0.1:2222` (loopback only). A name is refused with
  `0x01`, as is a port that cannot be opened.
- **One port, several waiters.** One BIND serves one connection. To serve a second visitor, the
  client has to send another BIND for the same port, and the port must still be open when it does.
  So BIND requests are grouped by user and requested address: requests from the same user for the
  same address share one listening port, and each incoming connection goes to one of the
  requests waiting on it. Another user asking for the same address and port gets an error
  (`0x01`), because the port is taken.
- **A grace period.** When the last waiting request goes away, the port stays open for 10 more
  seconds before it closes. A client that reconnects right away (after a network blip, say) finds
  its port still there, and no visitor gets "connection refused" in between.

A waiting request ends if the client's connection closes or the client sends anything before a
visitor arrives.

### What it means for security

The port that BIND opens has no password: anyone who can reach it is let through to whatever the
client connects it to. Ghost-Proxy cannot add one, since the visitor speaks the application's own
protocol (SSH, HTTP, …), not SOCKS5. So `bind=true` hands every user of that listener the ability
to publish ports on your server, limited only by what the operating system allows an
unprivileged process to bind. Enable it on a listener of its own, with users you trust, and keep
published ports on `127.0.0.1` where you can.

## rtcp:// remote forwarding

`-L rtcp://:2222/127.0.0.1:22 -F socks5://user:pass@server:1080` makes `server:2222` lead to port
22 on the machine running this command. It is BIND, used from the client side:

```
this machine                                      server (socks5, bind=true)
────────────                                      ──────────────────────────
4 waiters ── BIND 0.0.0.0:2222 ─────────────────▶ opens :2222 (shared), first reply
                                                  … a visitor connects to :2222 …
waiter    ◀───────────────────── second reply ─── hands the visitor to one waiter
waiter ──▶ connects to 127.0.0.1:22, relays
new waiter ── BIND 0.0.0.0:2222 ────────────────▶ (replaces the one that was used)
```

- **Four waiters.** Ghost-Proxy keeps four BIND requests waiting at all times, so up to four
  visitors can arrive at once without waiting for a new request. Each waiter that gets a visitor
  starts relaying, and a new waiter takes its place.
- **Reconnecting.** A waiter whose request fails (the server restarted, the network dropped)
  tries again after 1 second, then 2, 4, … up to 30 seconds between tries. A success resets the
  wait to one second. The log says `retrying in Ns`, and announces the port again when it is back.
- **The whole chain.** The port is opened on the *last* hop, through every hop before it, and
  `bypass=` on a hop does not shorten the chain for it. The last hop must be a SOCKS5 node with
  `bind=true`. Any transport may carry it, so `-F 'socks5+wss://…'` publishes a port over
  WebSocket and TLS.
- **One target.** Each visitor is connected to the target directly from this machine. The
  target is not checked against rules: it is whatever you wrote in the URL.

The port stays open as long as at least one waiter is connected, plus the 10-second grace period.
Stopping the client closes it within ten seconds.

## Further reading

- [Tutorial: publish a local web server through a remote proxy](../tutorials/remote-forwarding.md)
- [Forwarding how-to](../how-to/forwarding.md): UDP through SOCKS5 and through a chain, DNS
  forwarding, SSH to a machine behind NAT.
- [Security model](security-model.md#forwards-and-bind-ports)
