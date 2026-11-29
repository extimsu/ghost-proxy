# How-to guides

Short recipes for common tasks. Each one assumes Ghost-Proxy runs from `docker-compose.yml`, so
"set the command" means editing the `command:` line there and running `docker compose up -d`.
Without Docker, pass the same flags to the binary: `ghost-proxy -L … -F …`.

- [Expose the proxy safely](#expose-the-proxy-safely)
- [Encrypt the proxy with TLS](#encrypt-the-proxy-with-tls)
- [Link two proxies over an encrypted hop](#link-two-proxies-over-an-encrypted-hop)
- [Run HTTP and SOCKS5 on a single port](#run-http-and-socks5-on-a-single-port)
- [Disguise the proxy as a website (WebSocket)](#disguise-the-proxy-as-a-website-websocket)
- [Chain through upstream proxies](#chain-through-upstream-proxies)
- [Forward a TCP port](#forward-a-tcp-port)
- [Forward a range of ports or a UDP port](#forward-a-range-of-ports-or-a-udp-port)
- [Expose a local service through a server (remote forwarding)](#expose-a-local-service-through-a-server-remote-forwarding)
- [Relay UDP through SOCKS5](#relay-udp-through-socks5)
- [Give each person their own password](#give-each-person-their-own-password)
- [Allow only some client addresses](#allow-only-some-client-addresses)
- [Control which destinations clients reach](#control-which-destinations-clients-reach)
- [Limit bandwidth and connections](#limit-bandwidth-and-connections)
- [Require client certificates (mutual TLS)](#require-client-certificates-mutual-tls)
- [Fail over between servers](#fail-over-between-servers)
- [Send some destinations around the chain](#send-some-destinations-around-the-chain)
- [Monitor with Prometheus](#monitor-with-prometheus)
- [Keep passwords out of docker-compose.yml](#keep-passwords-out-of-docker-composeyml)
- [Build and run without Docker](#build-and-run-without-docker)
- [Point applications at the proxy](#point-applications-at-the-proxy)

---

## Expose the proxy safely

By default the ports listen on `127.0.0.1` only. To let other machines use the proxy:

1. Use a strong random password (authentication is always on):

   ```sh
   echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
   ```

2. Publish the ports on all interfaces by removing the `127.0.0.1:` prefix:

   ```yaml
   ports:
     - "8080:8080"
     - "1080:1080"
   ```

3. Apply the change and check that a request without credentials is refused:

   ```sh
   docker compose up -d
   curl -s -o /dev/null -w '%{http_code}\n' -x http://<server-ip>:8080 http://example.com   # 407
   ```

4. Allow only the client IPs you trust in your host or cloud firewall.

> **Warning:** on `http://` and `socks5://` listeners, credentials and plain-HTTP traffic cross the
> network unencrypted. Across untrusted networks, use a TLS listener instead
> ([next section](#encrypt-the-proxy-with-tls)). See [Security model](explanation.md#security-model).

## Encrypt the proxy with TLS

An `https://` listener is an HTTP proxy that clients reach over TLS 1.3. The password and every
request are encrypted, so this is the listener to publish on the internet.

1. Get a certificate. A Let's Encrypt certificate for the server's DNS name works as is. Or make
   a self-signed one. Put the names clients will connect to in `subjectAltName`:

   ```sh
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 \
     -subj /CN=proxy.example.com \
     -addext "subjectAltName=DNS:proxy.example.com,IP:203.0.113.7" \
     -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=serverAuth" \
     -keyout key.pem -out cert.pem
   chmod 644 key.pem cert.pem   # the container runs as nobody (65534) and must read them
   ```

   The `CA:FALSE` part matters: a self-signed certificate that is marked as a CA (the `openssl`
   default) is rejected with `CaUsedAsEndEntity`.

2. Mount the files and add the listener:

   ```yaml
   command: ["-L", "https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem"]
   volumes:
     - ./tls:/tls:ro
   ports:
     - "8443:8443"
   ```

3. Use it. For a self-signed certificate, give the client the certificate as its CA:

   ```sh
   curl --proxy-cacert cert.pem -x "https://$GHOST_AUTH@proxy.example.com:8443" https://example.com
   ```

Chrome and Edge use an HTTPS proxy through a PAC file (`return "HTTPS proxy.example.com:8443";`).
`socks5+tls://` works the same way, but few clients speak SOCKS5 over TLS; use it between two
Ghost-Proxies (next section).

## Disguise the proxy as a website (WebSocket)

Networks that allow only web traffic, and CDNs, pass WebSocket. Run the server on 443 with
`mwss` (WebSocket over TLS, multiplexed):

```sh
# on the server
GHOST_AUTH=alice:... ghost-proxy -L 'mwss://:443?certFile=cert.pem&keyFile=key.pem&path=/api/stream'
# on your machine: local HTTP+SOCKS5 proxy on 8080, everything through the server
ghost-proxy -L 127.0.0.1:8080 -F 'socks5+mwss://alice:...@proxy.example.com:443?path=/api/stream'
```

Any other path gets `404 Not Found`, and the server talks only TLS on 443. With `mwss`, all your
connections share one TCP connection and one TLS handshake, so new tunnels open without a round
trip to set up TLS.

Behind nginx, terminate TLS in nginx and run a plain `ws://` listener on localhost:

```nginx
location /api/stream {
    proxy_pass http://127.0.0.1:8081;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_read_timeout 1h;
}
```

```sh
ghost-proxy -L 'ws://127.0.0.1:8081?path=/api/stream'
```

The client then uses `socks5+wss://…@proxy.example.com:443?path=/api/stream`. This works with
gost on either side too: `gost -L socks5+mwss://…` and `ghost-proxy -F socks5+mwss://…` talk to
each other, and the other way round.

## Link two proxies over an encrypted hop

Run a TLS listener on the remote server as above, then point a local proxy at it. Use `caFile=`
for a self-signed certificate. Leave it out for a certificate from a public CA:

```yaml
# on your machine: plain proxy on localhost, encrypted hop to the server
command: ["-L", "http://127.0.0.1:8080",
          "-F", "https://alice:<password>@proxy.example.com:8443?caFile=/tls/cert.pem"]
```

The local proxy checks the server's certificate and name before it sends the password. With the
wrong CA or name, the hop fails with `tls proxy.example.com:8443: invalid peer certificate`.

## Run HTTP and SOCKS5 on a single port

Leave out the scheme (or write `auto://`):

```yaml
command: ["-L", ":8080"]
```

Clients can then use either `http://user:pass@host:8080` or `socks5h://user:pass@host:8080`.

## Chain through upstream proxies

Add one `-F` per upstream proxy, in the order traffic should pass through them:

```yaml
command: ["-L", ":8080",
          "-F", "socks5://10.0.0.2:1080",
          "-F", "http://bob:pw@10.0.0.3:8080"]
```

Traffic then flows: client → Ghost-Proxy → `10.0.0.2` → `10.0.0.3` → destination. Only the
**last** proxy in the chain connects to the destination, and only the **first** one needs to be
reachable from Ghost-Proxy.

To check the chain, send a request and watch for errors in the logs:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com
docker compose logs --tail 5
```

A broken hop appears as an error, for example
`socks5 10.0.0.2:1080: connect 10.0.0.3:8080 failed (code 5)`. Chain hosts written as
`host.docker.internal` or a service name resolve from inside the container.

## Forward a TCP port

Use a `tcp://` listener with the destination after the `/`:

```yaml
command: ["-L", "tcp://:2222/192.168.1.10:22"]
ports:
  - "127.0.0.1:2222:2222"
```

`ssh -p 2222 user@127.0.0.1` now reaches `192.168.1.10:22`. Add `-F` flags to reach the
destination through upstream proxies, for example through a SOCKS5 jump host:

```yaml
command: ["-L", "tcp://:2222/192.168.1.10:22", "-F", "socks5://jump.example.com:1080"]
```

You can run several forwards from one container by repeating `-L`. All listeners share the same
`-F` chain. `tcp://` listeners have no authentication: anyone who reaches the port reaches the
destination, so keep them on `127.0.0.1` or behind a firewall.

To fail over between servers, list several targets: `tcp://:5432/db1:5432,db2:5432?strategy=fifo`.

## Forward a range of ports or a UDP port

```sh
# 8000…8009 to 9000…9009 on another host
ghost-proxy -L 'tcp://:8000-8009/10.0.0.5:9000-9009'
# a local DNS forwarder
ghost-proxy -L 'udp://127.0.0.1:5353/1.1.1.1:53'
dig @127.0.0.1 -p 5353 example.com
```

A range has at most 1024 ports. `udp://` cannot use a `-F` chain. Each client session ends after
`ttl=` (default `60s`) without traffic.

## Expose a local service through a server (remote forwarding)

To reach the SSH server of a machine behind NAT through a public VPS, run a SOCKS5 listener with
`bind=true` on the VPS:

```sh
# on the VPS
GHOST_AUTH=alice:... ghost-proxy -L 'socks5+tls://:1080?certFile=cert.pem&keyFile=key.pem&bind=true'
# on the machine behind NAT
ghost-proxy -L 'rtcp://:8022/127.0.0.1:22' -F 'socks5+tls://alice:...@vps.example.com:1080'
# anywhere
ssh -p 8022 user@vps.example.com
```

The machine behind NAT logs `listening rtcp://0.0.0.0:8022 (on vps.example.com:1080)`. If the
VPS restarts, it reconnects by itself. Port 8022 on the VPS has no password, so to keep it
private, bind it to `127.0.0.1:8022` and reach it with an SSH tunnel or a `tcp://` forward.

## Relay UDP through SOCKS5

Add `udp=true` to a SOCKS5 (or `auto`) listener so clients can use UDP ASSOCIATE, for example
for DNS, games or VoIP:

```sh
ghost-proxy -L 'socks5://:1080?udp=true'
```

Datagrams go straight from the proxy to their destination, so `udp=true` cannot be combined with
`-F`. The [destination policy](reference.md#destination-policy) applies as for TCP.

## Give each person their own password

Put one `user password` pair per line in a file (the same format as gost's auth files) and pass it
with `authFile=`. Everyone gets their own password, and the log shows who made each connection.

```sh
printf 'alice %s\nbob %s\n' "$(openssl rand -hex 16)" "$(openssl rand -hex 16)" > users
chmod 600 users
ghost-proxy -L 'http://:8080?authFile=users'
# 203.0.113.5:51000 alice -> http://0.0.0.0:8080 -> example.com:443
```

With Docker, mount the file read-only (`-v ./users:/etc/ghost/users:ro`) and use
`authFile=/etc/ghost/users`. To revoke a user, delete the line and restart the proxy.

## Allow only some client addresses

`admission=` closes connections from other addresses before reading a byte. With `~`, it is a
whitelist:

```sh
ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem&admission=~203.0.113.0/24,2001:db8::/32'
```

Without `~` it is a blacklist: `admission=198.51.100.7`. A firewall does the same job one layer
lower. `admission=` is for when you do not control the firewall, or want the rule next to the
proxy configuration.

## Control which destinations clients reach

By default, clients cannot reach the proxy host itself: its loopback services, link-local addresses
and the cloud metadata service (`169.254.169.254`). Everything else is allowed. To change that:

| Goal | Listener parameter |
|---|---|
| Also keep clients out of private networks | `bypass=private` |
| Block some sites | `bypass=.facebook.com,.tiktok.com` |
| Allow only some destinations | `bypass=~.corp.example.com,10.20.0.0/16` |
| Let clients reach services on the proxy host (e.g. a local web UI) | `allowLocal=true` |
| Keep a long list in a file | `bypass=/etc/ghost/bypass.txt` (one rule per line) |

```sh
ghost-proxy -L 'http://:8080?bypass=private,.ads.example' -L 'socks5://127.0.0.1:1080?allowLocal=true'
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:...@127.0.0.1:8080 http://192.168.1.1/   # 403
```

Names are checked against what they resolve to, so a public name pointing at a private address
is refused as well. See [Destination policy](reference.md#destination-policy).

## Limit bandwidth and connections

```sh
# the whole listener at most 50 MB/s down, 10 MB/s up; each connection at most 5 MB/s down;
# at most 200 connections at once
ghost-proxy -L 'http://:8080?limiter.out=50MB&limiter.in=10MB&limiter.conn.out=5MB&climiter=200'
```

`in` is what clients send (uploads), `out` what they receive (downloads). Units are powers of
1024 per second. Connections over `climiter` are closed at once, so clients can retry.

## Require client certificates (mutual TLS)

With `caFile=` on a TLS listener, clients must present a certificate signed by that CA, in
addition to the password. A stolen password alone is no longer enough.

1. Make a CA and a client certificate:

   ```sh
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
     -subj /CN=ghost-ca -keyout ca.key -out ca.pem
   openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -subj /CN=laptop \
     -keyout client.key -out client.csr
   openssl x509 -req -in client.csr -CA ca.pem -CAkey ca.key -days 825 \
     -extfile <(printf 'extendedKeyUsage=clientAuth') -out client.pem
   ```

2. Require it on the server:

   ```sh
   ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem&caFile=ca.pem'
   ```

3. Present it from a client: another Ghost-Proxy as a chain hop, or curl:

   ```sh
   ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@proxy.example.com:8443?certFile=client.pem&keyFile=client.key'
   curl --proxy-cert client.pem --proxy-key client.key -x https://alice:...@proxy.example.com:8443 https://example.com
   ```

## Fail over between servers

List several servers in one `-F` hop. With `strategy=fifo` the first one is used and the others
are standbys. With the default `round`, connections are spread over all of them.

```sh
ghost-proxy -L 127.0.0.1:8080 \
  -F 'socks5+tls://alice:...@vps1.example.com:443,vps2.example.com:443?strategy=fifo&failTimeout=1m'
```

If `vps1` stops answering, the connection that hit the failure is retried through `vps2`, and
`vps1` is left alone for a minute (`failTimeout`). Use `maxFails=3` to tolerate a few failures in
a row before taking a node out. All nodes of a hop share the credentials and TLS settings.

## Send some destinations around the chain

`bypass=` on a chain hop sends matching targets around that hop and every hop after it. This is
the split routing of gost:

```sh
# the LAN and the company network directly, everything else through the VPS
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=private,.corp.example.com'
# the other way round: only these sites through the VPS
ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@vps.example.com:8443?bypass=~.netflix.com,.bbc.co.uk'
```

Rules match the name the client asked for (or its IP literal), not what it resolves to.

## Monitor with Prometheus

```sh
ghost-proxy -L :8080 -F 'socks5://a:1080,b:1080' -metrics 127.0.0.1:9100
curl -s http://127.0.0.1:9100/metrics | grep -v '^#'
```

```yaml
# prometheus.yml
scrape_configs:
  - job_name: ghost-proxy
    static_configs: [{ targets: ["proxy-host:9100"] }]
```

Useful alerts: `ghost_chain_node_up == 0` (a server is down),
`rate(ghost_listener_auth_failures_total[5m]) > 1` (password guessing). The endpoint has no
password, so keep it on `127.0.0.1` or a private network. See [Metrics](reference.md#metrics).

## Keep passwords out of docker-compose.yml

The shipped `docker-compose.yml` already does this. It passes `GHOST_AUTH` from a `.env` file next to
it (which is in `.gitignore`) as an environment variable, and every proxy listener without
inline credentials uses it:

```sh
echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
```

Prefer `GHOST_AUTH` over `user:pass@` in `-L`. Command lines are readable by every user on the
host via `ps`. A process's environment is readable only by its owner and root. The value is
`user:password`, split at the first `:`.

## Build and run without Docker

You need a Rust toolchain (`rustup`, stable).

```sh
cargo test                 # optional: run the tests
cargo build --release
GHOST_AUTH="alice:$(openssl rand -hex 16)" ./target/release/ghost-proxy -L :8080
```

Stop it with Ctrl-C. To build only the Docker image: `docker build -t ghost-proxy .`

## Point applications at the proxy

**Command-line tools** (curl, git, pip, most others):

```sh
export http_proxy="http://$GHOST_AUTH@127.0.0.1:8080" https_proxy="http://$GHOST_AUTH@127.0.0.1:8080"
# or, for tools that support SOCKS:
export ALL_PROXY="socks5h://$GHOST_AUTH@127.0.0.1:1080"
```

**Firefox:** Settings → Network Settings → Manual proxy configuration. Set *SOCKS Host*
`127.0.0.1`, port `1080`, select *SOCKS v5*, and tick *Proxy DNS when using SOCKS v5*. Firefox does not support SOCKS5
passwords. Use the HTTP proxy fields instead; Firefox prompts for the credentials.

**macOS system-wide:**

```sh
networksetup -setsecurewebproxy Wi-Fi 127.0.0.1 8080 on alice '<password>'
networksetup -setwebproxy Wi-Fi 127.0.0.1 8080 on alice '<password>'
# undo:
networksetup -setsecurewebproxystate Wi-Fi off; networksetup -setwebproxystate Wi-Fi off
```

Replace `Wi-Fi` with your network service name (`networksetup -listallnetworkservices`).
