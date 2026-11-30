# Tutorial: share a proxy with other people

In this tutorial you will set up one proxy for two people, each with their own password. You will
cap everyone's bandwidth and connection count, keep them out of your private network, and use the
metrics to see who did what. Last, you will watch the brute-force lockout at work. It takes about
fifteen minutes.

**You need:** the `ghost-proxy` binary on your `PATH` (see the README's *Install* section),
`curl`, and two terminals. Make an empty folder and run every command in it.

## 1. Write the users file

Each line has a user name, a space and a password. Lines starting with `#` are comments:

```sh
printf '# name password\nalice alice-secret-2026\nbob bob-secret-20266\n' > users.txt
cat users.txt
```

```
# name password
alice alice-secret-2026
bob bob-secret-20266
```

This is the same format go-gost uses. Passwords must be at least 12 characters and cannot
contain spaces.

## 2. Start the proxy

In the first terminal:

```sh
ghost-proxy -L 'http://:8080?authFile=users.txt&bypass=private&limiter.conn.out=1MB&climiter=3' \
  -metrics 127.0.0.1:9100
```

```
listening http://0.0.0.0:8080
metrics http://127.0.0.1:9100/metrics
```

The listener takes four parameters:

| Parameter | Meaning |
|---|---|
| `authFile=users.txt` | the people who may use it |
| `bypass=private` | destinations they may not reach: the private networks (10/8, 172.16/12, 192.168/16, 100.64/10, fc00::/7) |
| `limiter.conn.out=1MB` | each connection receives at most 1 MiB per second |
| `climiter=3` | at most 3 connections at once on this listener |

`GHOST_AUTH` is not needed, because the users file provides the credentials. The metrics are
published on `127.0.0.1` only: they have no password, so keep them to yourself.

## 3. Use it as both people

In the second terminal:

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:alice-secret-2026@127.0.0.1:8080 https://example.com
curl -s -o /dev/null -w '%{http_code}\n' -x http://bob:bob-secret-20266@127.0.0.1:8080 https://example.com
```

```
200
200
```

The log says who opened each tunnel:

```
127.0.0.1:56911 alice -> http://0.0.0.0:8080 -> example.com:443
127.0.0.1:56912 bob -> http://0.0.0.0:8080 -> example.com:443
```

## 4. See the bandwidth limit

Download 5 MB as Alice:

```sh
curl -s -o /dev/null -w '%{size_download} bytes in %{time_total}s\n' \
  -x http://alice:alice-secret-2026@127.0.0.1:8080 'https://speed.cloudflare.com/__down?bytes=5000000'
```

```
5000000 bytes in 4.178532s
```

5 MB is 4.8 MiB. The first second's worth comes at full speed (the limiter allows a burst of one
second), and the remaining 3.8 MiB take 3.8 seconds. Without the limit, the same download takes
well under a second on a fast connection.

## 5. Try to reach a private address

```sh
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:alice-secret-2026@127.0.0.1:8080 http://192.168.1.1/
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:alice-secret-2026@127.0.0.1:8080 http://127.0.0.1:9100/metrics
```

```
403
403
```

```
127.0.0.1:56914: 192.168.1.1:80: destination not allowed
127.0.0.1:56915: 127.0.0.1:9100: destination not allowed
```

The first is refused by `bypass=private`, which keeps your router and home network out of reach.
The second is refused even without a rule: a proxy listener never lets its clients connect to
the proxy's own host (loopback, link-local and cloud metadata addresses), unless you start it
with `allowLocal=true`. Your metrics port stays private.

## 6. Hit the connection limit

Start three slow downloads in the background, then a fourth request:

```sh
for i in 1 2 3; do
  curl -s -o /dev/null --limit-rate 100k \
    -x http://alice:alice-secret-2026@127.0.0.1:8080 'https://speed.cloudflare.com/__down?bytes=3000000' &
done
sleep 2
curl -sS -o /dev/null -x http://bob:bob-secret-20266@127.0.0.1:8080 https://example.com
```

```
curl: (56) Proxy CONNECT aborted
```

Three connections are open, so the fourth was closed straight away, without an answer.
Depending on timing, curl may report this as `Recv failure: Connection reset by peer` instead. Stop the
background downloads:

```sh
kill %1 %2 %3
```

## 7. Guess a password

Try a wrong password five times:

```sh
for i in 1 2 3 4 5; do
  curl -s -o /dev/null -w '%{http_connect} ' -x http://alice:wrong-password-1@127.0.0.1:8080 https://example.com
done; echo
```

```
407 407 407 407 407
```

Now use the right one:

```sh
curl -sS -o /dev/null -w '%{http_code}\n' -x http://alice:alice-secret-2026@127.0.0.1:8080 https://example.com
```

```
curl: (56) Recv failure: Connection reset by peer
000
```

(or `Proxy CONNECT aborted`, as in step 6). After five wrong passwords, the proxy drops every connection from that address, the right
password included, so a guesser gets five tries a minute instead of thousands a second. Note
that everyone behind the same address is locked out together. Wait a minute and try again:

```sh
sleep 60
curl -s -o /dev/null -w '%{http_code}\n' -x http://alice:alice-secret-2026@127.0.0.1:8080 https://example.com
```

```
200
```

## 8. Read the metrics

```sh
curl -s 127.0.0.1:9100/metrics | grep -v '^#'
```

```
ghost_build_info{version="0.2.1"} 1
ghost_listener_connections_total{listener="http://0.0.0.0:8080"} 7
ghost_listener_connections_active{listener="http://0.0.0.0:8080"} 0
ghost_listener_handshake_errors_total{listener="http://0.0.0.0:8080"} 7
ghost_listener_dropped_total{listener="http://0.0.0.0:8080"} 2
ghost_listener_auth_failures_total{listener="http://0.0.0.0:8080"} 5
ghost_listener_denied_total{listener="http://0.0.0.0:8080"} 2
ghost_listener_received_bytes_total{listener="http://0.0.0.0:8080"} 3855
ghost_listener_sent_bytes_total{listener="http://0.0.0.0:8080"} 7466975
```

Everything you did in this tutorial is in there:

| Counter | Value | Where it came from |
|---|---|---|
| `connections_total` | 7 | tunnels opened: two in step 3, one in step 4, three in step 6, one after the lockout |
| `handshake_errors_total` | 7 | requests that failed before a tunnel: 2 refused destinations + 5 wrong passwords |
| `denied_total` | 2 | step 5 |
| `auth_failures_total` | 5 | step 7 |
| `dropped_total` | 2 | closed without an answer: the fourth connection in step 6, and the locked-out attempt in step 7 |
| `sent_bytes_total` | 7466975 | what clients received: mostly the 5 MB download and the slow ones |

Your byte counts will differ a little: they depend on the sites' answers and on how far the slow
downloads got.

Press Ctrl-C in the first terminal to stop the proxy.

## What you have learned

- `authFile=` gives every person their own password, and the log shows who used the proxy.
- `limiter.*` caps bandwidth, per connection or for the whole listener; `climiter=` caps
  concurrent connections.
- `bypass=` keeps clients away from destinations; the proxy host itself is protected by default.
- Wrong passwords lock an address out for a minute.
- The metrics count tunnels, failures, refusals and bytes per listener.

Next: the [security how-to](../how-to/security.md) for TLS, client certificates and rotating
passwords, the [operations how-to](../how-to/operations.md) for Prometheus alerts, and
[the security model](../explanation/security-model.md) for what these protections do and do not
cover.
