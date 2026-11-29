//! udp:// port forwarding and rtcp:// remote port forwarding.

use crate::*;

/// One client of a udp:// listener: its own socket to the target, so replies find their way back.
pub(crate) struct UdpClient {
    up: UdpSocket,
    last: Mutex<Instant>, // last datagram from the client
}

/// `-L udp://:5353/8.8.8.8:53`: every client address gets a session that ends after `ttl` without
/// traffic in either direction.
pub async fn udp_serve(sock: UdpSocket, node: Arc<Node>) {
    let sock = Arc::new(sock);
    let clients: Arc<Mutex<HashMap<SocketAddr, Arc<UdpClient>>>> = Default::default();
    let mut buf = vec![0u8; 65536];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            continue; // e.g. ICMP port unreachable for an earlier reply
        };
        if node.admission.as_ref().is_some_and(|a| !a.admits(from.ip())) {
            Stats::add(&node.stats.dropped, 1);
            continue;
        }
        let known = lock(&clients).get(&from).cloned();
        let c = match known {
            Some(c) => c,
            None => {
                if lock(&clients).len() >= MAX_CONNS {
                    Stats::add(&node.stats.dropped, 1);
                    continue;
                }
                // ponytail: resolving a new client's target holds up the other clients for that long
                let c = match udp_connect(&node).await {
                    Ok(c) => Arc::new(c),
                    Err((target, e)) => {
                        Stats::add(&node.stats.errors, 1);
                        eprintln!("{from}: udp {target}: {e}");
                        continue;
                    }
                };
                eprintln!(
                    "{from} -> udp://{} -> {}",
                    node.addr,
                    c.up.peer_addr().map_or(String::new(), |a| a.to_string())
                );
                lock(&clients).insert(from, c.clone());
                tokio::spawn(udp_replies(
                    c.clone(),
                    from,
                    sock.clone(),
                    clients.clone(),
                    node.clone(),
                ));
                c
            }
        };
        *lock(&c.last) = Instant::now();
        if c.up.send(&buf[..n]).await.is_ok() {
            Stats::add(&node.stats.bytes_in, n as u64);
        }
    }
}

pub(crate) async fn udp_connect(node: &Node) -> Result<UdpClient, (String, io::Error)> {
    let sel = node.target_sel.as_ref().expect("set by parse");
    let i = sel.pick();
    let target = &node.targets[i];
    let res = async {
        let to = resolve_allowed(target, &node.policy).await?[0];
        let any: IpAddr = if to.is_ipv4() {
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            Ipv6Addr::UNSPECIFIED.into()
        };
        let up = UdpSocket::bind((any, 0)).await?;
        up.connect(to).await?;
        Ok(up)
    }
    .await;
    match res {
        Ok(up) => {
            sel.succeeded(i);
            Ok(UdpClient {
                up,
                last: Mutex::new(Instant::now()),
            })
        }
        Err(e) => {
            sel.failed(i);
            Err((target.clone(), e))
        }
    }
}

async fn udp_replies(
    c: Arc<UdpClient>,
    from: SocketAddr,
    sock: Arc<UdpSocket>,
    clients: Arc<Mutex<HashMap<SocketAddr, Arc<UdpClient>>>>,
    node: Arc<Node>,
) {
    Stats::add(&node.stats.conns, 1);
    let _active = Active::new(&node.stats);
    let mut buf = vec![0u8; 65536];
    let mut last_reply = Instant::now();
    loop {
        let idle = last_reply.max(*lock(&c.last)).elapsed();
        let Some(left) = node.ttl.checked_sub(idle).filter(|d| !d.is_zero()) else {
            break;
        };
        // on a timeout or error the loop checks the time left
        if let Ok(Ok(n)) = timeout(left, c.up.recv(&mut buf)).await {
            last_reply = Instant::now();
            if sock.send_to(&buf[..n], from).await.is_ok() {
                Stats::add(&node.stats.bytes_out, n as u64);
            }
        }
    }
    lock(&clients).remove(&from);
}

/// Waiting BIND requests kept open on the last hop, so a burst of connections is not held up.
const RTCP_WAITERS: usize = 4;

/// `-L rtcp://:2222/10.0.0.5:22 -F socks5://server:1080`: the last hop listens on :2222, and
/// each connection to it comes back through the chain to 10.0.0.5:22.
pub async fn rtcp_serve(node: Arc<Node>, chain: Arc<Vec<Hop>>) {
    let announced = Arc::new(std::sync::atomic::AtomicBool::new(false));
    for _ in 0..RTCP_WAITERS {
        tokio::spawn(rtcp_waiter(node.clone(), chain.clone(), announced.clone()));
    }
}

async fn rtcp_waiter(node: Arc<Node>, chain: Arc<Vec<Hop>>, announced: Arc<std::sync::atomic::AtomicBool>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let waited = async {
            let (mut s, bound) = dial_bind(&chain, &node.addr).await?;
            if !announced.swap(true, Relaxed) {
                let last = &chain[chain.len() - 1].nodes[0];
                eprintln!(
                    "listening rtcp://{bound} (on {}) -> {}",
                    last.addr,
                    node.target.as_deref().unwrap_or("")
                );
            }
            let from = socks5_reply(&mut s, &format!("rtcp {}", node.addr)).await?;
            io::Result::Ok((s, from))
        }
        .await;
        match waited {
            Ok((s, from)) => {
                backoff = Duration::from_secs(1);
                tokio::spawn(rtcp_forward(s, from, node.clone()));
            }
            Err(e) => {
                Stats::add(&node.stats.errors, 1);
                eprintln!("rtcp {}: {e}; retrying in {}s", node.addr, backoff.as_secs());
                announced.store(false, Relaxed);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

async fn rtcp_forward(s: Stream, from: String, node: Arc<Node>) {
    let target = node.target.clone().unwrap_or_default();
    let u = match connect(&target).await {
        Ok(u) => u,
        Err(e) => {
            Stats::add(&node.stats.errors, 1);
            return eprintln!("{from}: rtcp -> {target}: {e}");
        }
    };
    eprintln!("{from} -> rtcp://{} -> {target}", node.addr);
    Stats::add(&node.stats.conns, 1);
    let _active = Active::new(&node.stats);
    let s = Box::new(Counted {
        inner: s,
        stats: node.stats.clone(),
    });
    let _ = relay(s, Box::new(u), &node.limits).await;
}
