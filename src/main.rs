//! Ghost-Proxy: a Rust port of the core of go-gost/gost.
//! HTTP / SOCKS5 / auto proxy, TLS, TCP port forwarding, multi-hop proxy chains.

/// A log line on stderr in one write. Stderr is unbuffered and `eprintln!` writes every piece of
/// the line separately, under a lock all threads share: at a few thousand tunnels a second that
/// lock, not the proxying, was the limit.
macro_rules! log {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let mut line = format!($($t)*);
        line.push('\n');
        let _ = std::io::stderr().lock().write_all(line.as_bytes()); // whole lines, even if split
    }};
}

mod client;
#[cfg(feature = "yaml")]
mod config;
mod forward;
mod http2;
mod kcp;
mod limits;
mod metrics;
mod mux;
mod node;
mod passwd;
mod quic;
mod rules;
mod server;
mod ssh;
mod tls;
mod udp;
mod ws;

pub use client::*;
pub use forward::*;
pub use limits::*;
pub use metrics::*;
pub use node::*;
pub use rules::*;
pub use server::*;
pub use udp::*;

use socket2::{SockRef, TcpKeepalive};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{env, io};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, copy_bidirectional_with_sizes,
};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;
use tokio::time::timeout;

const USAGE: &str = "\
Usage: ghost-proxy -L <listen-node> [-L ...] [-F <chain-node> ...] [-metrics [host]:port]
       ghost-proxy -C <config.yaml> [-metrics [host]:port]
       ghost-proxy -hash < password-file    (prints an argon2id hash of the password)
       ghost-proxy -h | --help | -V | --version

Proxy listeners (auto/http/socks5/https) require credentials: put user:pass@ in
the node, list users in authFile=, or set GHOST_AUTH=user:pass (preferred over
user:pass@: not visible in `ps`). Passwords must be at least 12 characters.
In authFile= and GHOST_AUTH a password may be stored as its hash from -hash.

