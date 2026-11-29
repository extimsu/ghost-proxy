# Tutorial: your first proxy

In this tutorial you will set a password, start Ghost-Proxy in Docker, send traffic through it
over HTTP and SOCKS5, and shut it down. It takes about ten minutes.

**You need:** Docker with Compose v2 (`docker compose version` works), `curl`, and a terminal
open in the project folder.

## 1. Set a password

Ghost-Proxy refuses to start a proxy without credentials. Compose reads them from a `.env` file
next to `docker-compose.yml` (it is in `.gitignore`):

```sh
echo "GHOST_AUTH=alice:$(openssl rand -hex 16)" > .env
. ./.env     # load GHOST_AUTH into this shell for the curl commands below
```

The format is `user:password`. The password must be at least 12 characters.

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
both ports on `127.0.0.1` only.

## 4. Send a request through the HTTP proxy

```sh
curl -sI -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com
```

```
HTTP/1.1 200 Connection established

HTTP/2 200
...
```

The first line comes from Ghost-Proxy: it opened a tunnel to `example.com:443`. The second is
the real response from example.com, sent through that tunnel.

Look at the logs again:

```sh
docker compose logs --tail 1
```

```
ghost-proxy-1  | 192.168.117.1:52090 -> http://0.0.0.0:8080 -> example.com:443
```

Each connection is logged as *client → listener → destination*.

## 5. Send a request through the SOCKS5 proxy

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x "socks5h://$GHOST_AUTH@127.0.0.1:1080" https://example.com
```

```
200
```

The `h` in `socks5h` tells curl to let the proxy look up the hostname instead of doing the DNS
lookup itself.

## 6. Check that the password is enforced

Try without the password:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://127.0.0.1:8080 http://example.com
```

```
407
```

`407 Proxy Authentication Required` means the proxy refused the request. After five wrong
passwords within a minute, the proxy drops every connection from that client IP until it has
stayed quiet for 60 seconds.

## 7. Stop the proxy

```sh
docker compose down
```

## What you have learned

- Ghost-Proxy is configured entirely by its command line, which you set in `docker-compose.yml`.
- Each `-L` flag adds a listener. Every proxy listener needs credentials, from `GHOST_AUTH` or
  `user:pass@` in front of the address.
- The logs show every connection and where it went.

Next, try the [how-to guides](how-to.md) to chain proxies or forward a port, or open the
[reference](reference.md) for every option.
