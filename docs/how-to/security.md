# How to secure a proxy

Recipes for exposing ghost-proxy to other machines without exposing more than you mean to.
Commands use the binary; with Docker Compose, put the same `-L` / `-F` values in `command:` and
run `docker compose up -d`. For the reasoning behind the defaults, see
[Security model](../explanation/security-model.md).

- [Expose the proxy safely](#expose-the-proxy-safely)
- [Encrypt the proxy with TLS](#encrypt-the-proxy-with-tls)
- [Renew a certificate](#renew-a-certificate)
- [Require client certificates (mutual TLS)](#require-client-certificates-mutual-tls)
- [Give each person their own password](#give-each-person-their-own-password)
- [Add, change or revoke a user](#add-change-or-revoke-a-user)
- [Allow only some client addresses](#allow-only-some-client-addresses)
- [Control which destinations clients reach](#control-which-destinations-clients-reach)
- [Let clients reach services on the proxy host](#let-clients-reach-services-on-the-proxy-host)
- [Limit bandwidth and connections](#limit-bandwidth-and-connections)
- [Keep passwords out of files and process lists](#keep-passwords-out-of-files-and-process-lists)
- [Keep password guessing in check behind a reverse proxy](#keep-password-guessing-in-check-behind-a-reverse-proxy)

---

## Expose the proxy safely

Authentication is always on: a proxy listener refuses to start without credentials. To let other
machines use the proxy:

1. Generate a long random password. Passwords must be 12–255 bytes.

   ```sh
   echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
   ```

2. Use an encrypted listener for anything that crosses an untrusted network: `https://`,
   `socks5+tls://`, `wss://` or `mwss://` ([next section](#encrypt-the-proxy-with-tls)). On plain
   `http://` and `socks5://` listeners the password and plain-HTTP traffic cross the network
   unencrypted.

3. Publish the port on all interfaces. In `docker-compose.yml`, remove the `127.0.0.1:` prefix:

   ```yaml
   ports:
     - "8443:8443"
   ```

4. Check that a request without credentials is refused:

   ```sh
   curl -s -o /dev/null -w '%{http_connect}\n' --proxy-cacert cert.pem \
     -x https://proxy.example.com:8443 https://example.com      # 407
   ```

5. If you can, allow only the client networks you trust, in the host or cloud firewall or with
   [`admission=`](#allow-only-some-client-addresses).

After five wrong passwords from one IPv4 address (or IPv6 /64), that client is ignored for 60
seconds. That keeps guessing slow, but it is no substitute for a strong password.

## Encrypt the proxy with TLS

An `https://` listener is an HTTP proxy that clients reach over TLS 1.3. The password and every
request are encrypted.

1. Get a certificate. A Let's Encrypt certificate for the server's DNS name works as is. Or make
   a self-signed one, listing every name and IP address clients will connect to in
   `subjectAltName`:

   ```sh
   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 825 \
     -subj /CN=proxy.example.com \
     -addext "subjectAltName=DNS:proxy.example.com,IP:203.0.113.7" \
     -addext "basicConstraints=critical,CA:FALSE" -addext "extendedKeyUsage=serverAuth" \
     -keyout key.pem -out cert.pem
   ```

   Keep `basicConstraints=critical,CA:FALSE`. Without it, `openssl` marks the certificate as a CA,
   and a ghost-proxy chain hop rejects it with
   `invalid peer certificate: Other(OtherError(CaUsedAsEndEntity))`. curl accepts such a
   certificate, so the problem only shows between two ghost-proxies.

2. Start the listener:

   ```sh
   GHOST_AUTH=alice:... ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'
   ```

   With Docker, mount the files and make them readable by user 65534, the user the image runs as:

   ```yaml
   command: ["-L", "https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem"]
   volumes:
     - ./tls:/tls:ro
   ports:
     - "8443:8443"
   ```

3. Connect. For a self-signed certificate, give the client the certificate as its CA:

   ```sh
   curl --proxy-cacert cert.pem -x "https://alice:...@proxy.example.com:8443" https://example.com
   ```

   From another ghost-proxy, use `caFile=` on the chain node (leave it out for a public CA):

   ```sh
   ghost-proxy -L 127.0.0.1:8080 -F 'https://alice:...@proxy.example.com:8443?caFile=cert.pem'
   ```

`socks5+tls://` is the same with SOCKS5 inside the TLS connection. Few applications speak it, so
use it between two ghost-proxies. To make TLS look like ordinary web traffic, use `wss://` or
`mwss://` instead: see [Transports](transports.md).

## Renew a certificate

Certificates and keys are read once, at startup. After replacing the files, restart the proxy:

```sh
systemctl restart ghost-proxy          # systemd
docker compose restart ghost-proxy     # Compose
```

With certbot, do both in a deploy hook. It copies the renewed files where the proxy user can read
them and restarts it:

```sh
# /etc/letsencrypt/renewal-hooks/deploy/ghost-proxy
#!/bin/sh
set -e
install -m 644 "$RENEWED_LINEAGE/fullchain.pem" /etc/ghost-proxy/cert.pem
install -m 640 -g ghost-proxy "$RENEWED_LINEAGE/privkey.pem" /etc/ghost-proxy/key.pem
systemctl restart ghost-proxy
```

Make the hook executable (`chmod 755`). A restart closes open tunnels, and clients reconnect. In
Kubernetes, see [Kubernetes](kubernetes.md).

## Require client certificates (mutual TLS)

With `caFile=` on a TLS listener, clients must present a certificate signed by that CA, as well as
the password. A stolen password alone is no longer enough.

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

3. Present it, from another ghost-proxy as a chain hop or from curl:

   ```sh
   ghost-proxy -L 127.0.0.1:8080 \
     -F 'https://alice:...@proxy.example.com:8443?caFile=cert.pem&certFile=client.pem&keyFile=client.key'
   curl --proxy-cacert cert.pem --proxy-cert client.pem --proxy-key client.key \
     -x https://alice:...@proxy.example.com:8443 https://example.com
   ```

A client without a certificate is refused during the TLS handshake. The server logs
`tls: peer sent no certificates`, and a ghost-proxy client logs
`received fatal alert: CertificateRequired`. `certFile=` and `keyFile=` on a chain node go
together.

To revoke one client, issue certificates from a new CA to everyone else and replace `ca.pem`.
There is no revocation list. Keep certificate lifetimes short if that matters to you.

## Give each person their own password

Put one `user password` pair per line in a file, the same format as gost's auth files, and pass
it with `authFile=`. The log then shows who made each connection.

1. Create the file:

   ```sh
   printf 'alice %s\nbob %s\n' "$(openssl rand -hex 16)" "$(openssl rand -hex 16)" > users
   chmod 600 users
   ```

   Lines starting with `#` are comments. Passwords may contain `#` but not spaces. Every password
   must be 12–255 bytes, and a user may appear only once.

2. Use it:

   ```sh
   ghost-proxy -L 'http://:8080?authFile=users'
   # 203.0.113.5:51000 alice -> http://0.0.0.0:8080 -> example.com:443
   ```

A listener with `authFile=` accepts **only** the users in that file (plus any `user:pass@` in the
same URL). `GHOST_AUTH` applies only to listeners that have no credentials of their own. To give
both kinds the same users, point each listener at the same file.

With Docker, mount the file read-only and readable by user 65534:

```yaml
command: ["-L", "http://:8080?authFile=/etc/ghost/users"]
volumes:
  - ./users:/etc/ghost/users:ro
```

## Store passwords as hashes

So that the users file, the `GHOST_AUTH` variable or a Kubernetes Secret no longer holds the
passwords themselves:

1. Hash each password. `-hash` reads it from a pipe, so that it is not echoed or kept in the shell
   history:

   ```sh
   read -rs p; printf %s "$p" | ghost-proxy -hash; unset p
   # $argon2id$v=19$m=19456,t=2,p=1$...
   ```

2. Put the hash where the password was: in the users file (`alice $argon2id$...`), in
   `GHOST_AUTH=alice:$argon2id$...` (quote it in a shell: it contains `$`), in a `-C` file's
   `password:`, or in the Helm chart's `auth.users[].password`.

3. Give the clients the password as before.

Plain and hashed users can be mixed in one file. The first login of a hashed user takes about
15 ms more; later ones cost the same as before. Hashing does not encrypt anything on the wire:
over a plain `http://` or `socks5://` listener the password is still readable, so
[use TLS](#encrypt-the-proxy-with-tls) as well. Details: [password hashes](../reference/parameters.md#password-hashes).

## Add, change or revoke a user

The file is read at startup only.

1. Edit the file: add a line, change a password, or delete the line.
2. Restart the proxy (`systemctl restart ghost-proxy`, `docker compose restart`).

Open tunnels are closed by the restart, so a revoked user loses access immediately. To rotate a
password without locking the person out, add a second user (`alice2`) first, switch the client
over, then remove the old one.

## Allow only some client addresses

`admission=` closes connections from other addresses before reading a byte. With `~` it is a
whitelist:

```sh
ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem&admission=~203.0.113.0/24,2001:db8::/32'
```

Without `~` it is a blacklist: `admission=198.51.100.7`. Rules are IP addresses and CIDR networks,
`private`, or a file path. See [Rules](../reference/rules.md). Refused connections are counted
in `ghost_listener_dropped_total` and not logged.

`admission=` works on proxy listeners and on `tcp://` and `udp://` forwards, which have no
password. It only helps when ghost-proxy sees the real client address. Behind a reverse proxy or
a load balancer that does not keep it, every client has the same address
([see below](#keep-password-guessing-in-check-behind-a-reverse-proxy)).

## Control which destinations clients reach

By default, clients of a proxy listener can reach everything except the proxy host itself: its
loopback addresses, link-local addresses and the cloud metadata services (`169.254.169.254`,
`fd00:ec2::254`, `100.100.100.200`). Change that with `bypass=` on the listener:

| Goal | Listener parameter |
|---|---|
| Also keep clients out of private networks | `bypass=private` |
| Block some sites | `bypass=.facebook.com,.tiktok.com` |
| Allow only some destinations | `bypass=~.corp.example.com,10.20.0.0/16` |
| Keep a long list in a file | `bypass=/etc/ghost/bypass.txt` (one rule per line, `#` comments) |

```sh
ghost-proxy -L 'http://:8080?bypass=private,.ads.example'
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:...@127.0.0.1:8080 http://192.168.1.1/   # 403
```

A refused destination gets `403 Forbidden` (HTTP) or reply `0x02` (SOCKS5), and the log shows
`<client>: 192.168.1.1:80: destination not allowed`.

When the proxy connects directly, names are checked against what they resolve to, and only the
allowed addresses are dialled. A public name that points at a private address is refused too, and
DNS rebinding cannot get around it. Through a `-F` chain, the last hop resolves the name, so only
the name or IP literal the client sent can be checked.

`bypass=` on a listener is a rule for clients. `bypass=` on a chain node is a routing rule:
see [Routing](routing.md).

## Let clients reach services on the proxy host

To let clients use a web interface or database on the proxy host itself, add `allowLocal=true` to
that listener:

```sh
ghost-proxy -L 'socks5://127.0.0.1:1080?allowLocal=true'
curl -x socks5h://alice:...@127.0.0.1:1080 http://127.0.0.1:3000/
```

Do this only on listeners whose clients you trust with the host's loopback services. The same
setting is needed on a middle hop of a chain that reaches the next hop through its own loopback.
That hop otherwise answers `failed (code 2)`.

## Limit bandwidth and connections

```sh
# the whole listener at most 50 MB/s down, 10 MB/s up; each connection at most 5 MB/s down;
# at most 200 connections at once
ghost-proxy -L 'http://:8080?limiter.out=50MB&limiter.in=10MB&limiter.conn.out=5MB&climiter=200'
```

- `in` is what clients send (uploads), `out` what they receive (downloads).
- Sizes are bytes per second in powers of 1024: `512KB`, `10MB`, `1GB`.
- Connections over `climiter` are closed at once, so clients can retry. They count in
  `ghost_listener_dropped_total`.
- On a port range, the limits are shared by all ports of the range.
- On `mws`/`mwss` and `h2`/`h2c` listeners, `climiter` counts TCP connections, not the streams
  inside them; on `quic` and `kcp`, QUIC connections and KCP sessions; on `sshd://`, SSH
  connections, not their channels.
- UDP (SOCKS5 UDP ASSOCIATE, UDP tunnels, `udp://`) is not rate limited.

Whatever the parameters, the process accepts at most 4096 connections, and at most 128 unfinished
handshakes per client address. See [Limits](../reference/limits.md).

## Keep passwords out of files and process lists

Command lines are readable by every user on the host via `ps`. A process's environment is
readable only by its owner and root. So prefer `GHOST_AUTH=user:password` over `user:pass@` in
`-L`. The value is split at the first `:`.

- **Compose:** the shipped `docker-compose.yml` reads `GHOST_AUTH` from `.env` next to it, which is
  in `.gitignore`:

  ```sh
  echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
  ```

- **Compose secrets:** to keep a user file out of the environment altogether, pass it as a secret.
  It appears at `/run/secrets/<name>` in the container:

  ```yaml
  services:
    ghost-proxy:
      image: ghcr.io/extimsu/ghost-proxy:0.2.1
      command: ["-L", "http://:8080?authFile=/run/secrets/ghost_users"]
      secrets: [ghost_users]
  secrets:
    ghost_users:
      file: ./users
  ```

  The container runs as user 65534, which must be able to read the file. On Linux, either
  `chmod 644 users` in a directory only you can enter, or `sudo chown 65534 users && chmod 400 users`.

- **systemd:** put `GHOST_AUTH=...` in a root-only `EnvironmentFile=`. See
  [Operations](operations.md#run-it-as-a-systemd-service).

- **Chain credentials** (`-F 'https://alice:pw@…'`) can only go in the URL, so they show in `ps`.
  On a shared host, mount `/proc` with `hidepid=invisible` so users cannot see each other's
  processes.

## Keep password guessing in check behind a reverse proxy

ghost-proxy keys its protections on the client IP address it sees. Behind nginx, Caddy, a CDN or
a Kubernetes ingress, that address is the reverse proxy's, for every client. Then:

- the brute-force lockout (5 failures in 60 s) locks out **every** client behind that reverse proxy
  when one of them guesses wrong five times;
- the limit of 128 unfinished handshakes per address is shared by all clients;
- `admission=` cannot tell clients apart, so it is useless there;
- the log shows the reverse proxy's address instead of the client's.

ghost-proxy does not read `X-Forwarded-For` or the PROXY protocol. When the listener is exposed to
password guessing, let ghost-proxy terminate TLS itself (`wss://`, `mwss://` or `https://` on the
public port) instead of putting it behind a reverse proxy. Put it behind one only when you need to
share port 443 with a website, and then restrict who can reach that path. A load balancer that
keeps the client address works (a TCP / layer-4 balancer, or Kubernetes `externalTrafficPolicy:
Local`).
