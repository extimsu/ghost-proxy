//! loadgen: a backend server and a load client for HTTP CONNECT / SOCKS5 proxies.
//!
//! loadgen server ADDR
//!     per connection: first byte 'E' = echo until EOF; 'S' + u64 BE n = send n bytes, close.
//! loadgen client TEST [--proxy H:P] [--mode http|socks5|direct] [--auth u:p] --target H:P
//!                [--conc N] [--secs S] [--size BYTES] [--msg BYTES]
//!     TEST: cps (new tunnel per request), rr (ping-pong on long tunnels), bulk (downloads),
//!           idle (open --conc tunnels and hold them for --secs)
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type R<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone)]
struct Opts {
    proxy: String,
    mode: String,
    auth: Option<(String, String)>,
    target: String,
    conc: usize,
    secs: u64,
    size: u64,
    msg: usize,
}

fn b64(d: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::new();
    for c in d.chunks(3) {
        let b = |i: usize| *c.get(i).unwrap_or(&0) as u32;
        let n = b(0) << 16 | b(1) << 8 | b(2);
        for i in 0..4 {
            o.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    o
}

/// A tunnel through the proxy (or straight to the target), given up on after 5 s: a connect
/// stuck in SYN retries must not keep a finished test waiting.
async fn tunnel(o: &Opts) -> R<TcpStream> {
    tokio::time::timeout(Duration::from_secs(5), open(o))
        .await
        .map_err(|_| "tunnel: timed out")?
}

async fn open(o: &Opts) -> R<TcpStream> {
    if o.mode == "direct" {
        let s = TcpStream::connect(&o.target).await?;
        s.set_nodelay(true)?;
        return Ok(s);
    }
    let mut s = TcpStream::connect(&o.proxy).await?;
    s.set_nodelay(true)?;
    match o.mode.as_str() {
        "http" => {
            let mut req = format!("CONNECT {t} HTTP/1.1\r\nHost: {t}\r\n", t = o.target);
            if let Some((u, p)) = &o.auth {
                req += &format!("Proxy-Authorization: Basic {}\r\n", b64(format!("{u}:{p}").as_bytes()));
            }
            req += "\r\n";
            s.write_all(req.as_bytes()).await?;
            let mut head = Vec::with_capacity(128);
            let mut b = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if s.read(&mut b).await? == 0 || head.len() > 4096 {
                    return Err("bad CONNECT reply".into());
                }
                head.push(b[0]);
            }
            if !head.starts_with(b"HTTP/1.1 200") && !head.starts_with(b"HTTP/1.0 200") {
                return Err(format!("CONNECT: {}", String::from_utf8_lossy(&head[..head.len().min(40)])).into());
            }
        }
        "socks5" => {
            let auth = o.auth.is_some();
            s.write_all(if auth { &[5, 1, 2] } else { &[5, 1, 0] }).await?;
            let mut r = [0u8; 2];
            s.read_exact(&mut r).await?;
            if let Some((u, p)) = &o.auth {
                let mut m = vec![1, u.len() as u8];
                m.extend(u.as_bytes());
                m.push(p.len() as u8);
                m.extend(p.as_bytes());
                s.write_all(&m).await?;
                s.read_exact(&mut r).await?;
                if r[1] != 0 {
                    return Err("socks5 auth failed".into());
                }
            }
            let (h, p) = o.target.rsplit_once(':').unwrap();
            let ip: std::net::Ipv4Addr = h.parse()?;
            let port: u16 = p.parse()?;
            let mut m = vec![5, 1, 0, 1];
            m.extend(ip.octets());
            m.extend(port.to_be_bytes());
            s.write_all(&m).await?;
            let mut hd = [0u8; 4];
            s.read_exact(&mut hd).await?;
            if hd[1] != 0 {
                return Err(format!("socks5 reply {}", hd[1]).into());
            }
            let rest = match hd[3] {
                1 => 6,
                4 => 18,
                3 => {
                    let mut l = [0u8; 1];
                    s.read_exact(&mut l).await?;
                    l[0] as usize + 2
                }
                _ => return Err("socks5 atyp".into()),
            };
            let mut skip = vec![0u8; rest];
            s.read_exact(&mut skip).await?;
        }
        m => return Err(format!("mode {m}").into()),
    }
    Ok(s)
}

async fn server(addr: String) -> R<()> {
    let l = TcpListener::bind(&addr).await?;
    eprintln!("backend on {addr}");
    loop {
        let (mut s, _) = l.accept().await?;
        let _ = s.set_nodelay(true);
        tokio::spawn(async move {
            let mut c = [0u8; 1];
            if s.read_exact(&mut c).await.is_err() {
                return;
            }
            match c[0] {
                b'E' => {
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                }
                b'S' => {
                    let mut n = [0u8; 8];
                    if s.read_exact(&mut n).await.is_err() {
                        return;
                    }
                    let mut left = u64::from_be_bytes(n);
                    let buf = vec![0x5au8; 256 * 1024];
                    while left > 0 {
                        let k = left.min(buf.len() as u64) as usize;
                        if s.write_all(&buf[..k]).await.is_err() {
                            return;
                        }
                        left -= k as u64;
                    }
                    let _ = s.shutdown().await;
                }
                _ => {}
            }
        });
    }
}

struct Stats {
    ok: AtomicU64,
    err: AtomicU64,
    bytes: AtomicU64,
}

fn pct(v: &mut [u32], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i] as f64 / 1000.0
}

