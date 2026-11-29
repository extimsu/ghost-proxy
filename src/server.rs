//! Server side: accepting clients and speaking HTTP / SOCKS5 to them.

use crate::*;

pub struct Session {
    pub client: Stream,
    pub upstream: Upstream,
    pub target: String,
    pub user: Option<String>,
}

pub enum Upstream {
    Tcp(Stream),
    /// SOCKS5 UDP ASSOCIATE: datagrams are relayed for as long as the client stays connected.
    Udp(UdpRelay),
    /// SOCKS5 BIND: the first reply is sent; waits for a connection to the bound port.
    Bind(BindWaiter),
}

pub async fn serve(listener: TcpListener, node: Arc<Node>, chain: Arc<Vec<Hop>>) {
    loop {
        // Waiting for a slot before accept() leaves excess clients in the kernel backlog.
        let permit = CONNS.acquire().await.expect("semaphore never closed");
        let (client, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("accept {}: {e}", node.addr);
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        // Drop silently: no handshake, no work for a refused, locked-out or flooding client.
        let dropped = || Stats::add(&node.stats.dropped, 1);
        if node.admission.as_ref().is_some_and(|a| !a.admits(peer.ip())) || banned(peer.ip()) {
            dropped();
            continue;
        }
        let listener_permit = match &node.limits.conns {
            Some(sem) => match sem.clone().try_acquire_owned() {
                Ok(p) => Some(p),
                Err(_) => {
                    dropped(); // climiter reached
                    continue;
                }
            },
            None => None,
        };
        let Some(slot) = HandshakeSlot::take(peer.ip()) else {
            dropped();
            continue;
        };
        let (node, chain) = (node.clone(), chain.clone());
        tokio::spawn(async move {
            let _permits = (permit, listener_permit);
            tune(&client);
            let Ok(link) = client.local_addr().and_then(|l| Ok((l.ip(), client.peer_addr()?.ip()))) else {
                return;
            };
            let deadline = tokio::time::Instant::now() + HANDSHAKE_TIMEOUT;
            // Health checks (kubelet, load balancers) connect and close without a byte. Every
            // proxy protocol has the client speak first, so that is no error; tcp:// may carry a
            // protocol where the server speaks first, and is left alone.
            if node.scheme != "tcp" {
                if let Ok(Ok(0)) = tokio::time::timeout_at(deadline, client.peek(&mut [0])).await {
                    return;
                }
            }
            let conn = match tokio::time::timeout_at(deadline, transport_accept(client, &node)).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => return failed(&node, peer, e),
                Err(_) => return failed(&node, peer, err("handshake timed out")),
            };
            if node.transport != Transport::Mws {
                return session(conn, peer, link, &node, &chain, slot, deadline).await;
            }
            // mws: every stream is a proxy connection of its own
            drop(slot);
            let mux = crate::mux::Session::new(conn, false);
            while let Some(stream) = mux.accept().await {
                // the lockout applies per stream too: one session must not keep guessing
                if banned(peer.ip()) {
                    Stats::add(&node.stats.dropped, 1);
                    continue;
                }
                let (Ok(permit), Some(slot)) = (CONNS.try_acquire(), HandshakeSlot::take(peer.ip())) else {
                    Stats::add(&node.stats.dropped, 1);
                    continue; // dropping the stream closes it
                };
                let (node, chain) = (node.clone(), chain.clone());
                tokio::spawn(async move {
                    let _permit = permit;
                    let deadline = tokio::time::Instant::now() + HANDSHAKE_TIMEOUT;
                    session(Box::new(stream), peer, link, &node, &chain, slot, deadline).await
                });
            }
        });
    }
}

/// TLS and WebSocket, as the listener's scheme says.
async fn transport_accept(c: TcpStream, node: &Node) -> io::Result<Stream> {
    let s: Stream = match &node.server_tls {
        Some(cfg) => tls::accept(cfg, c).await?,
        None => Box::new(c),
    };
    match node.transport {
        Transport::Tcp => Ok(s),
        _ => ws::accept(s, &node.ws_path).await,
    }
}

fn failed(node: &Node, peer: SocketAddr, e: io::Error) {
    Stats::add(&node.stats.errors, 1);
    if e.kind() == io::ErrorKind::PermissionDenied {
        Stats::add(&node.stats.auth_fails, 1);
        record_fail(peer.ip());
    }
    if is_denied(&e) {
        Stats::add(&node.stats.denied, 1);
    }
    eprintln!("{peer}: {e}")
}

