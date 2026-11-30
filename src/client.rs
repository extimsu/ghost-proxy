//! Client side: dialing through the proxy chain.

use crate::*;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub type Stream = Box<dyn Io>;

pub async fn connect(addr: &str) -> io::Result<TcpStream> {
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| err(format!("dial {addr}: timed out")))??;
    tune(&s);
    Ok(s)
}

/// Connect to `target` directly, to an address `policy` allows. The name is resolved once
/// and only checked addresses are dialed, so DNS rebinding cannot reach a denied one.
pub async fn connect_allowed(target: &str, policy: &Policy) -> io::Result<TcpStream> {
    let allowed = resolve_allowed(target, policy).await?;
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(&allowed[..]))
        .await
        .map_err(|_| err(format!("dial {target}: timed out")))??;
    tune(&s);
    Ok(s)
}

/// The addresses of `target` that `policy` allows; an error if there are none.
pub async fn resolve_allowed(target: &str, policy: &Policy) -> io::Result<Vec<SocketAddr>> {
    let (host, _) = split_host_port(target).ok_or_else(|| err(format!("bad address {target}")))?;
    let addrs: Vec<SocketAddr> = timeout(DIAL_TIMEOUT, tokio::net::lookup_host(target))
        .await
        .map_err(|_| err(format!("resolve {target}: timed out")))??
        .collect();
    let allowed: Vec<SocketAddr> = addrs
        .iter()
        .copied()
        .filter(|a| policy.allows(host, Some(a.ip())))
        .collect();
    if allowed.is_empty() {
        return Err(match addrs.is_empty() {
            true => err(format!("resolve {target}: no addresses")),
            false => denied(format!("{target}: destination not allowed")),
        });
    }
    Ok(allowed)
}

/// Picks one of several interchangeable choices (a hop's nodes, a forward's targets) by
/// strategy, skipping those that failed recently.
#[derive(Debug)]
pub struct Selector {
    strategy: Strategy,
    max_fails: u32,
    fail_timeout: Duration,
    next: AtomicUsize,
    fails: Mutex<Vec<(u32, Option<Instant>)>>, // per choice: failures in a row, and the last one
}

impl Selector {
    pub fn new(len: usize, n: &Node) -> Selector {
        Selector {
            strategy: n.strategy,
            max_fails: n.max_fails,
            fail_timeout: n.fail_timeout,
            next: AtomicUsize::new(0),
            fails: Mutex::new(vec![(0, None); len]),
        }
    }

    /// A choice is out after `max_fails` failures in a row, until `fail_timeout` after the last one.
    pub fn available(&self, i: usize) -> bool {
        let (n, last) = lock(&self.fails)[i];
        n < self.max_fails || last.is_some_and(|t| t.elapsed() >= self.fail_timeout)
    }

    /// The choice to use: by strategy among the available ones, or by strategy if none is.
    pub fn pick(&self) -> usize {
        let n = lock(&self.fails).len();
        let start = match self.strategy {
            Strategy::Round => self.next.fetch_add(1, Relaxed) % n,
            Strategy::Random => RandomState::new().build_hasher().finish() as usize % n,
            Strategy::Fifo => 0,
        };
        (0..n)
            .map(|k| (start + k) % n)
            .find(|&i| self.available(i))
            .unwrap_or(start)
    }

    pub fn failed(&self, i: usize) {
        let mut f = lock(&self.fails);
        f[i] = (f[i].0.saturating_add(1), Some(Instant::now()));
    }

    pub fn succeeded(&self, i: usize) {
        lock(&self.fails)[i] = (0, None);
    }
}

/// One -F hop: one or more interchangeable nodes (`a:1,b:2`).
#[derive(Debug)]
pub struct Hop {
    pub nodes: Vec<Node>,
    pub bypass: Option<Rules>,
    sel: Selector,
}

impl Hop {
    pub fn new(n: Node) -> Hop {
        Hop::group(vec![n])
    }