async fn client(test: String, o: Opts) -> R<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let st = Arc::new(Stats {
        ok: 0.into(),
        err: 0.into(),
        bytes: 0.into(),
    });
    let first_err = Arc::new(std::sync::Mutex::new(None::<String>));
    let start = Instant::now();
    let mut tasks = Vec::new();
    let held = Arc::new(AtomicU64::new(0));
    // long-lived tunnels are opened at most 64 at a time (the proxy caps handshakes per client IP)
    let gate = Arc::new(tokio::sync::Semaphore::new(64));
    for _ in 0..o.conc {
        let (o, stop, st, fe, test, held, gate) = (
            o.clone(),
            stop.clone(),
            st.clone(),
            first_err.clone(),
            test.clone(),
            held.clone(),
            gate.clone(),
        );
        tasks.push(tokio::spawn(async move {
            let mut lat: Vec<u32> = Vec::with_capacity(1 << 14);
            let note = |e: String| {
                let mut g = fe.lock().unwrap();
                if g.is_none() {
                    *g = Some(e);
                }
            };
            match test.as_str() {
                "cps" => {
                    let msg = vec![7u8; o.msg];
                    let mut back = vec![0u8; o.msg];
                    while !stop.load(Relaxed) {
                        let t = Instant::now();
                        let r: R<()> = async {
                            let mut s = tunnel(&o).await?;
                            s.write_all(b"E").await?;
                            s.write_all(&msg).await?;
                            tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut back))
                                .await
                                .map_err(|_| "echo: timed out")??;
                            Ok(())
                        }
                        .await;
                        match r {
                            Ok(()) => {
                                lat.push(t.elapsed().as_micros() as u32);
                                st.ok.fetch_add(1, Relaxed);
                            }
                            Err(e) => {
                                st.err.fetch_add(1, Relaxed);
                                note(e.to_string());
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                        }
                    }
                }
                "rr" => {
                    let permit = gate.acquire().await.unwrap();
                    let t = tunnel(&o).await;
                    drop(permit);
                    let mut s = match t {
                        Ok(s) => s,
                        Err(e) => {
                            st.err.fetch_add(1, Relaxed);
                            note(e.to_string());
                            return lat;
                        }
                    };
                    if s.write_all(b"E").await.is_err() {
                        return lat;
                    }
                    let msg = vec![7u8; o.msg];
                    let mut back = vec![0u8; o.msg];
                    while !stop.load(Relaxed) {
                        let t = Instant::now();
                        if s.write_all(&msg).await.is_err() || s.read_exact(&mut back).await.is_err() {
                            st.err.fetch_add(1, Relaxed);
                            break;
                        }
                        lat.push(t.elapsed().as_micros() as u32);
                        st.ok.fetch_add(1, Relaxed);
                    }
                }
                "bulk" => {
                    let mut buf = vec![0u8; 256 * 1024];
                    while !stop.load(Relaxed) {
                        let r: R<()> = async {
                            let mut s = tunnel(&o).await?;
                            s.write_all(b"S").await?;
                            s.write_all(&o.size.to_be_bytes()).await?;
                            loop {
                                let n = s.read(&mut buf).await?;
                                if n == 0 || stop.load(Relaxed) {
                                    break;
                                }
                                st.bytes.fetch_add(n as u64, Relaxed);
                            }
                            Ok(())
                        }
                        .await;
                        match r {
                            Ok(()) => {
                                st.ok.fetch_add(1, Relaxed);
                            }
                            Err(e) => {
                                st.err.fetch_add(1, Relaxed);
                                note(e.to_string());
                            }
                        }
                    }
                }
                "idle" => {
                    let opened = {
                        let _p = gate.acquire().await.unwrap();
                        tunnel(&o).await
                    };
                    match opened {
                        Ok(mut s) => {
                            let _ = s.write_all(b"E").await;
                            held.fetch_add(1, Relaxed);
                            while !stop.load(Relaxed) {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                            }
                            drop(s);
                        }
                        Err(e) => {
                            st.err.fetch_add(1, Relaxed);
                            note(e.to_string());
                        }
                    }
                }
                t => panic!("test {t}"),
            }
            lat
        }));
    }
    if test == "idle" {
        let t = Instant::now();
        while held.load(Relaxed) + st.err.load(Relaxed) < o.conc as u64 && t.elapsed() < Duration::from_secs(60) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        println!(
            "IDLE_READY held={} errors={} after {:.1}s",
            held.load(Relaxed),
            st.err.load(Relaxed),
            t.elapsed().as_secs_f64()
        );
        tokio::time::sleep(Duration::from_secs(o.secs)).await;
    } else {
        tokio::time::sleep(Duration::from_secs(o.secs)).await;
    }
    stop.store(true, Relaxed);
    let elapsed = start.elapsed().as_secs_f64();
    let bytes = st.bytes.load(Relaxed); // bulk: what arrived during the test, not after
    let mut lat = Vec::new();
    for t in tasks {
        if let Ok(l) = t.await {
            lat.extend(l);
        }
    }
    lat.sort_unstable();
    let ok = st.ok.load(Relaxed);
    let err = st.err.load(Relaxed);
    let secs = if test == "idle" { elapsed } else { o.secs as f64 };
    println!(
        "{{\"test\":\"{test}\",\"mode\":\"{}\",\"conc\":{},\"ok\":{ok},\"err\":{err},\"rate\":{:.0},\"mib_s\":{:.1},\"p50_ms\":{:.3},\"p90_ms\":{:.3},\"p99_ms\":{:.3},\"max_ms\":{:.3},\"first_err\":{:?}}}",
        o.mode,
        o.conc,
        ok as f64 / secs,
        bytes as f64 / secs / 1048576.0,
        pct(&mut lat, 0.5),
        pct(&mut lat, 0.9),
        pct(&mut lat, 0.99),
        pct(&mut lat, 1.0),
        first_err.lock().unwrap().clone().unwrap_or_default()
    );
    Ok(())
}