Listen nodes (-L):
  [auto://][user:pass@][host]:port              HTTP + SOCKS5 on one port (auto-detected)
  http://[user:pass@][host]:port                HTTP proxy (CONNECT + plain HTTP)
  socks5://[user:pass@][host]:port              SOCKS5 proxy (CONNECT; UDP with udp=true,
                                                BIND / rtcp:// servers with bind=true)
  https://[user:pass@][host]:port?certFile=PEM&keyFile=PEM
                                                HTTP proxy over TLS 1.3 (also socks5+tls://)
  tcp://[host]:port/target-host:port            TCP port forwarding; several targets
                                                (a:1,b:1) fail over / balance (strategy=)
  udp://[host]:port/target-host:port[?ttl=60s]  UDP port forwarding; with -F, through a chain
                                                whose last hop is socks5 (udp=true there)
  rtcp://[host]:port/target-host:port           remote forwarding: the last -F hop (socks5,
                                                bind=true) listens on port, connections come
                                                back here and go to target
  tcp://:8000-8010/host:9000-9010               a port range (up to 1024) maps port by port
  sshd://[user:pass@][host]:port?privateKeyFile=KEY
                                                SSH server for port forwarding (ssh -L /
                                                direct-tcpip; no shell); authorizedKeys=FILE
                                                lets these keys in (user:pass then optional)

Transports (proxy listeners and chain nodes): scheme+transport, e.g. socks5+wss://
  tls                      TLS 1.3 (https:// = http+tls://)
  ws, wss                  WebSocket, plain or over TLS; path=/ws (default), host= (-F only)
  mws, mwss                WebSocket with smux multiplexing: one connection for many tunnels
  h2, h2c                  HTTP/2 streams over one connection, over TLS or cleartext; each
                           tunnel is a CONNECT, or a GET of path= when it is set
  quic                     QUIC streams over one UDP connection (TLS 1.3; first hop only)
  kcp                      KCP over UDP (AES, kcp.key= shared secret), smux streams on one
                           session (first hop only); kcp.crypt=aes|aes-192|aes-128|none,
                           kcp.mode=normal|fast|fast2|fast3, kcp.mtu=, kcp.sndwnd=, kcp.rcvwnd=,
                           kcp.nocomp=true (no snappy compression)
  A bare ws:// (wss, mws, mwss, h2, h2c, quic, kcp) is auto on -L and http on -F, as in gost.

Listener parameters (?k=v&...):
  authFile=FILE            more users, one \"user password\" per line
  bypass=RULES             destinations clients may not reach; ~RULES: only these
  allowLocal=true          let clients reach this host (loopback, link-local); off by default
  admission=RULES          client addresses to drop; ~RULES: only these may connect
  limiter.in=SIZE          bandwidth limit from clients, whole listener (also limiter.out,
                           limiter.conn.in, limiter.conn.out per connection), e.g. 10MB
  climiter=N               at most N connections at once on this listener
  caFile=PEM               (TLS) require client certificates signed by these CAs
  RULES: comma-separated IPs, CIDRs, `private`, names, *.sub.domains, .domain-and-subs,
         or a file path starting with / or ./

Chain nodes (-F), traversed in order:
  http://[user:pass@]host:port
  socks5://[user:pass@]host:port
  https://[user:pass@]host:port[?caFile=PEM]    TLS hop (also socks5+tls://); without
                                                caFile the server must have a public CA cert;
                                                certFile=&keyFile= add a client certificate
  sshd://user[:pass]@host:port                  any SSH server that allows TCP forwarding;
                                                privateKeyFile=KEY (passphrase=), and the
                                                server's key: hostKey=SHA256:... or a public
                                                key, hostKeyFile= (default ~/.ssh/known_hosts),
                                                or insecureSkipHostKeyVerify=true
  scheme://[user:pass@]host1:port,host2:port    one hop, several nodes: failover / balancing

Chain node parameters:
  strategy=round|random|fifo   which node of a hop to use (fifo: the first that works)
  maxFails=N  failTimeout=30s  a node that failed N times in a row rests for failTimeout
  bypass=RULES                 targets that go around this hop and the ones after it

  -metrics [host]:port         Prometheus metrics at http://host:port/metrics
  -C FILE                      a gost v3 YAML or JSON config: services, chains, hops,
                               authers, bypasses, admissions, limiters, climiters, metrics
  A -F node without a scheme speaks HTTP.

Examples:
  GHOST_AUTH=alice:correct-horse-battery ghost-proxy -L :8080
  GHOST_AUTH=... ghost-proxy -L 'https://:8443?certFile=cert.pem&keyFile=key.pem'
  GHOST_AUTH=... ghost-proxy -L :8080 -F 'https://u:p@vps.example.com:8443?caFile=cert.pem'
  ghost-proxy -L 'http://:8080?authFile=/etc/ghost/users&bypass=private&limiter.conn.out=5MB'
  ghost-proxy -L :8080 -F 'socks5+tls://u:p@vps1:443,vps2:443?strategy=fifo&bypass=*.lan'
  ghost-proxy -L tcp://:2222/192.168.1.10:22 -F socks5://jump:1080
  GHOST_AUTH=... ghost-proxy -L :8080 -F 'sshd://me@bastion:22?privateKeyFile=~/.ssh/id_ed25519'
  ghost-proxy -L rtcp://:8022/127.0.0.1:22 -F socks5://u:p@vps:1080   # vps:8022 -> my ssh";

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
const MAX_TRACKED_CLIENTS: usize = 65536;
// Dead peers (cable pulled, NAT entry expired) are dropped after ~90 s instead of holding a slot forever.
const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);

pub fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// Padded standard base64, as HTTP Basic sends it; None if `s` is anything else.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let s = s.as_bytes();
    if !s.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for (k, q) in s.chunks(4).enumerate() {
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && k + 1 != s.len() / 4) {
            return None;
        }
        let mut n = 0u32;
        for &c in &q[..4 - pad] {
            n = n << 6 | BASE64.iter().position(|&t| t == c)? as u32;
        }
        out.extend_from_slice(&(n << (6 * pad)).to_be_bytes()[1..4 - pad]);
    }
    Some(out)
}

