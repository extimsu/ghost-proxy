//! WebSocket transport (RFC 6455), as gost's ws:// and wss://: a byte stream carried in binary
//! messages after an HTTP Upgrade.

use crate::*;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::ReadBuf;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_FRAME: usize = 1 << 16; // payload per frame we send

/// Sec-WebSocket-Accept for a Sec-WebSocket-Key.
pub fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(8) {
        let r = RandomState::new().build_hasher().finish().to_le_bytes();
        chunk.copy_from_slice(&r[..chunk.len()]);
    }
    out
}

/// SHA-1, only for the handshake's accept key (which proves nothing about security).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend((data.len() as u64 * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5A827999),
                20..40 => (b ^ c ^ d, 0x6ED9EBA1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

/// Read an HTTP head (up to the empty line), byte by byte so nothing after it is consumed.
async fn read_head(s: &mut Stream) -> io::Result<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD as usize {
            return Err(err("ws: handshake head too large"));
        }
        head.push(s.read_u8().await?);
    }
    String::from_utf8(head).map_err(|_| err("ws: handshake head is not UTF-8"))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.split("\r\n").skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn has_token(v: Option<&str>, token: &str) -> bool {
    v.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
}

/// Server side: answer the Upgrade on `path`; anything else gets a 404 / 400.
pub async fn accept(mut s: Stream, path: &str) -> io::Result<Stream> {
    let head = read_head(&mut s).await?;
    let mut first = head.split_whitespace();
    let (method, uri) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let uri_path = uri.split('?').next().unwrap_or("");
    let key = header(&head, "sec-websocket-key");
    let fail = |status: &str| format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    if method != "GET" || uri_path != path {
        send(&mut s, fail("404 Not Found").as_bytes()).await?;
        return Err(err(format!("ws: {method} {uri}: not the WebSocket path {path}")));
    }
    let Some(key) = key.filter(|_| {
        has_token(header(&head, "upgrade"), "websocket")
            && has_token(header(&head, "connection"), "upgrade")
            && header(&head, "sec-websocket-version") == Some("13")
    }) else {
        send(&mut s, fail("400 Bad Request").as_bytes()).await?;
        return Err(err("ws: not a WebSocket upgrade"));
    };
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(key)
    );
    send(&mut s, resp.as_bytes()).await?;
    Ok(Box::new(WsStream::new(s, false)))
}

/// Client side: Upgrade to WebSocket at `host` + `path`.
pub async fn connect(mut s: Stream, host: &str, path: &str) -> io::Result<Stream> {
    let key = base64(&random_bytes::<16>());
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    send(&mut s, req.as_bytes()).await?;
    let head = read_head(&mut s).await?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status != "101" {
        return Err(err(format!("ws {host}{path}: server answered {status} instead of 101")));
    }
    if header(&head, "sec-websocket-accept") != Some(&accept_key(&key)) {
        return Err(err(format!("ws {host}{path}: wrong Sec-WebSocket-Accept")));
    }
    Ok(Box::new(WsStream::new(s, true)))
}

/// Where the reader is in the incoming frame stream.
enum Rx {
    Header {
        buf: [u8; 14],
        have: usize,
    },
    Data {
        left: u64,
        mask: Option<[u8; 4]>,
        pos: usize,
    },
    Control {
        op: u8,
        buf: Vec<u8>,
        want: usize,
        mask: Option<[u8; 4]>,
    },
    Closed,
}

/// A byte stream over WebSocket binary messages. The client masks what it sends; each side
/// insists on the other side's masking rule.
pub struct WsStream {
    inner: Stream,
    client: bool,
    rx: Rx,
    out: Vec<u8>, // encoded frames not yet written to `inner`
    out_pos: usize,
    closing: bool,
}

impl WsStream {
    pub fn new(inner: Stream, client: bool) -> WsStream {
        WsStream {
            inner,
            client,
            rx: Rx::Header { buf: [0; 14], have: 0 },
            out: Vec::new(),
            out_pos: 0,
            closing: false,
        }
    }

    fn frame(&mut self, op: u8, payload: &[u8]) {
        self.out.push(0x80 | op);
        let mask_bit = if self.client { 0x80 } else { 0 };
        match payload.len() {
            n @ 0..=125 => self.out.push(mask_bit | n as u8),
            n @ 126..=0xffff => {
                self.out.push(mask_bit | 126);
                self.out.extend((n as u16).to_be_bytes());
            }
            n => {
                self.out.push(mask_bit | 127);
                self.out.extend((n as u64).to_be_bytes());
            }
        }
        if self.client {
            let key = random_bytes::<4>();
            self.out.extend(key);
            self.out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        } else {
            self.out.extend(payload);
        }
    }

    /// Write out buffered frames.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.out_pos < self.out.len() {
            let n = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.out[self.out_pos..]))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.out_pos += n;
        }
        self.out.clear();
        self.out_pos = 0;
        Poll::Ready(Ok(()))
    }

    fn check_mask(&self, masked: bool) -> io::Result<()> {
        // RFC 6455 5.1: clients mask, servers do not
        match masked == !self.client {
            true => Ok(()),
            false => Err(err("ws: frame masking is wrong for this side")),
        }
    }
}