    /// A hop of several nodes, each with its own protocol, transport and credentials (as a
    /// config file's hop has them). The first node's strategy and bypass apply to the hop.
    pub fn group(group: Vec<Node>) -> Hop {
        let nodes: Vec<Node> = group
            .iter()
            .flat_map(|n| {
                n.addrs.iter().map(|a| Node {
                    addr: a.clone(),
                    addrs: vec![a.clone()],
                    stats: Default::default(),
                    mux: Default::default(),
                    h2: Default::default(),
                    quic: Default::default(),
                    ssh_conn: Default::default(),
                    ..n.clone()
                })
            })
            .collect();
        Hop {
            sel: Selector::new(nodes.len(), &group[0]),
            nodes,
            bypass: group[0].policy.bypass.clone(),
        }
    }

    /// gost's bypass on a chain node: a matching target goes around this hop and every later one.
    pub fn skips(&self, host: &str) -> bool {
        self.bypass.as_ref().is_some_and(|r| r.hit_host(host) != r.whitelist)
    }

    pub fn available(&self, i: usize) -> bool {
        self.sel.available(i)
    }

    pub fn pick(&self) -> usize {
        self.sel.pick()
    }

    pub fn failed(&self, i: usize) {
        self.sel.failed(i);
        Stats::add(&self.nodes[i].stats.errors, 1);
    }

    pub fn succeeded(&self, i: usize) {
        self.sel.succeeded(i);
        Stats::add(&self.nodes[i].stats.conns, 1);
    }
}

impl From<Node> for Hop {
    fn from(n: Node) -> Hop {
        Hop::new(n)
    }
}

pub async fn dial(chain: &[Hop], target: &str, policy: &Policy) -> io::Result<Stream> {
    dial_cmd(chain, target, policy, CONNECT).await.map(|(s, _)| s)
}

/// SOCKS5 commands for the last hop.
pub const CONNECT: u8 = 1;
pub const BIND: u8 = 2;

/// A UDP tunnel (gost's UDP over TCP) to the chain's last hop, a SOCKS5 node.
pub async fn dial_udp(chain: &[Hop]) -> io::Result<Stream> {
    dial_cmd(chain, "0.0.0.0:0", &Policy::default(), UDP_TUN)
        .await
        .map(|(s, _)| s)
}

/// Ask the chain's last hop (a SOCKS5 node) to listen on `addr`; returns the stream and the
/// address it bound. The stream then waits for the second BIND reply.
pub async fn dial_bind(chain: &[Hop], addr: &str) -> io::Result<(Stream, String)> {
    dial_cmd(chain, addr, &Policy::default(), BIND).await
}

async fn dial_cmd(chain: &[Hop], target: &str, policy: &Policy, cmd: u8) -> io::Result<(Stream, String)> {
    let host = split_host_port(target).map_or(target, |(h, _)| h);
    if cmd != CONNECT {
        // the port is opened on the last hop, so the whole chain is used
        if chain.last().is_none_or(|h| h.nodes[0].scheme != "socks5") {
            return Err(err(format!("{} needs a chain ending in a socks5 node", cmd_name(cmd))));
        }
    }
    let chain = match cmd {
        BIND | UDP_TUN => chain,
        _ => &chain[..chain.iter().position(|h| h.skips(host)).unwrap_or(chain.len())],
    };
    if chain.is_empty() {
        return Ok((Box::new(connect_allowed(target, policy).await?), String::new()));
    }
    if !policy.allows(host, None) {
        return Err(denied(format!("{target}: destination not allowed")));
    }
    // A failed node is marked and the next attempt picks around it, while there are others.
    let attempts = chain.iter().map(|h| h.nodes.len()).max().unwrap_or(1).min(3);
    let mut last = None;
    for _ in 0..attempts {
        let picks: Vec<usize> = chain.iter().map(Hop::pick).collect();
        match dial_once(chain, &picks, target, cmd).await {
            Ok(s) => {
                chain.iter().zip(&picks).for_each(|(h, &i)| h.succeeded(i));
                return Ok(s);
            }
            Err((Some(hop), e)) => {
                chain[hop].failed(picks[hop]);
                last = Some(e);
            }
            Err((None, e)) => return Err(e),
        }
    }
    Err(last.expect("at least one attempt"))
}

