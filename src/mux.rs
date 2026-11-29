//! Stream multiplexing compatible with gost's mws:// / mwss:// (xtaci/smux protocol version 1):
//! many proxy connections over one WebSocket connection.
//!
//! Frame: version (1), command, payload length (u16 LE), stream id (u32 LE), payload.

use crate::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::task::{Context, Poll, ready};
use tokio::io::ReadBuf;
use tokio::sync::mpsc;

const VERSION: u8 = 1;
const SYN: u8 = 0;
const FIN: u8 = 1;
const PSH: u8 = 2;
const NOP: u8 = 3;
const MAX_PAYLOAD: usize = 32768; // smux's default MaxFrameSize
const KEEPALIVE: Duration = Duration::from_secs(10);
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(30);
/// Frames buffered per stream. A full stream stops the whole session from reading, as in smux v1.
const STREAM_QUEUE: usize = 32;
pub const MAX_STREAMS: usize = 1024;

type Frame = (u8, u32, Vec<u8>);
type Streams = Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>;

pub struct Session {
    tx: mpsc::Sender<Frame>,
    streams: Arc<Streams>,
    next_id: AtomicU32,
    closed: Arc<AtomicBool>,
    accept: tokio::sync::Mutex<mpsc::Receiver<MuxStream>>,
}

impl Session {
    /// Run a session over `conn`. A client opens odd stream ids, a server accepts streams.
    pub fn new(conn: Stream, client: bool) -> Arc<Session> {
        let (r, mut w) = tokio::io::split(conn);
        let (tx, mut rx) = mpsc::channel::<Frame>(64);
        let (accept_tx, accept_rx) = mpsc::channel(64);
        let streams: Arc<Streams> = Default::default();
        let closed = Arc::new(AtomicBool::new(false));
        let s = Arc::new(Session {
            tx: tx.clone(),
            streams: streams.clone(),
            next_id: AtomicU32::new(1),
            closed: closed.clone(),
            accept: tokio::sync::Mutex::new(accept_rx),
        });
        let shut = closed.clone();
        tokio::spawn(async move {
            let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + KEEPALIVE, KEEPALIVE);
            loop {
                let (cmd, sid, data) = tokio::select! {
                    f = rx.recv() => match f {
                        Some(f) => f,
                        None => break,
                    },
                    _ = ping.tick() => (NOP, 0, Vec::new()),
                };
                if shut.load(Relaxed) {
                    break;
                }
                let mut buf = Vec::with_capacity(8 + data.len());
                buf.extend([VERSION, cmd]);
                buf.extend((data.len() as u16).to_le_bytes());
                buf.extend(sid.to_le_bytes());
                buf.extend(&data);
                if w.write_all(&buf).await.is_err() || w.flush().await.is_err() {
                    break;
                }
            }
            shut.store(true, Relaxed);
            let _ = w.shutdown().await;
        });
        let me = Arc::downgrade(&s);
        tokio::spawn(async move {
            let _ = read_loop(r, &streams, client, &tx, &accept_tx, &me).await;
            closed.store(true, Relaxed);
            lock(&streams).clear(); // every stream sees EOF
        });
        s
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Relaxed) || self.tx.is_closed()
    }

    /// Open a stream (client side).
    pub async fn open(self: &Arc<Session>) -> io::Result<MuxStream> {
        if self.is_closed() {
            return Err(err("mux: session closed"));
        }
        let id = self.next_id.fetch_add(2, Relaxed);
        let s = self.register(id).ok_or_else(|| err("mux: too many streams"))?;
        self.tx
            .send((SYN, id, Vec::new()))
            .await
            .map_err(|_| err("mux: session closed"))?;
        Ok(s)
    }

    /// The next stream the peer opened (server side); None when the session is over.
    pub async fn accept(&self) -> Option<MuxStream> {
        self.accept.lock().await.recv().await
    }

    fn register(self: &Arc<Session>, id: u32) -> Option<MuxStream> {
        let mut m = lock(&self.streams);
        if m.len() >= MAX_STREAMS || m.contains_key(&id) {
            return None;
        }
        let (tx, rx) = mpsc::channel(STREAM_QUEUE);
        m.insert(id, tx);
        Some(MuxStream {
            id,
            rx,
            buf: Vec::new(),
            pos: 0,
            session: self.clone(),
            sending: None,
            fin_sent: false,
        })
    }
}

