# How-to guides

Short recipes for common tasks. Each one assumes Ghost-Proxy runs from `docker-compose.yml`, so
"set the command" means editing the `command:` line there and running `docker compose up -d`.
Without Docker, pass the same flags to the binary: `ghost-proxy -L … -F …`.

- [Expose the proxy safely](#expose-the-proxy-safely)
- [Run HTTP and SOCKS5 on a single port](#run-http-and-socks5-on-a-single-port)
- [Chain through upstream proxies](#chain-through-upstream-proxies)
- [Forward a TCP port](#forward-a-tcp-port)
- [Keep passwords out of docker-compose.yml](#keep-passwords-out-of-docker-composeyml)
- [Build and run without Docker](#build-and-run-without-docker)
- [Point applications at the proxy](#point-applications-at-the-proxy)

---

## Expose the proxy safely

By default the ports listen on `127.0.0.1` only. To let other machines use the proxy:

1. Turn on authentication on every listener:

   ```yaml
   command: ["-L", "http://alice:s3cret@:8080", "-L", "socks5://alice:s3cret@:1080"]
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

> **Warning:** proxy credentials and plain-HTTP traffic cross the network unencrypted. Use this
> only on networks you trust, or reach the proxy through an SSH tunnel or VPN. See
> [Security model](explanation.md#security-model).

## Run HTTP and SOCKS5 on a single port

Leave out the scheme (or write `auto://`):

```yaml
command: ["-L", ":8080"]
```

Clients can then use either `http://host:8080` or `socks5h://host:8080`. Authentication works the
same way: `-L alice:s3cret@:8080`.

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
curl -s -o /dev/null -w '%{http_code}\n' -x http://127.0.0.1:8080 https://example.com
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
`-F` chain.

## Keep passwords out of docker-compose.yml

Compose substitutes variables from your shell or from a `.env` file next to `docker-compose.yml`:

```sh
# .env  (add it to .gitignore)
GHOST_USER=alice
GHOST_PASS=s3cret
```

```yaml
command: ["-L", "http://${GHOST_USER}:${GHOST_PASS}@:8080"]
```

Credentials are not URL-decoded. Write special characters literally, and do not use `:` in the
username or `/` in the password. See [Node URL syntax](reference.md#node-url-syntax).

## Build and run without Docker

You need a Rust toolchain (`rustup`, stable).

```sh
cargo test                 # optional: run the tests
cargo build --release
./target/release/ghost-proxy -L :8080
```

Stop it with Ctrl-C. To build only the Docker image: `docker build -t ghost-proxy .`

## Point applications at the proxy

**Command-line tools** (curl, git, pip, most others):

```sh
export http_proxy=http://127.0.0.1:8080 https_proxy=http://127.0.0.1:8080
# or, for tools that support SOCKS:
export ALL_PROXY=socks5h://127.0.0.1:1080
```

**Firefox:** Settings → Network Settings → Manual proxy configuration. Set *SOCKS Host*
`127.0.0.1`, port `1080`, select *SOCKS v5*, and tick *Proxy DNS when using SOCKS v5*.

**macOS system-wide:**

```sh
networksetup -setsecurewebproxy Wi-Fi 127.0.0.1 8080
networksetup -setwebproxy Wi-Fi 127.0.0.1 8080
# undo:
networksetup -setsecurewebproxystate Wi-Fi off; networksetup -setwebproxystate Wi-Fi off
```

Replace `Wi-Fi` with your network service name (`networksetup -listallnetworkservices`).
