//! Abuse limits: connection cap, brute-force lockout, handshakes per client.

use crate::*;

// ---------- abuse limits ----------

pub static CONNS: Semaphore = Semaphore::const_new(MAX_CONNS);
// Failures per client; MAX_AUTH_FAILS bans it until BAN_TIME after the last one.
pub static FAILS: LazyLock<Mutex<HashMap<IpAddr, (u32, Instant)>>> = LazyLock::new(Default::default);
// Handshakes in progress per client, so one address cannot fill CONNS with slow clients.
pub static HANDSHAKES: LazyLock<Mutex<HashMap<IpAddr, u32>>> = LazyLock::new(Default::default);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// One client = one IPv4 address or one IPv6 /64 (what a single host usually gets).
pub fn ban_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.into(),
            None => Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64)).into(),
        },
        v4 => v4,
    }
}

pub fn banned(ip: IpAddr) -> bool {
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

pub fn record_fail(ip: IpAddr) {
    let mut m = lock(&FAILS);
    if m.len() >= MAX_TRACKED_CLIENTS {
        m.retain(|_, (_, t)| t.elapsed() < BAN_TIME);
        if m.len() >= MAX_TRACKED_CLIENTS {
            return; // ponytail: table full under a distributed attack; rely on password strength
        }
    }
    let e = m.entry(ban_key(ip)).or_insert((0, Instant::now()));
    if e.1.elapsed() >= BAN_TIME {
        e.0 = 0;
    }
    *e = (e.0 + 1, Instant::now());
}

pub struct HandshakeSlot(IpAddr);

impl HandshakeSlot {
    pub fn take(ip: IpAddr) -> Option<HandshakeSlot> {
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