/// One proxy connection: the protocol handshake, then the relay.
async fn session(
    c: Stream,
    peer: SocketAddr,
    link: (IpAddr, IpAddr),
    node: &Arc<Node>,
    chain: &[Hop],
    slot: HandshakeSlot,
    deadline: tokio::time::Instant,
) {
    let res = tokio::time::timeout_at(deadline, handshake(c, node, chain, link)).await;
    drop(slot);
    let s = match res {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return failed(node, peer, e),
        Err(_) => return failed(node, peer, err("handshake timed out")),
    };
    let user = s.user.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
    eprintln!("{peer}{user} -> {}://{} -> {}", node.name(), node.addr, s.target);
    let mut client = s.client;
    let upstream: Stream = match s.upstream {
        Upstream::Tcp(u) => u,
        Upstream::Udp(r) => {
            Stats::add(&node.stats.conns, 1);
            let _active = Active::new(&node.stats);
            return udp_relay(client, r, node).await;
        }
        Upstream::Bind(w) => match w.wait(&mut client).await {
            Ok((u, from)) => {
                eprintln!("{from} -> {} -> {peer}{user}", s.target);
                Box::new(u)
            }
            Err(e) => return eprintln!("{peer}: {}: {e}", s.target),
        },
    };
    Stats::add(&node.stats.conns, 1);
    let _active = Active::new(&node.stats);
    let client = Box::new(Counted {
        inner: client,
        stats: node.stats.clone(),
    });
    let _ = relay(client, upstream, &node.limits).await;
}

/// The proxy protocol on an accepted connection (after TLS / WebSocket).
pub async fn handshake(c: Stream, node: &Node, chain: &[Hop], link: (IpAddr, IpAddr)) -> io::Result<Session> {
    match node.scheme.as_str() {
        "tcp" => {
            let (upstream, target) = dial_target(node, chain).await?;
            Ok(Session {
                client: c,
                upstream: Upstream::Tcp(upstream),
                target,
                user: None,
            })
        }
        "http" => http_serve(c, node, chain).await,
        "socks5" => socks5_serve(c, node, chain, link).await,
        _ => {
            // auto: SOCKS5 starts with its version byte, anything else is HTTP
            let mut c = c;
            let first = c.read_u8().await?;
            let c: Stream = Box::new(Prefixed {
                first: Some(first),
                inner: c,
            });
            match first {
                5 => socks5_serve(c, node, chain, link).await,
                _ => http_serve(c, node, chain).await,
            }
        }
    }
}

