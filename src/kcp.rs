//! gost's kcp transport (cargo feature "kcp"): KCP over UDP as kcp-go frames it, snappy
//! compression on top, and smux (`mux.rs`) for the tunnels.
//!
//! A packet is [nonce 16][crc32 4][KCP segments], AES-CFB encrypted as a whole with a key from
//! PBKDF2-SHA1(kcp.key, "kcp-go", 4096); as in gost, kcp.key defaults to empty and kcp.crypt
//! to aes (AES-256). Timing and window settings are local and need not match the peer's. Packets from kcp-go may also carry an FEC header
//! ([seqid 4][0xf1 data | 0xf2 parity 2][size 2]); data shards are read, parity is ignored and
//! none is sent: lost packets are resent by KCP.

pub use imp::*;

#[cfg(feature = "kcp")]
mod imp {
    use crate::*;
    use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
    use std::pin::Pin;
    use std::task::{Context, Poll, ready};
    use tokio::io::{DuplexStream, ReadBuf};
    use tokio::sync::mpsc;

    const NONCE: usize = 16;
    const CRYPT_HEADER: usize = NONCE + 4;
    const IV: [u8; 16] = [167, 115, 79, 156, 18, 172, 27, 1, 164, 21, 242, 193, 252, 120, 230, 107];
    const FEC_DATA: u16 = 0xf1;
    const FEC_PARITY: u16 = 0xf2;
    const FEC_OOB: u16 = 0xf3;
    const KCP_OVERHEAD: usize = 24;
    /// No packet for this long and the session is gone (smux pings every 10 s).
    const IDLE: Duration = Duration::from_secs(60);
    const PIPE: usize = 256 * 1024;

    /// The KCP settings of a node, from its `kcp.*` parameters (gost's names and defaults).
    #[derive(Clone)]
    pub struct Config {
        cipher: Cipher,
        mtu: usize,
        wnd: (u16, u16),
        nodelay: (bool, i32, i32, bool),
        comp: bool,
    }

