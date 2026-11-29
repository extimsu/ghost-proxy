//! Ghost-Proxy: a Rust port of the core of go-gost/gost.
//! HTTP / SOCKS5 / auto proxy, TLS, TCP port forwarding, multi-hop proxy chains.

use socket2::{SockRef, TcpKeepalive};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{env, io};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, copy_bidirectional_with_sizes,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

const USAGE: &str = "\
Usage: ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...]
       ghost-proxy -h | --help | -V | --version

Proxy listeners (auto/http/socks5/https) require credentials: put user:pass@ in
the node, or set GHOST_AUTH=user:pass (preferred: not visible in `ps`).
Passwords must be at least 12 characters.

Listen nodes (-L):
  [auto://][user:pass@][host]:port              HTTP + SOCKS5 on one port (auto-detected)
  http://[user:pass@][host]:port                HTTP proxy (CONNECT + plain HTTP)
  socks5://[user:pass@][host]:port              SOCKS5 proxy (CONNECT)
  https://[user:pass@][host]:port?certFile=PEM&keyFile=PEM
                                                HTTP proxy over TLS 1.3 (also socks5+tls://)
  tcp://[host]:port/target-host:port            TCP port forwarding

Chain nodes (-F), traversed in order:
  http://[user:pass@]host:port
  socks5://[user:pass@]host:port
  https://[user:pass@]host:port[?caFile=PEM]    TLS hop (also socks5+tls://); without
                                                caFile the server must have a public CA cert

Examples:
  GHOST_AUTH=alice:correct-horse-battery ghost-proxy -L :8080
  GHOST_AUTH=... ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'
  GHOST_AUTH=... ghost-proxy -L :8080 -F 'https://u:p@vps.example.com:8443?caFile=cert.pem'
  ghost-proxy -L tcp://:2222/192.168.1.10:22 -F socks5://jump:1080";

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEAD: u64 = 16 * 1024;
const MAX_CONNS: usize = 4096;
const MAX_HANDSHAKES_PER_IP: u32 = 128;
// ponytail: 64 KiB = ~5x the 8 KiB default on loopback; 256 KiB is ~2x more but 2 GiB at MAX_CONNS.
const COPY_BUF: usize = 64 * 1024;
const MIN_PASSWORD: usize = 12;
const MAX_AUTH_FAILS: u32 = 5;
const BAN_TIME: Duration = Duration::from_secs(60);
// Dead peers (cable pulled, NAT entry expired) are dropped after ~90 s instead of holding a slot forever.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default)]
struct Node {
    scheme: String, // base protocol: auto | http | socks5 | tcp
    tls: bool,
    auth: Option<(String, String)>,
    addr: String,
    target: Option<String>,
    params: Vec<(String, String)>, // cert / key / ca
    server_tls: Option<tls::Server>,
    client_tls: Option<tls::Client>,
}

impl Node {
    fn parse(s: &str) -> Result<Node, String> {
        let (scheme, rest) = s.split_once("://").unwrap_or(("auto", s));
        let scheme = scheme.to_ascii_lowercase();
        let (scheme, tls) = match scheme.as_str() {
            "https" => ("http", true),
            s => s.strip_suffix("+tls").map_or((s, false), |b| (b, true)),
        };
        let scheme = if scheme == "socks" { "socks5" } else { scheme }.to_string();
        let (auth, hostpart) = match rest.rsplit_once('@') {
            Some((a, h)) => {
                let (u, p) = a.split_once(':').unwrap_or((a, ""));
                if u.len() > 255 || p.len() > 255 {
                    return Err(format!("credentials too long in {s:?}"));
                }
                (Some((u.to_string(), p.to_string())), h)
            }
            None => (None, rest),
        };
        let (hostpart, query) = hostpart.split_once('?').unwrap_or((hostpart, ""));
        let mut params = Vec::new();
        for kv in query.split('&').filter(|kv| !kv.is_empty()) {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| format!("bad parameter {kv:?} in {s:?}"))?;
            let k = match k {
                "certFile" | "cert" => "cert",
                "keyFile" | "key" => "key",
                "caFile" | "ca" => "ca",
                _ => return Err(format!("unknown parameter {k:?} in {s:?}")),
            };
            params.push((k.to_string(), v.to_string()));
        }
        let (addr, target) = match hostpart.split_once('/') {
            Some((a, t)) if !t.is_empty() => (a, Some(t.to_string())),
            Some((a, _)) => (a, None),
            None => (hostpart, None),
        };
        if split_host_port(addr).is_none() {
            return Err(format!("invalid host:port in {s:?}"));
        }
        let addr = if addr.starts_with(':') {
            format!("0.0.0.0{addr}")
        } else {
            addr.to_string()
        };
        Ok(Node {
            scheme,
            tls,
            auth,
            addr,
            target,
            params,
            ..Default::default()
        })
    }

    fn name(&self) -> String {
        match (self.scheme.as_str(), self.tls) {
            ("http", true) => "https".into(),
            (s, true) => format!("{s}+tls"),
            (s, false) => s.into(),
        }
    }

    #[cfg_attr(not(feature = "tls"), allow(dead_code))] // only the TLS module reads parameters
    fn param(&self, k: &str) -> Option<&str> {
        self.params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.as_str())
    }

    fn auth_token(&self) -> Option<String> {
        self.auth.as_ref().map(|(u, p)| base64(format!("{u}:{p}").as_bytes()))
    }
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

fn split_host_port(s: &str) -> Option<(&str, u16)> {
    let (h, p) = s.rsplit_once(':')?;
    Some((h.trim_start_matches('[').trim_end_matches(']'), p.parse().ok()?))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = |i: usize| *c.get(i).unwrap_or(&0) as u32;
        let n = b(0) << 16 | b(1) << 8 | b(2);
        for i in 0..4 {
            out.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Constant-time compare; running time depends only on `given`, not on the secret.
fn ct_eq(given: &[u8], secret: &[u8]) -> bool {
    let mut d = given.len() ^ secret.len();
    for (i, x) in given.iter().enumerate() {
        d |= (x ^ secret.get(i).copied().unwrap_or(0)) as usize;
    }
    d == 0
}

fn auth_failed(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg)
}

/// Write and flush: TLS streams hold data back until flushed.
async fn send<S: AsyncWrite + Unpin + ?Sized>(s: &mut S, b: &[u8]) -> io::Result<()> {
    s.write_all(b).await?;
    s.flush().await
}

fn tune(s: &TcpStream) {
    let _ = s.set_nodelay(true);
    let sock = SockRef::from(s);
    let ka = TcpKeepalive::new()
        .with_time(KEEPALIVE_IDLE)
        .with_interval(KEEPALIVE_INTERVAL)
        .with_retries(3);
    let _ = sock.set_tcp_keepalive(&ka);
    // Also drop peers that stop ACKing data we sent (keepalive only covers idle connections).
    #[cfg(target_os = "linux")]
    let _ = sock.set_tcp_user_timeout(Some(KEEPALIVE_IDLE + 3 * KEEPALIVE_INTERVAL));
}

// ---------- TLS (cargo feature "tls", on by default) ----------

#[cfg(feature = "tls")]
mod tls {
    use super::{Node, Stream, err, split_host_port};
    use std::{io, sync::Arc};
    use tokio::net::TcpStream;
    use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
    use tokio_rustls::rustls::{self, ClientConfig, RootCertStore, ServerConfig};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    pub type Server = Arc<ServerConfig>;
    pub type Client = Arc<ClientConfig>;

    fn load_certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
        let certs: Vec<_> = CertificateDer::pem_file_iter(path)
            .and_then(|i| i.collect())
            .map_err(|e| format!("{path}: {e}"))?;
        if certs.is_empty() {
            return Err(format!("{path}: no certificates found"));
        }
        Ok(certs)
    }

    /// Load the listener's certificate and store the TLS config on the node.
    pub fn setup_server(n: &mut Node) -> Result<(), String> {
        n.server_tls = Some(server(n)?);
        Ok(())
    }

    /// Build the chain hop's trust store and store the TLS config on the node.
    pub fn setup_client(n: &mut Node) -> Result<(), String> {
        n.client_tls = Some(client(n)?);
        Ok(())
    }

    fn server(n: &Node) -> Result<Server, String> {
        let (Some(cert), Some(key), None) = (n.param("cert"), n.param("key"), n.param("ca")) else {
            return Err(format!(
                "{}://{} needs certFile= and keyFile= (and no caFile=)",
                n.name(),
                n.addr
            ));
        };
        let certs = load_certs(cert)?;
        let pkey = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("{key}: {e}"))?;
        let mut cfg = ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(certs, pkey)
            .map_err(|e| format!("{cert}: {e}"))?;
        if n.scheme == "http" {
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
        Ok(Arc::new(cfg))
    }

    fn client(n: &Node) -> Result<Client, String> {
        if n.param("cert").is_some() || n.param("key").is_some() {
            return Err(format!("chain node {}: only caFile= is allowed", n.addr));
        }
        let mut roots = RootCertStore::empty();
        match n.param("ca") {
            Some(ca) => {
                for c in load_certs(ca)? {
                    roots.add(c).map_err(|e| format!("{ca}: {e}"))?;
                }
            }
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        let mut cfg = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        if n.scheme == "http" {
            cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
        Ok(Arc::new(cfg))
    }

    pub async fn accept(cfg: &Server, c: TcpStream) -> io::Result<Stream> {
        let s = TlsAcceptor::from(cfg.clone())
            .accept(c)
            .await
            .map_err(|e| err(format!("tls: {e}")))?;
        Ok(Box::new(s))
    }

    pub async fn connect(cfg: &Client, node: &Node, s: Stream) -> io::Result<Stream> {
        let host = split_host_port(&node.addr).map_or("", |(h, _)| h);
        let name =
            ServerName::try_from(host.to_string()).map_err(|_| err(format!("tls {}: bad server name", node.addr)))?;
        let s = TlsConnector::from(cfg.clone())
            .connect(name, s)
            .await
            .map_err(|e| err(format!("tls {}: {e}", node.addr)))?;
        Ok(Box::new(s))
    }
}

/// Built without TLS: the config types are uninhabited, so Node never holds one and the
/// TLS branches in dial()/handshake() compile to nothing.
#[cfg(not(feature = "tls"))]
mod tls {
    use super::{Node, Stream};
    use std::convert::Infallible;
    use std::io;
    use tokio::net::TcpStream;

    pub type Server = Infallible;
    pub type Client = Infallible;
    const OFF: &str = "this binary was built without TLS support (cargo feature \"tls\")";

    pub fn setup_server(_: &mut Node) -> Result<(), String> {
        Err(OFF.into())
    }
    pub fn setup_client(_: &mut Node) -> Result<(), String> {
        Err(OFF.into())
    }
    pub async fn accept(cfg: &Server, _: TcpStream) -> io::Result<Stream> {
        match *cfg {}
    }
    pub async fn connect(cfg: &Client, _: &Node, _: Stream) -> io::Result<Stream> {
        match *cfg {}
    }
}

// ---------- abuse limits ----------

static CONNS: Semaphore = Semaphore::const_new(MAX_CONNS);
// Failures per client; MAX_AUTH_FAILS bans it until BAN_TIME after the last one.
static FAILS: LazyLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = LazyLock::new(Default::default);
// Handshakes in progress per client, so one address cannot fill CONNS with slow clients.
static HANDSHAKES: LazyLock<Mutex<HashMap<IpAddr, u32>>> = LazyLock::new(Default::default);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One client = one IPv4 address or one IPv6 /64 (what a single host usually gets).
fn ban_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.into(),
            None => Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64)).into(),
        },
        v4 => v4,
    }
}

