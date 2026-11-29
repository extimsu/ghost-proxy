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

// ---------- bandwidth (limiter.*) and connection (climiter) limits ----------

/// Token bucket: `rate` bytes per second, bursts up to one second's worth.
#[derive(Debug)]
pub struct Bucket {
    rate: f64,
    state: Mutex<(f64, Instant)>,
}

impl Bucket {
    pub fn new(rate: u64) -> Bucket {
        Bucket {
            rate: rate as f64,
            state: Mutex::new((rate as f64, Instant::now())),
        }
    }

    /// Spend `n` bytes; returns how long to wait so the average stays at the rate.
    pub fn take(&self, n: usize) -> Duration {
        let mut s = lock(&self.state);
        let now = Instant::now();
        s.0 = (s.0 + now.duration_since(s.1).as_secs_f64() * self.rate).min(self.rate);
        s.1 = now;
        s.0 -= n as f64;
        if s.0 >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-s.0 / self.rate)
        }
    }
}

/// `in` is what the client sends, `out` what it receives.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub listener_in: Option<Arc<Bucket>>,
    pub listener_out: Option<Arc<Bucket>>,
    pub conn_in: Option<u64>,
    pub conn_out: Option<u64>,
    pub conns: Option<Arc<Semaphore>>,
}

/// "10MB", "512KiB", "1G", "100" (bytes); powers of 1024.
pub fn parse_size(v: &str) -> Result<u64, String> {
    let split = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    let (num, unit) = v.split_at(split);
    let mult: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return Err(format!("bad size {v:?} (use e.g. 512KB, 10MB)")),
    };
    num.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("bad size {v:?}"))
}

/// Copy both ways until both sides are done; returns (bytes in, bytes out).
pub async fn relay(mut c: Stream, mut u: Stream, l: &Limits) -> io::Result<(u64, u64)> {
    let (conn_in, conn_out) = (l.conn_in.map(Bucket::new), l.conn_out.map(Bucket::new));
    let up: Vec<&Bucket> = [l.listener_in.as_deref(), conn_in.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    let down: Vec<&Bucket> = [l.listener_out.as_deref(), conn_out.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    if up.is_empty() && down.is_empty() {
        return copy_bidirectional_with_sizes(&mut c, &mut u, COPY_BUF, COPY_BUF).await;
    }
    let ((cr, cw), (ur, uw)) = (tokio::io::split(c), tokio::io::split(u));
    tokio::try_join!(pump(cr, uw, &up), pump(ur, cw, &down))
}

async fn pump(mut r: impl AsyncRead + Unpin, mut w: impl AsyncWrite + Unpin, limits: &[&Bucket]) -> io::Result<u64> {
    // Chunks of ~1/10 s at the slowest rate keep the pace smooth instead of bursty.
    let slowest = limits.iter().map(|b| b.rate as usize).min().unwrap_or(usize::MAX);
    let mut buf = vec![0u8; (slowest / 10).clamp(1024, COPY_BUF)];
    let mut total = 0;
    loop {
        let n = r.read(&mut buf).await?;
        if n == 0 {
            w.shutdown().await?;
            return Ok(total);
        }
        let wait = limits.iter().map(|b| b.take(n)).max().unwrap_or_default();
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        w.write_all(&buf[..n]).await?;
        w.flush().await?;
        total += n as u64;
    }
}
