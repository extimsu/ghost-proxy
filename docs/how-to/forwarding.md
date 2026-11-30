# How to forward ports

Recipes for fixed port forwarding (`tcp://`, `udp://`), remote forwarding (`rtcp://`), UDP
through SOCKS5 and through a chain, and SSH port forwarding (`sshd://`). How UDP relaying and BIND work is explained in
[UDP and BIND](../explanation/udp-and-bind.md).

- [Forward a TCP port](#forward-a-tcp-port)
- [Forward a TCP port through a jump host](#forward-a-tcp-port-through-a-jump-host)
- [Forward a range of ports](#forward-a-range-of-ports)
- [Forward a UDP port (a DNS forwarder)](#forward-a-udp-port-a-dns-forwarder)
- [Forward UDP through a chain](#forward-udp-through-a-chain)
- [Relay UDP through SOCKS5](#relay-udp-through-socks5)
- [Let SSH clients forward ports (an sshd listener)](#let-ssh-clients-forward-ports-an-sshd-listener)
- [Expose SSH behind NAT through a server (remote forwarding)](#expose-ssh-behind-nat-through-a-server-remote-forwarding)
- [Expose a local web server through a server](#expose-a-local-web-server-through-a-server)
- [Run remote forwarding over TLS or WebSocket](#run-remote-forwarding-over-tls-or-websocket)
- [Keep a remotely forwarded port private](#keep-a-remotely-forwarded-port-private)

---

## Forward a TCP port

Use a `tcp://` listener with the destination after the `/`:

```sh
ghost-proxy -L 'tcp://127.0.0.1:2222/192.168.1.10:22'
ssh -p 2222 user@127.0.0.1          # reaches 192.168.1.10:22
```

With Docker Compose:

```yaml
command: ["-L", "tcp://:2222/192.168.1.10:22"]
ports:
  - "127.0.0.1:2222:2222"
```

Repeat `-L` to run several forwards in one process. `tcp://` listeners have **no
authentication**. Anyone who reaches the port reaches the destination, so keep them on
`127.0.0.1`, behind a firewall, or restricted with `admission=~…`. They also have no destination
policy, because you chose the target. `admission=`, `limiter.*` and `climiter=` work on them.

Each connection is logged as `127.0.0.1:56829 -> tcp://127.0.0.1:2222 -> 192.168.1.10:22`.

## Forward a TCP port through a jump host

Add `-F` flags to reach the destination through other proxies. All listeners of a process share
the same chain:

```sh
ghost-proxy -L 'tcp://127.0.0.1:2222/192.168.1.10:22' -F 'socks5+tls://alice:...@jump.example.com:443'
```

The jump host connects to `192.168.1.10:22`, so the name or address must make sense from there.
For a forward with failover between several targets, see
[Routing](routing.md#fail-over-between-forward-targets).

## Forward a range of ports

Write the ports as `lo-hi`, at most 1024 of them:

```sh
# 8000…8009 to 9000…9009 on another host, port by port
ghost-proxy -L 'tcp://:8000-8009/10.0.0.5:9000-9009'
# 8000…8009 all to one port
ghost-proxy -L 'tcp://:8000-8009/10.0.0.5:9000'
```

- The two ranges must be the same size.
- A target range needs a listen range.
- A range cannot be combined with a list of targets.
- `udp://` takes ranges too.

The process starts one listener per port and logs `listening tcp://0.0.0.0:8000` for each. Limits
(`climiter`, `limiter.*`) are shared by the whole range. Metrics are per port.

## Forward a UDP port (a DNS forwarder)

```sh
ghost-proxy -L 'udp://127.0.0.1:5353/1.1.1.1:53'
dig @127.0.0.1 -p 5353 example.com
```

Each client address gets its own session and upstream socket. A session ends after `ttl=` without
traffic (default `60s`): set `ttl=10s` for DNS, `ttl=5m` for games or VoIP. Several targets are
allowed: `udp://:5353/1.1.1.1:53,8.8.8.8:53` spreads sessions over both.

Without `-F`, `udp://` relays directly. To send UDP through a server, see the next recipe. Like
`tcp://`, it has no password, so restrict it with `admission=`.

In Docker, publish the port as UDP: `"127.0.0.1:5353:5353/udp"`.

## Forward UDP through a chain

To reach a UDP service from the far side of a chain, for example a DNS server inside a private
network, end the chain with a SOCKS5 server that has `udp=true`:

1. On the server:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'socks5+tls://:1443?certFile=cert.pem&keyFile=key.pem&udp=true'
   ```

2. On your machine:

   ```sh
   ghost-proxy -L 'udp://127.0.0.1:5353/10.0.0.53:53' \
     -F 'socks5+tls://alice:...@vps.example.com:1443?caFile=cert.pem'
   dig @127.0.0.1 -p 5353 internal.example
   ```

Each client session opens one tunnel through the chain (gost's UDP over TCP: datagrams framed on
the TCP stream), and the server sends the datagrams on from a UDP socket of its own. The server
logs `… -> socks5+tls://0.0.0.0:1443 -> udp tunnel`. Only the server needs UDP: the tunnel is TCP
all the way, over any transport, so it passes where only TCP does.

- The chain's last hop must be `socks5` (any transport), or the process refuses to start
  (`UDP goes through a -F chain only if its last hop is socks5:// (with udp=true on that server)`).
  Earlier hops may be anything. Hop `bypass=` does not apply.
- The server needs `udp=true`, or every session fails with `socks5 …: udp tunnel 0.0.0.0:0 failed
  (code 2)` in the client's log.
- The server can be gost (`socks5` with `udp=true`).
- Every datagram rides on TCP, so one lost packet delays the ones after it. That suits DNS and
  occasional requests better than games or calls. See
  [UDP and BIND](../explanation/udp-and-bind.md#udp-through-a-chain).

## Relay UDP through SOCKS5

Add `udp=true` to a SOCKS5 or `auto` listener, so SOCKS5 clients can use UDP ASSOCIATE (DNS,
QUIC, games, VoIP):

1. Start the listener:

   ```sh
   ghost-proxy -L 'socks5://:1080?udp=true'
   ```

   With `-F`, the datagrams go through the chain instead of out of this host, as in the previous
   recipe; the chain's last hop must be `socks5` with `udp=true`.

2. Open the relay ports in the firewall. For every association, the proxy opens a UDP port with a
   random number, on the address the client's TCP connection arrived at. The client sends its
   datagrams there. Allow inbound UDP on the ephemeral range (on Linux
   `cat /proc/sys/net/ipv4/ip_local_port_range`) from your clients. In Docker, use
   `network_mode: host`: the random ports cannot be published one by one.

3. Point a SOCKS5 client with UDP support at it, for example `tun2socks` or `sing-box`. To check
   the relay without one, this Python script asks `1.1.1.1` for `example.com` through it:

   ```python
   # socks5-dns.py HOST PORT USER PASSWORD
   import socket, struct, sys
   host, port, user, pw = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
   t = socket.create_connection((host, port), timeout=5)
   t.sendall(b"\x05\x01\x02")
   assert t.recv(2) == b"\x05\x02", "no username/password auth"
   t.sendall(b"\x01" + bytes([len(user)]) + user.encode() + bytes([len(pw)]) + pw.encode())
   assert t.recv(2) == b"\x01\x00", "login failed"
   t.sendall(b"\x05\x03\x00\x01\x00\x00\x00\x00\x00\x00")  # UDP ASSOCIATE
   r = t.recv(10)
   assert r[1] == 0, f"UDP ASSOCIATE refused, reply code {r[1]}"
   relay = (socket.inet_ntoa(r[4:8]), struct.unpack(">H", r[8:10])[0])
   q = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01"
   u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
   u.settimeout(5)
   u.sendto(b"\x00\x00\x00\x01" + socket.inet_aton("1.1.1.1") + struct.pack(">H", 53) + q, relay)
   d = u.recv(65536)[10:]
   print(f"relay {relay[0]}:{relay[1]}: {struct.unpack('>H', d[6:8])[0]} answer(s)")
   ```

   ```sh
   python3 socks5-dns.py proxy.example.com 1080 alice '...'
   # relay 203.0.113.7:35939: 2 answer(s)
   ```

The log shows `203.0.113.5:47758 alice -> socks5://0.0.0.0:1080 -> udp 0.0.0.0:0`. The last part
is the address the client said it would send from.

- Only the client's IP address may send to the relay port, and replies are passed back only from
  addresses the client has sent to.
- The listener's destination policy (`bypass=`, local addresses) applies to every datagram.
- The association ends when the client closes its TCP connection.
- Fragmented datagrams (`FRAG` ≠ 0) are dropped, and `limiter.*` does not apply to UDP.

Without `udp=true`, clients get reply `0x02` and the log says
`socks5: UDP is not enabled (udp=true)`.

## Let SSH clients forward ports (an sshd listener)

An `sshd://` listener is an SSH server that does nothing but port forwarding, as gost's `sshd`. SSH
clients use it with `ssh -L`, `ssh -D`, `ssh -W` or `ProxyJump`, with no extra software: each
forwarded connection is a proxy connection, with the listener's users, destination rules, limits
and lockout.

1. Make a host key once:

   ```sh
   ssh-keygen -t ed25519 -N '' -f /etc/ghost/ssh_host_ed25519_key
   ```

2. Start the listener. Users log in with passwords from `GHOST_AUTH`, `user:pass@` or `authFile=`,
   or with keys from `authorizedKeys=`:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'sshd://:2222?privateKeyFile=/etc/ghost/ssh_host_ed25519_key'
   # or keys only:
   ghost-proxy -L 'sshd://:2222?privateKeyFile=/etc/ghost/ssh_host_ed25519_key&authorizedKeys=/etc/ghost/authorized_keys'
   ```

3. From a client:

   ```sh
   ssh -N -p 2222 -L 5432:db.internal:5432 alice@proxy.example.com   # a fixed forward
   ssh -N -p 2222 -D 1080 alice@proxy.example.com                     # a SOCKS proxy on port 1080
   ssh -J alice@proxy.example.com:2222 me@10.0.0.5                     # a jump host
   ```

   Each forwarded connection logs `<client> alice -> sshd://0.0.0.0:2222 -> db.internal:5432`.

- Shells, commands and remote forwarding (`ssh -R`) are refused, so use `-N` with `-L` and `-D`.
- Destinations on the server itself (loopback, link-local) are refused unless `allowLocal=true`;
  `bypass=` limits them further. A refused or unreachable destination shows in
  OpenSSH as `open failed: connect failed`.
- A client must log in within 30 s. Wrong passwords count toward the lockout of 5 per minute.
- With `-F`, forwarded connections go through the chain, like those of any proxy listener.
- `sshd://` takes no TLS or other transport: SSH encrypts by itself.

## Expose SSH behind NAT through a server (remote forwarding)

To reach the SSH server of a machine behind NAT through a public server:

1. On the server, run a SOCKS5 listener with `bind=true`, which lets authenticated clients open
   ports on it:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'socks5+tls://:1080?certFile=cert.pem&keyFile=key.pem&bind=true'
   ```

2. On the machine behind NAT, run an `rtcp://` listener. The address is the port to open **on the
   server**, the target is where connections go **on this side**:

   ```sh
   ghost-proxy -L 'rtcp://:8022/127.0.0.1:22' -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
   ```

   It logs `listening rtcp://0.0.0.0:8022 (on vps.example.com:1080) -> 127.0.0.1:22`.

3. Connect from anywhere:

   ```sh
   ssh -p 8022 user@vps.example.com
   ```

The `rtcp://` side keeps four connections waiting on the server, so several SSH sessions can open
at once. If the server restarts or the network drops, it reconnects by itself. It logs
`rtcp 0.0.0.0:8022: …; retrying in 2s`, and the wait doubles up to 30 s.

- The chain's last hop must be `socks5://` (any transport). The server needs `bind=true`, or the
  client logs `socks5 vps.example.com:1080: bind 0.0.0.0:8022 failed (code 2)` and keeps
  retrying.
- The host part of the `rtcp://` address must be an IP address (`0.0.0.0`, `127.0.0.1`), not a
  name. It is the address the server binds.
- The port is opened only while the `rtcp://` side is connected, and it stays reserved for 10
  seconds after the last connection goes, so a quick reconnect gets it back. A second user cannot
  take the same port in that time.

## Expose a local web server through a server

The same, with a web server as the target:

```sh
# on the laptop: the dev server on 3000, published as port 8080 of the server
ghost-proxy -L 'rtcp://:8080/127.0.0.1:3000' -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
curl http://vps.example.com:8080/
```

To put it behind HTTPS, bind it to the server's loopback (`rtcp://127.0.0.1:8080/…`) and let a web
server on the server proxy to `127.0.0.1:8080`.

## Run remote forwarding over TLS or WebSocket

Any transport works between the two sides, as long as the last hop speaks SOCKS5. Where only
HTTPS gets out, use `mwss` on port 443:

```sh
# server
ghost-proxy -L 'socks5+mwss://:443?certFile=cert.pem&keyFile=key.pem&bind=true&path=/api'
# machine behind the firewall
ghost-proxy -L 'rtcp://:8022/127.0.0.1:22' -F 'socks5+mwss://alice:...@vps.example.com:443?path=/api'
```

With `mwss`, the waiting connections are streams of one multiplexed session, so the client keeps
one TCP connection open instead of four.

## Keep a remotely forwarded port private

The port opened on the server has no password. To keep it private, bind it to the server's
loopback, and reach it through something that does check who you are:

```sh
# machine behind NAT: open 127.0.0.1:8022 on the server only
ghost-proxy -L 'rtcp://127.0.0.1:8022/127.0.0.1:22' -F 'socks5+tls://alice:...@vps.example.com:1080?caFile=cert.pem'
# your laptop: an SSH jump through the server's own SSH
ssh -J user@vps.example.com -p 8022 user@127.0.0.1
```

`-J` logs in to the server's SSH first and connects to `127.0.0.1:8022` from there, so only people
with an account on the server reach the forwarded port.