fn banned(ip: IpAddr) -> bool {
    let mut m = lock(&FAILS);
    let k = ban_key(ip);
    match m.get(&k) {
        Some(&(n, t)) if t.elapsed() < BAN_TIME => n >= MAX_AUTH_FAILS,
        Some(_) => {
            m.remove(&k); // expired
            false
        }
        None => false,
    }
}

fn record_fail(ip: IpAddr) {
    let mut m = lock(&FAILS);
    if m.len() >= 65536 {
        m.retain(|_, (_, t)| t.elapsed() < BAN_TIME);
        if m.len() >= 65536 {
            return; // ponytail: table full under a distributed attack; rely on password strength
        }
    }
    let e = m.entry(ban_key(ip)).or_insert((0, Instant::now()));
    if e.1.elapsed() >= BAN_TIME {
        e.0 = 0;
    }
    *e = (e.0 + 1, Instant::now());
}

struct HandshakeSlot(IpAddr);

impl HandshakeSlot {
    fn take(ip: IpAddr) -> Option<HandshakeSlot> {
        let k = ban_key(ip);
        let mut m = lock(&HANDSHAKES);
        let n = m.entry(k).or_insert(0);
        if *n >= MAX_HANDSHAKES_PER_IP {
            return None;
        }
        *n += 1;
        Some(HandshakeSlot(k))
    }
}

