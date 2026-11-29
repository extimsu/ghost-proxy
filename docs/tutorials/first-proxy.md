# Tutorial: your first proxy

In this tutorial you will set a password, start Ghost-Proxy in Docker, send traffic through it
over HTTP and SOCKS5, look at its counters, and shut it down. It takes about ten minutes.

**You need:** Docker with Compose v2 (`docker compose version` works), `curl`, `openssl`, and a
terminal open in the project folder (a clone of the repository).

## 1. Set a password

Ghost-Proxy refuses to start a proxy without credentials. Compose reads them from a `.env` file
next to `docker-compose.yml` (the file is in `.gitignore`, so it is never committed):

```sh
echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
. ./.env     # load GHOST_AUTH into this shell for the curl commands below
```

The format is `user:password`. The password must be at least 12 characters; `openssl rand -hex 16`
gives you 32.

## 2. Start the proxy

```sh
docker compose up -d --build
```

The first build compiles the Rust code and takes a minute or two. When it finishes you will see:

```
 Container rust-tunnel-ghost-proxy-1 Started
```

The container name starts with your folder name, so yours may differ.

## 3. Check that it is listening

```sh
docker compose logs
```

```
ghost-proxy-1  | listening http://0.0.0.0:8080
ghost-proxy-1  | listening socks5://0.0.0.0:1080
```

The proxy runs two listeners: an HTTP proxy on port 8080 and a SOCKS5 proxy on port 1080.
`0.0.0.0` is the address inside the container. On your machine, `docker-compose.yml` publishes
both ports on `127.0.0.1` only, so nobody else on your network can reach them.

## 4. Send a request through the HTTP proxy

```sh
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com
```

```
HTTP/1.1 200 Connection established

HTTP/2 200
date: Sun, 29 Nov 2026 18:04:28 GMT
...
```

The first line comes from Ghost-Proxy: it opened a tunnel to `example.com:443`. The second is
the real response from example.com, sent through that tunnel.

Look at the logs again:

```sh
docker compose logs --tail 1
```

```
ghost-proxy-1  | 192.168.148.1:34718 alice -> http://0.0.0.0:8080 -> example.com:443
```

Each tunnel is logged as *client address, user → listener → destination*. The address is
Docker's gateway, because your request came in through Docker's port forwarding.

## 5. Send a request through the SOCKS5 proxy

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x "socks5h://$GHOST_AUTH@127.0.0.1:1080" https://example.com
```

```
200
```

The `h` in `socks5h` tells curl to let the proxy look up the hostname instead of doing the DNS
lookup itself. The log now has a line for the SOCKS5 listener:

```
ghost-proxy-1  | 192.168.148.1:48400 alice -> socks5://0.0.0.0:1080 -> example.com:443
```

## 6. Check that the password is enforced

Try without the password:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://127.0.0.1:8080 http://example.com
```

```
407
```

`407 Proxy Authentication Required` means the proxy refused the request. The log says why:

```
ghost-proxy-1  | 192.168.148.1:34724: http: proxy authentication required
```

A missing password is what every browser sends first, so it does not count against you. A *wrong*
password does: after five of them, Ghost-Proxy drops every connection from that address until a
minute has passed since the last wrong one.

## 7. Look at the counters

Ghost-Proxy can publish Prometheus metrics. Open `docker-compose.yml` and change two things:
add `-metrics :9100` to the command, and publish port 9100 on `127.0.0.1`:

```yaml
    command: ["-L", "http://:8080", "-L", "socks5://:1080", "-metrics", ":9100"]
    ports:
      - "127.0.0.1:8080:8080"
      - "127.0.0.1:1080:1080"
      - "127.0.0.1:9100:9100"
```

Apply the change, send one request, and read the counters:

```sh
docker compose up -d
docker compose logs --tail 1
curl -s -o /dev/null -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com
curl -s 127.0.0.1:9100/metrics | grep -E '^ghost_listener_(connections_total|sent_bytes_total)'
```

```
ghost-proxy-1  | metrics http://0.0.0.0:9100/metrics
ghost_listener_connections_total{listener="http://0.0.0.0:8080"} 1
ghost_listener_connections_total{listener="socks5://0.0.0.0:1080"} 0
ghost_listener_sent_bytes_total{listener="http://0.0.0.0:8080"} 4881
ghost_listener_sent_bytes_total{listener="socks5://0.0.0.0:1080"} 0
```

The container was recreated, so the counters started from zero: one tunnel, and the 4881 bytes
that example.com sent back through it.

## 8. Stop the proxy

```sh
docker compose down
```

## What you have learned

- Ghost-Proxy is configured entirely by its command line, which you set in `docker-compose.yml`.
- Each `-L` flag adds a listener. Every proxy listener needs credentials, from `GHOST_AUTH`,
  `user:pass@` in front of the address, or a users file.
- The logs show every tunnel: who opened it and where it went. The metrics count them.

Next, [build an encrypted chain with failover](encrypted-chain.md), or
[share a proxy with several people](share-a-proxy.md). The [how-to guides](../how-to/README.md)
cover specific tasks, and the [reference](../reference/README.md) lists every option.