fn main() -> R<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let threads: usize = std::env::var("THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(4);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .enable_all()
        .build()?;
    match args.first().map(String::as_str) {
        Some("server") => rt.block_on(server(args.get(1).cloned().unwrap_or("0.0.0.0:9000".into()))),
        Some("client") => {
            let test = args.get(1).cloned().ok_or("test?")?;
            let mut o = Opts {
                proxy: "127.0.0.1:8080".into(),
                mode: "http".into(),
                auth: None,
                target: "127.0.0.1:9000".into(),
                conc: 64,
                secs: 10,
                size: 100 << 20,
                msg: 64,
            };
            let mut it = args[2..].iter();
            while let Some(k) = it.next() {
                let v = it.next().ok_or("value?")?.clone();
                match k.as_str() {
                    "--proxy" => o.proxy = v,
                    "--mode" => o.mode = v,
                    "--auth" => {
                        let (u, p) = v.split_once(':').ok_or("u:p")?;
                        o.auth = Some((u.into(), p.into()))
                    }
                    "--target" => o.target = v,
                    "--conc" => o.conc = v.parse()?,
                    "--secs" => o.secs = v.parse()?,
                    "--size" => o.size = v.parse()?,
                    "--msg" => o.msg = v.parse()?,
                    _ => return Err(format!("unknown {k}").into()),
                }
            }
            rt.block_on(client(test, o))
        }
        _ => Err("usage: loadgen server ADDR | loadgen client TEST ...".into()),
    }
}
