# Tutorial: publish a local web server through a remote proxy

In this tutorial you will make a web server that only listens on your own machine reachable
through a port on a "server", without opening any port on your machine. The connection is made
from the inside out, so it works behind NAT, a home router or a corporate firewall. You will watch
the tunnel reconnect when the server restarts, and then restrict who may use the published port.
It takes about fifteen minutes.

Everything runs on one machine so you can follow along anywhere. In real life the server would be
a VPS with a public address, and the other two pieces would run on your laptop.

```
visitor ──▶ server :9000 ═══ the laptop's connection, made from inside ═══▶ laptop ──▶ web :8000
```

**You need:** the `ghost-proxy` binary on your `PATH` (see the README's *Install* section),
`python3`, `curl`, and four terminals. Make an empty folder and run every command in it.

## 1. Start a local web server

In the first terminal:

```sh
mkdir site
echo 'hello from my laptop' > site/index.html
python3 -m http.server 8000 --bind 127.0.0.1 --directory site
```

The web server listens on `127.0.0.1` only. Nothing outside your machine can reach it.

## 2. Start the server's proxy

In the second terminal, start the proxy that plays the VPS. `bind=true` allows its SOCKS5 users
to open ports on it:

```sh
GHOST_AUTH=tunnel:tunnel-password-26 ghost-proxy -L 'socks5://:1080?bind=true'
```

```
listening socks5://0.0.0.0:1080
```

## 3. Open the tunnel from the laptop

In the third terminal:

```sh
ghost-proxy -L rtcp://:9000/127.0.0.1:8000 -F socks5://tunnel:tunnel-password-26@127.0.0.1:1080
```

```
listening rtcp://0.0.0.0:9000 (on 127.0.0.1:1080) -> 127.0.0.1:8000
```

Read the line from left to right: port 9000 on every address *of the server* (`0.0.0.0:9000`),
opened through the proxy at `127.0.0.1:1080`, leads to `127.0.0.1:8000` *on the laptop*. The
`r` in `rtcp` stands for *remote*: the listening port is on the far end of the chain.

The laptop's proxy needs no `GHOST_AUTH` of its own, because it does not run a proxy for anyone.
It is a client of the server.

On the server, the laptop's requests show up as four waiting BIND requests:

```
127.0.0.1:57210 tunnel -> socks5://0.0.0.0:1080 -> bind 0.0.0.0:9000
127.0.0.1:57212 tunnel -> socks5://0.0.0.0:1080 -> bind 0.0.0.0:9000
127.0.0.1:57213 tunnel -> socks5://0.0.0.0:1080 -> bind 0.0.0.0:9000
127.0.0.1:57211 tunnel -> socks5://0.0.0.0:1080 -> bind 0.0.0.0:9000
```

Each one is a connection from the laptop, waiting for a visitor. Four of them let a burst of
visitors in without waiting for a new connection each time.

## 4. Visit the site

In the fourth terminal, play the visitor and connect to the server's port:

```sh
curl -s http://127.0.0.1:9000/
```

```
hello from my laptop
```

The server logged the visitor and handed it to one of the waiting connections (the user name at
the end says whose tunnel it was):

```
127.0.0.1:57214 -> bind 0.0.0.0:9000 -> 127.0.0.1:57213 tunnel
127.0.0.1:57215 tunnel -> socks5://0.0.0.0:1080 -> bind 0.0.0.0:9000
```

The second line is the laptop replacing the waiter that was just used. The laptop logged where
the visitor went:

```
127.0.0.1:57214 -> rtcp://0.0.0.0:9000 -> 127.0.0.1:8000
```

## 5. Restart the server

Press Ctrl-C in the second terminal. The port goes away with the server:

```sh
curl -sS http://127.0.0.1:9000/
```

```
curl: (7) Failed to connect to 127.0.0.1 port 9000 after 0 ms: Couldn't connect to server
```

The laptop notices and starts retrying, waiting a little longer each time:

```
rtcp 0.0.0.0:9000: early eof; retrying in 1s
rtcp 0.0.0.0:9000: early eof; retrying in 1s
rtcp 0.0.0.0:9000: early eof; retrying in 1s
rtcp 0.0.0.0:9000: early eof; retrying in 1s
rtcp 0.0.0.0:9000: Connection refused (os error 61); retrying in 2s
rtcp 0.0.0.0:9000: Connection refused (os error 61); retrying in 2s
rtcp 0.0.0.0:9000: Connection refused (os error 61); retrying in 2s
rtcp 0.0.0.0:9000: Connection refused (os error 61); retrying in 2s
```

(On Linux the error number is 111.) Start the server again with the command from step 2. Within
a few seconds the laptop is back:

```
listening rtcp://0.0.0.0:9000 (on 127.0.0.1:1080) -> 127.0.0.1:8000
```

```sh
curl -s http://127.0.0.1:9000/
```

```
hello from my laptop
```

The waits double up to 30 seconds and go back to one second after a success, so a laptop can
stay connected for weeks across server restarts, Wi-Fi changes and sleep.

## 6. Keep the port private

The published port has no password: anyone who can reach the server's port 9000 reaches your web
server. For a public web site that is the point. For anything else, publish the port on the
server's loopback address only, and decide separately who may reach it.

Stop the laptop's proxy (Ctrl-C in the third terminal), wait ten seconds, and start it with an
address in front of the port:

```sh
ghost-proxy -L rtcp://127.0.0.1:9000/127.0.0.1:8000 -F socks5://tunnel:tunnel-password-26@127.0.0.1:1080
```

```
listening rtcp://127.0.0.1:9000 (on 127.0.0.1:1080) -> 127.0.0.1:8000
```

The wait matters: the server keeps a port open for ten seconds after the last waiting request
goes away, so that a client that reconnects at once finds its port where it left it.

Now the port only accepts connections from the server itself, which on a real VPS means: from
people logged in to it. To let a known network in as well, run a port forward *on the server*
with an admission rule. In the fourth terminal:

```sh
ghost-proxy -L 'tcp://:9001/127.0.0.1:9000?admission=~127.0.0.1'
```

```
listening tcp://0.0.0.0:9001
```

`admission=~127.0.0.1` means *only* this address may connect (the `~` turns the list into an
allow list). On a real server you would write your office network here, for example
`admission=~203.0.113.0/24`. Try it:

```sh
curl -s http://127.0.0.1:9001/
```

```
hello from my laptop
```

```
127.0.0.1:57234 -> tcp://0.0.0.0:9001 -> 127.0.0.1:9000
```

To see a refusal, stop the forward and start it with a network you are not in:

```sh
ghost-proxy -L 'tcp://:9001/127.0.0.1:9000?admission=~10.0.0.0/8'
curl -sS http://127.0.0.1:9001/
```

```
curl: (56) Recv failure: Connection reset by peer
```

The connection is closed before anything is read or logged, so a scanner learns nothing.

Stop everything with Ctrl-C.

## What you have learned

- `rtcp://[address]:port/target` asks the last hop of the chain to listen on `port`, and brings
  each connection back to `target` on your side.
- The last hop must be a SOCKS5 listener with `bind=true`, and the published port has no
  authentication of its own.
- The tunnel reconnects by itself, with a back-off of 1 to 30 seconds.
- Publishing on `127.0.0.1` and adding a `tcp://` forward with `admission=` gives you control
  over who reaches the port.

Next: [remote forwarding recipes](../how-to/forwarding.md) (SSH to a machine behind NAT, rtcp
over TLS) and [how UDP and BIND work](../explanation/udp-and-bind.md).
