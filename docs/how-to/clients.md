# How to point applications at the proxy

Recipes for common clients. The examples assume a local ghost-proxy on `127.0.0.1:8080` started
with `-L 127.0.0.1:8080`, which serves HTTP and SOCKS5 on one port, and `GHOST_AUTH=alice:<password>`.
Use `https://proxy.example.com:8443` instead where a client supports an HTTPS proxy.

Use passwords made of letters and digits (`openssl rand -hex 16`). Most clients take the password
inside a URL, where `@`, `:`, `/`, `%` and `#` would have to be percent-encoded.

- [Serve HTTP and SOCKS5 on one port](#serve-http-and-socks5-on-one-port)
- [curl](#curl)
- [Command-line tools in general (environment variables)](#command-line-tools-in-general-environment-variables)
- [git](#git)
- [SSH](#ssh)
- [apt](#apt)
- [pip and npm](#pip-and-npm)
- [Docker](#docker)
- [Firefox](#firefox)
- [Chrome, Edge and other system-proxy browsers](#chrome-edge-and-other-system-proxy-browsers)
- [Choose the proxy per site (PAC file)](#choose-the-proxy-per-site-pac-file)
- [macOS system-wide](#macos-system-wide)

---

## Serve HTTP and SOCKS5 on one port

Leave out the scheme (or write `auto://`):

```sh
ghost-proxy -L :8080
# listening auto://0.0.0.0:8080
```

Clients can then use either `http://user:pass@host:8080` or `socks5h://user:pass@host:8080`.
`auto` tells them apart by the first byte. It also takes `udp=true` and `bind=true` for SOCKS5
clients. `auto` cannot be combined with `+tls`: for TLS, pick `https://` or `socks5+tls://`, or use
`wss://`, which carries `auto` inside the WebSocket.

## curl

```sh
curl -x "http://$GHOST_AUTH@127.0.0.1:8080" https://example.com      # HTTP proxy
curl -x "socks5h://$GHOST_AUTH@127.0.0.1:8080" https://example.com   # SOCKS5, the proxy resolves names
curl --proxy-cacert cert.pem -x "https://$GHOST_AUTH@proxy.example.com:8443" https://example.com   # HTTPS proxy
```

Use `socks5h://`, not `socks5://`: with `socks5://` curl resolves the name itself, which leaks
the DNS lookup and defeats name-based `bypass=` rules. To see the proxy's answer to a CONNECT,
add `-w '%{http_connect}\n'`: `407` means wrong credentials, `403` a refused destination, `502`
a failed connection beyond the proxy.

## Command-line tools in general (environment variables)

Most tools read these variables:

```sh
export http_proxy="http://$GHOST_AUTH@127.0.0.1:8080"
export https_proxy="$http_proxy" HTTP_PROXY="$http_proxy" HTTPS_PROXY="$http_proxy"
export no_proxy="localhost,127.0.0.1,.internal.example.com" NO_PROXY="$no_proxy"
# tools that understand SOCKS (curl, many Go programs):
export ALL_PROXY="socks5h://$GHOST_AUTH@127.0.0.1:8080"
```

Some tools read only the lower-case names, others only the upper-case ones, so set both. Put them
in `~/.profile` only on a machine you alone use: they include the password.

## git

For `https://` remotes:

```sh
git config --global http.proxy "http://$GHOST_AUTH@127.0.0.1:8080"
# only for one host:
git config --global http.https://github.com.proxy "http://$GHOST_AUTH@127.0.0.1:8080"
```

For `ssh://` and `git@host:` remotes, git uses SSH: see the next section.

## SSH

OpenSSH needs a helper to go through a proxy. `ncat` (from nmap) speaks both proxy types with a
password:

```sh
ssh -o ProxyCommand='ncat --proxy 127.0.0.1:8080 --proxy-type socks5 --proxy-auth alice:<password> %h %p' user@server
```

Or in `~/.ssh/config`:

```text
Host *.example.com
    ProxyCommand ncat --proxy 127.0.0.1:8080 --proxy-type http --proxy-auth alice:<password> %h %p
```

`--proxy-type http` uses CONNECT, `socks5` uses SOCKS5. Both work against an `auto` listener. The
destination is resolved by the proxy. The BSD `nc -X` cannot send a SOCKS5 password, so use
`ncat`. The ghost-proxy log shows `127.0.0.1:57534 alice -> auto://127.0.0.1:8080 -> server:22`.

To avoid the password in `~/.ssh/config`, run a `tcp://` forward per server instead:
`ghost-proxy -L 'tcp://127.0.0.1:2222/server:22' -F 'https://alice:...@proxy.example.com:8443'`,
then `ssh -p 2222 user@127.0.0.1`.

## apt

Create `/etc/apt/apt.conf.d/80proxy`:

```text
Acquire::http::Proxy "http://alice:<password>@127.0.0.1:8080";
Acquire::https::Proxy "http://alice:<password>@127.0.0.1:8080";
```

Then `sudo apt-get update`. Make the file readable by root only (`chmod 600`): apt runs its
download helpers as `_apt`, which gets the setting from apt, not from the file.

## pip and npm

pip uses the environment variables, or the `--proxy` option:

```sh
pip install --proxy "http://$GHOST_AUTH@127.0.0.1:8080" requests
```

npm has its own settings:

```sh
npm config set proxy "http://$GHOST_AUTH@127.0.0.1:8080"
npm config set https-proxy "http://$GHOST_AUTH@127.0.0.1:8080"
```

## Docker

`docker pull` is done by the daemon, which does not read your shell's variables. On Linux with
systemd, give the daemon the proxy:

```sh
sudo mkdir -p /etc/systemd/system/docker.service.d
sudo tee /etc/systemd/system/docker.service.d/http-proxy.conf >/dev/null <<'EOF'
[Service]
Environment="HTTP_PROXY=http://alice:<password>@127.0.0.1:8080"
Environment="HTTPS_PROXY=http://alice:<password>@127.0.0.1:8080"
Environment="NO_PROXY=localhost,127.0.0.1"
EOF
sudo systemctl daemon-reload && sudo systemctl restart docker
```

Anyone who can run `systemctl show docker` sees the password. Docker Desktop has the same setting
under *Settings → Resources → Proxies*.

Containers and builds need the proxy separately. Inside a container, `127.0.0.1` is the container
itself, so use an address of the host, such as `host.docker.internal` on Docker Desktop:

```sh
docker run -e https_proxy="http://$GHOST_AUTH@host.docker.internal:8080" python:3-alpine pip download six
docker build --build-arg https_proxy="http://$GHOST_AUTH@host.docker.internal:8080" .
```

For that, the proxy must listen on an address containers can reach (`-L :8080`), not only on
`127.0.0.1`.

## Firefox

*Settings → Network Settings → Manual proxy configuration*:

- **HTTP proxy:** set *HTTP Proxy* `127.0.0.1`, port `8080`, and tick *Also use this proxy for
  HTTPS*. Firefox asks for the user name and password on first use.
- **SOCKS5:** Firefox does not send SOCKS5 passwords, so ghost-proxy answers it with
  `socks5: no acceptable auth method`. Use the HTTP proxy fields instead.

The first request of a browser comes without credentials and gets `407`. The log shows
`http: proxy authentication required` for it. That is normal, and it does not count as a failed
login.

## Chrome, Edge and other system-proxy browsers

They use the system proxy settings, and ask for the password of an HTTP proxy. Like Firefox,
they do not send SOCKS5 passwords. To use an HTTPS proxy (TLS to the proxy), give them a PAC file
(next section) with `HTTPS proxy.example.com:8443`.

For one Chrome session only:

```sh
google-chrome --proxy-server="http://127.0.0.1:8080"
```

## Choose the proxy per site (PAC file)

A PAC file is a small JavaScript function that browsers and operating systems call for every
URL:

```js
// proxy.pac
function FindProxyForURL(url, host) {
  if (isPlainHostName(host) || dnsDomainIs(host, ".corp.example.com") || isInNet(host, "10.0.0.0", "255.0.0.0"))
    return "DIRECT";
  return "HTTPS proxy.example.com:8443";
}
```

Serve it over HTTP (any web server, `Content-Type: application/x-ns-proxy-autoconfig`) and set its
URL as the *automatic proxy configuration URL* in the browser or OS. On macOS:
`networksetup -setautoproxyurl Wi-Fi https://intranet.example.com/proxy.pac`.

`HTTPS host:port` means an HTTP proxy reached over TLS, which is the `https://` listener.
`PROXY host:port` is a plain HTTP proxy. Leave out a `; DIRECT` fallback if traffic must never go
out without the proxy.

## macOS system-wide

```sh
networksetup -setwebproxy Wi-Fi 127.0.0.1 8080 on alice '<password>'
networksetup -setsecurewebproxy Wi-Fi 127.0.0.1 8080 on alice '<password>'
# undo:
networksetup -setwebproxystate Wi-Fi off; networksetup -setsecurewebproxystate Wi-Fi off
```

Replace `Wi-Fi` with your network service name (`networksetup -listallnetworkservices`).