impl Drop for HandshakeSlot {
    fn drop(&mut self) {
        let mut m = lock(&HANDSHAKES);
        if let Some(n) = m.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                m.remove(&self.0);
            }
        }
    }
}

// ---------- client side: dialing through the chain ----------

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Stream = Box<dyn Io>;

async fn connect(addr: &str) -> io::Result<TcpStream> {
    let s = timeout(DIAL_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| err(format!("dial {addr}: timed out")))??;
    tune(&s);
    Ok(s)
}

async fn dial(chain: &[Node], target: &str) -> io::Result<Stream> {
    let Some(first) = chain.first() else {
        return Ok(Box::new(connect(target).await?));
    };
    let mut s: Stream = Box::new(connect(&first.addr).await?);
    for (i, node) in chain.iter().enumerate() {
        if let Some(cfg) = &node.client_tls {
            s = tls::connect(cfg, node, s).await?;
        }
        let next = chain.get(i + 1).map_or(target, |n| n.addr.as_str());
        match node.scheme.as_str() {
            "http" => http_connect(&mut s, node, next).await?,
            _ => socks5_connect(&mut s, node, next).await?,
        }
    }
    Ok(s)
}

async fn http_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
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
        if head.len() as u64 > MAX_HEAD {
            return Err(err("http: response head too large"));
        }
        head.push(s.read_u8().await?);
    }
    let head = String::from_utf8_lossy(&head);
    if head.split_whitespace().nth(1) != Some("200") {
        let status = head.lines().next().unwrap_or("");
        return Err(err(format!("http {}: CONNECT {target} refused: {status}", node.addr)));
    }
    Ok(())
}