/// One try through the picked nodes. On failure, also returns which hop's node is to blame;
/// None when the target refused or is not allowed, which another node would not change.
async fn dial_once(
    chain: &[Hop],
    picks: &[usize],
    target: &str,
    cmd: u8,
) -> Result<(Stream, String), (Option<usize>, io::Error)> {
    let node = |i: usize| &chain[i].nodes[picks[i]];
    let mut prev: Option<Stream> = None;
    for i in 0..chain.len() {
        let n = node(i);
        let last = i + 1 == chain.len();
        let next = if last { target } else { &node(i + 1).addr };
        // ConnectionRefused: the hop answered, but could not reach `next`.
        let blame = |e: io::Error| {
            let who = match (is_denied(&e), e.kind() == io::ErrorKind::ConnectionRefused) {
                (true, _) => None,
                (false, true) => (!last).then_some(i + 1),
                (false, false) => Some(i),
            };
            (who, e)
        };
        // sshd: the SSH connection is the transport, a direct-tcpip channel the request
        let (s, bound) = if n.scheme == "sshd" {
            (
                crate::ssh::channel(n, prev.take(), next).await.map_err(blame)?,
                String::new(),
            )
        } else {
            let mut s = hop_transport(n, prev.take()).await.map_err(|e| (Some(i), e))?;
            let bound = match n.scheme.as_str() {
                "http" => http_connect(&mut s, n, next).await.map(|_| String::new()),
                _ => socks5_request(&mut s, n, next, if last { cmd } else { CONNECT }).await,
            };
            (s, bound.map_err(blame)?)
        };
        match last {
            true => return Ok((s, bound)),
            false => prev = Some(s),
        }
    }
    unreachable!("the last hop returns")
}

/// The connection to a hop's node, ready for its proxy protocol: TCP (or the tunnel through the
/// previous hops), then TLS, then WebSocket and smux, or HTTP/2, as its scheme says.
async fn hop_transport(n: &Node, prev: Option<Stream>) -> io::Result<Stream> {
    let wrap = |s: Stream| async move {
        let s = match &n.client_tls {
            Some(cfg) => tls::connect(cfg, n, s).await?,
            None => s,
        };
        match n.transport {
            Transport::Ws | Transport::Mws => ws::connect(s, n.ws_host.as_deref().unwrap_or(&n.addr), &n.ws_path).await,
            _ => Ok(s),
        }
    };
    let tcp = || async { Ok::<Stream, io::Error>(Box::new(connect(&n.addr).await?)) };
    Ok(match (n.transport, prev) {
        // the first hop's session is kept and shared; one through earlier hops is not
        (Transport::Mws, None) => Box::new(n.mux.stream(|| async { wrap(tcp().await?).await }).await?),
        (Transport::Mws, Some(p)) => Box::new(crate::mux::Session::new(wrap(p).await?, true).open().await?),
        (Transport::H2, None) => Box::new(n.h2.stream(|| async { wrap(tcp().await?).await }, n).await?),
        (Transport::H2, Some(p)) => Box::new(crate::http2::Pool::default().stream(|| wrap(p), n).await?),
        (Transport::Quic, None) => n.quic.stream(n).await?,
        (Transport::Quic, Some(_)) => return Err(err("quic: only the first hop can use QUIC")),
        (Transport::Kcp, None) => Box::new(n.mux.stream(|| crate::kcp::connect(n)).await?),
        (Transport::Kcp, Some(_)) => return Err(err("kcp: only the first hop can use KCP")),
        (_, None) => wrap(tcp().await?).await?,
        (_, Some(p)) => wrap(p).await?,
    })
}

/// The hop answered but could not (or would not) open the connection to `target`.
fn refused(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, msg)
}

