//! udp:// port forwarding and rtcp:// remote port forwarding.

use crate::*;
use tokio::sync::mpsc;

/// The sessions of a udp:// listener, by client address: what feeds each its datagrams.
type UdpClients = Arc<Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>>;

/// `-L udp://:5353/8.8.8.8:53`: every client address gets a session, a socket of its own (or a
/// UDP tunnel through the chain), that ends after `ttl` without traffic in either direction.
pub async fn udp_serve(sock: UdpSocket, node: Arc<Node>, chain: Arc<Vec<Hop>>) {
    let sock = Arc::new(sock);
    let clients: UdpClients = Default::default();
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
        let tx = match known {
            Some(tx) => tx,
            None => {
                if lock(&clients).len() >= MAX_CONNS {
                    Stats::add(&node.stats.dropped, 1);
                    continue;
                }
                // ponytail: opening a new client's session holds up the other clients for that long
                let (out, target) = match udp_connect(&node, &chain).await {
                    Ok(c) => c,
                    Err((target, e)) => {
                        Stats::add(&node.stats.errors, 1);
                        log!("{from}: udp {target}: {e}");
                        continue;
                    }
                };
                log!("{from} -> udp://{} -> {target}", node.addr);
                let (tx, rx) = mpsc::channel(64);
                lock(&clients).insert(from, tx.clone());
                let s = UdpSession {
                    from,
                    target,
                    sock: sock.clone(),
                    clients: clients.clone(),
                    node: node.clone(),
                };
                tokio::spawn(s.run(rx, out));
                tx
            }
        };
        let _ = tx.try_send(buf[..n].to_vec()); // full: dropped, as UDP does
    }
}

/// Pick a target and open the way to it.
pub(crate) async fn udp_connect(
    node: &Node,
    chain: &[Hop],
) -> Result<((UdpSend, UdpRecv), String), (String, io::Error)> {
    let sel = node.target_sel.as_ref().expect("set by parse");
    let i = sel.pick();
    let target = &node.targets[i];
    let res = async {
        let v6 = match chain.is_empty() {
            true => resolve_allowed(target, &node.policy).await?[0].is_ipv6(),
            false => false, // the last hop resolves it
        };
        udp_out(chain, v6).await
    }
    .await;
    match res {
        Ok(out) => {
            sel.succeeded(i);
            Ok((out, target.clone()))
        }
        Err(e) => {
            sel.failed(i);
            Err((target.clone(), e))
        }
    }
}

struct UdpSession {
    from: SocketAddr,
    target: String,
    sock: Arc<UdpSocket>,
    clients: UdpClients,
    node: Arc<Node>,
}

impl UdpSession {
    async fn run(self, mut rx: mpsc::Receiver<Vec<u8>>, (mut out, mut back): (UdpSend, UdpRecv)) {
        let node = &self.node;
        Stats::add(&node.stats.conns, 1);
        let _active = Active::new(&node.stats);
        let last = Mutex::new(Instant::now()); // the last datagram either way
        let up = async {
            while let Some(d) = rx.recv().await {
                *lock(&last) = Instant::now();
                if out.send(&self.target, &d, node).await.is_err() {
                    break;
                }
            }
        };
        let down = async {
            let mut buf = vec![0u8; 65536];
            while let Some((_, n)) = back.recv(&mut buf).await {
                *lock(&last) = Instant::now();
                if self.sock.send_to(&buf[..n], self.from).await.is_ok() {
                    Stats::add(&node.stats.bytes_out, n as u64);
                }
            }
        };
        let idle = async {
            loop {
                let left = node.ttl.saturating_sub(lock(&last).elapsed());
                if left.is_zero() {
                    break;
                }
                tokio::time::sleep(left).await;
            }
        };
        tokio::select! {
            _ = up => {}
            _ = down => {}
            _ = idle => {}
        }
        lock(&self.clients).remove(&self.from);
    }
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
                log!(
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
                log!("rtcp {}: {e}; retrying in {}s", node.addr, backoff.as_secs());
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
            return log!("{from}: rtcp -> {target}: {e}");
        }
    };
    log!("{from} -> rtcp://{} -> {target}", node.addr);
    Stats::add(&node.stats.conns, 1);
    let _active = Active::new(&node.stats);
    let s = Box::new(Counted {
        inner: s,
        stats: node.stats.clone(),
    });
    let _ = relay(s, Box::new(u), &node.limits).await;
}