fn unmask(data: &mut [u8], mask: Option<[u8; 4]>, pos: usize) {
    if let Some(m) = mask {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= m[(pos + i) % 4];
        }
    }
}

impl AsyncRead for WsStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let me = &mut *self;
        loop {
            // A pong (or close reply) queued by an earlier control frame goes out first.
            if !me.out.is_empty() {
                let _ = me.poll_drain(cx)?;
            }
            match &mut me.rx {
                Rx::Closed => return Poll::Ready(Ok(())),
                Rx::Header { buf, have } => {
                    let need = header_len(&buf[..*have]);
                    if *have < need {
                        let mut rb = ReadBuf::new(&mut buf[*have..need]);
                        ready!(Pin::new(&mut me.inner).poll_read(cx, &mut rb))?;
                        let n = rb.filled().len();
                        if n == 0 {
                            // EOF between frames: treat as the end of the stream
                            me.rx = Rx::Closed;
                            return Poll::Ready(Ok(()));
                        }
                        *have += n;
                        continue;
                    }
                    let (b0, b1) = (buf[0], buf[1]);
                    let masked = b1 & 0x80 != 0;
                    let len = match b1 & 0x7f {
                        126 => u16::from_be_bytes([buf[2], buf[3]]) as u64,
                        127 => u64::from_be_bytes(buf[2..10].try_into().unwrap()),
                        n => n as u64,
                    };
                    let mask = masked.then(|| buf[need - 4..need].try_into().unwrap());
                    me.check_mask(masked)?;
                    if b0 & 0x70 != 0 {
                        return Poll::Ready(Err(err("ws: reserved bits set (extensions are not supported)")));
                    }
                    let op = b0 & 0x0f;
                    me.rx = match op {
                        0..=2 => Rx::Data {
                            left: len,
                            mask,
                            pos: 0,
                        },
                        8..=10 if len <= 125 && b0 & 0x80 != 0 => Rx::Control {
                            op,
                            buf: Vec::with_capacity(len as usize),
                            want: len as usize,
                            mask,
                        },
                        _ => return Poll::Ready(Err(err(format!("ws: bad frame (opcode {op})")))),
                    };
                }
                Rx::Data { left, mask, pos } => {
                    if *left == 0 {
                        me.rx = Rx::Header { buf: [0; 14], have: 0 };
                        continue;
                    }
                    let room = out.remaining().min(usize::try_from(*left).unwrap_or(usize::MAX));
                    let mut rb = ReadBuf::new(out.initialize_unfilled_to(room));
                    ready!(Pin::new(&mut me.inner).poll_read(cx, &mut rb))?;
                    let n = rb.filled().len();
                    if n == 0 {
                        return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                    }
                    unmask(rb.filled_mut(), *mask, *pos);
                    out.advance(n);
                    *left -= n as u64;
                    *pos += n;
                    return Poll::Ready(Ok(()));
                }
                Rx::Control { op, buf, want, mask } => {
                    if buf.len() < *want {
                        let mut tmp = [0u8; 125];
                        let mut rb = ReadBuf::new(&mut tmp[..*want - buf.len()]);
                        ready!(Pin::new(&mut me.inner).poll_read(cx, &mut rb))?;
                        if rb.filled().is_empty() {
                            return Poll::Ready(Err(io::ErrorKind::UnexpectedEof.into()));
                        }
                        buf.extend_from_slice(rb.filled());
                        continue;
                    }
                    let (op, mut payload, mask) = (*op, std::mem::take(buf), *mask);
                    unmask(&mut payload, mask, 0);
                    me.rx = Rx::Header { buf: [0; 14], have: 0 };
                    match op {
                        9 => me.frame(10, &payload), // ping -> pong
                        8 => {
                            if !me.closing {
                                me.closing = true;
                                me.frame(8, &payload[..payload.len().min(2)]);
                            }
                            let _ = me.poll_drain(cx)?;
                            me.rx = Rx::Closed;
                            return Poll::Ready(Ok(()));
                        }
                        _ => {} // pong
                    }
                }
            }
        }
    }
}

/// Bytes of the frame header given its first bytes (2 until the length byte is known).
fn header_len(have: &[u8]) -> usize {
    if have.len() < 2 {
        return 2;
    }
    let ext = match have[1] & 0x7f {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    2 + ext + if have[1] & 0x80 != 0 { 4 } else { 0 }
}

impl AsyncWrite for WsStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        ready!(self.poll_drain(cx))?;
        let n = b.len().min(MAX_FRAME);
        self.frame(2, &b[..n]);
        let _ = self.poll_drain(cx)?; // start sending; the rest goes on the next write or flush
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx))?;
        if !self.closing {
            self.closing = true;
            self.frame(8, &1000u16.to_be_bytes());
            ready!(self.poll_drain(cx))?;
        }
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
