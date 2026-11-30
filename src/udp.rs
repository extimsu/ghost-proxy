//! UDP relaying: straight out of a local socket, or through the chain in gost's UDP-over-TCP
//! tunnel (SOCKS5 command 0xF3). A tunnel frame is [data length u16][0xff][SOCKS5 address][data].

use crate::*;
use std::collections::HashSet;
use tokio::io::{ReadHalf, WriteHalf};

pub const UDP_TUN: u8 = 0xF3;
const MAX_DGRAM: usize = 65535;

/// One datagram as a tunnel frame, in one write.
pub async fn write_dgram<W: AsyncWrite + Unpin + ?Sized>(w: &mut W, addr: &str, data: &[u8]) -> io::Result<()> {
    let len = u16::try_from(data.len()).map_err(|_| err("udp: datagram too large"))?;
    let mut f = Vec::with_capacity(data.len() + 262);
    f.extend(len.to_be_bytes());
    f.push(0xff); // gost's UDP tunnel flag in the FRAG field
    encode_addr(&mut f, addr)?;
    f.extend(data);
    send(w, &f).await
}

/// One tunnel frame into `buf` (at least 64 KiB): its address and data length. Not cancel safe.
pub async fn read_dgram<R: AsyncRead + Unpin + ?Sized>(r: &mut R, buf: &mut [u8]) -> io::Result<(String, usize)> {
    let mut h = [0u8; 4];
    r.read_exact(&mut h).await?;
    let addr = read_addr(r, h[3]).await?;
    let n = u16::from_be_bytes([h[0], h[1]]) as usize;
    r.read_exact(&mut buf[..n]).await?;
    Ok((addr, n))
}

type Peers = Arc<Mutex<HashSet<SocketAddr>>>;

/// Where relayed datagrams go: out of a local socket, or into a UDP tunnel through the chain.
pub enum UdpSend {
    Direct {
        sock: Arc<UdpSocket>,
        peers: Peers,
        names: HashMap<String, SocketAddr>,
    },
    Tunnel(WriteHalf<Stream>),
}

/// Where the replies come from.
pub enum UdpRecv {
    Direct { sock: Arc<UdpSocket>, peers: Peers },
    Tunnel(ReadHalf<Stream>),
}

/// Through `chain` when it has hops (its last one a SOCKS5 node), else a socket of its own,
/// IPv6 if `v6`.
pub async fn udp_out(chain: &[Hop], v6: bool) -> io::Result<(UdpSend, UdpRecv)> {
    if !chain.is_empty() {
        let (r, w) = tokio::io::split(dial_udp(chain).await?);
        return Ok((UdpSend::Tunnel(w), UdpRecv::Tunnel(r)));
    }
    let any: IpAddr = match v6 {
        true => Ipv6Addr::UNSPECIFIED.into(),
        false => Ipv4Addr::UNSPECIFIED.into(),
    };
    let sock = Arc::new(UdpSocket::bind((any, 0)).await?);
    let peers = Peers::default();
    let send = UdpSend::Direct {
        sock: sock.clone(),
        peers: peers.clone(),
        names: HashMap::new(),
    };
    Ok((send, UdpRecv::Direct { sock, peers }))
}

impl UdpSend {
    /// Send `data` to `target` if the listener's policy allows it. A datagram that cannot go
    /// is dropped, as UDP does; an error means the tunnel is gone.
    pub async fn send(&mut self, target: &str, data: &[u8], node: &Node) -> io::Result<()> {
        match self {
            UdpSend::Tunnel(w) => {
                let host = split_host_port(target).map_or(target, |(h, _)| h);
                if !node.policy.allows(host, None) {
                    Stats::add(&node.stats.denied, 1);
                    return Ok(());
                }
                if data.is_empty() {
                    return Ok(()); // a zero length means "unframed" to gost
                }
                write_dgram(w, target, data).await?;
            }
            UdpSend::Direct { sock, peers, names } => {
                let to = match names.get(target) {
                    Some(&a) => a,
                    None => match resolve_allowed(target, &node.policy).await {
                        Ok(a) => {
                            let v4 = sock.local_addr()?.is_ipv4();
                            let Some(&a) = a.iter().find(|a| a.is_ipv4() == v4).or(a.first()) else {
                                return Ok(());
                            };
                            if names.len() >= 1024 {
                                names.clear();
                            }
                            names.insert(target.to_string(), a);
                            a
                        }
                        Err(e) => {
                            if is_denied(&e) {
                                Stats::add(&node.stats.denied, 1);
                            }
                            return Ok(());
                        }
                    },
                };
                if sock.send_to(data, to).await.is_err() {
                    return Ok(());
                }
                // ponytail: the peer set is cleared when it gets large
                let mut p = lock(peers);
                if p.len() >= 4096 {
                    p.clear();
                }
                p.insert(to);
            }
        }
        Stats::add(&node.stats.bytes_in, data.len() as u64);
        Ok(())
    }
}

