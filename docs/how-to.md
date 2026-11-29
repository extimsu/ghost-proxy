# How-to guides

Short recipes for common tasks. Each one assumes Ghost-Proxy runs from `docker-compose.yml`, so
"set the command" means editing the `command:` line there and running `docker compose up -d`.
Without Docker, pass the same flags to the binary: `ghost-proxy -L … -F …`.

- [Expose the proxy safely](#expose-the-proxy-safely)
- [Encrypt the proxy with TLS](#encrypt-the-proxy-with-tls)
- [Link two proxies over an encrypted hop](#link-two-proxies-over-an-encrypted-hop)
- [Run HTTP and SOCKS5 on a single port](#run-http-and-socks5-on-a-single-port)
- [Chain through upstream proxies](#chain-through-upstream-proxies)
- [Forward a TCP port](#forward-a-tcp-port)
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