pub fn split_host_port(s: &str) -> Option<(&str, u16)> {
    let (h, p) = s.rsplit_once(':')?;
    Some((h.trim_start_matches('[').trim_end_matches(']'), p.parse().ok()?))
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = BASE64;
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
pub fn ct_eq(given: &[u8], secret: &[u8]) -> bool {
    let mut d = given.len() ^ secret.len();
    for (i, x) in given.iter().enumerate() {
        d |= (x ^ secret.get(i).copied().unwrap_or(0)) as usize;
    }
    d == 0
}

pub fn auth_failed(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg)
}

/// Write and flush: TLS streams hold data back until flushed.
pub async fn send<S: AsyncWrite + Unpin + ?Sized>(s: &mut S, b: &[u8]) -> io::Result<()> {
    s.write_all(b).await?;
    s.flush().await
}

pub fn tune(s: &TcpStream) {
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

// ---------- main ----------

const PROXY_PARAMS: &[&str] = &[
    "bypass",
    "admission",
    "allowLocal",
    "authFile",
    "limiter.in",
    "limiter.out",
    "limiter.conn.in",
    "limiter.conn.out",
    "climiter",
];
const CHAIN_PARAMS: &[&str] = &["bypass", "strategy", "maxFails", "failTimeout"];
const SOCKS_PARAMS: &[&str] = &["udp", "bind"];
const UDP_PARAMS: &[&str] = &["admission", "ttl", "strategy", "maxFails", "failTimeout"];
const FORWARD_PARAMS: &[&str] = &[
    "strategy",
    "maxFails",
    "failTimeout",
    "admission",
    "limiter.in",
    "limiter.out",
    "limiter.conn.in",
    "limiter.conn.out",
    "climiter",
];

/// Reject parameters that would be silently ignored where they were given.
fn check_params(n: &Node, allowed: &[&str], what: &str) {
    for k in &n.keys {
        if ["cert", "key", "ca"].contains(k) {
            if !n.tls {
                die(&format!(
                    "certFile/keyFile/caFile need a TLS scheme (https:// or socks5+tls://), not {}://",
                    n.name()
                ));
            }
        } else if !allowed.contains(k) {
            die(&format!("{k}= is not valid on {what}"));
        }
    }
}

fn die(msg: &str) -> ! {
    eprintln!("error: {msg}\n\n{USAGE}");
    std::process::exit(2)
}

/// What to run: listeners with the index of their chain, and the chains, hop by hop. Chain 0
/// is the -F chain; a config file names its chains.
pub struct Setup {
    pub listen: Vec<(Node, usize)>,
    pub chains: Vec<(String, Vec<Vec<Node>>)>,
    pub metrics: Option<String>,
}

/// `-hash`: the argon2id hash of the password on stdin (one line), for authFile= or GHOST_AUTH.
fn hash_stdin() {
    use std::io::IsTerminal;
    if io::stdin().is_terminal() {
        die(
            "-hash reads the password from a pipe, so that it is not echoed: read -rs p; printf %s \"$p\" | ghost-proxy -hash",
        );
    }
    let mut p = String::new();
    io::stdin()
        .read_line(&mut p)
        .unwrap_or_else(|e| die(&format!("stdin: {e}")));
    let p = p.strip_suffix('\n').unwrap_or(&p);
    let p = p.strip_suffix('\r').unwrap_or(p);
    if p.len() < MIN_PASSWORD || p.len() > 255 {
        die(&format!("password must be {MIN_PASSWORD}-255 bytes"));
    }
    println!("{}", passwd::hash(p.as_bytes()).unwrap_or_else(|e| die(&e.to_string())));
}

fn parse_node(v: &str) -> Node {
    Node::parse(v).unwrap_or_else(|e| die(&e))
}

/// Whether a proxy password to or from this node would cross the network readable: no TLS, QUIC or
/// keyed KCP, and an address other than loopback.
fn cleartext(n: &Node) -> bool {
    let open = match n.transport {
        Transport::Quic => false,
        // KCP with no key (or crypt=none) is encrypted with a key everyone knows
        Transport::Kcp => n.param("kcp.key").unwrap_or("").is_empty() || n.param("kcp.crypt") == Some("none"),
        _ => !n.tls,
    };
    let host = split_host_port(&n.addr).map_or("", |(h, _)| h);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let local = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    open && !local
}

fn check_listener(n: &mut Node, chain: &[Vec<Node>], env_auth: &Option<(String, String)>) {
    let last_socks5 = chain.last().is_some_and(|h| h.iter().all(|n| n.scheme == "socks5"));
    let targets_ok = |n: &Node| !n.targets.is_empty() && n.targets.iter().all(|t| split_host_port(t).is_some());
    if n.transport != Transport::Tcp && !["auto", "http", "socks5"].contains(&n.scheme.as_str()) {
        die(&format!("{}://: transports carry http, socks5 or auto only", n.name()));
    }
    let mut allowed: Vec<&str> = match (n.scheme.as_str(), n.tls) {
        ("auto", true) if n.transport == Transport::Tcp => {
            die("auto mode cannot use TLS: use https://, socks5+tls:// or wss://")
        }
        ("sshd", true) => die("sshd:// runs on TCP: no TLS or other transport"),
        ("auto" | "http" | "socks5" | "sshd", _) => {
            let keys_only = n.scheme == "sshd" && n.keys.contains(&"authorizedKeys");
            if n.users.is_empty() {
                n.users.extend(env_auth.iter().cloned());
                n.refresh_tokens();
            }
            if n.users.is_empty() && !keys_only {
                die(&format!(
                    "{}://{} has no credentials: add user:pass@, authFile= or set GHOST_AUTH",
                    n.name(),
                    n.addr
                ));
            }
            for (i, (u, p)) in n.users.iter().enumerate() {
                if u.is_empty() || u.len() > 255 {
                    die("username must be 1-255 bytes");
                }
                if passwd::is_hash(p) {
                    passwd::check_hash(p).unwrap_or_else(|e| die(&format!("user {u:?}: {e}")));
                } else if p.len() < MIN_PASSWORD || p.len() > 255 {
                    die(&format!("password must be {MIN_PASSWORD}-255 bytes (user {u:?})"));
                }
                if n.users[..i].iter().any(|(other, _)| other == u) {
                    die(&format!("user {u:?} is listed twice"));
                }
            }
            PROXY_PARAMS.to_vec()
        }
        ("tcp", false) if targets_ok(n) => FORWARD_PARAMS.to_vec(),
        ("udp", false) if targets_ok(n) => UDP_PARAMS.to_vec(),
        ("rtcp", false) if targets_ok(n) && n.targets.len() == 1 => vec![],
        ("rtcp", false) if n.targets.len() > 1 => die("rtcp:// takes a single /host:port target"),
        ("tcp" | "udp" | "rtcp", false) => die(&format!("{}:// listener needs a /host:port target", n.name())),
        _ => die(&format!("unsupported listener scheme {}", n.name())),
    };
    if n.scheme == "auto" || n.scheme == "socks5" {
        allowed.extend(SOCKS_PARAMS);
    }
    if matches!(n.transport, Transport::Ws | Transport::Mws | Transport::H2) {
        allowed.push("path");
    }
    if n.transport == Transport::Kcp {
        allowed.extend(KCP_PARAMS);
    }
    if n.scheme == "sshd" {
        allowed.extend(["privateKeyFile", "passphrase", "authorizedKeys"]);
    }
    check_params(n, &allowed, &format!("{}:// listeners", n.name()));
    // through a chain, UDP goes in gost's UDP-over-TCP tunnel to a SOCKS5 last hop
    if (n.scheme == "udp" || n.udp) && !chain.is_empty() && !last_socks5 {
        die("UDP goes through a -F chain only if its last hop is socks5:// (with udp=true on that server)");
    }
    if n.scheme == "rtcp" && !last_socks5 {
        die("rtcp:// needs a -F chain whose last hop is socks5:// (with bind=true on that server)");
    }
    if n.tls {
        tls::setup_server(n).unwrap_or_else(|e| die(&e));
    }
    if n.scheme == "sshd" {
        ssh::setup(n, true).unwrap_or_else(|e| die(&e));
    }
    if n.scheme != "sshd" && !n.users.is_empty() && cleartext(n) {
        let fix = match n.transport {
            Transport::Kcp => "set kcp.key= (and not kcp.crypt=none)",
            _ => {
                "use https://, socks5+tls://, wss:// or quic://, listen on 127.0.0.1, or keep it behind a proxy that terminates TLS"
            }
        };
        log!(
            "warning: {}://{} takes passwords in clear text, readable by anyone on the network: {fix}",
            n.name(),
            n.addr
        );
    }
}

fn check_chain_node(n: &mut Node) {
    if n.ports.is_some() || n.target.is_some() {
        die("chain nodes take no port range or /target");
    }
    if n.scheme == "auto" {
        n.scheme = "http".into(); // as gost: a chain node without a protocol speaks HTTP
    }
    if !["http", "socks5", "sshd"].contains(&n.scheme.as_str()) {
        die(&format!("unsupported chain scheme {}", n.name()));
    }
    if n.scheme == "sshd" && (n.tls || n.transport != Transport::Tcp) {
        die("sshd:// runs on TCP: no TLS or other transport");
    }
    let mut allowed = CHAIN_PARAMS.to_vec();
    if matches!(n.transport, Transport::Ws | Transport::Mws | Transport::H2) {
        allowed.extend(["path", "host"]);
    }
    if n.transport == Transport::Kcp {
        allowed.extend(KCP_PARAMS);
    }
    if n.scheme == "sshd" {
        allowed.extend([
            "privateKeyFile",
            "passphrase",
            "hostKey",
            "hostKeyFile",
            "insecureSkipHostKeyVerify",
        ]);
    }
    check_params(n, &allowed, "chain nodes");
    if n.tls {
        tls::setup_client(n).unwrap_or_else(|e| die(&e));
    }
    if n.scheme == "sshd" {
        ssh::setup(n, false).unwrap_or_else(|e| die(&e));
    }
    if n.scheme != "sshd" && n.auth.is_some() && cleartext(n) {
        let fix = match n.transport {
            Transport::Kcp => "set kcp.key= (and not kcp.crypt=none)",
            _ => "use https://, socks5+tls://, socks5+wss://, socks5+quic:// or sshd://",
        };
        log!(
            "warning: chain node {}://{} gets the password in clear text, readable by anyone on the way: {fix}",
            n.name(),
            n.addr
        );
    }
}

#[tokio::main]
async fn main() {
    let mut s = Setup {
        listen: Vec::new(),
        chains: vec![(String::new(), Vec::new())],
        metrics: None,
    };
    let mut config = None;
    let mut args = env::args().skip(1);
    while let Some(flag) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| die(&format!("{flag} needs a value")));
        match flag.as_str() {
            "-h" | "--help" => return println!("{USAGE}"),
            "-V" | "--version" => return println!("ghost-proxy {}", env!("CARGO_PKG_VERSION")),
            "-hash" | "--hash" => return hash_stdin(),
            "-L" => s.listen.push((parse_node(&value()), 0)),
            "-F" => s.chains[0].1.push(vec![parse_node(&value())]),
            "-C" => config = Some(value()),
            "-metrics" | "--metrics" => s.metrics = Some(value()),
            f => die(&format!("unknown flag {f}")),
        }
    }
    if let Some(path) = config {
        if !s.listen.is_empty() || !s.chains[0].1.is_empty() {
            die("-C cannot be combined with -L or -F");
        }
        let metrics = s.metrics.take();
        s = load_config(&path);
        s.metrics = metrics.or(s.metrics);
    }
    if s.listen.is_empty() {
        die("at least one -L is required (or -C with a config file)");
    }
    let env_auth = env::var("GHOST_AUTH").ok().map(|a| match a.split_once(':') {
        Some((u, p)) => (u.to_string(), p.to_string()),
        None => die("GHOST_AUTH must be user:pass"),
    });
    for n in s.chains.iter_mut().flat_map(|(_, c)| c.iter_mut().flatten()) {
        check_chain_node(n);
    }
    // QUIC and KCP need UDP to their node, which the TCP tunnel through earlier hops is not
    if s.chains.iter().any(|(_, c)| {
        c.iter()
            .skip(1)
            .flatten()
            .any(|n| matches!(n.transport, Transport::Quic | Transport::Kcp))
    }) {
        die("a quic or kcp chain node must be in the first hop");
    }
    let mut listen = Vec::new();
    for (n, c) in s.listen {
        if n.addrs.len() > 1 {
            die("only -F chain nodes take several addresses (a:1,b:2)");
        }
        listen.extend(n.expand().unwrap_or_else(|e| die(&e)).into_iter().map(|n| (n, c)));
    }
    for (n, c) in &mut listen {
        check_listener(n, &s.chains[*c].1, &env_auth);
    }

    let chains: Vec<(String, Arc<Vec<Hop>>)> = s
        .chains
        .into_iter()
        .map(|(name, c)| (name, Arc::new(c.into_iter().map(Hop::group).collect())))
        .collect();
    let mut listeners = Vec::new();
    for (mut node, c) in listen {
        let chain = chains[c].1.clone();
        if node.scheme == "rtcp" {
            let node = Arc::new(node);
            listeners.push(node.clone());
            tokio::spawn(rtcp_serve(node, chain));
            continue;
        }
        if node.transport == Transport::Quic {
            let ep = quic::listen(&node).unwrap_or_else(|e| die(&format!("bind {}: {e}", node.addr)));
            if let Ok(a) = ep.local_addr() {
                node.addr = a.to_string();
            }
            log!("listening {}://{} (udp)", node.name(), node.addr);
            let node = Arc::new(node);
            listeners.push(node.clone());
            tokio::spawn(quic::serve(ep, node, chain));
            continue;
        }
        if node.transport == Transport::Kcp {
            let l = UdpSocket::bind(&node.addr)
                .await
                .unwrap_or_else(|e| die(&format!("bind {}: {e}", node.addr)));
            if let Ok(a) = l.local_addr() {
                node.addr = a.to_string();
            }
            log!("listening {}://{} (udp)", node.name(), node.addr);
            let node = Arc::new(node);
            listeners.push(node.clone());
            tokio::spawn(kcp::serve(l, node, chain));
            continue;
        }
        if node.scheme == "udp" {
            let l = UdpSocket::bind(&node.addr)
                .await
                .unwrap_or_else(|e| die(&format!("bind {}: {e}", node.addr)));
            if let Ok(a) = l.local_addr() {
                node.addr = a.to_string();
            }
            log!("listening udp://{}", node.addr);
            let node = Arc::new(node);
            listeners.push(node.clone());
            tokio::spawn(udp_serve(l, node, chain));
            continue;
        }
        let l = TcpListener::bind(&node.addr)
            .await
            .unwrap_or_else(|e| die(&format!("bind {}: {e}", node.addr)));
        // Log the real address, so port 0 shows the port the OS picked.
        if let Ok(a) = l.local_addr() {
            node.addr = a.to_string();
        }
        log!("listening {}://{}", node.name(), node.addr);
        let node = Arc::new(node);
        listeners.push(node.clone());
        tokio::spawn(serve(l, node, chain));
    }
    if let Some(addr) = s.metrics {
        let addr = if addr.starts_with(':') {
            format!("0.0.0.0{addr}")
        } else {
            addr
        };
        let l = TcpListener::bind(&addr)
            .await
            .unwrap_or_else(|e| die(&format!("bind {addr}: {e}")));
        log!(
            "metrics http://{}/metrics",
            l.local_addr().map_or(addr, |a| a.to_string())
        );
        tokio::spawn(serve_metrics(l, Arc::new(listeners), Arc::new(chains)));
    }

    // PID 1 in a container ignores SIGTERM unless handled.
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

#[cfg(feature = "yaml")]
fn load_config(path: &str) -> Setup {
    config::load(path).unwrap_or_else(|e| die(&format!("{path}: {e}")))
}

#[cfg(not(feature = "yaml"))]
fn load_config(_: &str) -> Setup {
    die("this build has no config file support (built without the yaml feature)")
}

#[cfg(test)]
mod tests;