pub async fn http_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    s: &mut S,
    node: &Node,
    target: &str,
) -> io::Result<()> {
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(t) = node.auth_token() {
        req += &format!("Proxy-Authorization: Basic {t}\r\n");
    }
    req += "\r\n";
    send(s, req.as_bytes()).await?;
    // Read byte-by-byte so no tunneled payload gets swallowed past the head.
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() as u64 >= MAX_HEAD {
            return Err(err("http: response head too large"));
        }
        head.push(s.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    let status = head.lines().next().unwrap_or("");
    let msg = || format!("http {}: CONNECT {target} refused: {status}", node.addr);
    match head.split_whitespace().nth(1) {
        Some("200") => {}
        Some("403") => return Err(denied(msg())),
        Some("407") => return Err(err(msg())), // our credentials: a problem with this hop
        _ => return Err(refused(msg())),
    }
    Ok(())
}

pub async fn socks5_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    s: &mut S,
    node: &Node,
    target: &str,
) -> io::Result<()> {
    socks5_request(s, node, target, CONNECT).await.map(drop)
}

/// A SOCKS5 request (CONNECT or BIND); returns the address in the server's reply.
pub async fn socks5_request<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
    s: &mut S,
    node: &Node,
    target: &str,
    cmd: u8,
) -> io::Result<String> {
    let method = if node.auth.is_some() { 2 } else { 0 };
    send(s, &[5, 1, method]).await?;
    let mut r = [0u8; 2];
    s.read_exact(&mut r).await?;
    if r != [5, method] {
        return Err(err(format!("socks5 {}: auth method rejected", node.addr)));
    }
    if let Some((u, p)) = &node.auth {
        let mut m = vec![1, u.len() as u8];
        m.extend(u.as_bytes());
        m.push(p.len() as u8);
        m.extend(p.as_bytes());
        send(s, &m).await?;
        s.read_exact(&mut r).await?;
        if r[1] != 0 {
            return Err(err(format!("socks5 {}: authentication failed", node.addr)));
        }
    }
    let mut req = vec![5, cmd, 0];
    encode_addr(&mut req, target)?;
    send(s, &req).await?;
    socks5_reply(s, &format!("socks5 {}: {} {target}", node.addr, cmd_name(cmd))).await
}

fn cmd_name(cmd: u8) -> &'static str {
    match cmd {
        BIND => "bind",
        UDP_TUN => "udp tunnel",
        _ => "connect",
    }
}

/// A SOCKS5 reply; returns its address. `what` describes the request for errors.
pub async fn socks5_reply<S: AsyncRead + Unpin + ?Sized>(s: &mut S, what: &str) -> io::Result<String> {
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await?;
    if h[0] != 5 {
        return Err(err(format!("{what}: not a SOCKS5 reply")));
    }
    if h[1] != 0 {
        let msg = format!("{what} failed (code {})", h[1]);
        return Err(if h[1] == 2 { denied(msg) } else { refused(msg) });
    }
    read_addr(s, h[3]).await
}

pub fn encode_addr(buf: &mut Vec<u8>, target: &str) -> io::Result<()> {
    let (host, port) = split_host_port(target).ok_or_else(|| err(format!("bad address {target}")))?;
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            buf.push(1);
            buf.extend(ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            buf.push(4);
            buf.extend(ip.octets());
        }
        Err(_) if host.len() <= 255 => {
            buf.push(3);
            buf.push(host.len() as u8);
            buf.extend(host.as_bytes());
        }
        Err(_) => return Err(err("hostname too long")),
    }
    buf.extend(port.to_be_bytes());
    Ok(())
}

pub async fn read_addr<S: AsyncRead + Unpin + ?Sized>(s: &mut S, atyp: u8) -> io::Result<String> {
    let host = match atyp {
        1 => {
            let mut b = [0u8; 4];
            s.read_exact(&mut b).await?;
            Ipv4Addr::from(b).to_string()
        }
        4 => {
            let mut b = [0u8; 16];
            s.read_exact(&mut b).await?;
            format!("[{}]", Ipv6Addr::from(b))
        }
        3 => {
            let mut b = vec![0u8; s.read_u8().await? as usize];
            s.read_exact(&mut b).await?;
            String::from_utf8(b).map_err(|_| err("socks5: bad domain"))?
        }
        _ => return Err(err("socks5: bad address type")),
    };
    Ok(format!("{host}:{}", s.read_u16().await?))
}