impl UdpRecv {
    /// The next reply into `buf` (at least 64 KiB): who sent it and its length. Directly, only
    /// addresses we sent to are heard. None when the tunnel closed. Not cancel safe.
    pub async fn recv(&mut self, buf: &mut [u8]) -> Option<(String, usize)> {
        match self {
            UdpRecv::Tunnel(r) => read_dgram(r, buf).await.ok(),
            UdpRecv::Direct { sock, peers } => loop {
                // errors: e.g. ICMP port unreachable for an earlier datagram
                if let Ok((n, from)) = sock.recv_from(buf).await
                    && lock(peers).contains(&from)
                {
                    return Some((from.to_string(), n));
                }
            },
        }
    }
}

// ---------- SOCKS5 UDP ASSOCIATE ----------

pub struct UdpRelay {
    pub sock: UdpSocket, // the client's side, on the address the client reached us on
    out: (UdpSend, UdpRecv),
    client_ip: IpAddr,
    client: Option<SocketAddr>, // fixed by the request, or by the first datagram
}

impl UdpRelay {
    /// `hint` is the address the client said it will send from (often 0.0.0.0:0).
    pub async fn open((local, peer): (IpAddr, IpAddr), hint: &str, chain: &[Hop]) -> io::Result<UdpRelay> {
        let sock = UdpSocket::bind((local, 0)).await?;
        // a loopback client must still reach the internet: the far side is a socket of its own
        let out = udp_out(chain, local.is_ipv6()).await?;
        let port = split_host_port(hint).map_or(0, |(_, p)| p);
        Ok(UdpRelay {
            sock,
            out,
            client_ip: peer,
            client: (port != 0).then_some(SocketAddr::new(peer, port)),
        })
    }
}

/// Relay datagrams between the client and any destination the listener's policy allows, until
/// the client's TCP connection closes.
/// ponytail: no limiter.* on UDP.
pub async fn udp_relay(mut ctrl: Stream, r: UdpRelay, node: &Node) {
    let UdpRelay {
        sock,
        out: (mut out, mut back),
        client_ip,
        client,
    } = r;
    let client = Mutex::new(client);
    let up = async {
        let mut buf = vec![0u8; MAX_DGRAM + 1];
        loop {
            let Ok((n, from)) = sock.recv_from(&mut buf).await else {
                continue;
            };
            let known = *lock(&client);
            if !known.map_or(from.ip() == client_ip, |c| c == from) {
                continue;
            }
            *lock(&client) = Some(from);
            // RSV RSV FRAG ATYP DST.ADDR DST.PORT DATA; fragments are not supported
            if n < 4 || buf[2] != 0 {
                continue;
            }
            let mut rest = &buf[4..n];
            let Ok(target) = read_addr(&mut rest, buf[3]).await else {
                continue;
            };
            if out.send(&target, &buf[n - rest.len()..n], node).await.is_err() {
                return;
            }
        }
    };
    let down = async {
        let mut buf = vec![0u8; MAX_DGRAM];
        while let Some((from, n)) = back.recv(&mut buf).await {
            let Some(c) = *lock(&client) else { continue };
            let mut d = vec![0, 0, 0];
            if encode_addr(&mut d, &from).is_err() {
                continue;
            }
            d.extend(&buf[..n]);
            if sock.send_to(&d, c).await.is_ok() {
                Stats::add(&node.stats.bytes_out, n as u64);
            }
        }
    };
    let closed = async {
        let mut b = [0u8; 64]; // nothing is expected on the control connection
        while ctrl.read(&mut b).await.is_ok_and(|n| n > 0) {}
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
        _ = closed => {}
    }
}

/// The server side of a UDP tunnel: frames from the client go out, replies come back framed.
pub async fn udp_tun_serve(c: Stream, (mut out, mut back): (UdpSend, UdpRecv), node: &Node) {
    let (mut r, mut w) = tokio::io::split(c);
    let up = async {
        let mut buf = vec![0u8; MAX_DGRAM];
        while let Ok((target, n)) = read_dgram(&mut r, &mut buf).await {
            if out.send(&target, &buf[..n], node).await.is_err() {
                break;
            }
        }
    };
    let down = async {
        let mut buf = vec![0u8; MAX_DGRAM];
        while let Some((from, n)) = back.recv(&mut buf).await {
            if n > 0 {
                if write_dgram(&mut w, &from, &buf[..n]).await.is_err() {
                    break;
                }
                Stats::add(&node.stats.bytes_out, n as u64);
            }
        }
    };
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}