async fn read_loop(
    mut r: impl AsyncRead + Unpin,
    streams: &Streams,
    client: bool,
    tx: &mpsc::Sender<Frame>,
    accept: &mpsc::Sender<MuxStream>,
    me: &std::sync::Weak<Session>,
) -> io::Result<()> {
    let mut h = [0u8; 8];
    loop {
        if me.strong_count() == 0 {
            return Ok(()); // nobody uses the session any more (keepalives arrive at least every 10 s)
        }
        timeout(KEEPALIVE_TIMEOUT, r.read_exact(&mut h))
            .await
            .map_err(|_| err("mux: keepalive timeout"))??;
        if h[0] != VERSION {
            return Err(err(format!("mux: unsupported version {}", h[0])));
        }
        let len = u16::from_le_bytes([h[2], h[3]]) as usize;
        let sid = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        let mut data = vec![0u8; len];
        r.read_exact(&mut data).await?;
        match h[1] {
            SYN if !client => {
                let Some(session) = me.upgrade() else { return Ok(()) };
                match session.register(sid) {
                    Some(s) => {
                        if accept.send(s).await.is_err() {
                            return Ok(());
                        }
                    }
                    None => {
                        let _ = tx.send((FIN, sid, Vec::new())).await;
                    }
                }
            }
            PSH if !data.is_empty() => {
                let q = lock(streams).get(&sid).cloned();
                if let Some(q) = q {
                    // a full queue holds up the session, which is smux v1's flow control
                    let _ = q.send(data).await;
                }
            }
            FIN => {
                lock(streams).remove(&sid);
            }
            SYN | PSH | NOP => {}
            cmd => return Err(err(format!("mux: unknown command {cmd}"))),
        }
    }
}

type Sending = Pin<Box<dyn Future<Output = Result<mpsc::OwnedPermit<Frame>, mpsc::error::SendError<()>>> + Send>>;

/// One stream of a session.
pub struct MuxStream {
    id: u32,
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    session: Arc<Session>,
    sending: Option<Sending>,
    fin_sent: bool,
}

impl MuxStream {
    /// Wait for room in the session's send queue.
    fn poll_permit(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<mpsc::OwnedPermit<Frame>>> {
        let tx = self.session.tx.clone();
        let f = self.sending.get_or_insert_with(|| Box::pin(tx.reserve_owned()));
        let r = ready!(f.as_mut().poll(cx));
        self.sending = None;
        Poll::Ready(r.map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "mux: session closed")))
    }
}

impl AsyncRead for MuxStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.pos == self.buf.len() {
            match ready!(self.rx.poll_recv(cx)) {
                Some(b) => (self.buf, self.pos) = (b, 0),
                None => return Poll::Ready(Ok(())), // FIN or session over
            }
        }
        let n = out.remaining().min(self.buf.len() - self.pos);
        out.put_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for MuxStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        if self.fin_sent {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let permit = ready!(self.poll_permit(cx))?;
        let n = b.len().min(MAX_PAYLOAD);
        permit.send((PSH, self.id, b[..n].to_vec()));
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(())) // the session's writer flushes after every frame
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.fin_sent {
            let permit = ready!(self.poll_permit(cx))?;
            permit.send((FIN, self.id, Vec::new()));
            self.fin_sent = true;
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for MuxStream {
    fn drop(&mut self) {
        lock(&self.session.streams).remove(&self.id);
        if !self.fin_sent {
            let _ = self.session.tx.try_send((FIN, self.id, Vec::new()));
        }
    }
}

/// A chain node's mws session, shared by the connections through it.
#[derive(Debug, Default)]
pub struct Pool(tokio::sync::Mutex<Option<Arc<Session>>>);

impl Pool {
    /// A stream on the live session, or on a new one over the connection `dial` makes.
    /// ponytail: one session per node; gost can spread streams over several.
    pub async fn stream<F: Future<Output = io::Result<Stream>>>(
        &self,
        dial: impl FnOnce() -> F,
    ) -> io::Result<MuxStream> {
        let mut g = self.0.lock().await; // one dial at a time, so they share the session
        if g.as_ref().is_none_or(|s| s.is_closed()) {
            *g = Some(Session::new(dial().await?, true));
        }
        let s = g.clone().expect("just set");
        drop(g);
        s.open().await
    }
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mux::Session")
    }
}
