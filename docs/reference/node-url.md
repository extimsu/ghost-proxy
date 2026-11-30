# Node URL

Every `-L` (listener) and `-F` (chain node) value is a node URL. It looks like a URL but is not
parsed as one: nothing is percent-decoded, and the parts are found by the rules below.

## Grammar

```ebnf
node        = [ scheme "://" ] [ credentials "@" ] addresses [ "/" targets ] [ "?" params ] ;

scheme      = base [ "+" transport ] | "https" | "ws" | "wss" | "mws" | "mwss"
            | "h2" | "h2c" | "quic" | "kcp" ;
base        = "auto" | "http" | "socks5" | "socks" | "tcp" | "udp" | "rtcp" | "sshd" ;
transport   = "tls" | "ws" | "wss" | "mws" | "mwss" | "h2" | "h2c" | "quic" | "kcp" ;

credentials = user [ ":" password ] ;
user        = { any byte except ":" } ;          (* 0-255 bytes *)
password    = { any byte } ;                      (* 0-255 bytes, may contain ":" and "@" *)

addresses   = address { "," address } ;          (* several: -F only *)
address     = [ host ] ":" ( port | port "-" port ) ;
host        = hostname | ipv4 | "[" ipv6 "]" ;   (* empty: 0.0.0.0 *)
port        = digit { digit } ;                   (* 0-65535 *)

targets     = target { "," target } ;
target      = host ":" ( port | port "-" port ) ;

params      = param { "&" param } ;
param       = key "=" value ;                     (* value: any bytes except "&" *)
```

How a value is split, in this order:

1. **Scheme.** Everything before the first `://`, compared case-insensitively. Without `://` the
   scheme is `auto` (on `-F`: `http`). `https` means `http+tls`. A bare `ws`, `wss`, `mws`, `mwss`,
   `h2`, `h2c`, `quic` or `kcp` means `auto` over that transport (on `-F`: `http`). `socks` means `socks5`. Otherwise
   the scheme is split at the first `+` into base and transport.
2. **Credentials.** If the rest contains `@`, everything before the **last** `@` is the
   credentials. They are split at the **first** `:` into user and password. Without a `:`, the
   password is empty.
3. **Parameters.** In what follows the `@`, everything after the first `?` is the parameter list,
   split at `&`; each parameter is split at its first `=`.
4. **Targets.** In what is left, everything after the first `/` is the target list.
5. **Addresses.** The remainder is split at `,`. Each address is split at its last `:` into host
   and port; brackets around an IPv6 host are kept in the address and removed when it is used.

Consequences:

- A password may contain `:`, `@`, `/` and `?`. A user may not contain `:`.
- A parameter value may contain `=` and `:` but not `&`, and not `@` (an `@` anywhere moves the
  credentials boundary). Use a file (`authFile=`, `bypass=/path`) for values that need them.
- `%40` stays `%40`: nothing is decoded. The one exception is `hostKey=`, whose `%XX` escapes are
  decoded as gost does.
- The host is not validated at startup. `socks5://h:1:2` is the host `h:1` and port `2`; the
  error shows up at the first connection.

## Parts

| Part | On `-L` | On `-F` |
|---|---|---|
| `scheme` | See [Schemes](schemes.md). Default `auto`. | `http`, `socks5`, each with an optional transport, or `sshd`. Default `http`. |
| `credentials` | The users the listener accepts, in addition to `authFile=`. Without either, `GHOST_AUTH`. Ignored on `tcp`, `udp` and `rtcp`. | What the client sends to that hop. Optional, except on `sshd`, which needs the user (and a password or `privateKeyFile=`). |
| `host` | The interface to listen on. Empty means `0.0.0.0` (all IPv4 interfaces); `[::]` means all IPv6 interfaces (and, where the OS allows it, IPv4 too). On `rtcp://`, the address the last hop listens on, which must be an IP address. | The hop's name or address. Used for the TCP connection, the TLS server name (SNI, certificate check) and, unless `host=` is given, the WebSocket `Host` header. |
| `port` | Required. `0` lets the OS pick one, which the `listening` log line shows. A range `lo-hi` with `lo` ≤ `hi` and at most 1024 ports starts one listener per port: they share parameters, limits and users, and each has its own metrics. | Required. No ranges. |
| `,` (several addresses) | Not allowed. | One hop of several interchangeable nodes. They share scheme, credentials and parameters. See `strategy=` in [Parameters](parameters.md). |
| `/targets` | Required on `tcp`, `udp` and `rtcp`; ignored on proxy listeners. `tcp` and `udp` take a list `a:22,b:22`; `rtcp` takes exactly one. A target range `host:lo-hi` must have as many ports as the listen range, and maps port by port; a listen range with a single target sends every port to that target. | Not allowed. |
| `?params` | See [Parameters](parameters.md). | See [Parameters](parameters.md). |

A parameter that is unknown, given twice, or not valid where it is given is a startup error.

## Examples

### Listeners

