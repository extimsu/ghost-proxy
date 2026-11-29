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
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(&allowed[..]))
        .await
        .map_err(|_| err(format!("dial {target}: timed out")))??;
    tune(&s);
    Ok(s)
}

/// One -F hop: one or more interchangeable nodes (`a:1,b:2`), and which one to use next.
#[derive(Debug)]
pub struct Hop {
    pub nodes: Vec<Node>,
    pub bypass: Option<Rules>,
    strategy: Strategy,
    max_fails: u32,
    fail_timeout: Duration,
    next: AtomicUsize,
    fails: Mutex<Vec<(u32, Option<Instant>)>>, // per node: failures in a row, and the last one
}

impl Hop {
    pub fn new(n: Node) -> Hop {
        let nodes: Vec<Node> = n
            .addrs
            .iter()
            .map(|a| Node {
                addr: a.clone(),
                addrs: vec![a.clone()],
                stats: Default::default(),
                ..n.clone()
            })
            .collect();
        Hop {
            fails: Mutex::new(vec![(0, None); nodes.len()]),
            nodes,
            bypass: n.policy.bypass,
            strategy: n.strategy,
            max_fails: n.max_fails,
            fail_timeout: n.fail_timeout,
            next: AtomicUsize::new(0),
        }
    }

    /// gost's bypass on a chain node: a matching target goes around this hop and every later one.
    pub fn skips(&self, host: &str) -> bool {
        self.bypass.as_ref().is_some_and(|r| r.hit_host(host) != r.whitelist)
    }

    /// A node is out after `max_fails` failures in a row, until `fail_timeout` after the last one.
    pub fn available(&self, i: usize) -> bool {
        let (n, last) = lock(&self.fails)[i];
        n < self.max_fails || last.is_some_and(|t| t.elapsed() >= self.fail_timeout)
    }

    /// The node to use: by strategy among the available ones, or by strategy if none is.
    pub fn pick(&self) -> usize {
        let n = self.nodes.len();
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
        Stats::add(&self.nodes[i].stats.errors, 1);
    }

    pub fn succeeded(&self, i: usize) {
        lock(&self.fails)[i] = (0, None);
        Stats::add(&self.nodes[i].stats.conns, 1);
    }
}

impl From<Node> for Hop {
    fn from(n: Node) -> Hop {
        Hop::new(n)
    }
}

pub async fn dial(chain: &[Hop], target: &str, policy: &Policy) -> io::Result<Stream> {
    let host = split_host_port(target).map_or(target, |(h, _)| h);
    let chain = &chain[..chain.iter().position(|h| h.skips(host)).unwrap_or(chain.len())];
    if chain.is_empty() {
        return Ok(Box::new(connect_allowed(target, policy).await?));
    }
    if !policy.allows(host, None) {
        return Err(denied(format!("{target}: destination not allowed")));
    }
    // A failed node is marked and the next attempt picks around it, while there are others.
    let attempts = chain.iter().map(|h| h.nodes.len()).max().unwrap_or(1).min(3);
    let mut last = None;
    for _ in 0..attempts {
        let picks: Vec<usize> = chain.iter().map(Hop::pick).collect();
        match dial_once(chain, &picks, target).await {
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
async fn dial_once(chain: &[Hop], picks: &[usize], target: &str) -> Result<Stream, (Option<usize>, io::Error)> {
    let node = |i: usize| &chain[i].nodes[picks[i]];
    let mut s: Stream = Box::new(connect(&node(0).addr).await.map_err(|e| (Some(0), e))?);
    for i in 0..chain.len() {
        let n = node(i);
        if let Some(cfg) = &n.client_tls {
            s = tls::connect(cfg, n, s).await.map_err(|e| (Some(i), e))?;
        }
        let last = i + 1 == chain.len();
        let next = if last { target } else { &node(i + 1).addr };
        let res = match n.scheme.as_str() {
            "http" => http_connect(&mut s, n, next).await,
            _ => socks5_connect(&mut s, n, next).await,
        };
        if let Err(e) = res {
            // ConnectionRefused: the hop answered, but could not reach `next`.
            let blame = match (is_denied(&e), e.kind() == io::ErrorKind::ConnectionRefused) {
                (true, _) => None,
                (false, true) => (!last).then_some(i + 1),
                (false, false) => Some(i),
            };
            return Err((blame, e));
        }
    }
    Ok(s)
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
    let mut req = vec![5, 1, 0];
    encode_addr(&mut req, target)?;
    send(s, &req).await?;
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await?;
    if h[1] != 0 {
        let msg = format!("socks5 {}: connect {target} failed (code {})", node.addr, h[1]);
        return Err(if h[1] == 2 { denied(msg) } else { refused(msg) });
    }
    read_addr(s, h[3]).await?;
    Ok(())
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