/// tcp:// with several targets: pick one by strategy, fail over to the others.
async fn dial_target(node: &Node, chain: &[Hop]) -> io::Result<(Stream, String)> {
    let sel = node.target_sel.as_ref().expect("set by parse");
    let mut last = None;
    for _ in 0..node.targets.len().min(3) {
        let i = sel.pick();
        let target = &node.targets[i];
        match dial(chain, target, &node.policy).await {
            Ok(s) => {
                sel.succeeded(i);
                return Ok((s, target.clone()));
            }
            Err(e) if is_denied(&e) => return Err(e),
            Err(e) => {
                // ponytail: a dead chain node also counts against the target; the chain retried already
                sel.failed(i);
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| err("tcp: no target")))
}

/// A stream with one byte already read from it put back in front.
struct Prefixed {
    first: Option<u8>,
    inner: Stream,
}

impl AsyncRead for Prefixed {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if let Some(b) = self.first.take() {
            buf.put_slice(&[b]);
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for Prefixed {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        b: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, b)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub async fn http_serve(c: Stream, node: &Node, chain: &[Hop]) -> io::Result<Session> {
    pub const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut r = BufReader::new(c);
    let mut lines = Vec::new();
    let mut total = 0;
    loop {
        let mut line = String::new();
        total += (&mut r).take(MAX_HEAD - total).read_line(&mut line).await? as u64;
        // A line without its '\n' was cut off by EOF or by the size limit.
        let Some(line) = line.strip_suffix('\n') else {
            return Err(err("http: truncated or oversized request head"));
        };
        // Strip exactly one CR: any other CR is caught below as a bare CR.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            break;
        }
        // Bare CR, NUL, other controls or obs-fold lines can desync upstream parsers (smuggling).
        if line.starts_with([' ', '\t']) || line.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            send(r.get_mut(), BAD_REQUEST).await?;
            return Err(err("http: malformed request head"));
        }
        lines.push(line.to_string());
    }
    let mut first = lines
        .first()
        .map(|l| l.split_whitespace())
        .ok_or_else(|| err("http: empty request"))?;
    let (method, uri) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let version = first.next().unwrap_or("HTTP/1.1");
    let header = |name: &str| {
        lines[1..].iter().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    };

    let mut user = None;
    if !node.users.is_empty() {
        let given = header("proxy-authorization")
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .map(|(_, t)| t.trim());
        user = given.and_then(|t| node.user_by_token(t)).map(str::to_string);
        if user.is_none() {
            let resp = "HTTP/1.1 407 Proxy Authentication Required\r\n\
                        Proxy-Authenticate: Basic realm=\"ghost-proxy\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            send(r.get_mut(), resp.as_bytes()).await?;
            // No credentials is the normal first step of a browser; only wrong ones count as an attempt.
            return Err(match given {
                Some(_) => auth_failed("http: proxy authentication failed"),
                None => err("http: proxy authentication required"),
            });
        }
    }

    let connect = method.eq_ignore_ascii_case("CONNECT");
    let (target, head) = if connect {
        (uri.to_string(), None)
    } else if let Some(rest) = uri.strip_prefix("http://") {
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let path = if path.is_empty() { "/" } else { path };
        let target = match split_host_port(authority) {
            Some(_) => authority.to_string(),
            None => format!("{authority}:80"),
        };
        // ponytail: forces Connection: close (one request per client connection);
        // per-request re-dialing needed if keep-alive across hosts ever matters.
        let mut head = format!("{method} {path} {version}\r\n");
        for l in &lines[1..] {
            let k = l.split(':').next().unwrap_or("").trim();
            if !["proxy-authorization", "proxy-connection", "connection", "keep-alive"]
                .iter()
                .any(|h| k.eq_ignore_ascii_case(h))
            {
                head += l;
                head += "\r\n";
            }
        }
        head += "Connection: close\r\n\r\n";
        (target, Some(head))
    } else {
        send(r.get_mut(), BAD_REQUEST).await?;
        return Err(err(format!("http: unsupported request {method} {uri}")));
    };

    let mut u = match dial(chain, &target, &node.policy).await {
        Ok(u) => u,
        Err(e) => {
            let resp: &[u8] = match is_denied(&e) {
                true => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                false => b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            };
            send(r.get_mut(), resp).await?;
            return Err(e);
        }
    };
    match head {
        Some(h) => u.write_all(h.as_bytes()).await?,
        None => send(r.get_mut(), b"HTTP/1.1 200 Connection established\r\n\r\n").await?,
    }
    send(&mut u, r.buffer()).await?; // bytes the client sent past the head
    Ok(Session {
        client: r.into_inner(),
        upstream: Upstream::Tcp(u),
        target,
        user,
    })
}

/// `link` is (our address, the client's address) of the TCP connection, for UDP ASSOCIATE.
pub async fn socks5_serve(mut c: Stream, node: &Node, chain: &[Hop], link: (IpAddr, IpAddr)) -> io::Result<Session> {
    let mut h = [0u8; 2];
    c.read_exact(&mut h).await?;
    if h[0] != 5 {
        return Err(err(format!("socks: unsupported version {}", h[0])));
    }
    let mut methods = vec![0u8; h[1] as usize];
    c.read_exact(&mut methods).await?;
    let want = if node.users.is_empty() { 0 } else { 2 };
    if !methods.contains(&want) {
        send(&mut c, &[5, 0xff]).await?;
        return Err(err("socks5: no acceptable auth method"));
    }
    send(&mut c, &[5, want]).await?;

    let mut user = None;
    if want == 2 {
        let ver = c.read_u8().await?;
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut p = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut p).await?;
        user = node.user_by_password(&u, &p).filter(|_| ver == 1).map(str::to_string);
        send(&mut c, &[1, user.is_none() as u8]).await?;
        if user.is_none() {
            return Err(auth_failed("socks5: authentication failed"));
        }
    }

    let mut req = [0u8; 4];
    c.read_exact(&mut req).await?;
    let target = read_addr(&mut c, req[3]).await?;
    let reply = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    let bound = |a: SocketAddr| {
        let mut r = vec![5, 0, 0];
        encode_addr(&mut r, &a.to_string()).map(|_| r)
    };
    async fn refuse(c: &mut Stream, code: u8, msg: String) -> io::Result<Session> {
        send(c, &[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        Err(match code {
            2 => denied(msg),
            _ => err(msg),
        })
    }
    let upstream = match req[1] {
        CONNECT => None,
        BIND if !node.bind => return refuse(&mut c, 2, "socks5: BIND is not enabled (bind=true)".into()).await,
        UDP_ASSOCIATE if !node.udp => {
            return refuse(&mut c, 2, "socks5: UDP ASSOCIATE is not enabled (udp=true)".into()).await;
        }
        BIND => {
            let w = match BindWaiter::open(&target, user.as_deref().unwrap_or("")) {
                Ok(w) => w,
                Err(e) => return refuse(&mut c, 1, format!("socks5: bind {target}: {e}")).await,
            };
            send(&mut c, &bound(w.addr())?).await?;
            Some(Upstream::Bind(w))
        }
        UDP_ASSOCIATE => {
            let r = match UdpRelay::open(link, &target).await {
                Ok(r) => r,
                Err(e) => return refuse(&mut c, 1, format!("socks5: udp: {e}")).await,
            };
            send(&mut c, &bound(r.sock.local_addr()?)?).await?;
            Some(Upstream::Udp(r))
        }
        cmd => return refuse(&mut c, 7, format!("socks5: unsupported command {cmd}")).await,
    };
    if let Some(upstream) = upstream {
        let target = format!("{} {target}", if req[1] == BIND { "bind" } else { "udp" });
        return Ok(Session {
            client: c,
            upstream,
            target,
            user,
        });
    }
    let upstream = match dial(chain, &target, &node.policy).await {
        Ok(u) => u,
        Err(e) => {
            // 2: connection not allowed by ruleset, 5: connection refused
            send(&mut c, &reply(if is_denied(&e) { 2 } else { 5 })).await?;
            return Err(e);
        }
    };
    send(&mut c, &reply(0)).await?;
    Ok(Session {
        client: c,
        upstream: Upstream::Tcp(upstream),
        target,
        user,
    })
}

pub const UDP_ASSOCIATE: u8 = 3;

// ---------- SOCKS5 BIND: remote port forwarding ----------

/// Ports opened by BIND, by (user, requested address). Several BIND requests for the same
/// port share it, so a client can keep several waiting and none of them misses a connection.
type BindKey = (String, String); // (user, requested address)
pub static BINDS: LazyLock<Mutex<HashMap<BindKey, Arc<TcpListener>>>> = LazyLock::new(Default::default);
/// How long a bound port stays open with nobody waiting, for the client to send the next BIND.
pub const BIND_GRACE: Duration = Duration::from_secs(10);

/// One BIND request waiting for a connection on its (shared) port.
pub struct BindWaiter {
    key: BindKey,
    l: Option<Arc<TcpListener>>,
}

impl BindWaiter {
    /// `addr` must be an IP address; `0.0.0.0:2222` listens on every interface.
    pub fn open(addr: &str, user: &str) -> io::Result<BindWaiter> {
        let a: SocketAddr = addr.parse().map_err(|_| err("not an IP address and port"))?;
        let key = (user.to_string(), addr.to_string());
        let mut m = lock(&BINDS);
        let l = match m.get(&key) {
            Some(l) => l.clone(),
            None => {
                let l = std::net::TcpListener::bind(a)?;
                l.set_nonblocking(true)?;
                let l = Arc::new(TcpListener::from_std(l)?);
                m.insert(key.clone(), l.clone());
                l
            }
        };
        Ok(BindWaiter { key, l: Some(l) })
    }

    pub fn addr(&self) -> SocketAddr {
        self.l.as_ref().and_then(|l| l.local_addr().ok()).expect("bound")
    }

    /// Wait for a connection to the port and send the second reply. Gives up if the client
    /// disconnects (or sends anything) first.
    pub async fn wait(self, client: &mut Stream) -> io::Result<(TcpStream, SocketAddr)> {
        let l = self.l.clone().expect("bound");
        let mut b = [0u8; 1];
        let (u, from) = tokio::select! {
            r = l.accept() => r?,
            _ = client.read(&mut b) => return Err(err("client went away")),
        };
        tune(&u);
        let mut r = vec![5, 0, 0];
        encode_addr(&mut r, &from.to_string())?;
        send(client, &r).await?;
        Ok((u, from))
    }
}

impl Drop for BindWaiter {
    fn drop(&mut self) {
        drop(self.l.take());
        let key = self.key.clone();
        let close = move || {
            let mut m = lock(&BINDS);
            // only the map holds it: nobody is waiting
            if m.get(&key).is_some_and(|l| Arc::strong_count(l) == 1) {
                m.remove(&key);
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => drop(h.spawn(async move {
                tokio::time::sleep(BIND_GRACE).await;
                close();
            })),
            Err(_) => close(),
        }
    }
}

// ---------- SOCKS5 UDP ASSOCIATE ----------

pub struct UdpRelay {
    pub sock: UdpSocket, // the client's side, on the address the client reached us on
    up: UdpSocket,       // destinations' side: a loopback client must still reach the internet
    client_ip: IpAddr,
    client: Option<SocketAddr>, // fixed by the request, or by the first datagram
}

impl UdpRelay {
    /// `hint` is the address the client said it will send from (often 0.0.0.0:0).
    pub async fn open((local, peer): (IpAddr, IpAddr), hint: &str) -> io::Result<UdpRelay> {
        let sock = UdpSocket::bind((local, 0)).await?;
        let any: IpAddr = match local {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        let up = UdpSocket::bind((any, 0)).await?;
        let port = split_host_port(hint).map_or(0, |(_, p)| p);
        Ok(UdpRelay {
            sock,
            up,
            client_ip: peer,
            client: (port != 0).then_some(SocketAddr::new(peer, port)),
        })
    }
}

/// Relay datagrams between the client and any destination the listener's policy allows, until
/// the client's TCP connection closes. Replies come only from addresses the client sent to.
/// ponytail: no limiter.* on UDP, and the peer set is cleared when it gets large.
pub async fn udp_relay(mut ctrl: Stream, mut r: UdpRelay, node: &Node) {
    let mut peers: std::collections::HashSet<SocketAddr> = Default::default();
    let mut names: HashMap<String, SocketAddr> = HashMap::new();
    let (mut buf, mut reply) = (vec![0u8; 65536], vec![0u8; 65536]);
    let mut b = [0u8; 64];
    loop {
        let (n, from, from_client) = tokio::select! {
            res = ctrl.read(&mut b) => match res {
                Ok(0) | Err(_) => return,
                Ok(_) => continue, // nothing is expected on the control connection
            },
            res = r.sock.recv_from(&mut buf) => match res {
                Ok((n, from)) => (n, from, true),
                Err(_) => continue,
            },
            res = r.up.recv_from(&mut reply) => match res {
                Ok((n, from)) => (n, from, false),
                Err(_) => continue, // e.g. ICMP port unreachable for an earlier datagram
            },
        };
        let is_client = match r.client {
            Some(c) => from == c,
            None => from.ip() == r.client_ip,
        };
        if from_client && is_client {
            r.client = Some(from);
            // RSV RSV FRAG ATYP DST.ADDR DST.PORT DATA; fragments are not supported
            if n < 4 || buf[2] != 0 {
                continue;
            }
            let mut rest = &buf[4..n];
            let Ok(target) = read_addr(&mut rest, buf[3]).await else {
                continue;
            };
            let data = &buf[n - rest.len()..n];
            let to = match names.get(&target) {
                Some(&a) => a,
                None => match resolve_allowed(&target, &node.policy).await {
                    Ok(a) => {
                        let Some(&a) = a.iter().find(|a| a.is_ipv4() == r.client_ip.is_ipv4()).or(a.first()) else {
                            continue;
                        };
                        if names.len() >= 1024 {
                            names.clear();
                        }
                        names.insert(target, a);
                        a
                    }
                    Err(e) => {
                        if is_denied(&e) {
                            Stats::add(&node.stats.denied, 1);
                        }
                        continue;
                    }
                },
            };
            if r.up.send_to(data, to).await.is_ok() {
                Stats::add(&node.stats.bytes_in, data.len() as u64);
                if peers.len() >= 4096 {
                    peers.clear();
                }
                peers.insert(to);
            }
        } else if !from_client && peers.contains(&from) {
            if let Some(c) = r.client {
                let mut out = vec![0, 0, 0];
                let _ = encode_addr(&mut out, &from.to_string());
                out.extend(&reply[..n]);
                if r.sock.send_to(&out, c).await.is_ok() {
                    Stats::add(&node.stats.bytes_out, n as u64);
                }
            }
        }
    }
}
