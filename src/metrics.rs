//! Prometheus metrics: `-metrics ADDR` serves them at http://ADDR/metrics.

use crate::*;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::task::{Context, Poll};
use tokio::io::ReadBuf;

/// Counters for one listener or one chain node.
#[derive(Debug, Default)]
pub struct Stats {
    pub conns: AtomicU64,   // listener: tunnels set up; chain node: connections through it
    pub active: AtomicU64,  // listener: tunnels open now
    pub errors: AtomicU64,  // listener: failed handshakes; chain node: failures blamed on it
    pub dropped: AtomicU64, // listener: closed before the handshake (admission, lockout, limits)
    pub auth_fails: AtomicU64,
    pub denied: AtomicU64,
    pub bytes_in: AtomicU64,  // from clients
    pub bytes_out: AtomicU64, // to clients
}

impl Stats {
    pub fn add(c: &AtomicU64, n: u64) {
        c.fetch_add(n, Relaxed);
    }
}

/// Holds one "tunnels open now" for as long as it lives.
pub struct Active(Arc<Stats>);

impl Active {
    pub fn new(s: &Arc<Stats>) -> Active {
        Stats::add(&s.active, 1);
        Active(s.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Relaxed);
    }
}

/// A client stream that counts its bytes as they flow, so long tunnels show up at once.
pub struct Counted {
    pub inner: Stream,
    pub stats: Arc<Stats>,
}

impl AsyncRead for Counted {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        Stats::add(&self.stats.bytes_in, (buf.filled().len() - before) as u64);
        r
    }
}

impl AsyncWrite for Counted {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.inner).poll_write(cx, b);
        if let Poll::Ready(Ok(n)) = r {
            Stats::add(&self.stats.bytes_out, n as u64);
        }
        r
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Chains by name: the -F chain is unnamed, a config file names them.
pub type Chains = Arc<Vec<(String, Arc<Vec<Hop>>)>>;

/// When the process started (read when the metrics server starts, at startup).
static START: LazyLock<f64> = LazyLock::new(|| {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
});

pub async fn serve_metrics(l: TcpListener, listeners: Arc<Vec<Arc<Node>>>, chains: Chains) {
    LazyLock::force(&START);
    loop {
        let Ok((mut c, _)) = l.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let (listeners, chains) = (listeners.clone(), chains.clone());
        tokio::spawn(async move {
            let mut head = [0u8; 1024];
            let Ok(Ok(n)) = timeout(Duration::from_secs(5), c.read(&mut head)).await else {
                return;
            };
            let resp = if head[..n].starts_with(b"GET /metrics ") || head[..n].starts_with(b"GET /metrics?") {
                let body = render(&listeners, &chains);
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            };
            let _ = c.write_all(resp.as_bytes()).await;
            let _ = c.shutdown().await;
        });
    }
}

/// The standard process_* metrics. CPU, memory and file descriptors come from /proc, so only
/// Linux has them; elsewhere there is just the start time.
fn process() -> String {
    let mut out = String::new();
    let mut put = |name: &str, kind: &str, help: &str, v: f64| {
        out += &format!("# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {v}\n");
    };
    put(
        "process_start_time_seconds",
        "gauge",
        "Start time of the process since unix epoch in seconds.",
        (*START * 1000.0).round() / 1000.0,
    );
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    // fields after the ")" that ends the command name start at field 3 (state); utime and stime,
    // fields 14 and 15, are in clock ticks of 1/100 s on every Linux architecture
    let stat = read("/proc/self/stat");
    let f: Vec<&str> = stat
        .rsplit_once(')')
        .map_or(vec![], |(_, r)| r.split_whitespace().collect());
    if let (Some(u), Some(s)) = (f.get(11), f.get(12))
        && let (Ok(u), Ok(s)) = (u.parse::<f64>(), s.parse::<f64>())
    {
        put(
            "process_cpu_seconds_total",
            "counter",
            "Total user and system CPU time spent in seconds.",
            (u + s) / 100.0,
        );
    }
    let kb = |text: &str, key: &str| {
        text.lines().find_map(|l| {
            l.strip_prefix(key)?
                .trim()
                .strip_suffix("kB")?
                .trim()
                .parse::<f64>()
                .ok()
        })
    };
    let status = read("/proc/self/status");
    if let Some(v) = kb(&status, "VmRSS:") {
        put(
            "process_resident_memory_bytes",
            "gauge",
            "Resident memory size in bytes.",
            v * 1024.0,
        );
    }
    if let Some(v) = kb(&status, "VmSize:") {
        put(
            "process_virtual_memory_bytes",
            "gauge",
            "Virtual memory size in bytes.",
            v * 1024.0,
        );
    }
    if let Ok(d) = std::fs::read_dir("/proc/self/fd") {
        put(
            "process_open_fds",
            "gauge",
            "Number of open file descriptors.",
            d.count() as f64,
        );
    }
    let max = read("/proc/self/limits");
    let max = max.lines().find_map(|l| {
        l.strip_prefix("Max open files")?
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()
    });
    if let Some(v) = max {
        put(
            "process_max_fds",
            "gauge",
            "Maximum number of open file descriptors.",
            v,
        );
    }
    out
}