async fn socks5_connect<S: AsyncRead + AsyncWrite + Unpin + ?Sized>(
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
        return Err(err(format!(
            "socks5 {}: connect {target} failed (code {})",
            node.addr, h[1]
        )));
    }
    read_addr(s, h[3]).await?;
    Ok(())
}

fn encode_addr(buf: &mut Vec<u8>, target: &str) -> io::Result<()> {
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

async fn read_addr<S: AsyncRead + Unpin + ?Sized>(s: &mut S, atyp: u8) -> io::Result<String> {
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

// ---------- server side ----------

type Session = (Stream, Stream, String);

async fn serve(listener: TcpListener, node: Arc<Node>, chain: Arc<Vec<Node>>) {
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
        // Drop silently: no handshake, no work for a locked-out or flooding client.
        if banned(peer.ip()) {
            continue;
        }
        let Some(slot) = HandshakeSlot::take(peer.ip()) else {
            continue;
        };
        let (node, chain) = (node.clone(), chain.clone());
        tokio::spawn(async move {
            let _permit = permit;
            tune(&client);
            let res = timeout(HANDSHAKE_TIMEOUT, handshake(client, &node, &chain)).await;
            drop(slot);
            match res {
                Ok(Ok((mut c, mut u, target))) => {
                    eprintln!("{peer} -> {}://{} -> {target}", node.name(), node.addr);
                    let _ = copy_bidirectional_with_sizes(&mut c, &mut u, COPY_BUF, COPY_BUF).await;
                }
                Ok(Err(e)) => {
                    if e.kind() == io::ErrorKind::PermissionDenied {
                        record_fail(peer.ip());
                    }
                    eprintln!("{peer}: {e}")
                }
                Err(_) => eprintln!("{peer}: handshake timed out"),
            }
        });
    }
}

async fn handshake(c: TcpStream, node: &Node, chain: &[Node]) -> io::Result<Session> {
    if let Some(cfg) = &node.server_tls {
        let c = tls::accept(cfg, c).await?;
        return match node.scheme.as_str() {
            "http" => http_serve(c, node, chain).await,
            _ => socks5_serve(c, node, chain).await,
        };
    }
    let scheme = match node.scheme.as_str() {
        "auto" => {
            let mut b = [0u8];
            c.peek(&mut b).await?;
            if b[0] == 5 { "socks5" } else { "http" }
        }
        s => s,
    };
    match scheme {
        "tcp" => {
            let target = node.target.clone().unwrap_or_default();
            let u = dial(chain, &target).await?;
            Ok((Box::new(c), u, target))
        }
        "http" => http_serve(Box::new(c), node, chain).await,
        _ => socks5_serve(Box::new(c), node, chain).await,
    }
}

async fn http_serve(c: Stream, node: &Node, chain: &[Node]) -> io::Result<Session> {
    const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let mut r = BufReader::new(c);
    let mut lines = Vec::new();
    let mut total = 0;
    loop {
        let mut line = String::new();
        let n = (&mut r).take(MAX_HEAD - total).read_line(&mut line).await?;
        if n == 0 {
            return Err(err("http: truncated or oversized request head"));
        }
        total += n as u64;
        let line = line.trim_end_matches(['\r', '\n']);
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

    if let Some(tok) = node.auth_token() {
        let given = header("proxy-authorization")
            .and_then(|v| v.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("basic"))
            .map(|(_, t)| t.trim());
        if !given.is_some_and(|v| ct_eq(v.as_bytes(), tok.as_bytes())) {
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

    let mut u = match dial(chain, &target).await {
        Ok(u) => u,
        Err(e) => {
            send(
                r.get_mut(),
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
            return Err(e);
        }
    };
    match head {
        Some(h) => u.write_all(h.as_bytes()).await?,
        None => send(r.get_mut(), b"HTTP/1.1 200 Connection established\r\n\r\n").await?,
    }
    send(&mut u, r.buffer()).await?; // bytes the client sent past the head
    Ok((r.into_inner(), u, target))
}

async fn socks5_serve(mut c: Stream, node: &Node, chain: &[Node]) -> io::Result<Session> {
    let mut h = [0u8; 2];
    c.read_exact(&mut h).await?;
    if h[0] != 5 {
        return Err(err(format!("socks: unsupported version {}", h[0])));
    }
    let mut methods = vec![0u8; h[1] as usize];
    c.read_exact(&mut methods).await?;
    let want = if node.auth.is_some() { 2 } else { 0 };
    if !methods.contains(&want) {
        send(&mut c, &[5, 0xff]).await?;
        return Err(err("socks5: no acceptable auth method"));
    }
    send(&mut c, &[5, want]).await?;

    if let Some((user, pass)) = &node.auth {
        let ver = c.read_u8().await?;
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut p = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut p).await?;
        let ok = ver == 1 && ct_eq(&u, user.as_bytes()) & ct_eq(&p, pass.as_bytes());
        send(&mut c, &[1, !ok as u8]).await?;
        if !ok {
            return Err(auth_failed("socks5: authentication failed"));
        }
    }

    let mut req = [0u8; 4];
    c.read_exact(&mut req).await?;
    let target = read_addr(&mut c, req[3]).await?;
    let reply = |code: u8| [5, code, 0, 1, 0, 0, 0, 0, 0, 0];
    if req[1] != 1 {
        // ponytail: CONNECT only; BIND / UDP ASSOCIATE answer "command not supported".
        send(&mut c, &reply(7)).await?;
        return Err(err(format!("socks5: unsupported command {}", req[1])));
    }
    let u = match dial(chain, &target).await {
        Ok(u) => u,
        Err(e) => {
            send(&mut c, &reply(5)).await?;
            return Err(e);
        }
    };
    send(&mut c, &reply(0)).await?;
    Ok((c, u, target))
}

// ---------- main ----------

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}\n\n{USAGE}");
    std::process::exit(2)
}

#[tokio::main]
async fn main() {
    let (mut listen, mut chain) = (Vec::new(), Vec::new());
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let list = match flag.as_str() {
            "-L" => &mut listen,
            "-F" => &mut chain,
            "-h" | "--help" => return println!("{USAGE}"),
            "-V" | "--version" => return println!("ghost-proxy {}", env!("CARGO_PKG_VERSION")),
            f => die(&format!("unknown flag {f}")),
        };
        let v = args.next().unwrap_or_else(|| die(&format!("{flag} needs a value")));
        list.push(Node::parse(&v).unwrap_or_else(|e| die(&e)));
    }
    if listen.is_empty() {
        die("at least one -L is required");
    }
    let env_auth = env::var("GHOST_AUTH").ok().map(|a| match a.split_once(':') {
        Some((u, p)) => (u.to_string(), p.to_string()),
        None => die("GHOST_AUTH must be user:pass"),
    });
    for n in &mut listen {
        match (n.scheme.as_str(), n.tls) {
            ("auto", true) => die("auto mode cannot use TLS: use https:// or socks5+tls://"),
            ("auto" | "http" | "socks5", _) => {
                if n.auth.is_none() {
                    n.auth = env_auth.clone();
                }
                match &n.auth {
                    None => die(&format!(
                        "{}://{} has no credentials: add user:pass@ or set GHOST_AUTH",
                        n.name(),
                        n.addr
                    )),
                    Some((u, _)) if u.is_empty() || u.len() > 255 => die("username must be 1-255 bytes"),
                    Some((_, p)) if p.len() < MIN_PASSWORD || p.len() > 255 => {
                        die(&format!("password must be {MIN_PASSWORD}-255 bytes"))
                    }
                    Some(_) => {}
                }
            }
            ("tcp", false) if n.target.as_deref().and_then(split_host_port).is_some() => {}
            ("tcp", false) => die("tcp:// listener needs a /host:port target"),
            _ => die(&format!("unsupported listener scheme {}", n.name())),
        }
        if n.tls {
            tls::setup_server(n).unwrap_or_else(|e| die(&e));
        } else if !n.params.is_empty() {
            die(&format!(
                "certFile/keyFile need a TLS scheme (https:// or socks5+tls://), not {}://",
                n.name()
            ));
        }
    }
    for n in &mut chain {
        if !["http", "socks5"].contains(&n.scheme.as_str()) {
            die(&format!("unsupported chain scheme {}", n.name()));
        }
        if n.tls {
            tls::setup_client(n).unwrap_or_else(|e| die(&e));
        } else if !n.params.is_empty() {
            die(&format!(
                "caFile needs a TLS scheme (https:// or socks5+tls://), not {}://",
                n.name()
            ));
        }
    }

    let chain = Arc::new(chain);
    for node in listen {
        let l = TcpListener::bind(&node.addr)
            .await
            .unwrap_or_else(|e| die(&format!("bind {}: {e}", node.addr)));
        eprintln!("listening {}://{}", node.name(), node.addr);
        tokio::spawn(serve(l, Arc::new(node), chain.clone()));
    }

    // PID 1 in a container ignores SIGTERM unless handled.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn spawn(node: &str, chain: &[String]) -> String {
        let mut n = Node::parse(node).unwrap();
        if n.tls {
            tls::setup_server(&mut n).unwrap();
        }
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        n.addr = l.local_addr().unwrap().to_string();
        let chain = chain
            .iter()
            .map(|c| {
                let mut c = Node::parse(c).unwrap();
                if c.tls {
                    tls::setup_client(&mut c).unwrap();
                }
                c
            })
            .collect();
        let addr = n.addr.clone();
        tokio::spawn(serve(l, Arc::new(n), Arc::new(chain)));
        addr
    }

    #[test]
    fn parse() {
        let n = Node::parse("socks5://u:p@w@:1080").unwrap();
        assert_eq!(
            (n.scheme.as_str(), n.tls, n.auth),
            ("socks5", false, Some(("u".into(), "p@w".into())))
        );
        assert_eq!((n.addr.as_str(), n.target), ("0.0.0.0:1080", None));
        let n = Node::parse("tcp://:8080/10.0.0.1:80").unwrap();
        assert_eq!(
            (n.addr.as_str(), n.target.as_deref()),
            ("0.0.0.0:8080", Some("10.0.0.1:80"))
        );
        assert_eq!(Node::parse(":8080").unwrap().scheme, "auto");
        assert!(Node::parse("http://nohost").is_err());
        let n = Node::parse("HTTPS://u:p?x@[::1]:8443?certFile=/c.pem&keyFile=/k.pem").unwrap();
        assert_eq!(
            (n.scheme.as_str(), n.tls, n.addr.as_str()),
            ("http", true, "[::1]:8443")
        );
        assert_eq!(
            (n.auth.clone().unwrap().1.as_str(), n.param("cert"), n.param("key")),
            ("p?x", Some("/c.pem"), Some("/k.pem"))
        );
        assert_eq!(Node::parse("socks+tls://h:1").unwrap().name(), "socks5+tls");
        assert!(Node::parse("https://:1?cert_file=x").is_err());
        assert_eq!(base64(b"u:p"), "dTpw");
        assert_eq!(base64(b"ab"), "YWI=");
        assert!(ct_eq(b"secret", b"secret"));
        assert!(!ct_eq(b"secre", b"secret") && !ct_eq(b"secretx", b"secret") && !ct_eq(b"secreT", b"secret"));
        assert!(!ct_eq(b"", b"secret"));
        assert_eq!(
            ban_key("2001:db8::1".parse().unwrap()),
            ban_key("2001:db8::ffff:1".parse().unwrap())
        );
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let slots: Vec<_> = (0..MAX_HANDSHAKES_PER_IP)
            .map(|_| HandshakeSlot::take(ip).unwrap())
            .collect();
        assert!(HandshakeSlot::take(ip).is_none());
        drop(slots);
        assert!(HandshakeSlot::take(ip).is_some() && !lock(&HANDSHAKES).contains_key(&ip));
    }

    #[tokio::test]
    async fn end_to_end() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_addr = echo.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = echo.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });

        // tcp forward -> socks5 (auto) -> http (auth) [-> https (auth) -> socks5+tls (auth)] -> echo
        let http = spawn("http://u:p@:0", &[]).await;
        let auto = spawn(":0", &[]).await;
        #[cfg_attr(not(feature = "tls"), allow(unused_mut))]
        let mut hops = vec![format!("socks5://{auto}"), format!("http://u:p@{http}")];
        #[cfg(feature = "tls")]
        let tls_dir = {
            // self-signed cert for "localhost", used as its own CA by the chain
            let dir = env::temp_dir().join(format!("ghost-proxy-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
            let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
            std::fs::write(&cert, ck.cert.pem()).unwrap();
            std::fs::write(&key, ck.signing_key.serialize_pem()).unwrap();
            let (cert, key) = (cert.display(), key.display());
            let https = spawn(&format!("https://u:p@:0?certFile={cert}&keyFile={key}"), &[]).await;
            let stls = spawn(&format!("socks5+tls://u:p@:0?certFile={cert}&keyFile={key}"), &[]).await;
            let local = |a: &str| a.replace("127.0.0.1", "localhost");
            hops.push(format!("https://u:p@{}?caFile={cert}", local(&https)));
            hops.push(format!("socks5+tls://u:p@{}?caFile={cert}", local(&stls)));

            // a TLS hop without the right CA (public roots only) fails instead of trusting the server
            let untrusted = spawn(
                &format!("tcp://:0/{echo_addr}"),
                &[format!("https://u:p@{}", local(&https))],
            )
            .await;
            let mut s = TcpStream::connect(&untrusted).await.unwrap();
            assert!(s.read_u8().await.is_err());
            dir.clone()
        };
        let tcp = spawn(&format!("tcp://:0/{echo_addr}"), &hops).await;
        let mut s = TcpStream::connect(&tcp).await.unwrap();
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");

        // plain HTTP proxying rewrites to origin-form; echo reflects it back
        let mut s = TcpStream::connect(&auto).await.unwrap();
        let req =
            format!("GET http://{echo_addr}/x HTTP/1.1\r\nHost: {echo_addr}\r\nProxy-Connection: keep-alive\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = [0u8; 17];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"GET /x HTTP/1.1\r\n");

        // auth is enforced on both protocols
        let bad_http = Node::parse(&format!("http://u:bad@{http}")).unwrap();
        assert!(
            http_connect(&mut TcpStream::connect(&http).await.unwrap(), &bad_http, &echo_addr)
                .await
                .is_err()
        );
        let socks = spawn("socks5://u:p@:0", &[]).await;
        let good = Node::parse(&format!("socks5://u:p@{socks}")).unwrap();
        let bad = Node::parse(&format!("socks5://u:x@{socks}")).unwrap();
        socks5_connect(&mut TcpStream::connect(&socks).await.unwrap(), &good, &echo_addr)
            .await
            .unwrap();
        assert!(
            socks5_connect(&mut TcpStream::connect(&socks).await.unwrap(), &bad, &echo_addr)
                .await
                .is_err()
        );

        // smuggling vectors are rejected with 400
        for evil in ["X: a\rTransfer-Encoding: chunked", " folded", "X: a\0b"] {
            let mut s = TcpStream::connect(&auto).await.unwrap();
            s.write_all(format!("GET http://{echo_addr}/ HTTP/1.1\r\n{evil}\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut buf = [0u8; 12];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"HTTP/1.1 400", "{evil:?}");
        }

        // lowercase "basic" scheme is accepted
        let mut s = TcpStream::connect(&http).await.unwrap();
        s.write_all(format!("CONNECT {echo_addr} HTTP/1.1\r\nProxy-Authorization: basic dTpw\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = [0u8; 12];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"HTTP/1.1 200");

        // 2 failures so far; after MAX_AUTH_FAILS even correct credentials are refused
        for _ in 2..MAX_AUTH_FAILS {
            assert!(
                socks5_connect(&mut TcpStream::connect(&socks).await.unwrap(), &bad, &echo_addr)
                    .await
                    .is_err()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await; // let the server record the last failure
        assert!(
            socks5_connect(&mut TcpStream::connect(&socks).await.unwrap(), &good, &echo_addr)
                .await
                .is_err()
        );
        lock(&FAILS).clear();
        socks5_connect(&mut TcpStream::connect(&socks).await.unwrap(), &good, &echo_addr)
            .await
            .unwrap();
        #[cfg(feature = "tls")]
        let _ = std::fs::remove_dir_all(&tls_dir);
    }
}
