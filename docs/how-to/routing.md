# How to route traffic through other proxies

Recipes for chains (`-F`), failover and split routing. How a node is picked and blamed is
explained in [Failover](../explanation/failover.md); every parameter is listed in
[Parameters](../reference/parameters.md).

- [Link two proxies over an encrypted hop](#link-two-proxies-over-an-encrypted-hop)
- [Chain through several proxies](#chain-through-several-proxies)
- [Go through an SSH server](#go-through-an-ssh-server)
- [Fail over between servers](#fail-over-between-servers)
- [Spread load over several servers](#spread-load-over-several-servers)
- [Tune how quickly a failing server is taken out](#tune-how-quickly-a-failing-server-is-taken-out)
- [Send some destinations around the chain](#send-some-destinations-around-the-chain)
- [Send only some destinations through the chain](#send-only-some-destinations-through-the-chain)
- [Fail over between forward targets](#fail-over-between-forward-targets)
- [Check which way a connection went](#check-which-way-a-connection-went)

---

## Link two proxies over an encrypted hop

The usual setup: a TLS listener on a server, and a plain proxy on your machine that sends
everything to it.

1. On the server, run a TLS listener ([Security](security.md#encrypt-the-proxy-with-tls)):

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'
   ```

2. On your machine, run a local proxy with the server as its chain hop. Use `caFile=` for a
   self-signed certificate. Leave it out for a certificate from a public CA.

   ```sh
   GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
     -F 'https://alice:...@proxy.example.com:8443?caFile=cert.pem'
   ```

3. Point applications at `127.0.0.1:8080` (HTTP or SOCKS5: `-L` without a scheme serves both).

The local proxy checks the server's certificate and name before it sends the password. With the
wrong CA it fails with `tls proxy.example.com:8443: invalid peer certificate: UnknownIssuer` or
`BadSignature`. With the wrong name, it fails with `certificate not valid for name …`.

The local listener still needs credentials of its own. Bind it to `127.0.0.1` so only your
machine can use it.

## Chain through several proxies

Add one `-F` per proxy, in the order traffic should pass through them:

```sh
ghost-proxy -L :8080 \
  -F socks5://10.0.0.2:1080 \
  -F 'http://bob:...@10.0.0.3:8080'
```

Traffic flows client → ghost-proxy → `10.0.0.2` → `10.0.0.3` → destination. Only the **last**
proxy connects to the destination and resolves its name, and only the **first** one must be
reachable from ghost-proxy. Every hop can use any scheme and transport: `http`, `socks5`, `sshd`,
`+tls`, `+ws`, `+wss`, `+mws`, `+mwss`, `+h2`, `+h2c`, and `+quic` or `+kcp` in the first hop. A
`-F` node without a scheme speaks HTTP.

Check the chain with one request:

```sh
curl -s -o /dev/null -w '%{http_connect}\n' -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com
```

In Docker, hop addresses resolve inside the container: use `host.docker.internal` (Docker Desktop)
or a Compose service name, not `127.0.0.1`, for a proxy outside the container.

A broken hop shows in the log as an error naming the hop that reported it, for example
`socks5 10.0.0.2:1080: connect 10.0.0.3:8080 failed (code 5)`: `10.0.0.2` could not reach
`10.0.0.3`. The codes are SOCKS5 reply codes ([Protocols](../reference/protocols.md)). `code 2`
means the hop's own destination policy refused it. If the next hop runs on that hop's own
loopback, add `allowLocal=true` to that hop's listener.

## Go through an SSH server

Any SSH server that allows TCP forwarding can be a hop, with no proxy installed on it: OpenSSH
(`AllowTcpForwarding yes`, its default), gost's `sshd`, or a ghost-proxy `sshd://` listener. Each
tunnel is an SSH `direct-tcpip` channel, the same thing `ssh -W` uses.

1. Get the server's host key fingerprint, from a machine you trust or from the server itself:

   ```sh
   ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub    # on the server
   # 256 SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s root@bastion (ED25519)
   ```

   If you have logged in with `ssh` before, the key is in `~/.ssh/known_hosts` already, and this
   step and `hostKey=` can be skipped.

2. Run a local proxy with the server as its hop, logging in with your key:

   ```sh
   GHOST_AUTH=me:local-password ghost-proxy -L 127.0.0.1:8080 \
     -F 'sshd://me@bastion.example.com:22?privateKeyFile=~/.ssh/id_ed25519&hostKey=SHA256:uNiVztksCsDhcc0u9e8BujQXVUpKZIDTMczCvj3tD2s'
   ```

   For an encrypted key, add `passphrase=…`. For a password login, put it in the URL:
   `sshd://me:password@bastion.example.com:22`.

3. Check it: `curl -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com`.

All tunnels share one SSH connection, which is opened again when it breaks. Failover works as for
any hop: `sshd://me@a:22,b:22?strategy=fifo` (both with the same login and key check).

- A host key that does not match is logged as
  `sshd bastion.example.com:22: unknown host key SHA256:… (set hostKey=, hostKeyFile= or insecureSkipHostKeyVerify=true)`,
  and no tunnel is opened. Compare the fingerprint before you trust it.
- `sshd bastion.example.com:22: authentication failed`: the server refused the key and the
  password. Check the user name and that the public key is in the server's `authorized_keys`.
- `sshd bastion.example.com:22: example.com:443: AdministrativelyProhibited`: the server does not
  allow TCP forwarding for this user. `ConnectFailed`: it could not reach the destination.
- Destinations are resolved by the SSH server. An `sshd` hop may be anywhere in the chain; after
  another hop, it logs in once per tunnel.

## Fail over between servers

List several servers in one `-F` hop, separated by commas. With `strategy=fifo` the first one is
used and the others are standbys:

```sh
ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+tls://alice:...@vps1.example.com:443,vps2.example.com:443?strategy=fifo&failTimeout=1m'
```

If `vps1` stops answering, the connection that hit the failure is retried through `vps2`, and
`vps1` is left alone for a minute (`failTimeout`). After that it is tried again, and it is back
in use once a connection through it succeeds.

- All nodes of a hop share the scheme, credentials, TLS and WebSocket settings: they are one URL
  with several addresses.
- A connection is tried on at most three nodes of a hop.
- Retries are not logged. The client sees an error only when every attempt failed. Watch
  `ghost_chain_node_failures_total` and `ghost_chain_node_up` instead
  ([Operations](operations.md#monitor-with-prometheus)).
- A failure that is not the node's fault does not count against it: an unreachable destination,
  or a destination refused by policy, is not retried.

## Spread load over several servers

Leave out `strategy` (the default is `round`), or use `random`:

```sh
ghost-proxy -L 127.0.0.1:8080 -F 'socks5+tls://alice:...@vps1:443,vps2:443,vps3:443'
```

`round` takes the nodes in turn, `random` picks one at random. Both skip nodes that are resting
after a failure, and both retry a failed connection on another node. gost's names work as well:
`rr`, `rand`, `ha` (= `fifo`).

With `mws`/`mwss` nodes in the first hop, each node keeps one multiplexed session, so spreading
means spreading streams over a few long-lived connections.

## Tune how quickly a failing server is taken out

Two chain-node parameters decide it:

| Parameter | Default | Effect |
|---|---|---|
| `maxFails=N` | `1` | Failures in a row before the node rests |
| `failTimeout=D` | `30s` | How long it rests (`500ms`, `30s`, `2m`, `1h`; a bare number is seconds) |

- Flaky link, many short drops: `maxFails=3&failTimeout=10s`. A single failure does not move
  traffic away.
- A standby that should take over at once and keep the traffic for a while:
  `strategy=fifo&maxFails=1&failTimeout=5m`.

When every node of a hop is resting, ghost-proxy still tries them, so a recovered network is
picked up without waiting for the timeout.

## Send some destinations around the chain

`bypass=` on a chain hop sends matching targets around that hop **and every hop after it**. This
is gost's split routing:

```sh
# the LAN and the company network directly, everything else through the VPS
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=private,.corp.example.com'
```

The rules match the name the client asked for, or its IP literal, not what the name resolves to:
`private` catches `http://192.168.1.10/` but not a name that resolves to it. Add those names
explicitly (`.lan`, `.corp.example.com`). In a chain of several hops, `bypass=` on hop 2 means
"go through hop 1 only".

Bypassed connections are still subject to the listener's own `bypass=` rules and the
local-address protection. `bypass=` on a hop does not apply to SOCKS5 BIND, which always uses the
full chain.

## Send only some destinations through the chain

Start the rule list with `~` to turn it round: only matching targets use the chain.

```sh
# only these sites through the VPS, everything else directly
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=~.netflix.com,.bbc.co.uk'
```

For long lists, use a file: `bypass=~/etc/ghost/via-vps.txt`, one rule per line. Rule syntax is
in [Rules](../reference/rules.md).

## Fail over between forward targets

`tcp://` and `udp://` listeners take several targets, with the same `strategy`, `maxFails` and
`failTimeout` as chain hops:

```sh
# a database with a standby
ghost-proxy -L 'tcp://:5432/db1.internal:5432,db2.internal:5432?strategy=fifo'
# DNS spread over two resolvers
ghost-proxy -L 'udp://127.0.0.1:5353/1.1.1.1:53,8.8.8.8:53'
```

For `tcp://`, a target that refuses or times out is retried on the next one (up to three).
For `udp://`, the target is picked once per client session. UDP has no connection, so a target
that silently drops datagrams is not detected. Only errors when the session starts count as
failures.

A port range cannot be combined with a list of targets.

## Check which way a connection went

Each tunnel is logged once by the proxy that accepted it, with the target. To see the path, look
at the log of the next proxy:

```text
# local proxy: the connection was accepted
127.0.0.1:56694 alice -> auto://127.0.0.1:8080 -> example.com:443
# the VPS: it arrived through the chain
198.51.100.4:40112 alice -> socks5://0.0.0.0:443 -> example.com:443
```

A bypassed target shows up only in the local log. With `-metrics`, `ghost_chain_node_connections_total`
counts the tunnels set up through each node.