fn label(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

pub fn render(listeners: &[Arc<Node>], chains: &[(String, Arc<Vec<Hop>>)]) -> String {
    let mut out = format!(
        "# HELP ghost_build_info Version of the running proxy.\n# TYPE ghost_build_info gauge\n\
         ghost_build_info{{version=\"{}\"}} 1\n",
        env!("CARGO_PKG_VERSION")
    );
    out += &process();
    let get = |c: &AtomicU64| c.load(Relaxed);
    type Field = fn(&Stats) -> &AtomicU64;
    let families: [(&str, &str, &str, Field); 8] = [
        ("connections_total", "counter", "Tunnels set up.", |s| &s.conns),
        ("connections_active", "gauge", "Tunnels open now.", |s| &s.active),
        (
            "handshake_errors_total",
            "counter",
            "Connections whose handshake failed.",
            |s| &s.errors,
        ),
        (
            "dropped_total",
            "counter",
            "Connections closed before the handshake: admission, lockout or limits.",
            |s| &s.dropped,
        ),
        (
            "auth_failures_total",
            "counter",
            "Handshakes with wrong credentials.",
            |s| &s.auth_fails,
        ),
        (
            "denied_total",
            "counter",
            "Destinations refused by the destination policy.",
            |s| &s.denied,
        ),
        ("received_bytes_total", "counter", "Bytes received from clients.", |s| {
            &s.bytes_in
        }),
        ("sent_bytes_total", "counter", "Bytes sent to clients.", |s| {
            &s.bytes_out
        }),
    ];
    for (name, kind, help, field) in families {
        out += &format!("# HELP ghost_listener_{name} {help}\n# TYPE ghost_listener_{name} {kind}\n");
        for n in listeners {
            let l = label(&format!("{}://{}", n.name(), n.addr));
            out += &format!("ghost_listener_{name}{{listener=\"{l}\"}} {}\n", get(field(&n.stats)));
        }
    }
    // hop="1",node="..." for the -F chain; chain="name",hop=... for a config file's chains
    let nodes = || {
        chains.iter().flat_map(|(name, chain)| {
            let c = match name.as_str() {
                "" => String::new(),
                n => format!("chain=\"{}\",", label(n)),
            };
            chain.iter().enumerate().flat_map(move |(h, hop)| {
                let c = c.clone();
                hop.nodes
                    .iter()
                    .enumerate()
                    .map(move |(i, n)| (format!("{c}hop=\"{}\"", h + 1), hop, i, n))
            })
        })
    };
    out += "# HELP ghost_chain_node_up 1 if the node is used, 0 while it waits out failTimeout.\n\
            # TYPE ghost_chain_node_up gauge\n";
    for (h, hop, i, n) in nodes() {
        let l = label(&format!("{}://{}", n.name(), n.addr));
        out += &format!("ghost_chain_node_up{{{h},node=\"{l}\"}} {}\n", hop.available(i) as u8);
    }
    for (name, help, field) in [
        (
            "connections_total",
            "Connections set up through the node.",
            (|s| &s.conns) as Field,
        ),
        ("failures_total", "Failed connections blamed on the node.", |s| {
            &s.errors
        }),
    ] {
        out += &format!("# HELP ghost_chain_node_{name} {help}\n# TYPE ghost_chain_node_{name} counter\n");
        for (h, _, _, n) in nodes() {
            let l = label(&format!("{}://{}", n.name(), n.addr));
            out += &format!("ghost_chain_node_{name}{{{h},node=\"{l}\"}} {}\n", get(field(&n.stats)));
        }
    }
    out
}
