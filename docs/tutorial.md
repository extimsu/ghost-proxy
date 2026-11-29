# Tutorial: your first proxy

In this tutorial you will start Ghost-Proxy in Docker, send traffic through it over HTTP and SOCKS5,
protect it with a password, and shut it down. It takes about ten minutes.

**You need:** Docker with Compose v2 (`docker compose version` works), `curl`, and a terminal
open in the project folder.

## 1. Start the proxy

```sh
docker compose up -d --build
```

The first build compiles the Rust code and takes a minute or two. When it finishes you will see:

```
 Container rust-tunnel-ghost-proxy-1 Started
```

The container name starts with your folder name, so yours may differ.

## 2. Check that it is listening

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

## 3. Send a request through the HTTP proxy

```sh
curl -sI -x http://127.0.0.1:8080 https://example.com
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

## 4. Send a request through the SOCKS5 proxy

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x socks5h://127.0.0.1:1080 https://example.com
```

```
200
```

The `h` in `socks5h` tells curl to let the proxy look up the hostname instead of doing the DNS
lookup itself.

## 5. Add a password

Right now anyone who can reach the ports can use the proxy. Open `docker-compose.yml` and change
the `command` line to:

```yaml
    command: ["-L", "http://alice:s3cret@:8080", "-L", "socks5://alice:s3cret@:1080"]
```

Apply the change:

```sh
docker compose up -d
```

Try without the password:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://127.0.0.1:8080 http://example.com
```

```
407
```

`407 Proxy Authentication Required` means the proxy refused the request. Now try with the password:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:s3cret@127.0.0.1:8080 http://example.com
curl -s -o /dev/null -w '%{http_code}\n' -x socks5h://alice:s3cret@127.0.0.1:1080 https://example.com
```

```
200
200
```

## 6. Stop the proxy

```sh
docker compose down
```

## What you have learned

- Ghost-Proxy is configured entirely by its command line, which you set in `docker-compose.yml`.
- Each `-L` flag adds a listener, and `user:pass@` in front of the address turns on authentication.
- The logs show every connection and where it went.

Next, try the [how-to guides](how-to.md) to chain proxies or forward a port, or open the
[reference](reference.md) for every option.