| Node | Meaning |
|---|---|
| `:8080` | HTTP and SOCKS5, auto-detected, on `0.0.0.0:8080`; credentials from `GHOST_AUTH` |
| `http://alice:correct-horse-battery@127.0.0.1:8080` | HTTP proxy on localhost with inline credentials |
| `socks5://[::]:1080` | SOCKS5 on all IPv6 interfaces |
| `socks5://:1080?udp=true&bind=true` | SOCKS5 with UDP ASSOCIATE and BIND (a server for `rtcp://` clients, and for UDP through a chain) |
| `https://:8443?certFile=/tls/cert.pem&keyFile=/tls/key.pem` | HTTP proxy over TLS 1.3 |
| `https://:8443?certFile=…&keyFile=…&caFile=/tls/clients-ca.pem` | The same, and clients must present a certificate from that CA (mutual TLS) |
| `socks5+tls://:1443?certFile=…&keyFile=…` | SOCKS5 over TLS 1.3 |
| `ws://:8080` | HTTP and SOCKS5 inside WebSocket on path `/ws` |
| `mwss://:443?certFile=…&keyFile=…&path=/api` | HTTP and SOCKS5 over multiplexed WebSocket over TLS on `/api` |
| `socks5+h2://:443?certFile=…&keyFile=…` | SOCKS5 in HTTP/2 `CONNECT` streams over TLS |
| `h2c://:8080?path=/tunnel` | HTTP and SOCKS5 in cleartext HTTP/2 streams, each a `GET /tunnel` |
| `quic://:443?certFile=…&keyFile=…` | HTTP and SOCKS5 in QUIC streams, on UDP port 443 |
| `socks5+kcp://:8388?kcp.key=a-long-shared-secret` | SOCKS5 over KCP on UDP port 8388 |
| `sshd://:2222?privateKeyFile=/etc/ghost/host_key` | An SSH server for `ssh -L` / `ssh -W`; users from `GHOST_AUTH` |
| `sshd://:2222?privateKeyFile=host_key&authorizedKeys=/etc/ghost/authorized_keys` | The same, with public-key logins only |
| `http://:8080?authFile=/etc/ghost/users&bypass=private` | Several users, who cannot reach private networks |
| `:8080?bypass=~.example.com,10.0.0.0/8` | Clients may reach only `example.com`, its subdomains and `10.0.0.0/8` |
| `:8080?admission=~192.168.1.0/24&climiter=50` | Only the LAN may connect, at most 50 at once |
| `tcp://:2222/10.0.0.5:22` | Forward port 2222 to `10.0.0.5:22` |
| `tcp://:2222/a:22,b:22?strategy=fifo` | Forward to `a:22`, or to `b:22` while `a` is down |
| `tcp://:8000-8009/10.0.0.5:9000-9009` | Forward ports 8000…8009 to 9000…9009 |
| `tcp://:8000-8009/10.0.0.5:80` | Forward all ten ports to `10.0.0.5:80` |
| `udp://:5353/1.1.1.1:53,8.8.8.8:53?ttl=30s` | Forward UDP to a DNS server; sessions end after 30 s of silence |
| `udp://:5353/10.0.0.53:53` with `-F socks5://…` | Forward UDP through the chain; the last hop (`udp=true`) sends it on |
| `rtcp://:8022/127.0.0.1:22` | With `-F socks5://…`: port 8022 on the last hop reaches local port 22 |
| `rtcp://127.0.0.1:8080/127.0.0.1:3000` | Port 8080 on the last hop's loopback only reaches local port 3000 |

### Chain nodes

| Node | Meaning |
|---|---|
| `vps.example.com:8080` | HTTP CONNECT to the hop, no credentials |
| `socks5://alice:pw@vps.example.com:1080` | SOCKS5 with username/password |
| `https://alice:pw@vps.example.com:8443` | HTTP CONNECT over TLS; the certificate must chain to a public CA |
| `https://alice:pw@vps.example.com:8443?caFile=/tls/cert.pem` | The same, trusting a self-signed certificate or a private CA |
| `socks5+tls://alice:pw@vps:1443?certFile=me.pem&keyFile=me.key` | SOCKS5 over TLS with a client certificate |
| `socks5+wss://alice:pw@cdn.example.com:443?path=/api` | SOCKS5 over WebSocket over TLS, for example behind a CDN or nginx |
| `http+mws://alice:pw@10.0.0.2:8080?path=/tunnel&host=proxy.example.com` | HTTP over multiplexed WebSocket to an address, with a different `Host` header |
| `wss://vps.example.com:443` | A bare `wss` chain node speaks HTTP CONNECT over WebSocket over TLS |
| `socks5+h2://alice:pw@vps.example.com:443` | SOCKS5 in an HTTP/2 stream over TLS; one connection for all tunnels |
| `socks5+quic://alice:pw@vps.example.com:443?caFile=/tls/cert.pem` | SOCKS5 in a QUIC stream (first hop only) |
| `socks5+kcp://alice:pw@vps.example.com:8388?kcp.key=a-long-shared-secret&kcp.mode=fast2` | SOCKS5 over KCP (first hop only) |
| `sshd://me@bastion.example.com:22?privateKeyFile=~/.ssh/id_ed25519` | Through any SSH server, logging in with a key; its host key must be in `~/.ssh/known_hosts` |
| `sshd://me:pw@10.0.0.9:22?hostKey=SHA256:…` | Through an SSH server with a password, checking its key by fingerprint |
| `socks5://u:pw@vps1:1080,vps2:1080?strategy=fifo&maxFails=3&failTimeout=1m` | One hop, `vps2` as the standby |
| `socks5://u:pw@vps:1080?bypass=private,.lan` | Private addresses and `*.lan` names go around this hop |