    impl std::fmt::Debug for Config {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("kcp::Config")
        }
    }

    #[derive(Clone)]
    enum Cipher {
        None,
        Aes128(aes::Aes128),
        Aes192(aes::Aes192),
        Aes256(aes::Aes256),
    }

    impl Cipher {
        fn block(&self, b: &mut [u8; 16]) {
            let b = GenericArray::from_mut_slice(b);
            match self {
                Cipher::None => {}
                Cipher::Aes128(c) => c.encrypt_block(b),
                Cipher::Aes192(c) => c.encrypt_block(b),
                Cipher::Aes256(c) => c.encrypt_block(b),
            }
        }

        /// kcp-go's CFB: keystream E(IV), then E(previous ciphertext block).
        fn encrypt(&self, buf: &mut [u8]) {
            if let Cipher::None = self {
                return;
            }
            let mut tbl = IV;
            self.block(&mut tbl);
            for chunk in buf.chunks_mut(16) {
                chunk.iter_mut().zip(tbl).for_each(|(c, k)| *c ^= k);
                if chunk.len() == 16 {
                    tbl.copy_from_slice(chunk);
                    self.block(&mut tbl);
                }
            }
        }

        fn decrypt(&self, buf: &mut [u8]) {
            if let Cipher::None = self {
                return;
            }
            let mut tbl = IV;
            self.block(&mut tbl);
            for chunk in buf.chunks_mut(16) {
                let mut next = [0u8; 16];
                if chunk.len() == 16 {
                    next.copy_from_slice(chunk);
                    self.block(&mut next);
                }
                chunk.iter_mut().zip(tbl).for_each(|(c, k)| *c ^= k);
                tbl = next;
            }
        }
    }

    impl Config {
        pub fn parse(params: &[(String, String)]) -> Result<Config, String> {
            let get = |k: &str| params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.as_str());
            let num = |k: &str, d: usize| -> Result<usize, String> {
                get(k).map_or(Ok(d), |v| v.parse().map_err(|_| format!("{k}: {v:?} is not a number")))
            };
            let mut pass = [0u8; 32];
            ring::pbkdf2::derive(
                ring::pbkdf2::PBKDF2_HMAC_SHA1,
                std::num::NonZeroU32::new(4096).expect("not zero"),
                b"kcp-go",
                get("kcp.key").unwrap_or("").as_bytes(),
                &mut pass,
            );
            let cipher = match get("kcp.crypt").unwrap_or("aes") {
                "aes" | "" => Cipher::Aes256(aes::Aes256::new_from_slice(&pass).expect("32 bytes")),
                "aes-192" => Cipher::Aes192(aes::Aes192::new_from_slice(&pass[..24]).expect("24 bytes")),
                "aes-128" => Cipher::Aes128(aes::Aes128::new_from_slice(&pass[..16]).expect("16 bytes")),
                "none" => Cipher::None,
                c => {
                    return Err(format!(
                        "kcp.crypt: {c:?} is not supported (aes, aes-192, aes-128, none)"
                    ));
                }
            };
            let nodelay = match get("kcp.mode").unwrap_or("fast") {
                "normal" => (false, 40, 2, true),
                "fast" => (false, 30, 2, true),
                "fast2" => (true, 20, 2, true),
                "fast3" => (true, 10, 2, true),
                m => return Err(format!("kcp.mode: {m:?} is not normal, fast, fast2 or fast3")),
            };
            let mtu = num("kcp.mtu", 1350)?;
            if !(100..=1500).contains(&mtu) {
                return Err("kcp.mtu: must be 100-1500".into());
            }
            let wnd = |k: &str| num(k, 1024).and_then(|w| u16::try_from(w).map_err(|_| format!("{k}: too large")));
            let comp = match get("kcp.nocomp") {
                None | Some("false") | Some("0") => true,
                Some("true") | Some("1") => false,
                Some(v) => return Err(format!("kcp.nocomp: {v:?} is not true or false")),
            };
            Ok(Config {
                cipher,
                mtu,
                wnd: (wnd("kcp.sndwnd")?, wnd("kcp.rcvwnd")?),
                nodelay,
                comp,
            })
        }

        fn seal(&self, kcp: &[u8]) -> Vec<u8> {
            let mut p = vec![0u8; CRYPT_HEADER + kcp.len()];
            let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut p[..NONCE]);
            p[CRYPT_HEADER..].copy_from_slice(kcp);
            let crc = crc32(&CRC32_IEEE, &p[CRYPT_HEADER..]);
            p[NONCE..CRYPT_HEADER].copy_from_slice(&crc.to_le_bytes());
            self.cipher.encrypt(&mut p);
            p
        }

        /// The KCP segments in a packet, or None for a bad or parity packet.
        fn open<'a>(&self, p: &'a mut [u8]) -> Option<&'a [u8]> {
            if p.len() < CRYPT_HEADER + 4 {
                return None;
            }
            self.cipher.decrypt(p);
            let crc = u32::from_le_bytes(p[NONCE..CRYPT_HEADER].try_into().expect("4 bytes"));
            if crc != crc32(&CRC32_IEEE, &p[CRYPT_HEADER..]) {
                return None;
            }
            let d = &p[CRYPT_HEADER..];
            match u16::from_le_bytes([d[4], d[5]]) {
                FEC_DATA if d.len() >= 8 => {
                    let size = u16::from_le_bytes([d[6], d[7]]) as usize;
                    d.get(8..6 + size).filter(|k| k.len() >= KCP_OVERHEAD)
                }
                FEC_DATA | FEC_PARITY | FEC_OOB => None,
                _ => (d.len() >= KCP_OVERHEAD).then_some(d),
            }
        }
    }

    static CRC32_IEEE: LazyLock<[u32; 256]> = LazyLock::new(|| crc_table(0xEDB8_8320));
    static CRC32C: LazyLock<[u32; 256]> = LazyLock::new(|| crc_table(0x82F6_3B78));

    fn crc_table(poly: u32) -> [u32; 256] {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 { poly ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    }

    fn crc32(t: &[u32; 256], data: &[u8]) -> u32 {
        !data
            .iter()
            .fold(!0u32, |c, &b| t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8))
    }

    /// What KCP writes: one packet per write, picked up by `drive` after each step.
    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<Vec<u8>>>>);

    impl std::io::Write for Out {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).push(b.to_vec());
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// One KCP session: packets come in on `pkts`, go out of `sock` to `peer`; the bytes it
    /// carries flow through `app`. Ends when the app side closes or the peer goes silent.
    async fn drive(
        cfg: Config,
        conv: u32,
        sock: Arc<UdpSocket>,
        peer: SocketAddr,
        mut pkts: mpsc::Receiver<Vec<u8>>,
        app: DuplexStream,
    ) {
        let out = Out::default();
        let mut k = ::kcp::Kcp::new_stream(conv, out.clone());
        let _ = k.set_mtu(cfg.mtu - CRYPT_HEADER);
        k.set_wndsize(cfg.wnd.0, cfg.wnd.1);
        let (nd, interval, resend, nc) = cfg.nodelay;
        k.set_nodelay(nd, interval, resend, nc);
        let start = tokio::time::Instant::now();
        let now = || start.elapsed().as_millis() as u32;
        let _ = k.update(now());
        let (mut app_r, mut app_w) = tokio::io::split(app);
        let (mut rbuf, mut wbuf) = (vec![0u8; 64 * 1024], vec![0u8; 32 * 1024]);
        let mut heard = tokio::time::Instant::now();
        loop {
            let wake = tokio::time::Instant::now() + Duration::from_millis(k.check(now()).into());
            let room = k.wait_snd() < 2 * cfg.wnd.0 as usize;
            tokio::select! {
                p = pkts.recv() => {
                    let Some(mut p) = p else { break };
                    if let Some(seg) = cfg.open(&mut p) {
                        heard = tokio::time::Instant::now();
                        let _ = k.input(seg);
                        while let Ok(n) = k.recv(&mut rbuf) {
                            if app_w.write_all(&rbuf[..n]).await.is_err() {
                                return;
                            }
                        }
                    }
                }
                r = app_r.read(&mut wbuf), if room => match r {
                    Ok(n) if n > 0 => {
                        let _ = k.send(&wbuf[..n]);
                        let _ = k.flush(); // no write delay, as gost sets it
                    }
                    _ => break,
                },
                _ = tokio::time::sleep_until(wake) => {
                    let _ = k.update(now());
                }
            }
            let pkts_out = std::mem::take(&mut *lock(&out.0));
            for p in pkts_out {
                let _ = sock.send_to(&cfg.seal(&p), peer).await;
            }
            if heard.elapsed() > IDLE || k.is_dead_link() {
                break;
            }
        }
    }

    /// The byte stream a session carries, compressed as gost does unless kcp.nocomp.
    fn app_stream(cfg: &Config, app: DuplexStream) -> Stream {
        match cfg.comp {
            true => Box::new(Snappy::new(app)),
            false => Box::new(app),
        }
    }

    /// A chain node's KCP session to `n`, for `mux::Pool` to run smux over.
    pub async fn connect(n: &Node) -> io::Result<Stream> {
        let cfg = n.kcp.clone().ok_or_else(|| err("kcp: no config"))?;
        let to = tokio::net::lookup_host(&n.addr)
            .await?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| err(format!("kcp {}: no IPv4 address", n.addr)))?;
        let sock = Arc::new(UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?);
        // not connect()ed: macOS refuses send_to on a connected socket
        let (tx, rx) = mpsc::channel(1024);
        let recv = sock.clone();
        tokio::spawn(async move {
            let mut b = vec![0u8; 2048];
            loop {
                tokio::select! {
                    r = recv.recv_from(&mut b) => match r {
                        Ok((k, from)) if from == to => if tx.try_send(b[..k].to_vec()).is_err() && tx.is_closed() { break },
                        _ => continue, // someone else, or ICMP errors for earlier packets
                    },
                    _ = tx.closed() => break,
                }
            }
        });
        let conv = {
            let mut c = [0u8; 4];
            let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut c);
            u32::from_le_bytes(c)
        };
        let (mine, theirs) = tokio::io::duplex(PIPE);
        tokio::spawn(drive(cfg.clone(), conv, sock, to, rx, theirs));
        Ok(app_stream(&cfg, mine))
    }

    /// A kcp:// listener: one KCP session per client address, smux streams in it.
    pub async fn serve(sock: UdpSocket, node: Arc<Node>, chain: Arc<Vec<Hop>>) {
        let cfg = node.kcp.clone().expect("set by setup");
        let sock = Arc::new(sock);
        let local = sock
            .local_addr()
            .map(|a| a.ip())
            .unwrap_or(Ipv4Addr::UNSPECIFIED.into());
        let sessions: Arc<Mutex<HashMap<SocketAddr, mpsc::Sender<Vec<u8>>>>> = Default::default();
        let mut b = vec![0u8; 2048];
        loop {
            let Ok((n, peer)) = sock.recv_from(&mut b).await else {
                continue;
            };
            let known = lock(&sessions).get(&peer).cloned();
            if let Some(tx) = known {
                let _ = tx.try_send(b[..n].to_vec()); // full: dropped, KCP resends
                continue;
            }
            // a new client: its first packet must be valid, and carry the conversation id
            let mut p = b[..n].to_vec();
            let Some(conv) = cfg
                .open(&mut p)
                .map(|seg| u32::from_le_bytes(seg[..4].try_into().expect("4 bytes")))
            else {
                continue;
            };
            if node.admission.as_ref().is_some_and(|a| !a.admits(peer.ip())) || banned(peer.ip()) {
                Stats::add(&node.stats.dropped, 1);
                continue;
            }
            let listener_permit = match &node.limits.conns {
                Some(sem) => match sem.clone().try_acquire_owned() {
                    Ok(p) => Some(p),
                    Err(_) => {
                        Stats::add(&node.stats.dropped, 1);
                        continue;
                    }
                },
                None => None,
            };
            let (Ok(permit), true) = (CONNS.try_acquire(), lock(&sessions).len() < MAX_CONNS) else {
                Stats::add(&node.stats.dropped, 1);
                continue;
            };
            let (tx, rx) = mpsc::channel(1024);
            let _ = tx.try_send(b[..n].to_vec());
            lock(&sessions).insert(peer, tx);
            let (mine, theirs) = tokio::io::duplex(PIPE);
            let (node, chain, sessions, sock) = (node.clone(), chain.clone(), sessions.clone(), sock.clone());
            let cfg = cfg.clone();
            tokio::spawn(async move {
                let _permits = (permit, listener_permit);
                let mux = crate::mux::Session::new(app_stream(&cfg, mine), false);
                let streams = async {
                    while let Some(s) = mux.accept().await {
                        serve_stream(Box::new(s), peer, (local, peer.ip()), &node, &chain);
                    }
                };
                tokio::select! {
                    _ = drive(cfg, conv, sock, peer, rx, theirs) => {}
                    _ = streams => {}
                }
                lock(&sessions).remove(&peer);
            });
        }
    }

    // ---------- snappy framing (golang/snappy NewBufferedWriter / NewReader) ----------

    const STREAM_ID: &[u8] = b"\xff\x06\x00\x00sNaPpY";
    const MAX_BLOCK: usize = 65536;
    const MAX_CHUNK: usize = 4 + 32 + MAX_BLOCK + MAX_BLOCK / 6; // golang/snappy's limit

    /// A byte stream in snappy's framing format: compressed chunks, each with its CRC-32C.
    struct Snappy<S> {
        inner: S,
        out: Vec<u8>, // framed bytes not yet written
        started: bool,
        raw: Vec<u8>,   // received bytes not yet a whole chunk
        plain: Vec<u8>, // decoded bytes not yet read
        pos: usize,
        seen_id: bool,
    }

    impl<S> Snappy<S> {
        fn new(inner: S) -> Self {
            Snappy {
                inner,
                out: Vec::new(),
                started: false,
                raw: Vec::new(),
                plain: Vec::new(),
                pos: 0,
                seen_id: false,
            }
        }
    }

    fn masked_crc(data: &[u8]) -> u32 {
        let c = crc32(&CRC32C, data);
        (c.rotate_right(15)).wrapping_add(0xa282_ead8)
    }

    fn bad(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, format!("snappy: {msg}"))
    }

    impl<S: AsyncWrite + Unpin> Snappy<S> {
        fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            while !self.out.is_empty() {
                let n = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.out))?;
                if n == 0 {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                self.out.drain(..n);
            }
            Poll::Ready(Ok(()))
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for Snappy<S> {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
            ready!(self.drain(cx))?;
            let b = &b[..b.len().min(MAX_BLOCK)];
            if !self.started {
                self.started = true;
                self.out.extend(STREAM_ID);
            }
            let comp = snap::raw::Encoder::new()
                .compress_vec(b)
                .map_err(|e| bad(&e.to_string()))?;
            // as golang/snappy: keep the data raw unless compressing saves at least 1/8
            let (kind, body) = match comp.len() < b.len() - b.len() / 8 {
                true => (0u8, &comp[..]),
                false => (1u8, b),
            };
            let len = (body.len() + 4) as u32;
            let crc = masked_crc(b);
            self.out.push(kind);
            self.out.extend(&len.to_le_bytes()[..3]);
            self.out.extend(crc.to_le_bytes());
            self.out.extend(body);
            let _ = self.drain(cx)?; // what does not go now goes on the next write or flush
            Poll::Ready(Ok(b.len()))
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            ready!(self.drain(cx))?;
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            ready!(self.drain(cx))?;
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    impl<S: AsyncRead + Unpin> AsyncRead for Snappy<S> {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            loop {
                if self.pos < self.plain.len() {
                    let n = (self.plain.len() - self.pos).min(out.remaining());
                    let pos = self.pos;
                    out.put_slice(&self.plain[pos..pos + n]);
                    self.pos += n;
                    return Poll::Ready(Ok(()));
                }
                // a whole chunk buffered: decode it
                if self.raw.len() >= 4 {
                    let len = u32::from_le_bytes([self.raw[1], self.raw[2], self.raw[3], 0]) as usize;
                    if len > MAX_CHUNK {
                        return Poll::Ready(Err(bad("chunk too large")));
                    }
                    if self.raw.len() >= 4 + len {
                        let kind = self.raw[0];
                        let body: Vec<u8> = self.raw[4..4 + len].to_vec();
                        self.raw.drain(..4 + len);
                        self.decode(kind, &body)?;
                        continue;
                    }
                }
                let mut tmp = [0u8; 16 * 1024];
                let mut rb = ReadBuf::new(&mut tmp);
                ready!(Pin::new(&mut self.inner).poll_read(cx, &mut rb))?;
                if rb.filled().is_empty() {
                    return Poll::Ready(match self.raw.is_empty() {
                        true => Ok(()),
                        false => Err(bad("truncated chunk")),
                    });
                }
                self.raw.extend_from_slice(rb.filled());
            }
        }
    }

    impl<S> Snappy<S> {
        fn decode(&mut self, kind: u8, body: &[u8]) -> io::Result<()> {
            match kind {
                0xff => {
                    if body != &STREAM_ID[4..] {
                        return Err(bad("bad stream identifier"));
                    }
                    self.seen_id = true;
                    return Ok(());
                }
                0x00 | 0x01 if !self.seen_id => return Err(bad("data before the stream identifier")),
                0x00 | 0x01 if body.len() < 4 => return Err(bad("short chunk")),
                0x00 | 0x01 => {}
                0x80..=0xfe => return Ok(()), // padding and skippable chunks
                _ => return Err(bad("reserved chunk type")),
            }
            let crc = u32::from_le_bytes(body[..4].try_into().expect("4 bytes"));
            let data = match kind {
                0x00 => snap::raw::Decoder::new()
                    .decompress_vec(&body[4..])
                    .map_err(|e| bad(&e.to_string()))?,
                _ => body[4..].to_vec(),
            };
            if data.len() > MAX_BLOCK || masked_crc(&data) != crc {
                return Err(bad("bad chunk"));
            }
            self.plain = data;
            self.pos = 0;
            Ok(())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn crcs_and_cfb_match_the_go_implementations() {
            // crc32.ChecksumIEEE("123456789"), crc32c of the same
            assert_eq!(crc32(&CRC32_IEEE, b"123456789"), 0xcbf4_3926);
            assert_eq!(crc32(&CRC32C, b"123456789"), 0xe306_9283);
            let cfg = Config::parse(&[("kcp.key".into(), "k".into())]).unwrap();
            for len in [24, 33, 100] {
                let data: Vec<u8> = (0..len as u8).collect();
                let mut p = cfg.seal(&data);
                assert_ne!(&p[CRYPT_HEADER..], &data[..]);
                assert_eq!(cfg.open(&mut p), Some(&data[..]));
            }
            // FEC data shards are unwrapped, parity is skipped
            let mut fec = vec![0, 0, 0, 0, 0xf1, 0, 26, 0];
            fec.extend([5u8; 24]);
            let mut p = cfg.seal(&fec);
            assert_eq!(cfg.open(&mut p), Some(&[5u8; 24][..]));
            fec[4] = 0xf2;
            let mut p = cfg.seal(&fec);
            assert_eq!(cfg.open(&mut p), None);
            let mut p = cfg.seal(&[1u8; 30]);
            p[25] ^= 1;
            assert_eq!(cfg.open(&mut p), None, "a changed byte fails the crc");
        }

        #[tokio::test]
        async fn snappy_frames_roundtrip() {
            let (a, b) = tokio::io::duplex(1 << 20);
            let (mut w, mut r) = (Snappy::new(a), Snappy::new(b));
            let mut big = vec![0u8; 200_000];
            big.iter_mut().enumerate().for_each(|(i, x)| *x = (i * 7 % 251) as u8);
            w.write_all(b"hello").await.unwrap();
            w.write_all(&big).await.unwrap();
            w.flush().await.unwrap();
            let mut got = vec![0u8; 5 + big.len()];
            r.read_exact(&mut got).await.unwrap();
            assert_eq!(&got[..5], b"hello");
            assert!(got[5..] == big[..]);
        }
    }
}

/// Built without KCP: no node gets the transport, so nothing here is reached.
#[cfg(not(feature = "kcp"))]
mod imp {
    use crate::*;

    #[derive(Clone, Debug)]
    pub struct Config;

    impl Config {
        pub fn parse(_: &[(String, String)]) -> Result<Config, String> {
            Err("built without KCP (cargo feature \"kcp\")".into())
        }
    }

    pub async fn connect(_: &Node) -> io::Result<Stream> {
        Err(err("built without KCP (cargo feature \"kcp\")"))
    }

    pub async fn serve(_: UdpSocket, _: Arc<Node>, _: Arc<Vec<Hop>>) {}
}
